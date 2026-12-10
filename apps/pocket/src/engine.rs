//! The sound: the idea's layers, played block by block in the browser's audio thread, then the
//! safety limiter. A synth layer is a built-in synth with a factory preset; an audio layer plays
//! its recorded take looped with the pattern. The engine also counts the samples it renders
//! (the clock microphone input is stamped with), plays calibration bursts, and can pass the
//! microphone through (monitoring).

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

/// Notes one layer sounds at once at most; more are not started (a guard that keeps eight layers
/// of the heavy synths within reach of a phone).
pub const MAX_VOICES: u8 = 8;

/// What one sounding note of each synth costs (Burley, Cicada, Steeple), in half Burley notes:
/// measured in headless Chrome with eight-note chords on four and eight layers, a Steeple note
/// costs about six Burley notes and a Cicada note one and a half.
const NOTE_COST: [u32; 3] = [2, 3, 12];

/// The whole idea's notes at most, by [`NOTE_COST`]: 48 Burley notes, 32 Cicada or 8 Steeple
/// (each about a sixth of a block on a desktop processor). Notes past it are not started.
pub const NOTE_BUDGET: u32 = 96;

fn note_cost(synth: usize) -> u32 {
    if synth == AUDIO {
        return 0;
    }
    NOTE_COST.get(synth).copied().unwrap_or(12)
}

/// Whether layer `layer` may start one more note within [`NOTE_BUDGET`].
fn room(slots: &[Slot], layer: usize) -> bool {
    let used: u32 = slots.iter().map(|s| u32::from(s.sounding) * note_cost(s.synth_index)).sum();
    slots.get(layer).is_some_and(|s| used + note_cost(s.synth_index) <= NOTE_BUDGET)
}

/// Blocks a layer with no notes held stays silent before it sleeps (about a second): a sleeping
/// layer's synth is not run until its next note, so idle layers cost nothing.
const QUIET_BLOCKS: u32 = 375;

/// Below this a block counts as silent.
const SILENT: f32 = 1e-5;

/// The `synth_index` of an audio layer.
pub const AUDIO: usize = usize::MAX;

/// The idea's layers at most (as [`crate::idea::MAX_LAYERS`]).
pub const MAX_SLOTS: usize = crate::idea::MAX_LAYERS;

/// One layer in the audio thread: its own synth (made once, kept while the layer lives), the
/// notes it holds, its gain and whether it is heard; or, for an audio layer, no synth and its
/// take.
struct Slot {
    synth: Option<Box<dyn Plugin>>,
    /// An audio layer's take (empty for a synth layer, or before one is recorded) and how many
    /// samples later than recorded it plays (its nudge).
    take: Vec<f32>,
    shift: i64,
    synth_index: usize,
    preset_index: usize,
    held: Held,
    sounding: u8,
    /// Silent blocks in a row with no notes held (see [`QUIET_BLOCKS`]).
    quiet: u32,
    /// The gain now and the gain asked for (linear); moved in a ramp over a block.
    gain: f32,
    target: f32,
    mute: bool,
    solo: bool,
    io: Vec<Vec<f32>>,
}

impl Slot {
    fn new(rate: f32, synth: usize, preset: usize) -> Option<Slot> {
        Some(Slot {
            synth: Some(make(rate, synth, preset)?),
            take: Vec::new(),
            shift: 0,
            synth_index: synth,
            preset_index: preset,
            held: Held::default(),
            sounding: 0,
            quiet: 0,
            gain: 1.0,
            target: 1.0,
            mute: false,
            solo: false,
            io: vec![vec![0.0; BLOCK]; 2],
        })
    }

    /// An audio layer (no take yet).
    fn new_audio() -> Slot {
        Slot {
            synth: None,
            take: Vec::new(),
            shift: 0,
            synth_index: AUDIO,
            preset_index: 0,
            held: Held::default(),
            sounding: 0,
            quiet: 0,
            gain: 1.0,
            target: 1.0,
            mute: false,
            solo: false,
            io: vec![vec![0.0; BLOCK]; 2],
        }
    }

    /// Starts `note` unless it is held already, the layer has [`MAX_VOICES`] or there is no
    /// `room` left in the idea's [`NOTE_BUDGET`]. An audio layer plays no notes.
    fn press(&mut self, at: usize, note: u8, velocity: u8, room: bool) {
        let Some(synth) = self.synth.as_mut() else { return };
        if note > 127 {
            return;
        }
        if self.held.is_held(note) {
            self.held.press(note);
            return;
        }
        if self.sounding >= MAX_VOICES || !room {
            return;
        }
        if self.held.press(note) {
            self.sounding += 1;
            self.quiet = 0;
            synth.note_on(at, note, velocity.clamp(1, 127));
        }
    }

    /// Whether the layer sleeps: no notes held and silent for [`QUIET_BLOCKS`].
    fn asleep(&self) -> bool {
        self.sounding == 0 && self.quiet >= QUIET_BLOCKS
    }

    fn release(&mut self, at: usize, note: u8) {
        if self.held.release(note) {
            self.sounding = self.sounding.saturating_sub(1);
            if let Some(s) = self.synth.as_mut() {
                s.note_off(at, note);
            }
        }
    }

    fn all_off(&mut self) {
        let synth = &mut self.synth;
        self.held.clear(|n| {
            if let Some(s) = synth.as_mut() {
                s.note_off(0, n);
            }
        });
        self.sounding = 0;
    }

    /// Takes `synth`'s `preset`. The same synth is kept and given the preset (no wavetables built
    /// again for Cicada); another synth is made. False for an unknown synth.
    fn apply(&mut self, rate: f32, synth: usize, preset: usize) -> bool {
        if self.synth_index == AUDIO {
            return false;
        }
        if synth == self.synth_index
            && let Some(s) = self.synth.as_mut()
        {
            let Some(id) = synth_id(synth) else { return false };
            // The steps a synth made fresh goes through: its defaults, prepared (the voices
            // cleared, the smoothed parameters settled there), then the preset's values over them.
            for p in s.info().params {
                s.set_param(p.id, p.default);
            }
            s.prepare(rate, BLOCK, 2);
            let parsed = factory_presets(id).get(preset).and_then(|(_, json)| preset_lab::parse(id, json));
            if let Some(pr) = &parsed {
                for (k, v) in &pr.values {
                    s.set_param(k, *v);
                }
            }
            // An empty patch clears the last preset's.
            s.set_prepared_state(parsed.as_ref().map_or(&[][..], |pr| &pr.prepared));
        } else {
            let Some(new) = make(rate, synth, preset) else { return false };
            self.synth = Some(new);
            self.synth_index = synth;
        }
        self.preset_index = preset;
        self.held.clear(|_| {});
        self.sounding = 0;
        true
    }
}

pub struct Engine {
    rate: f32,
    slots: Vec<Slot>,
    /// The layer the keys play.
    sel: usize,
    /// The last block: left then right.
    out: Vec<f32>,
    limiter: Limiter,
    peak: f32,
    /// The pattern's player.
    pub seq: Sequencer,
    click: Click,
    /// Samples rendered so far: the clock microphone input is stamped with.
    clock: f64,
    /// The clock of the pattern's musical zero (tick 0 of its first pass, after any count-in).
    zero: f64,
    /// This block's microphone input (the page writes it before each block; silence without one).
    input: Vec<f32>,
    /// How loud the microphone is passed through (0: not at all, the default).
    monitor: f32,
    /// The calibration burst and the clock of the first one being played, if any.
    pulse: Vec<f32>,
    cal_first: Option<f64>,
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
    /// One layer: synth `synth` with preset `preset` at `rate`; `None` for an unknown synth or rate.
    pub fn new(rate: f32, synth: usize, preset: usize) -> Option<Engine> {
        if !(rate.is_finite() && (8_000.0..=384_000.0).contains(&rate)) {
            return None;
        }
        let mut slots = Vec::with_capacity(MAX_SLOTS);
        slots.push(Slot::new(rate, synth, preset)?);
        Some(Engine {
            rate,
            slots,
            sel: 0,
            out: vec![0.0; BLOCK * 2],
            limiter: Limiter::new(rate),
            peak: 0.0,
            seq: Sequencer::new(rate),
            click: Click::default(),
            clock: 0.0,
            zero: 0.0,
            input: vec![0.0; BLOCK],
            monitor: 0.0,
            pulse: crate::take::pulse(rate),
            cal_first: None,
        })
    }

    /// Adds an audio layer (no take yet); its index, or `None` when there are [`MAX_SLOTS`].
    pub fn add_audio_layer(&mut self) -> Option<usize> {
        if self.slots.len() >= MAX_SLOTS {
            return None;
        }
        self.slots.push(Slot::new_audio());
        Some(self.slots.len() - 1)
    }

    /// Turns layer `layer` into an audio layer (an idea's layers loaded at once).
    pub fn make_audio(&mut self, layer: usize) -> bool {
        let Some(s) = self.slots.get_mut(layer) else { return false };
        let (gain, target, mute, solo) = (s.gain, s.target, s.mute, s.solo);
        *s = Slot { gain, target, mute, solo, ..Slot::new_audio() };
        self.seq.forget_layer(u8::try_from(layer).unwrap_or(0));
        true
    }

    /// Turns layer `layer` into a synth layer playing `synth`'s `preset` (an idea's layers loaded
    /// at once, where an audio layer was). Makes the synth (allocates).
    pub fn make_synth(&mut self, layer: usize, synth: usize, preset: usize) -> bool {
        let rate = self.rate;
        let Some(s) = self.slots.get_mut(layer) else { return false };
        let Some(new) = Slot::new(rate, synth, preset) else { return false };
        let (gain, target, mute, solo) = (s.gain, s.target, s.mute, s.solo);
        *s = Slot { gain, target, mute, solo, ..new };
        self.seq.forget_layer(u8::try_from(layer).unwrap_or(0));
        true
    }

    /// Whether layer `layer` is an audio layer.
    pub fn is_audio(&self, layer: usize) -> bool {
        self.slots.get(layer).is_some_and(|s| s.synth_index == AUDIO)
    }

    /// Gives audio layer `layer` its take (mono, at the engine's rate); the old one is dropped.
    pub fn set_take(&mut self, layer: usize, take: Vec<f32>) -> bool {
        match self.slots.get_mut(layer) {
            Some(s) if s.synth_index == AUDIO => {
                s.take = take;
                true
            }
            _ => false,
        }
    }

    /// Audio layer `layer` plays `samples` later than recorded (earlier when negative).
    pub fn set_shift(&mut self, layer: usize, samples: i64) {
        if let Some(s) = self.slots.get_mut(layer) {
            s.shift = samples;
        }
    }

    /// The take of layer `layer`, its length (for checks).
    pub fn take_len(&self, layer: usize) -> usize {
        self.slots.get(layer).map_or(0, |s| s.take.len())
    }

    /// Passes the microphone through at `gain` (0 stops).
    pub fn set_monitor(&mut self, gain: f32) {
        self.monitor = if gain.is_finite() { gain.clamp(0.0, 2.0) } else { 0.0 };
    }

    /// Where the page writes the next block's microphone input.
    pub fn input_mut(&mut self) -> &mut [f32] {
        &mut self.input
    }

    /// The clock at the start of the next block.
    pub fn clock(&self) -> f64 {
        self.clock
    }

    /// The clock of the pattern's musical zero, as of the last Play.
    pub fn zero(&self) -> f64 {
        self.zero
    }

    /// Plays [`crate::take::CAL_PULSES`] calibration bursts, the first a little after now;
    /// returns the clock of the first.
    pub fn calibrate(&mut self) -> f64 {
        let first = (self.clock + f64::from(self.rate) * 0.3).round();
        self.cal_first = Some(first);
        first
    }

    /// Whether calibration bursts are still to come.
    pub fn calibrating(&self) -> bool {
        self.cal_first.is_some()
    }

    /// The selected layer's synth and preset.
    pub fn synth_index(&self) -> usize {
        self.slots.get(self.sel).map_or(0, |s| s.synth_index)
    }
    pub fn preset_index(&self) -> usize {
        self.slots.get(self.sel).map_or(0, |s| s.preset_index)
    }

    pub fn layer_count(&self) -> usize {
        self.slots.len()
    }

    /// Selects the layer the keys play and record into (their notes there are let go).
    pub fn select(&mut self, layer: usize) {
        if layer < self.slots.len() && layer != self.sel {
            if let Some(s) = self.slots.get_mut(self.sel) {
                s.all_off();
            }
            self.sel = layer;
            self.seq.key_layer = u8::try_from(layer).unwrap_or(0);
        }
    }

    /// Adds a layer playing `synth`'s `preset`; its index, or `None` when there are
    /// [`MAX_SLOTS`] already or no such synth. Makes the synth (allocates).
    pub fn add_layer(&mut self, synth: usize, preset: usize) -> Option<usize> {
        if self.slots.len() >= MAX_SLOTS {
            return None;
        }
        self.slots.push(Slot::new(self.rate, synth, preset)?);
        Some(self.slots.len() - 1)
    }

    /// Removes layer `layer` (never the last one left).
    pub fn remove_layer(&mut self, layer: usize) -> bool {
        if layer >= self.slots.len() || self.slots.len() == 1 {
            return false;
        }
        self.slots.remove(layer);
        self.seq.layer_removed(u8::try_from(layer).unwrap_or(0));
        if self.sel > layer || self.sel >= self.slots.len() {
            self.sel = self.sel.saturating_sub(1);
        }
        self.seq.key_layer = u8::try_from(self.sel).unwrap_or(0);
        true
    }

    /// Whether layer `i` is heard (not muted; soloed when any layer is).
    fn audible(&self, i: usize) -> bool {
        let any_solo = self.slots.iter().any(|s| s.solo);
        self.slots.get(i).is_some_and(|s| !s.mute && (!any_solo || s.solo))
    }

    /// Lets go of everything in the layers that are not heard (so nothing hangs when they are
    /// heard again).
    fn silence_unheard(&mut self) {
        for i in 0..self.slots.len() {
            if !self.audible(i) {
                if let Some(s) = self.slots.get_mut(i) {
                    s.all_off();
                }
                self.seq.forget_layer(u8::try_from(i).unwrap_or(0));
            }
        }
    }

    pub fn set_gain_db(&mut self, layer: usize, db: f32) {
        if let Some(s) = self.slots.get_mut(layer) {
            let db = if db.is_finite() { db.clamp(crate::idea::MIN_DB, crate::idea::MAX_DB) } else { 0.0 };
            s.target = 10f32.powf(db / 20.0);
        }
    }

    pub fn set_mute(&mut self, layer: usize, on: bool) {
        if let Some(s) = self.slots.get_mut(layer) {
            s.mute = on;
        }
        self.silence_unheard();
    }

    pub fn set_solo(&mut self, layer: usize, on: bool) {
        if let Some(s) = self.slots.get_mut(layer) {
            s.solo = on;
        }
        self.silence_unheard();
    }

    /// Switches the selected layer's synth and preset (its notes stop). False, and nothing
    /// changes, when there is no such synth.
    pub fn load(&mut self, synth: usize, preset: usize) -> bool {
        self.load_layer(self.sel, synth, preset)
    }

    /// [`Engine::load`] for layer `layer`.
    pub fn load_layer(&mut self, layer: usize, synth: usize, preset: usize) -> bool {
        let rate = self.rate;
        let Some(s) = self.slots.get_mut(layer) else { return false };
        if !s.apply(rate, synth, preset) {
            return false;
        }
        // The layer's synth has no notes now: the pattern's sounding notes there are forgotten
        // (it carries on with its next ones).
        self.seq.forget_layer(u8::try_from(layer).unwrap_or(0));
        true
    }

    /// A key goes down on the selected layer (and is recorded into it when recording).
    pub fn note_on(&mut self, note: u8, velocity: u8) {
        if note > 127 {
            return;
        }
        self.seq.key_down(note, velocity.clamp(1, 127));
        let sel = self.sel;
        let room = room(&self.slots, sel);
        if let Some(s) = self.slots.get_mut(sel) {
            s.press(0, note, velocity, room);
        }
    }

    pub fn note_off(&mut self, note: u8) {
        self.seq.key_up(note);
        let sel = self.sel;
        if let Some(s) = self.slots.get_mut(sel) {
            s.release(0, note);
        }
    }

    /// A note heard but not recorded: the roll's audition (a tapped note, the pitch strip).
    pub fn preview_on(&mut self, note: u8, velocity: u8) {
        let sel = self.sel;
        let room = room(&self.slots, sel);
        if let Some(s) = self.slots.get_mut(sel) {
            s.press(0, note, velocity, room);
        }
    }

    pub fn preview_off(&mut self, note: u8) {
        let sel = self.sel;
        if let Some(s) = self.slots.get_mut(sel) {
            s.release(0, note);
        }
    }

    /// Starts the pattern (with a bar of count-in clicks first when `count_in`).
    pub fn play(&mut self, count_in: bool) {
        self.seq.play(count_in);
        let tps = self.seq.ticks_per_sample();
        self.zero = self.clock + if count_in && tps > 0.0 { crate::pattern::BAR as f64 / tps } else { 0.0 };
    }

    /// Stops the pattern; its sounding notes are let go.
    pub fn stop(&mut self) {
        let (seq, slots) = (&mut self.seq, &mut self.slots);
        seq.stop(|layer, p| {
            if let Some(s) = slots.get_mut(usize::from(layer)) {
                s.release(0, p);
            }
        });
    }

    /// Sets the selected layer's parameter `index` (its place in the synth's parameter list) to
    /// `value` (kept in range by the synth): a quick-edit slider. False for no such parameter.
    /// Never allocates.
    pub fn set_param_index(&mut self, index: usize, value: f32) -> bool {
        self.set_layer_param(self.sel, index, value)
    }

    /// [`Engine::set_param_index`] for layer `layer`.
    pub fn set_layer_param(&mut self, layer: usize, index: usize, value: f32) -> bool {
        let Some(synth) = self.slots.get_mut(layer).and_then(|s| s.synth.as_mut()) else { return false };
        let Some(p) = synth.info().params.get(index) else { return false };
        synth.set_param(p.id, value)
    }

    /// Layer `layer`'s synth (for a check against what the page thinks it is).
    pub fn layer_synth(&self, layer: usize) -> Option<usize> {
        self.slots.get(layer).map(|s| s.synth_index).filter(|&i| i != AUDIO)
    }

    /// Every note off in the selected layer (the keys' notes; a preset change).
    pub fn keys_off(&mut self) {
        let sel = self.sel;
        if let Some(s) = self.slots.get_mut(sel) {
            s.all_off();
        }
        self.seq.forget_layer(u8::try_from(sel).unwrap_or(0));
    }

    /// Every note off in every layer (the page went to the background, or fingers were lost).
    pub fn all_off(&mut self) {
        for s in &mut self.slots {
            s.all_off();
        }
        self.seq.forget_sounding();
    }

    /// Renders the next block: every heard layer, at its gain, summed, the click, then the
    /// limiter. Returns it as [left × BLOCK, right × BLOCK]. Never allocates or panics.
    pub fn render(&mut self) -> &[f32] {
        let any_solo = self.slots.iter().any(|s| s.solo);
        // Where the pattern is at this block's start (for the audio layers).
        let (tick0, tps, len, playing) = (self.seq.pos(), self.seq.ticks_per_sample(), self.seq.length() as f64, self.seq.playing);
        // The pattern's notes for this block, at their samples; the click's start.
        let mut click_at: Option<(usize, bool)> = None;
        for e in self.seq.block(BLOCK) {
            match *e {
                Event::On { at, layer, pitch, velocity } => {
                    let room = room(&self.slots, usize::from(layer));
                    if let Some(s) = self.slots.get_mut(usize::from(layer))
                        && !s.mute
                        && (!any_solo || s.solo)
                    {
                        s.press(at, pitch, velocity, room);
                    }
                }
                Event::Off { at, layer, pitch } => {
                    if let Some(s) = self.slots.get_mut(usize::from(layer)) {
                        s.release(at, pitch);
                    }
                }
                Event::Click { at, accent } => click_at = Some((at, accent)),
            }
        }
        self.out.fill(0.0);
        let (l, r) = self.out.split_at_mut(BLOCK);
        for s in &mut self.slots {
            if s.mute || (any_solo && !s.solo) {
                continue;
            }
            if s.synth.is_none() {
                // An audio layer: its take, looped with the pattern (silent while counting in
                // or stopped), at the sample of the loop each output sample is on.
                if !playing || s.take.is_empty() || tps <= 0.0 {
                    continue;
                }
                let n = (len / tps).ceil() as i64;
                let (g0, g1) = (s.gain, s.target);
                for k in 0..BLOCK {
                    let t = tick0 + k as f64 * tps;
                    if t < 0.0 {
                        continue;
                    }
                    let i = (t.rem_euclid(len) / tps).floor() as i64;
                    let v = crate::take::sample_at(&s.take, n, i - s.shift);
                    let g = g0 + (g1 - g0) * (k as f32 / BLOCK as f32);
                    l[k] += v * g;
                    r[k] += v * g;
                }
                s.gain = g1;
                continue;
            }
            if s.asleep() {
                continue;
            }
            for c in &mut s.io {
                c.fill(0.0);
            }
            if let Some(synth) = s.synth.as_mut() {
                synth.process(&mut s.io, BLOCK);
            }
            let loud = s.io.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
            s.quiet = if s.sounding == 0 && loud < SILENT { s.quiet.saturating_add(1) } else { 0 };
            let (g0, g1) = (s.gain, s.target);
            if let [a, b] = s.io.as_slice() {
                for k in 0..BLOCK {
                    let g = g0 + (g1 - g0) * (k as f32 / BLOCK as f32);
                    l[k] += a[k] * g;
                    r[k] += b[k] * g;
                }
            }
            s.gain = g1;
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
        // The calibration bursts.
        if let Some(first) = self.cal_first {
            let period = crate::take::CAL_PERIOD_SECS * f64::from(self.rate);
            for k in 0..crate::take::CAL_PULSES {
                let at = (first + k as f64 * period).round() - self.clock;
                for (j, v) in self.pulse.iter().enumerate() {
                    let i = at + j as f64;
                    if (0.0..BLOCK as f64).contains(&i) {
                        l[i as usize] += v;
                        r[i as usize] += v;
                    }
                }
            }
            let end = first + (crate::take::CAL_PULSES - 1) as f64 * period + self.pulse.len() as f64;
            if self.clock + BLOCK as f64 >= end {
                self.cal_first = None;
            }
        }
        // The microphone, when monitoring.
        if self.monitor > 0.0 {
            for ((a, b), x) in l.iter_mut().zip(r.iter_mut()).zip(&self.input) {
                let v = if x.is_finite() { x * self.monitor } else { 0.0 };
                *a += v;
                *b += v;
            }
        }
        self.clock += BLOCK as f64;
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
        assert_eq!((e.synth_index(), e.preset_index()), (2, 3));
        assert!(play(&mut e, 50).0 < 1e-4, "the new synth starts silent");
        e.note_off(60); // the finger lifts afterwards: nothing to stop
        assert!(!e.load(7, 0), "no such synth");
        assert_eq!(e.synth_index(), 2);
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
        e.seq.staging.copy_from_slice(&[960.0, 480.0, 60.0, 100.0, 0.0]);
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
        e.seq.staging.copy_from_slice(&[0.0, 3000.0, 60.0, 100.0, 0.0]);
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
        assert_eq!(e.seq.recorded(), &[(64, 1920, 1920, 90, 0)]);
    }

    #[test]
    fn layers_play_together_each_with_its_own_synth_gain_mute_and_solo() {
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        assert_eq!(e.add_layer(2, 0), Some(1));
        e.seq.stage(2);
        e.seq.staging.copy_from_slice(&[0.0, 3840.0, 48.0, 100.0, 0.0, 0.0, 3840.0, 72.0, 100.0, 1.0]);
        e.seq.load_staged(crate::pattern::BAR);
        e.play(false);
        let both = play(&mut e, 200).1;
        assert!(both > 0.01, "{both}");
        // Layer 1 alone (layer 0 muted), then layer 0 alone (layer 1 soloed off, 0 soloed).
        e.set_mute(0, true);
        play(&mut e, 400);
        let one = play(&mut e, 100).1;
        e.set_mute(0, false);
        e.set_solo(0, true);
        play(&mut e, 400);
        let zero = play(&mut e, 100).1;
        assert!(one > 0.001 && zero > 0.001 && one < both && zero < both, "{one} {zero} {both}");
        // Gain: layer 0 down 60 dB is (almost) silent alone.
        e.set_gain_db(0, -60.0);
        play(&mut e, 10);
        assert!(play(&mut e, 100).1 < zero / 100.0);
        assert!(e.layer_synth(1) == Some(2) && e.layer_count() == 2);
    }

    #[test]
    fn the_keys_play_the_selected_layer_and_layers_come_and_go() {
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        e.add_layer(1, 0).unwrap();
        e.select(1);
        e.note_on(60, 100);
        assert_eq!((e.slots[1].sounding, e.slots[0].sounding), (1, 0));
        assert_eq!(e.synth_index(), 1);
        assert!(e.set_param_index(0, 1.0) && !e.set_layer_param(5, 0, 1.0));
        assert!(e.remove_layer(0));
        assert_eq!((e.layer_count(), e.sel, e.synth_index()), (1, 0, 1));
        assert!(!e.remove_layer(0), "never the last layer");
        for k in 0..MAX_SLOTS {
            let _ = k;
            e.add_layer(0, 0);
        }
        assert_eq!(e.layer_count(), MAX_SLOTS);
        assert!(e.add_layer(0, 0).is_none(), "eight at most");
    }

    #[test]
    fn a_layer_sounds_at_most_its_voice_cap() {
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        for n in 40..60 {
            e.note_on(n, 100);
        }
        assert_eq!(e.slots[0].sounding, MAX_VOICES);
        for n in 40..60 {
            e.note_off(n);
        }
        assert_eq!(e.slots[0].sounding, 0, "nothing left counted");
    }

    #[test]
    fn the_whole_idea_keeps_within_its_note_budget() {
        for (synth, cost) in NOTE_COST.iter().enumerate() {
            let mut e = Engine::new(48_000.0, synth, 0).unwrap();
            for _ in 0..7 {
                e.add_layer(synth, 0);
            }
            // An eight-note chord on every layer, as the pattern plays it.
            for layer in 0..8 {
                for n in 60..68 {
                    let r = room(&e.slots, layer);
                    e.slots[layer].press(0, n, 100, r);
                }
            }
            let sounding: u32 = e.slots.iter().map(|s| u32::from(s.sounding)).sum();
            assert_eq!(sounding, (NOTE_BUDGET / cost).min(64), "synth {synth}");
            for layer in 0..8 {
                for n in 60..68 {
                    e.slots[layer].release(0, n);
                }
            }
            assert!(e.slots.iter().all(|s| s.sounding == 0));
        }
    }

    #[test]
    fn a_silent_layer_sleeps_and_its_next_note_wakes_it() {
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        e.note_on(60, 100);
        play(&mut e, 40);
        e.note_off(60);
        play(&mut e, 40);
        assert!(!e.slots[0].asleep(), "the release still rings");
        play(&mut e, QUIET_BLOCKS as usize + 400);
        assert!(e.slots[0].asleep());
        e.note_on(64, 100);
        assert!(!e.slots[0].asleep());
        assert!(play(&mut e, 40).1 > 0.01, "it sounds again at once");
    }

    #[test]
    fn an_audio_layer_loops_its_take_with_the_pattern() {
        let rate = 48_000.0;
        let mut e = Engine::new(rate, 0, 0).unwrap();
        e.set_mute(0, true);
        let a = e.add_audio_layer().unwrap();
        assert!(e.is_audio(a) && e.layer_synth(a).is_none());
        // One beat at 120 bpm is 24 000 samples: a 1-beat pattern, a take that is a ramp.
        e.seq.stage(0);
        e.seq.load_staged(crate::pattern::BEAT);
        let n = 24_000;
        assert!(e.set_take(a, (0..n).map(|i| i as f32 / n as f32 * 0.5).collect()));
        let mut heard = Vec::new();
        e.play(false);
        for _ in 0..(2 * n / BLOCK + 2) {
            heard.extend_from_slice(&e.render()[..BLOCK]);
        }
        // Sample i of the output is sample i mod n of the take (the limiter leaves 0.5 alone).
        for i in [0, 1, 1000, 23_999, 24_000, 24_001, 47_000] {
            let want = (i % n) as f32 / n as f32 * 0.5;
            assert!((heard[i] - want).abs() < 1e-4, "{i}: {} vs {want}", heard[i]);
        }
        // Nudged 100 samples later.
        e.stop();
        e.set_shift(a, 100);
        e.play(false);
        let first: Vec<f32> = e.render()[..BLOCK].to_vec();
        assert!((first[0] - (n - 100) as f32 / n as f32 * 0.5).abs() < 1e-4, "{}", first[0]);
        // Silent while stopped or counting in, and a synth layer is never made an audio one by
        // loading a preset.
        e.stop();
        assert!(e.render().iter().all(|x| x.abs() < 1e-6));
        e.play(true);
        assert!(e.render().iter().all(|x| x.abs() < 0.4), "only the click");
        assert!(!e.load_layer(a, 0, 1));
        assert!(e.make_synth(a, 1, 0) && !e.is_audio(a) && e.layer_synth(a) == Some(1));
    }

    #[test]
    fn the_clock_zero_and_calibration_bursts_line_up() {
        let rate = 48_000.0;
        let mut e = Engine::new(rate, 0, 0).unwrap();
        e.set_mute(0, true);
        for _ in 0..10 {
            e.render();
        }
        assert_eq!(e.clock(), 1280.0);
        e.play(true);
        assert_eq!(e.zero(), 1280.0 + 96_000.0, "a bar of count-in at 120 bpm");
        e.stop();
        let first = e.calibrate();
        let mut out = Vec::new();
        let start = e.clock();
        while e.calibrating() {
            out.extend_from_slice(&e.render()[..BLOCK]);
        }
        out.extend(std::iter::repeat_n(0.0, 30_000));
        // What comes out is the bursts exactly where it says: the round trip of a perfect
        // loopback is zero.
        let r = crate::take::round_trip(&out, start, first, rate).unwrap();
        assert_eq!(r.samples, 0);
    }

    #[test]
    fn monitoring_passes_the_microphone_through_only_when_asked() {
        let mut e = Engine::new(48_000.0, 0, 0).unwrap();
        e.input_mut().fill(0.25);
        assert!(e.render().iter().all(|x| x.abs() < 1e-6));
        e.set_monitor(1.0);
        e.input_mut().fill(0.25);
        assert!(e.render()[..BLOCK].iter().all(|x| (x - 0.25).abs() < 1e-3));
    }

    #[test]
    fn a_preset_on_the_same_synth_reuses_it_and_sounds_as_a_fresh_one() {
        for synth in 0..3 {
            let p = preset_count(synth) / 3;
            let mut fresh = Engine::new(48_000.0, synth, p).unwrap();
            let mut reused = Engine::new(48_000.0, synth, preset_count(synth) - 1).unwrap();
            reused.note_on(64, 100);
            play(&mut reused, 50);
            assert!(reused.load(synth, p));
            for e in [&mut fresh, &mut reused] {
                play(e, 20);
                e.note_on(60, 100);
            }
            play(&mut fresh, 40);
            play(&mut reused, 40);
            let (a, b) = (play(&mut fresh, 200).1, play(&mut reused, 200).1);
            let db = 20.0 * (b.max(1e-9) / a.max(1e-9)).log10();
            assert!(db.abs() < 1.0, "{synth}/{p}: {a} vs {b} ({db:.2} dB)");
        }
    }

    #[test]
    fn unusable_rates_and_synths_are_refused() {
        assert!(Engine::new(f32::NAN, 0, 0).is_none());
        assert!(Engine::new(0.0, 0, 0).is_none());
        assert!(Engine::new(48_000.0, 3, 0).is_none());
        assert!(Engine::new(48_000.0, 0, 100_000).is_some(), "an unknown preset: the synth's defaults");
    }
}
