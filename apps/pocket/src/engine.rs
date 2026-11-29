//! The sound: one built-in synth with a factory preset, played block by block in the browser's
//! audio thread, then the safety limiter.

use crate::keys::Held;
use crate::limiter::Limiter;
use crate::sched::{Event, Sequencer};
use soundcraft_dsp::Plugin;
use soundcraft_dsp::plugins::fs::factory_presets;
use soundcraft_dsp::plugins::preset_lab;

/// Frames per block: the browser's render quantum.
pub const BLOCK: usize = 128;

/// The synths offered: (plugin id, name).
pub const SYNTHS: [(&str, &str); 3] = [("subtractive_synth", "Burley"), ("wavetable_synth", "Cicada"), ("fm_synth", "Steeple")];

/// How hard notes are played (no velocity from the screen yet).
pub const VELOCITY: u8 = 100;

/// The chord the load test holds: eight notes over three octaves, as hard as a full hand.
pub const BENCH_CHORD: [u8; 8] = [48, 55, 60, 64, 67, 72, 76, 79];

/// Synth `synth`'s plugin id.
pub fn synth_id(synth: usize) -> Option<&'static str> {
    SYNTHS.get(synth).map(|(id, _)| *id)
}

/// How many factory presets synth `synth` has.
pub fn preset_count(synth: usize) -> usize {
    synth_id(synth).map_or(0, |id| factory_presets(id).len())
}

/// The name of synth `synth`'s factory preset `preset`.
pub fn preset_name(synth: usize, preset: usize) -> Option<&'static str> {
    factory_presets(synth_id(synth)?).get(preset).map(|(name, _)| *name)
}

/// The preset `delta` steps on from `index` among `count`, going round at either end.
pub fn step(index: usize, count: usize, delta: i64) -> usize {
    let Ok(n) = i64::try_from(count) else { return 0 };
    if n == 0 {
        return 0;
    }
    let i = i64::try_from(index).unwrap_or(0).rem_euclid(n);
    usize::try_from((i + delta.rem_euclid(n)).rem_euclid(n)).unwrap_or(0)
}

/// A synth with a factory preset recalled as the desktop's preset menu does: its values, then
/// its modulation patch. Allocates (preset parsing): never in the middle of a block.
fn make(rate: f32, synth: usize, preset: usize) -> Option<Box<dyn Plugin>> {
    let id = synth_id(synth)?;
    let mut p = soundcraft_dsp::create(id)?;
    p.prepare(rate, BLOCK, 2);
    if let Some((_, json)) = factory_presets(id).get(preset)
        && let Some(pr) = preset_lab::parse(id, json)
    {
        for (k, v) in &pr.values {
            p.set_param(k, *v);
        }
        if !pr.prepared.is_empty() {
            p.set_prepared_state(&pr.prepared);
        }
    }
    Some(p)
}

pub struct Engine {
    rate: f32,
    synth: Box<dyn Plugin>,
    pub synth_index: usize,
    pub preset_index: usize,
    held: Held,
    io: Vec<Vec<f32>>,
    /// The last block: left then right.
    out: Vec<f32>,
    limiter: Limiter,
    peak: f32,
    /// The pattern's player.
    pub seq: Sequencer,
    click: Click,
}

/// The metronome's click: a short decaying sine, higher on a bar's first beat.
#[derive(Debug, Clone, Copy, Default)]
struct Click {
    left: usize,
    total: usize,
    phase: f32,
    step: f32,
}

impl Click {
    const SECS: f32 = 0.03;
    const LEVEL: f32 = 0.35;

    fn start(&mut self, rate: f32, accent: bool) {
        self.total = (Self::SECS * rate) as usize;
        self.left = self.total;
        self.phase = 0.0;
        self.step = std::f32::consts::TAU * if accent { 1760.0 } else { 1320.0 } / rate;
    }

    /// Adds the click to `l`/`r` from sample `from` on.
    fn mix(&mut self, l: &mut [f32], r: &mut [f32], from: usize) {
        for (a, b) in l.iter_mut().zip(r.iter_mut()).skip(from) {
            if self.left == 0 {
                break;
            }
            let env = self.left as f32 / self.total.max(1) as f32;
            let v = Self::LEVEL * env * env * self.phase.sin();
            *a += v;
            *b += v;
            self.phase += self.step;
            self.left -= 1;
        }
    }
}

impl Engine {
    /// Synth `synth` with preset `preset` at `rate`; `None` for an unknown synth or rate.
    pub fn new(rate: f32, synth: usize, preset: usize) -> Option<Engine> {
        if !(rate.is_finite() && (8_000.0..=384_000.0).contains(&rate)) {
            return None;
        }
        let s = make(rate, synth, preset)?;
        Some(Engine {
            rate,
            synth: s,
            synth_index: synth,
            preset_index: preset,
            held: Held::default(),
            io: vec![vec![0.0; BLOCK]; 2],
            out: vec![0.0; BLOCK * 2],
            limiter: Limiter::new(rate),
            peak: 0.0,
            seq: Sequencer::new(rate),
            click: Click::default(),
        })
    }

    /// Switches synth and preset (notes held stop). False, and nothing changes, when there is no
    /// such synth.
    pub fn load(&mut self, synth: usize, preset: usize) -> bool {
        let Some(s) = make(self.rate, synth, preset) else { return false };
        self.synth = s;
        self.synth_index = synth;
        self.preset_index = preset;
        self.held.clear(|_| {});
        // The new synth has no notes: the pattern's sounding notes are forgotten (it carries on
        // with its next ones).
        self.seq.forget_sounding();
        self.limiter.reset();
        true
    }

    /// A key goes down (and is recorded into the pattern when recording).
    pub fn note_on(&mut self, note: u8, velocity: u8) {
        if note > 127 {
            return;
        }
        self.seq.key_down(note, velocity.clamp(1, 127));
        if self.held.press(note) {
            self.synth.note_on(0, note, velocity.clamp(1, 127));
        }
    }

    pub fn note_off(&mut self, note: u8) {
        self.seq.key_up(note);
        if self.held.release(note) {
            self.synth.note_off(0, note);
        }
    }

    /// A note heard but not recorded: the roll's audition (a tapped note, the pitch strip).
    pub fn preview_on(&mut self, note: u8, velocity: u8) {
        if note <= 127 && self.held.press(note) {
            self.synth.note_on(0, note, velocity.clamp(1, 127));
        }
    }

    pub fn preview_off(&mut self, note: u8) {
        if self.held.release(note) {
            self.synth.note_off(0, note);
        }
    }

    /// Starts the pattern (with a bar of count-in clicks first when `count_in`).
    pub fn play(&mut self, count_in: bool) {
        self.seq.play(count_in);
    }

    /// Stops the pattern; its sounding notes are let go.
    pub fn stop(&mut self) {
        let (seq, held, synth) = (&mut self.seq, &mut self.held, &mut self.synth);
        seq.stop(|p| {
            if held.release(p) {
                synth.note_off(0, p);
            }
        });
    }

    /// Sets the synth's parameter `index` (its place in the synth's parameter list) to `value`
    /// (kept in range by the synth): a quick-edit slider. False for no such parameter. Never
    /// allocates.
    pub fn set_param_index(&mut self, index: usize, value: f32) -> bool {
        let Some(p) = self.synth.info().params.get(index) else { return false };
        self.synth.set_param(p.id, value)
    }

    /// Every note off (the page went to the background, or fingers were lost).
    pub fn all_off(&mut self) {
        let synth = &mut self.synth;
        self.held.clear(|n| synth.note_off(0, n));
        self.seq.forget_sounding();
    }

    /// Renders the next block; returns it as [left × BLOCK, right × BLOCK]. Never allocates or
    /// panics.
    pub fn render(&mut self) -> &[f32] {
        for c in &mut self.io {
            c.fill(0.0);
        }
        // The pattern's notes for this block, at their samples; the click's start.
        let mut click_at: Option<(usize, bool)> = None;
        for e in self.seq.block(BLOCK) {
            match *e {
                Event::On { at, pitch, velocity } => {
                    if self.held.press(pitch) {
                        self.synth.note_on(at, pitch, velocity);
                    }
                }
                Event::Off { at, pitch } => {
                    if self.held.release(pitch) {
                        self.synth.note_off(at, pitch);
                    }
                }
                Event::Click { at, accent } => click_at = Some((at, accent)),
            }
        }
        self.synth.process(&mut self.io, BLOCK);
        let (l, r) = self.out.split_at_mut(BLOCK);
        if let [a, b] = self.io.as_slice() {
            l.copy_from_slice(a);
            r.copy_from_slice(b);
        }
        // A click still ringing from the last block, then one starting in this one.
        match click_at {
            Some((at, accent)) => {
                self.click.mix(&mut l[..at], &mut r[..at], 0);
                self.click.start(self.rate, accent);
                self.click.mix(l, r, at);
            }
            None => self.click.mix(l, r, 0),
        }
        self.limiter.process(l, r);
        for x in self.out.iter() {
            self.peak = self.peak.max(x.abs());
        }
        &self.out
    }

    /// The loudest output sample since the last call (after the limiter), then starts again.
    pub fn take_peak(&mut self) -> f32 {
        std::mem::take(&mut self.peak)
    }

    /// The limiter's most reduction since the last call, in dB.
    pub fn take_reduction_db(&mut self) -> f32 {
        self.limiter.take_reduction_db()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_stepping_goes_round() {
        assert_eq!(step(0, 5, 1), 1);
        assert_eq!(step(4, 5, 1), 0, "past the last: the first");
        assert_eq!(step(0, 5, -1), 4, "before the first: the last");
        assert_eq!(step(2, 5, -12), 0);
        assert_eq!(step(9, 5, 0), 4, "an index past the end is brought in");
        assert_eq!(step(3, 0, 1), 0, "no presets");
        assert_eq!(step(0, 5, i64::MIN), step(0, 5, i64::MIN.rem_euclid(5)));
    }

    #[test]
    fn every_synth_has_named_presets() {
        for (s, (_, name)) in SYNTHS.iter().enumerate() {
            let n = preset_count(s);
            assert!(n > 10, "{name}: {n}");
            for i in 0..n {
                assert!(preset_name(s, i).is_some_and(|p| !p.is_empty()), "{name} {i}");
            }
            assert_eq!(preset_name(s, n), None);
        }
        assert_eq!(preset_count(3), 0);
    }

    fn play(e: &mut Engine, blocks: usize) -> (f32, f32) {
        let (mut peak, mut sq, mut n) = (0.0f32, 0.0f64, 0usize);
        for _ in 0..blocks {
            for x in e.render() {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
                sq += f64::from(*x) * f64::from(*x);
                n += 1;
            }
        }
        (peak, (sq / n.max(1) as f64).sqrt() as f32)
    }

    #[test]
    fn burley_plays_a_note_and_stops() {
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        assert_eq!(play(&mut e, 10).0, 0.0, "silent before a note");
        e.note_on(60, VELOCITY);
        let (peak, rms) = play(&mut e, 200);
        assert!(rms > 0.005 && peak <= limiter_ceiling(), "{peak} {rms}");
        e.note_off(60);
        play(&mut e, 48_000 * 4 / BLOCK);
        assert!(play(&mut e, 20).0 < 1e-3, "quiet after the release");
    }

    fn limiter_ceiling() -> f32 {
        crate::limiter::CEILING + 1e-6
    }

    #[test]
    fn eight_note_chords_stay_under_full_scale_on_every_synth() {
        for s in 0..SYNTHS.len() {
            for preset in [0, preset_count(s) / 2] {
                let mut e = Engine::new(48_000.0, s, preset).unwrap();
                for n in BENCH_CHORD {
                    e.note_on(n, 127);
                }
                let (peak, rms) = play(&mut e, 400);
                assert!(peak <= limiter_ceiling(), "{s}/{preset}: {peak}");
                assert!(rms > 0.001, "{s}/{preset}: sounds, {rms}");
                assert!(e.take_peak() > 0.0);
            }
        }
    }

    #[test]
    fn switching_presets_stops_held_notes() {
        let mut e = Engine::new(44_100.0, 0, 0).unwrap();
        e.note_on(60, VELOCITY);
        play(&mut e, 50);
        assert!(e.load(2, 3));
        assert_eq!((e.synth_index, e.preset_index), (2, 3));
        assert!(play(&mut e, 50).0 < 1e-4, "the new synth starts silent");
        e.note_off(60); // the finger lifts afterwards: nothing to stop
        assert!(!e.load(7, 0), "no such synth");
        assert_eq!(e.synth_index, 2);
    }

    #[test]
    fn all_off_releases_everything() {
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        e.note_on(60, VELOCITY);
        e.note_on(60, VELOCITY);
        e.note_on(64, VELOCITY);
        play(&mut e, 20);
        e.all_off();
        play(&mut e, 48_000 * 4 / BLOCK);
        assert!(play(&mut e, 20).0 < 1e-3);
    }

    #[test]
    fn the_pattern_plays_through_the_synth_and_stops_cleanly() {
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        let n = e.seq.stage(1);
        assert_eq!(n, 1);
        e.seq.staging.copy_from_slice(&[960.0, 480.0, 60.0, 100.0]);
        e.seq.load_staged(crate::pattern::BAR);
        e.play(false);
        // Silent until beat 2 (24 000 samples at 120 bpm), then sounding.
        let quiet = play(&mut e, 24_000 / BLOCK - 1).0;
        assert_eq!(quiet, 0.0, "nothing before the note");
        let loud = play(&mut e, 40).0;
        assert!(loud > 0.01, "the note plays: {loud}");
        e.stop();
        play(&mut e, 48_000 * 4 / BLOCK);
        assert!(play(&mut e, 20).0 < 1e-3, "stop lets the note go");
        // The click alone: heard while playing with the click on.
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        e.seq.click = true;
        e.play(false);
        assert!(play(&mut e, 20).0 > 0.1, "the click on beat 1");
        // Switching synth while a pattern note sounds leaves nothing stuck.
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        e.seq.stage(1);
        e.seq.staging.copy_from_slice(&[0.0, 3000.0, 60.0, 100.0]);
        e.seq.load_staged(crate::pattern::BAR);
        e.play(false);
        play(&mut e, 10);
        assert!(e.load(2, 0));
        e.stop();
        play(&mut e, 48_000 * 4 / BLOCK);
        assert!(play(&mut e, 20).0 < 1e-3);
    }

    #[test]
    fn keys_played_while_recording_come_back_as_notes() {
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        e.seq.recording = true;
        e.play(false);
        play(&mut e, 375); // 48 000 samples: tick 1920
        e.note_on(64, 90);
        play(&mut e, 375);
        e.note_off(64);
        assert_eq!(e.seq.recorded(), &[(64, 1920, 1920, 90)]);
    }

    #[test]
    fn unusable_rates_and_synths_are_refused() {
        assert!(Engine::new(f32::NAN, 0, 0).is_none());
        assert!(Engine::new(0.0, 0, 0).is_none());
        assert!(Engine::new(48_000.0, 3, 0).is_none());
        assert!(Engine::new(48_000.0, 0, 100_000).is_some(), "an unknown preset: the synth's defaults");
    }
}
