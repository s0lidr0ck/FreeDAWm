//! The drawers' live-graph pieces the editors draw too: live values, analysis streams, the
//! frequency axis, the spectrum, Transient's columns, FilterEngine's display and Sift's timeline.

use crate::theme::{Tokens, regular};
use egui::{Align2, Color32, Id, Pos2, Rect, Shape, Stroke, pos2, vec2};
use soundcraft_dsp::analysis::{Analysis, AnalysisRing, RING_LEN};
use soundcraft_model::Insert;
use std::collections::VecDeque;
use std::sync::Arc;

/// Live readings for a module, adapted from the real meter by the caller.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LiveValues {
    /// Linear peaks.
    pub in_peak: f32,
    pub out_peak: f32,
    /// Gain reduction in dB (positive = reducing).
    pub gr_db: f32,
    /// Module-specific readouts; for the compressor `[0]` is the detector input level in dBFS.
    /// NaN: no reading (the module did not run, or its plugin writes nothing there).
    pub readouts: [f32; 8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphKind {
    EqCurve,
    Compressor,
    Level,
    /// FireStation CleanQ: its curve with band dots over the pre/post spectra.
    CleanQ,
    /// FireStation Comp: lane A's transfer curve, the live input dot, the three lanes' GR.
    Comp,
    /// FireStation Sat and Tape: in/out levels and the drive.
    Console,
    /// FireStation Vint: the module's measured frequency response (cached, recomputed on a budget).
    Vint,
    /// FireStation Twine: a scrolling scope of its input against the ceiling, clip and limit GR.
    Twine,
    /// FireStation Pitch: the voice mix (each voice the style uses, and the dry) as level bars,
    /// with the input level, the OC-2 lock lamp and the Whammy's interval.
    Pitch,
    /// FireStation Mod: one cycle of the LFO at its depth, with the live phase of both sides.
    Mod,
    /// FireStation Dist: the circuit's name, in/out levels, and the drive/level arcs.
    Dist,
    /// FireStation Transient: the C++ editor's scope, the last 2.5 s of input and output peaks
    /// over a lane of the attack and sustain gain applied, with the live gains beside it.
    Transient,
    /// FireStation Filter: the circuit's response shape at the live (modulated) cutoff, the knob's
    /// own position, and the step row when Steps is the source.
    Filter,
    /// FireStation Delay: an impulse's repeats on a time axis (heads, pattern taps, ping-pong
    /// sides) under the feedback decay envelope, from the engine's own tables and echo times.
    Delay,
    /// FireStation Reverb: the decay per band (RT60 over time from the engine's maps), the
    /// pre-delay in force, Freeze, and the in/out levels.
    Reverb,
    /// FireStation Swale: one cycle of the envelope as the settings describe it, beside the last
    /// five seconds of the engine's VCA opening and detector with a mark at every swell.
    Swale,
    /// FireStation Shale: the C++ display, the last seconds of input (dim) and gated output
    /// (bright) on a mirrored dB axis, the detector as a line and the threshold.
    Shale,
    /// FireStation ChamberMade: a top-down plan of the room from the engine's own geometry
    /// (outline, objects, speaker, microphones and their direct paths), with its RT60.
    Chamber,
    /// FireStation Amp: the amp's tone stack as its engine solves it (on the curve worker), with
    /// the in/out levels, the watts into the speaker, the sag and the cabinet in use.
    Amp,
    /// FireStation LevelUp: the editor's scope, 30 s of short-term loudness in (and out) against
    /// the target and the gate, the gain correction, the delivery meter (integrated, true peak) and
    /// the reference and pairing state, all from the engine's readouts.
    LevelUp,
    /// Manners: the gain curve it is applying right now over frequency (cuts below the line, lifts
    /// above it), with the edges of its working range.
    Manners,
    /// CopyQ: the match it is applying right now over frequency (one curve, or two when mid and
    /// side or left and right are matched apart), with the edges of its working range.
    CopyQ,
    /// Sift: the last seconds of the voice going in, with what was taken off its sibilance
    /// hanging from the top and what was taken off its plosives standing on the bottom.
    Sift,
}

pub const F_MIN: f32 = 20.0;
pub const F_MAX: f32 = 20_000.0;
pub fn freq_to_x(rect: Rect, f: f32) -> f32 {
    let f = if f.is_finite() { f.clamp(F_MIN, F_MAX) } else { 1000.0 };
    rect.left() + rect.width() * (f / F_MIN).ln() / (F_MAX / F_MIN).ln()
}

pub fn x_to_freq(rect: Rect, x: f32) -> f32 {
    let t = if rect.width() > 0.0 && x.is_finite() { ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) } else { 0.5 };
    F_MIN * (F_MAX / F_MIN).powf(t)
}

pub fn db_to_y(rect: Rect, db: f32) -> f32 {
    let db = if db.is_finite() { db.clamp(-DB_RANGE, DB_RANGE) } else { 0.0 };
    rect.center().y - db / DB_RANGE * rect.height() * 0.5
}

pub fn y_to_db(rect: Rect, y: f32) -> f32 {
    if rect.height() <= 0.0 || !y.is_finite() {
        return 0.0;
    }
    ((rect.center().y - y) / (rect.height() * 0.5) * DB_RANGE).clamp(-DB_RANGE, DB_RANGE)
}

/// One module's identity across all its graphs (its tile and its drawer): its track and its id.
pub fn module_key(track: u64, module: u32) -> Id {
    Id::new(("module-graph", track, module))
}

/// CleanQ's analyzer: FFT size, and how much of the last frame each new one keeps.
pub const SPEC_FFT: usize = 4096;
pub const SPEC_SMOOTH: f32 = 0.7;
/// CleanQ's analyzer takes a new frame at most this often (about 30 Hz, as the C++ editor's
/// timer), however fast the UI repaints.
pub const SPEC_INTERVAL: f64 = 1.0 / 30.0;
/// Transient's scope: the values per bin on its ring (`SCOPE_BIN_VALUES`), and the bins shown:
/// the C++ editor's last 2.5 s of 4 ms bins.
pub const TRANSIENT_VALUES: usize = soundcraft_dsp::plugins::fs::transient::transient_engine_dsp::SCOPE_BIN_VALUES;
pub const TRANSIENT_BINS: usize = 625;
/// Twine's scope: input samples per column, columns kept (about 2 s at 48 kHz).
pub const SCOPE_BUCKET: usize = 256;
pub const SCOPE_COLS: usize = 375;

/// What a module's sample streams show, carried from frame to frame (smoothing, scrolling).
#[derive(Debug, Clone, Default)]
pub struct Streams {
    /// Smoothed magnitude spectra (dBFS per bin of a [`SPEC_FFT`]-point transform) of the
    /// module's input and output; empty while that stream is not fed.
    pub pre: Vec<f32>,
    pub post: Vec<f32>,
    /// The post stream as a scope: (min, max) of every [`SCOPE_BUCKET`] samples, newest last.
    pub scope: VecDeque<(f32, f32)>,
    /// Transient's scope bins (input peak, output peak, attack dB, sustain dB), newest last, the
    /// last [`TRANSIENT_BINS`].
    pub bins: VecDeque<[f32; TRANSIENT_VALUES]>,
    /// Shale's scope bins (input peak, gate gain, detector peak), newest last, the last
    /// [`crate::module_graphs::shale_scope::SCOPE_BINS`] (the DSP's ten seconds).
    pub shale: VecDeque<[f32; crate::module_graphs::shale_scope::SCOPE_VALUES]>,
    /// Sift's cuts per scope column (sibilance dB, plosive dB), newest last, as long as `scope`.
    pub sift: VecDeque<(f32, f32)>,
    /// Manners' gain curve as of its last block: (band centre Hz, gain dB), low to high.
    pub manners: Vec<(f32, f32)>,
    /// CopyQ's response as of its last frame: (Hz, curve A dB, curve B dB), low to high. B is A
    /// unless mid and side or left and right are matched apart.
    pub copyq: Vec<(f32, f32, f32)>,
    /// Columns ever pushed onto `scope`.
    scope_pushed: u64,
    /// The UI pass these were last brought up to date in, plus one (0: never).
    pass: u64,
    /// Samples written to (pre, post) when last read.
    seen: (usize, usize),
    /// The scope column being filled: (samples, min, max).
    acc: (usize, f32, f32),
    /// Room for the samples a spectrum is taken of, kept between frames.
    scratch: Vec<f32>,
    /// The newest frame's spectrum, before smoothing (kept between frames).
    fresh: Vec<f32>,
    /// The FFT plan, window and work buffers, made once.
    analyzer: soundcraft_dsp::spectrum::Analyzer,
    /// When the spectra last took a frame (UI seconds; `None`: never).
    spec_at: Option<f64>,
}

impl Streams {
    /// Brings these up to date with `a` for a `kind` graph at UI time `now` (seconds): CleanQ's
    /// spectra while samples arrive, at most once per [`SPEC_INTERVAL`]; Twine's scope columns
    /// for the samples written since the last call.
    pub fn feed(&mut self, a: &Analysis, kind: GraphKind, now: f64) {
        match kind {
            GraphKind::CleanQ => {
                // Time that went backwards (a new context) or is not finite takes a frame now.
                let due = match self.spec_at {
                    // (A millisecond's slack: two 60 Hz frames are one interval, rounding aside.)
                    Some(t) => !now.is_finite() || now < t || now - t >= SPEC_INTERVAL - 1e-3,
                    None => true,
                };
                if !due {
                    return;
                }
                self.spec_at = Some(now);
                let (scratch, fresh, an) = (&mut self.scratch, &mut self.fresh, &mut self.analyzer);
                feed_spectrum(&mut self.pre, &mut self.seen.0, &a.pre, scratch, fresh, an);
                feed_spectrum(&mut self.post, &mut self.seen.1, &a.post, scratch, fresh, an);
            }
            GraphKind::Twine => self.feed_scope(&a.post),
            GraphKind::Transient => self.feed_bins(&a.post),
            GraphKind::Shale => self.feed_shale(&a.post),
            GraphKind::Sift => {
                use soundcraft_dsp::plugins::fs::sift::{LIVE_PLO_CUT, LIVE_SIB_CUT};
                // The input as a scope, and beside each new column the largest cuts since the last.
                let before = self.scope_pushed;
                self.feed_scope(&a.pre);
                let new = (self.scope_pushed - before).min(SCOPE_COLS as u64);
                if new > 0 {
                    let cut = |i: usize| {
                        let v = a.live.take(i);
                        if v.is_finite() { v.max(0.0) } else { 0.0 }
                    };
                    let cuts = (cut(LIVE_SIB_CUT), cut(LIVE_PLO_CUT));
                    for _ in 0..new {
                        while self.sift.len() >= SCOPE_COLS {
                            self.sift.pop_front();
                        }
                        self.sift.push_back(cuts);
                    }
                }
            }
            GraphKind::Manners => {
                use soundcraft_dsp::plugins::fs::manners::{LIVE_BANDS, LIVE_GAIN, LIVE_HZ, MAX_BANDS};
                let bands = a.live.get(LIVE_BANDS);
                let bands = if bands.is_finite() && bands > 0.0 { (bands as usize).min(MAX_BANDS) } else { 0 };
                self.manners.clear();
                self.manners.extend(
                    (0..bands).map(|i| (a.live.get(LIVE_HZ + i), a.live.get(LIVE_GAIN + i))).filter(|(hz, g)| hz.is_finite() && g.is_finite()),
                );
                // The spectra behind the curve in its editor, at the analyzer's pace.
                let due = match self.spec_at {
                    Some(t) => !now.is_finite() || now < t || now - t >= SPEC_INTERVAL - 1e-3,
                    None => true,
                };
                if due {
                    self.spec_at = Some(now);
                    let (scratch, fresh, an) = (&mut self.scratch, &mut self.fresh, &mut self.analyzer);
                    feed_spectrum(&mut self.pre, &mut self.seen.0, &a.pre, scratch, fresh, an);
                    feed_spectrum(&mut self.post, &mut self.seen.1, &a.post, scratch, fresh, an);
                }
            }
            GraphKind::CopyQ => {
                use soundcraft_dsp::plugins::fs::copyq::{GRID_N, live_shown, profile::grid_hz};
                self.copyq.clear();
                self.copyq.extend(
                    (0..GRID_N)
                        .map(|i| (grid_hz(i), a.live.get(live_shown(0, 2) + i), a.live.get(live_shown(1, 2) + i)))
                        .filter(|(_, x, y)| x.is_finite() && y.is_finite()),
                );
            }
            _ => {}
        }
    }

    /// Transient's scope bins written since the last call (whole bins, at most what is shown).
    fn feed_bins(&mut self, ring: &AnalysisRing) {
        let w = ring.written();
        // A ring that went backwards is a new instance: take what it has.
        let new = if w >= self.seen.1 { w - self.seen.1 } else { w };
        self.seen.1 = w;
        let take = (new / TRANSIENT_VALUES).min(TRANSIENT_BINS) * TRANSIENT_VALUES;
        if take == 0 {
            return;
        }
        // Read through the kept scratch buffer (no allocation once it has grown).
        self.scratch.resize(take, 0.0);
        ring.latest(&mut self.scratch);
        for b in self.scratch.chunks_exact(TRANSIENT_VALUES) {
            while self.bins.len() >= TRANSIENT_BINS {
                self.bins.pop_front();
            }
            self.bins.push_back([b[0], b[1], b[2], b[3]]);
        }
    }

    /// Shale's scope bins written since the last call (whole bins, at most what is kept).
    fn feed_shale(&mut self, ring: &AnalysisRing) {
        use crate::module_graphs::shale_scope::{SCOPE_BINS, SCOPE_VALUES};
        let w = ring.written();
        // A ring that went backwards is a new instance: take what it has.
        let new = if w >= self.seen.1 { w - self.seen.1 } else { w };
        self.seen.1 = w;
        let take = (new / SCOPE_VALUES).min(SCOPE_BINS).min(RING_LEN / SCOPE_VALUES) * SCOPE_VALUES;
        if take == 0 {
            return;
        }
        // Read through the kept scratch buffer (no allocation once it has grown).
        self.scratch.resize(take, 0.0);
        ring.latest(&mut self.scratch);
        for b in self.scratch.chunks_exact(SCOPE_VALUES) {
            while self.shale.len() >= SCOPE_BINS {
                self.shale.pop_front();
            }
            self.shale.push_back([b[0], b[1], b[2]]);
        }
    }

    fn feed_scope(&mut self, ring: &AnalysisRing) {
        let w = ring.written();
        // A ring that went backwards is a new instance: take what it has.
        let new = if w >= self.seen.1 { w - self.seen.1 } else { w }.min(RING_LEN);
        self.seen.1 = w;
        if new == 0 {
            return;
        }
        let mut buf = vec![0.0f32; new];
        ring.latest(&mut buf);
        for x in buf {
            let (n, lo, hi) = &mut self.acc;
            if *n == 0 {
                (*lo, *hi) = (x, x);
            } else {
                *lo = lo.min(x);
                *hi = hi.max(x);
            }
            *n += 1;
            if *n >= SCOPE_BUCKET {
                while self.scope.len() >= SCOPE_COLS {
                    self.scope.pop_front();
                }
                self.scope.push_back((*lo, *hi));
                self.scope_pushed += 1;
                *n = 0;
            }
        }
    }
}

/// A new smoothed spectrum of `ring` when it has new samples; cleared while it was never fed.
/// (CleanQ's analyser frame; the Tangle editor takes its frames the same way.)
pub fn feed_spectrum(
    spec: &mut Vec<f32>,
    seen: &mut usize,
    ring: &AnalysisRing,
    buf: &mut Vec<f32>,
    fresh: &mut Vec<f32>,
    analyzer: &mut soundcraft_dsp::spectrum::Analyzer,
) {
    let w = ring.written();
    if w == 0 {
        spec.clear();
        *seen = 0;
        return;
    }
    if w == *seen {
        return;
    }
    *seen = w;
    buf.resize(SPEC_FFT, 0.0);
    ring.latest(buf);
    analyzer.magnitude_db_into(buf, SPEC_FFT, fresh);
    if spec.len() != fresh.len() {
        spec.clone_from(fresh);
        return;
    }
    for (s, f) in spec.iter_mut().zip(fresh.iter().copied()) {
        *s = SPEC_SMOOTH * *s + (1.0 - SPEC_SMOOTH) * f;
    }
}

/// The streams of the module `key` names, brought up to date at most once per UI pass, so its
/// tile and its drawer share them. Shared, not copied: the context keeps one `Arc`, updated in
/// place while nothing else holds it (the tile's and drawer's copies of last frame are gone).
pub fn module_streams(ctx: &egui::Context, key: Id, a: &Analysis, kind: GraphKind) -> Arc<Streams> {
    let pass = ctx.cumulative_pass_nr() + 1;
    let cur: Option<Arc<Streams>> = ctx.data(|d| d.get_temp(key));
    if let Some(s) = cur.as_ref().filter(|s| s.pass == pass) {
        return Arc::clone(s);
    }
    // Out of the context first, so the update below is in place, not a copy.
    ctx.data_mut(|d| d.remove_temp::<Arc<Streams>>(key));
    let mut s = cur.unwrap_or_default();
    let now = ctx.input(|i| i.time);
    let m = Arc::make_mut(&mut s);
    m.feed(a, kind, now);
    m.pass = pass;
    ctx.data_mut(|d| d.insert_temp(key, Arc::clone(&s)));
    s
}

/// A dB value's height in `rect` for a ±`range` dB scale (non-finite: 0 dB).
pub fn db_y(rect: Rect, db: f32, range: f32) -> f32 {
    let db = if db.is_finite() { db.clamp(-range, range) } else { 0.0 };
    rect.center().y - db / range * rect.height() * 0.5
}

pub fn y_db(rect: Rect, y: f32, range: f32) -> f32 {
    if rect.height() <= 0.0 || !y.is_finite() {
        return 0.0;
    }
    ((rect.center().y - y) / (rect.height() * 0.5) * range).clamp(-range, range)
}

/// The analyzer's floor (dBFS) and its tilt, dB per octave about 1 kHz, so that music reads level
/// across the band, as analyzers commonly show it.
pub const SPEC_FLOOR: f32 = -96.0;
pub const SPEC_TILT: f32 = 3.0;

/// A spectrum as a filled outline over `rect`: the loudest bin under each point, tilted.
pub fn spectrum(p: &egui::Painter, rect: Rect, spec: &[f32], sr: f32, fill: Color32, line: Option<Stroke>) {
    if spec.len() < 4 {
        return;
    }
    let n = (rect.width().max(2.0) as usize / 2).clamp(2, 200);
    let bin_of = |f: f32| f * SPEC_FFT as f32 / sr;
    let last = spec.len() - 1;
    let half = rect.width() / (n - 1) as f32 * 0.5;
    let pts: Vec<Pos2> = (0..n)
        .map(|i| {
            let x = rect.left() + rect.width() * i as f32 / (n - 1) as f32;
            let (f0, f1, f) = (x_to_freq(rect, x - half), x_to_freq(rect, x + half), x_to_freq(rect, x));
            let (k0, k1) = ((bin_of(f0).floor().max(1.0) as usize).min(last), (bin_of(f1).ceil() as usize).min(last));
            let db = if k1 > k0 + 1 {
                spec.get(k0..=k1).map_or(SPEC_FLOOR, |s| s.iter().copied().fold(f32::MIN, f32::max))
            } else {
                // Fewer bins than points: interpolate.
                let k = bin_of(f).clamp(1.0, last as f32);
                let (a, t) = (k.floor() as usize, k.fract());
                let b = (a + 1).min(last);
                spec.get(a).copied().unwrap_or(SPEC_FLOOR) * (1.0 - t) + spec.get(b).copied().unwrap_or(SPEC_FLOOR) * t
            };
            let db = db + SPEC_TILT * (f / 1000.0).log2();
            let v = if db.is_finite() { ((db - SPEC_FLOOR) / -SPEC_FLOOR).clamp(0.0, 1.0) } else { 0.0 };
            pos2(x, rect.bottom() - rect.height() * v)
        })
        .collect();
    for w in pts.windows(2) {
        if let [a, b] = w {
            p.add(Shape::convex_polygon(vec![*a, *b, pos2(b.x, rect.bottom()), pos2(a.x, rect.bottom())], fill, Stroke::NONE));
        }
    }
    if let Some(s) = line {
        p.add(Shape::line(pts, s));
    }
}

/// The C++ scope's per-pixel reduction of its last `shown` bins into `w` columns: the loudest
/// peaks and the most extreme gains of the bins under each column. Bins older than the history
/// are empty (the C++ ring starts zeroed).
pub fn transient_columns(bins: &VecDeque<[f32; TRANSIENT_VALUES]>, shown: usize, w: usize) -> Vec<[f32; TRANSIENT_VALUES]> {
    let len = bins.len();
    (0..w)
        .map(|px| {
            let from = (px as f32 / w as f32 * shown as f32) as usize;
            let to = ((px + 1) as f32 / w as f32 * shown as f32).max((from + 1) as f32) as usize;
            let mut c = [0.0f32; TRANSIENT_VALUES];
            for k in from..to {
                let Some(b) = (len + k).checked_sub(shown).and_then(|i| bins.get(i)) else { continue };
                c[0] = c[0].max(b[0]);
                c[1] = c[1].max(b[1]);
                if b[2].abs() > c[2].abs() {
                    c[2] = b[2];
                }
                if b[3].abs() > c[3].abs() {
                    c[3] = b[3];
                }
            }
            c
        })
        .collect()
}

/// The Filter graph's level scale: this far above and below 0 dB.
pub const FILTER_DB_TOP: f32 = 24.0;
pub const FILTER_DB_FLOOR: f32 = -36.0;

/// The parameters the Filter graph's knob-side values depend on (the circuit, its tuning
/// switches, and the knobs `updateShared` reads), in the cache key's order.
pub const FILTER_DISPLAY_KEYS: [&str; 11] =
    ["circuit", "cutoff", "reso", "drive", "qtRange", "muRange", "cbInductor", "cbVoice", "voxVoice", "tbMod", "moogComp"];

/// What the Filter graph needs from the engine, from the knobs alone: where they put the cutoff
/// (Hz) and the small-signal constants the engine derives from Reso and Drive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FilterDisplay {
    pub knob_hz: f32,
    pub coefs: soundcraft_dsp::plugins::fs::filter::filter_engine_dsp::LinearCoefs,
}

/// [`FilterDisplay`] for a module: the engine's own `updateChannel` and `updateShared`, run on a
/// scratch engine with this module's circuit, switches and knobs.
pub fn filter_display(ins: &Insert) -> FilterDisplay {
    use soundcraft_dsp::plugins::fs::filter::{FILTER_PARAMS, FilterEngineDsp, filter_engine_dsp as fd};
    let mut e = FilterEngineDsp::new();
    for i in [fd::P_CIRCUIT, fd::P_QT_RANGE, fd::P_MU_RANGE, fd::P_CB_INDUCTOR, fd::P_CB_VOICE, fd::P_VOX_VOICE, fd::P_TB_MOD, fd::P_MOOG_COMP] {
        if let Some(info) = FILTER_PARAMS.get(i) {
            e.set_parameter(i, param(ins, info.id));
        }
    }
    let coefs = e.linear_coefs(param(ins, "reso"), param(ins, "drive"));
    FilterDisplay { knob_hz: e.position_to_hz(f64::from(param(ins, "cutoff"))) as f32, coefs }
}

/// [`filter_display`], cached per module and recomputed only when one of
/// [`FILTER_DISPLAY_KEYS`] changes (no scratch engine per frame).
pub fn filter_display_cached(ctx: &egui::Context, ins: &Insert) -> FilterDisplay {
    let key: [u32; 11] = FILTER_DISPLAY_KEYS.map(|k| param(ins, k).to_bits());
    let id = Id::new(("fs-filter-display", ins.id.0));
    if let Some((k, d)) = ctx.data(|m| m.get_temp::<([u32; 11], FilterDisplay)>(id))
        && k == key
    {
        return d;
    }
    let d = filter_display(ins);
    ctx.data_mut(|m| m.insert_temp(id, (key, d)));
    d
}

/// Sift's cut lanes: this many dB fills a lane.
pub const SIFT_RANGE: f32 = 18.0;
/// The colour of Sift's plosive cuts (its sibilance cuts wear the module's accent).
pub const SIFT_PLOSIVE: Color32 = Color32::from_rgb(0x8F, 0xB7, 0xE5);

/// Sift's timeline in `rect`: the input scrolling by (dim), the sibilance cuts hanging from the
/// top in `accent` and the plosive cuts standing on the bottom in [`SIFT_PLOSIVE`].
pub fn sift_timeline(p: &egui::Painter, rect: Rect, streams: Option<&Streams>, accent: Color32, large: bool) {
    let t = Tokens::current();
    let mid = rect.center().y;
    let half = rect.height() * 0.5 - 2.0;
    p.line_segment([pos2(rect.left(), mid), pos2(rect.right(), mid)], Stroke::new(1.0, t.graph_grid));
    let Some(s) = streams else { return };
    let w = rect.width() / SCOPE_COLS as f32;
    let x_of = |i: usize, n: usize| rect.right() - (n - 1 - i) as f32 * w - w * 0.5;
    let wave = Stroke::new(w.max(1.0), t.text_dim.gamma_multiply(0.7));
    let n = s.scope.len();
    for (i, (lo, hi)) in s.scope.iter().enumerate() {
        let x = x_of(i, n);
        let (lo, hi) = (lo.clamp(-1.0, 1.0), hi.clamp(-1.0, 1.0));
        p.line_segment([pos2(x, mid - hi * half), pos2(x, mid - lo * half)], wave);
    }
    // A lane is 45 % of the height: the two never meet.
    let lane = rect.height() * 0.45;
    let n = s.sift.len();
    for (i, (sib, plo)) in s.sift.iter().enumerate() {
        let x = x_of(i, n);
        let h = |db: f32| (db / SIFT_RANGE).clamp(0.0, 1.0) * lane;
        if *sib > 0.05 {
            p.line_segment([pos2(x, rect.top() + 1.0), pos2(x, rect.top() + 1.0 + h(*sib))], Stroke::new(w.max(1.0), accent));
        }
        if *plo > 0.05 {
            p.line_segment([pos2(x, rect.bottom() - 1.0), pos2(x, rect.bottom() - 1.0 - h(*plo))], Stroke::new(w.max(1.0), SIFT_PLOSIVE));
        }
    }
    if large {
        p.text(rect.min + vec2(5.0, 4.0), Align2::LEFT_TOP, "sibilance", regular(8.5), accent);
        p.text(pos2(rect.left() + 5.0, rect.bottom() - 4.0), Align2::LEFT_BOTTOM, "plosives", regular(8.5), SIFT_PLOSIVE);
    }
}

/// Whether a graph reads its module's sample streams (see [`Streams`]).
pub fn uses_streams(kind: GraphKind) -> bool {
    matches!(
        kind,
        GraphKind::CleanQ | GraphKind::Twine | GraphKind::Transient | GraphKind::Shale | GraphKind::Manners | GraphKind::Sift | GraphKind::CopyQ
    )
}

pub const DB_RANGE: f32 = 18.0;
pub fn param(ins: &Insert, id: &str) -> f32 {
    let info = soundcraft_dsp::plugin_info(&ins.plugin).and_then(|i| i.param(id));
    let dflt = info.map_or(0.0, |p| p.default);
    let v = ins.params.get(id).copied().unwrap_or(dflt);
    info.map_or(v, |p| p.clamp(v))
}

/// Shale's scope ring: the DSP's ten seconds of bins (the app's `shale_ui` re-exports these).
pub mod shale_scope {
    use soundcraft_dsp::plugins::fs::shale::shale_dsp as sd;
    /// Bins the strip keeps: the DSP's ten seconds.
    pub const SCOPE_BINS: usize = sd::SCOPE_BINS;
    /// Values per bin on the ring.
    pub const SCOPE_VALUES: usize = sd::SCOPE_BIN_VALUES;
}

/// The parameter id of one field of a CleanQ band.
pub fn cq_param_id(slot: usize, field: usize) -> &'static str {
    soundcraft_dsp::plugins::fs::cleanq::CLEANQ_PARAMS.get(soundcraft_dsp::plugins::fs::cleanq::band_param(slot, field)).map_or("", |p| p.id)
}

/// The id of CleanQ band `slot`'s Key switch (Off / On; the id says `listen`, its first name).
pub fn cq_listen_id(slot: usize) -> &'static str {
    soundcraft_dsp::plugins::fs::cleanq::CLEANQ_PARAMS.get(soundcraft_dsp::plugins::fs::cleanq::listen_param(slot)).map_or("", |p| p.id)
}
