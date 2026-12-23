//! Juke — Drum Machine (`docs/juke.md`): 16 pads, each a sample player, a synthesized drum voice
//! or both layered, with its own envelopes, filter, drive, level, pan, choke group and two sends.
//!
//! * **Triggers.** Each pad answers its note (`pN_note`; General MIDI drums by default) and can
//!   fire up to two other pads ("stacks") after 0–50 ms, for layers and flams. Gate pads stop on
//!   note-off; one-shot pads play their envelope out. A pad in a choke group (1–8) silences the
//!   group's other pads within 4 ms (the open hat cut by the closed hat).
//! * **Samples** arrive as keyed assets (`Plugin::set_asset`), `p{pad}.v{layer}.r{robin}` with
//!   pad 1–16, velocity layer 1–4 (1 the softest) and round-robin 1–4. A hit picks the layer by its
//!   velocity among the layers that hold samples, then the next round-robin of that layer.
//!   Playback is pitched by Tune and Fine (and the sample's own rate), forwards or reversed, read
//!   band-limited when it plays faster than recorded (`resample`: no folded-back highs). A stereo
//!   sample keeps its two sides (Pan balances it); a mono one is placed. A replaced sample is handed back through [`Plugin::take_released_asset`], so it is
//!   never freed on the audio thread.
//! * **Synth voices** (kick, snare, clap, tom, closed and open hat, cymbal, rim, cowbell, shaker),
//!   shaped by Tone and Snappy; "Both" mixes sample and synth by Blend.
//! * **Shaping** per hit: amp envelope (attack, hold, decay), velocity sensitivity, a pitch
//!   envelope, a low-, high- or band-pass filter with its own envelope, and drive.
//! * **Output:** each pad's level and equal-power pan into one stereo out, plus sends to buses A
//!   and B, which return into the same out (their effect slots come with the hosted effects).
//!   Mute and solo per pad. Humanize varies every hit's level and pitch a little, from a seeded
//!   generator, so a bounce is repeatable.
//!
//! Audio thread: no allocation, no locks, no panics. 64 voices, stolen oldest-first.

use std::f32::consts::{FRAC_1_SQRT_2, TAU};
use std::sync::Arc;

use super::synth::{EventKind, EventQueue, MAX_EVENTS};
use crate::biquad::{Biquad, FilterType};
use crate::params::{Params, choice, lin, log, param_plumbing, toggle};
use crate::resample;
use crate::util::{Rng, Smoother, frames_in, ms_to_samples, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, SampleSource, Unit, db_to_gain};

/// Pads in a kit.
pub const PADS: usize = 16;
/// Velocity layers per pad.
pub const LAYERS: usize = 4;
/// Round-robin variations per layer.
pub const ROBINS: usize = 4;
/// Parameters per pad (see [`PadParam`]).
const K: usize = 39;
const VOICES: usize = 64;
/// Hits waiting for their delay (humanise, flams, ratchets, swing): room for a dense fill of
/// ratchets on many pads at once, so none is dropped (it was 64).
const MAX_PENDING: usize = 512;
/// Envelopes below this are silent.
const OFF: f32 = 1.0e-4;
/// [`OFF`] in dB below full scale.
const OFF_DB: f32 = 80.0;
/// Effect slots per bus, and every bus's: bus A's four, bus B's, then the output's
/// ([`Plugin::set_child`] slots `0..FX_SLOTS`).
pub const FX_PER_BUS: usize = 4;
pub const FX_SLOTS: usize = FX_PER_BUS * 3;
/// Frames the work buffers hold before `prepare` sizes them.
const DEFAULT_BLOCK: usize = 512;

/// Where a pad gets its sound.
pub const SOURCES: [&str; 3] = ["Sample", "Synth", "Both"];
/// The synthesized voices.
pub const VOICE_NAMES: [&str; 10] = ["Kick", "Snare", "Clap", "Tom", "Closed hat", "Open hat", "Cymbal", "Rim", "Cowbell", "Shaker"];
const FILTERS: [&str; 4] = ["Off", "Low-pass", "High-pass", "Band-pass"];
const CHOKES: [&str; 9] = ["Off", "1", "2", "3", "4", "5", "6", "7", "8"];
const MODES: [&str; 2] = ["One-shot", "Gate"];
/// Juke's stereo outputs besides the main one: a pad set to one plays there instead of the main
/// output (after its level and pan; its sends still go to bus A and B) while a mixer channel
/// takes it.
pub const EXTRA_OUTPUTS: [&str; 7] = ["Out 2", "Out 3", "Out 4", "Out 5", "Out 6", "Out 7", "Out 8"];
/// A pad's output: the main one or one of [`EXTRA_OUTPUTS`].
const OUTPUTS: [&str; 8] = ["Main", "Out 2", "Out 3", "Out 4", "Out 5", "Out 6", "Out 7", "Out 8"];
const STACKS: [&str; 17] = [
    "None", "Pad 1", "Pad 2", "Pad 3", "Pad 4", "Pad 5", "Pad 6", "Pad 7", "Pad 8", "Pad 9", "Pad 10", "Pad 11", "Pad 12", "Pad 13", "Pad 14",
    "Pad 15", "Pad 16",
];

/// A pad parameter's offset within the pad's block (`pad * K + offset`).
#[derive(Clone, Copy)]
#[repr(usize)]
enum PadParam {
    Note,
    Source,
    Voice,
    Tone,
    Snappy,
    Blend,
    Tune,
    Fine,
    Attack,
    Hold,
    Decay,
    Velocity,
    PitchAmount,
    PitchDecay,
    Filter,
    Cutoff,
    Resonance,
    FilterEnv,
    FilterDecay,
    Drive,
    Level,
    Pan,
    SendA,
    SendB,
    Choke,
    Mode,
    Reverse,
    Mute,
    Solo,
    Stack1,
    Stack1Ms,
    Stack2,
    Stack2Ms,
    Trim,
    HumLevel,
    HumPitch,
    HumFilter,
    HumTiming,
    Output,
}

// Kit-wide parameters, after the pads.
const G_LEVEL: usize = PADS * K;
const G_HUMANIZE: usize = PADS * K + 1;
const G_RETURN_A: usize = PADS * K + 2;
const G_RETURN_B: usize = PADS * K + 3;

/// Note variants: a pad played on another note with its own tune, level, pan, sends, decay and
/// cutoff, as offsets from the pad's (`var1_…` to `var16_…`, after the kit-wide parameters). A
/// variant whose note is -1 is off.
pub const VARIANTS: usize = 16;

/// The pad parameters a note variant has its own value of (`varN_<offset>`).
pub const VARIANT_OFFSETS: [&str; 8] = ["tune", "fine", "level", "pan", "send_a", "send_b", "decay", "cutoff"];

/// The variant (from 0) on `note` of a Juke with `params`, if any.
pub fn variant_on(params: &std::collections::BTreeMap<String, f32>, note: u8) -> Option<usize> {
    (0..VARIANTS).find(|v| variant_param(params, &format!("var{}_note", v + 1)).round() as i32 == i32::from(note))
}

/// The pad (from 0) variant `v` of a Juke with `params` plays.
pub fn variant_pad(params: &std::collections::BTreeMap<String, f32>, v: usize) -> usize {
    (variant_param(params, &format!("var{}_pad", v + 1)).round().max(0.0) as usize).min(PADS - 1)
}

fn variant_param(params: &std::collections::BTreeMap<String, f32>, key: &str) -> f32 {
    params.get(key).copied().unwrap_or_else(|| JUKE_INFO.param(key).map_or(0.0, |p| p.default))
}
/// Parameters per variant (see [`VarParam`]).
const VK: usize = 10;
const VAR_BASE: usize = PADS * K + 4;

/// A variant parameter's offset within its block.
#[derive(Clone, Copy)]
#[repr(usize)]
enum VarParam {
    Note,
    Pad,
    Tune,
    Fine,
    Level,
    Pan,
    SendA,
    SendB,
    Decay,
    Cutoff,
}

/// The pads a variant plays, by number.
const VAR_PADS: [&str; 16] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16"];

/// The parameter table: every pad's block (`p1_…` to `p16_…`, its defaults given per pad), then
/// the kit-wide ones.
macro_rules! juke_table {
    ($( ($n:literal, $note:literal, $voice:literal, $tune:literal, $decay:literal, $choke:literal, $pan:literal) ),* ; $($v:literal),* $(,)?) => {
        [
            $(
                lin(concat!("p", $n, "_note"), concat!("Pad ", $n, " Note"), 0.0, 127.0, $note, Unit::None),
                choice(concat!("p", $n, "_source"), concat!("Pad ", $n, " Source"), &SOURCES, 1),
                choice(concat!("p", $n, "_voice"), concat!("Pad ", $n, " Voice"), &VOICE_NAMES, $voice),
                lin(concat!("p", $n, "_tone"), concat!("Pad ", $n, " Tone"), 0.0, 100.0, 50.0, Unit::Percent),
                lin(concat!("p", $n, "_snappy"), concat!("Pad ", $n, " Snappy"), 0.0, 100.0, 60.0, Unit::Percent),
                lin(concat!("p", $n, "_blend"), concat!("Pad ", $n, " Blend"), 0.0, 100.0, 50.0, Unit::Percent),
                lin(concat!("p", $n, "_tune"), concat!("Pad ", $n, " Tune"), -24.0, 24.0, $tune, Unit::Semitones),
                lin(concat!("p", $n, "_fine"), concat!("Pad ", $n, " Fine"), -100.0, 100.0, 0.0, Unit::Cents),
                lin(concat!("p", $n, "_attack"), concat!("Pad ", $n, " Attack"), 0.0, 200.0, 0.0, Unit::Ms),
                lin(concat!("p", $n, "_hold"), concat!("Pad ", $n, " Hold"), 0.0, 500.0, 0.0, Unit::Ms),
                log(concat!("p", $n, "_decay"), concat!("Pad ", $n, " Decay"), 10.0, 5000.0, $decay, Unit::Ms),
                lin(concat!("p", $n, "_velocity"), concat!("Pad ", $n, " Velocity"), 0.0, 100.0, 75.0, Unit::Percent),
                lin(concat!("p", $n, "_pitch_amount"), concat!("Pad ", $n, " Pitch Env"), -24.0, 24.0, 0.0, Unit::Semitones),
                log(concat!("p", $n, "_pitch_decay"), concat!("Pad ", $n, " Pitch Decay"), 1.0, 2000.0, 60.0, Unit::Ms),
                choice(concat!("p", $n, "_filter"), concat!("Pad ", $n, " Filter"), &FILTERS, 0),
                log(concat!("p", $n, "_cutoff"), concat!("Pad ", $n, " Cutoff"), 20.0, 20000.0, 20000.0, Unit::Hz),
                lin(concat!("p", $n, "_resonance"), concat!("Pad ", $n, " Resonance"), 0.0, 100.0, 0.0, Unit::Percent),
                lin(concat!("p", $n, "_filter_env"), concat!("Pad ", $n, " Filter Env"), -4.0, 4.0, 0.0, Unit::None),
                log(concat!("p", $n, "_filter_decay"), concat!("Pad ", $n, " Filter Decay"), 1.0, 2000.0, 120.0, Unit::Ms),
                lin(concat!("p", $n, "_drive"), concat!("Pad ", $n, " Drive"), 0.0, 100.0, 0.0, Unit::Percent),
                lin(concat!("p", $n, "_level"), concat!("Pad ", $n, " Level"), -48.0, 6.0, 0.0, Unit::Db),
                lin(concat!("p", $n, "_pan"), concat!("Pad ", $n, " Pan"), -100.0, 100.0, $pan, Unit::None),
                lin(concat!("p", $n, "_send_a"), concat!("Pad ", $n, " Send A"), 0.0, 100.0, 0.0, Unit::Percent),
                lin(concat!("p", $n, "_send_b"), concat!("Pad ", $n, " Send B"), 0.0, 100.0, 0.0, Unit::Percent),
                choice(concat!("p", $n, "_choke"), concat!("Pad ", $n, " Choke"), &CHOKES, $choke),
                choice(concat!("p", $n, "_mode"), concat!("Pad ", $n, " Play"), &MODES, 0),
                toggle(concat!("p", $n, "_reverse"), concat!("Pad ", $n, " Reverse"), false),
                toggle(concat!("p", $n, "_mute"), concat!("Pad ", $n, " Mute"), false),
                toggle(concat!("p", $n, "_solo"), concat!("Pad ", $n, " Solo"), false),
                choice(concat!("p", $n, "_stack1"), concat!("Pad ", $n, " Stack 1"), &STACKS, 0),
                lin(concat!("p", $n, "_stack1_ms"), concat!("Pad ", $n, " Stack 1 Delay"), 0.0, 50.0, 0.0, Unit::Ms),
                choice(concat!("p", $n, "_stack2"), concat!("Pad ", $n, " Stack 2"), &STACKS, 0),
                lin(concat!("p", $n, "_stack2_ms"), concat!("Pad ", $n, " Stack 2 Delay"), 0.0, 50.0, 0.0, Unit::Ms),
                // A kit's balance between its pads (a recorded kit sets it), under the fader.
                lin(concat!("p", $n, "_trim"), concat!("Pad ", $n, " Trim"), -24.0, 24.0, 0.0, Unit::Db),
                // The pad's own humanize, per hit: level up or down, pitch, cutoff, and up to this late.
                lin(concat!("p", $n, "_hum_level"), concat!("Pad ", $n, " Humanize Level"), 0.0, 6.0, 0.0, Unit::Db),
                lin(concat!("p", $n, "_hum_pitch"), concat!("Pad ", $n, " Humanize Pitch"), 0.0, 50.0, 0.0, Unit::Cents),
                lin(concat!("p", $n, "_hum_filter"), concat!("Pad ", $n, " Humanize Filter"), 0.0, 100.0, 0.0, Unit::Percent),
                lin(concat!("p", $n, "_hum_timing"), concat!("Pad ", $n, " Humanize Timing"), 0.0, 20.0, 0.0, Unit::Ms),
                choice(concat!("p", $n, "_output"), concat!("Pad ", $n, " Output"), &OUTPUTS, 0),
            )*
            lin("level", "Level", -48.0, 6.0, -6.0, Unit::Db),
            lin("humanize", "Humanize", 0.0, 100.0, 0.0, Unit::Percent),
            lin("return_a", "Return A", -48.0, 6.0, -6.0, Unit::Db),
            lin("return_b", "Return B", -48.0, 6.0, -6.0, Unit::Db),
            $(
                lin(concat!("var", $v, "_note"), concat!("Variant ", $v, " Note"), -1.0, 127.0, -1.0, Unit::None),
                choice(concat!("var", $v, "_pad"), concat!("Variant ", $v, " Pad"), &VAR_PADS, 0),
                lin(concat!("var", $v, "_tune"), concat!("Variant ", $v, " Tune"), -24.0, 24.0, 0.0, Unit::Semitones),
                lin(concat!("var", $v, "_fine"), concat!("Variant ", $v, " Fine"), -100.0, 100.0, 0.0, Unit::Cents),
                lin(concat!("var", $v, "_level"), concat!("Variant ", $v, " Level"), -24.0, 12.0, 0.0, Unit::Db),
                lin(concat!("var", $v, "_pan"), concat!("Variant ", $v, " Pan"), -100.0, 100.0, 0.0, Unit::None),
                lin(concat!("var", $v, "_send_a"), concat!("Variant ", $v, " Send A"), -100.0, 100.0, 0.0, Unit::Percent),
                lin(concat!("var", $v, "_send_b"), concat!("Variant ", $v, " Send B"), -100.0, 100.0, 0.0, Unit::Percent),
                lin(concat!("var", $v, "_decay"), concat!("Variant ", $v, " Decay"), 25.0, 400.0, 100.0, Unit::Percent),
                lin(concat!("var", $v, "_cutoff"), concat!("Variant ", $v, " Cutoff"), -4.0, 4.0, 0.0, Unit::None),
            )*
        ]
    };
}

/// The default kit: General MIDI drum notes, a synth voice each, the hats in choke group 1.
/// (pad, note, voice, tune, decay ms, choke, pan)
static JUKE_PARAMS: [ParamInfo; PADS * K + 4 + VARIANTS * VK] = juke_table![
    ("1", 36.0, 0, 0.0, 450.0, 0, 0.0),
    ("2", 37.0, 7, 0.0, 60.0, 0, -10.0),
    ("3", 38.0, 1, 0.0, 220.0, 0, 0.0),
    ("4", 39.0, 2, 0.0, 300.0, 0, 5.0),
    ("5", 42.0, 4, 0.0, 70.0, 1, 15.0),
    ("6", 44.0, 4, -2.0, 90.0, 1, 15.0),
    ("7", 46.0, 5, 0.0, 700.0, 1, 15.0),
    ("8", 41.0, 3, -5.0, 500.0, 0, -25.0),
    ("9", 47.0, 3, 0.0, 450.0, 0, 0.0),
    ("10", 50.0, 3, 5.0, 400.0, 0, 25.0),
    ("11", 49.0, 6, 0.0, 1800.0, 0, -20.0),
    ("12", 51.0, 6, -5.0, 1400.0, 0, 20.0),
    ("13", 54.0, 9, 4.0, 250.0, 0, 30.0),
    ("14", 56.0, 8, 0.0, 300.0, 0, -15.0),
    ("15", 70.0, 9, 0.0, 150.0, 0, -30.0),
    ("16", 75.0, 7, 7.0, 80.0, 0, 10.0);
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
];

pub static JUKE_INFO: PluginInfo = PluginInfo {
    id: "juke",
    name: "Juke — Drum Machine",
    short_name: "Juke",
    category: Category::Instrument,
    params: &JUKE_PARAMS,
    is_instrument: true,
    audiosuite: false,
    sidechain: false,
    link: None,
    references: 0,
    midi_out: false,
};

/// The asset key of a pad's sample (`p3.v2.r1`), each index from 0.
pub fn sample_key(pad: usize, layer: usize, robin: usize) -> String {
    format!("p{}.v{}.r{}", pad + 1, layer + 1, robin + 1)
}

/// The slot a sample key names: (pad, layer, robin), each from 0.
pub fn parse_sample_key(key: &str) -> Option<(usize, usize, usize)> {
    let mut parts = key.split('.');
    let num = |s: Option<&str>, prefix: char, max: usize| -> Option<usize> {
        let n: usize = s?.strip_prefix(prefix)?.parse().ok()?;
        (1..=max).contains(&n).then(|| n - 1)
    };
    let slot = (num(parts.next(), 'p', PADS)?, num(parts.next(), 'v', LAYERS)?, num(parts.next(), 'r', ROBINS)?);
    parts.next().is_none().then_some(slot)
}

/// Coefficient that decays by 60 dB over `ms`.
fn decay60(ms: f32, sr: f32) -> f32 {
    (0.001f32.ln() / ms_to_samples(ms, sr).max(1.0)).exp()
}

/// Inharmonic partials (Hz) of the metallic voices.
const METAL: [f32; 6] = [263.0, 400.0, 421.0, 474.0, 587.0, 845.0];

#[derive(Clone, Copy)]
struct Voice {
    active: bool,
    /// What the voice added to the six outputs (left, right, send A and B, each side) on its last
    /// frame: a stolen voice fades from there instead of stopping dead.
    last: [f32; 6],
    pad: usize,
    age: u64,
    t: u32,
    gain: f32,
    pan_l: f32,
    pan_r: f32,
    send_a: f32,
    send_b: f32,
    // amp envelope
    attack: u32,
    hold: u32,
    env: f32,
    decay: f32,
    releasing: bool,
    release: f32,
    // pitch and filter envelopes
    pitch_amt: f32,
    pitch_env: f32,
    pitch_coef: f32,
    pitch_ratio: f32,
    filter: usize,
    cutoff: f32,
    q: f32,
    fenv_amt: f32,
    fenv: f32,
    fenv_coef: f32,
    filt: Biquad,
    /// The right side's filter, for a stereo sample (the left's coefficients).
    filt_r: Biquad,
    drive: f32,
    // sample part
    sample: Option<(usize, usize)>,
    w_sample: f32,
    pos: f64,
    step: f64,
    reverse: bool,
    // synth part
    synth: usize,
    w_synth: f32,
    tone: f32,
    snappy: f32,
    freq: f32,
    phase: f32,
    phase2: f32,
    sweep: f32,
    sweep_coef: f32,
    noise: f32,
    noise_coef: f32,
    metal: [f32; 6],
    sf1: Biquad,
    sf2: Biquad,
    rng: Rng,
}

impl Voice {
    fn new(seed: u32) -> Voice {
        Voice {
            active: false,
            last: [0.0; 6],
            pad: 0,
            age: 0,
            t: 0,
            gain: 0.0,
            pan_l: 0.0,
            pan_r: 0.0,
            send_a: 0.0,
            send_b: 0.0,
            attack: 0,
            hold: 0,
            env: 0.0,
            decay: 0.0,
            releasing: false,
            release: 0.0,
            pitch_amt: 0.0,
            pitch_env: 0.0,
            pitch_coef: 0.0,
            pitch_ratio: 1.0,
            filter: 0,
            cutoff: 20_000.0,
            q: 0.7,
            fenv_amt: 0.0,
            fenv: 0.0,
            fenv_coef: 0.0,
            filt: Biquad::default(),
            filt_r: Biquad::default(),
            drive: 0.0,
            sample: None,
            w_sample: 0.0,
            pos: 0.0,
            step: 1.0,
            reverse: false,
            synth: 0,
            w_synth: 0.0,
            tone: 0.5,
            snappy: 0.5,
            freq: 100.0,
            phase: 0.0,
            phase2: 0.0,
            sweep: 0.0,
            sweep_coef: 0.0,
            noise: 0.0,
            noise_coef: 0.0,
            metal: [0.0; 6],
            sf1: Biquad::default(),
            sf2: Biquad::default(),
            rng: Rng::new(seed),
        }
    }
}

/// The Juke drum machine.
pub struct Juke {
    p: Params,
    sr: f32,
    ch: usize,
    voices: [Voice; VOICES],
    /// Stolen voices' sound fading out (see `Voice::last`), and the fade's per-frame factor.
    declick: [f32; 6],
    declick_coef: f32,
    events: EventQueue,
    /// Stacked hits waiting their delay: (samples left, pad, velocity).
    /// Hits to come: (frames left, pad, velocity, with its stacks).
    /// The variant (`u8::MAX`: none) a hit plays.
    pending: [(u32, usize, u8, bool, u8); MAX_PENDING],
    pending_len: usize,
    counter: u64,
    /// The next round-robin, per pad and velocity layer.
    robin: [usize; PADS * LAYERS],
    /// Samples by slot: `(pad * LAYERS + layer) * ROBINS + robin`.
    samples: Vec<Option<Arc<dyn SampleSource>>>,
    /// Samples let go, for the host to drop off the audio thread.
    released: Vec<Arc<dyn SampleSource>>,
    rng: Rng,
    level: Smoother,
    ret_a: Smoother,
    ret_b: Smoother,
    /// Each pad's peak over the block just rendered (before the kit level), for the pad meters.
    pad_peak: [f32; PADS],
    /// Bus A's and bus B's peaks over the block just rendered, as they return into the mix.
    bus_peak: [f32; 2],
    /// Effects hosted on the buses (see [`FX_SLOTS`]).
    fx: [Option<Box<dyn Plugin>>; FX_SLOTS],
    /// Stereo work buffers, one block long: the pads' dry mix, bus A and bus B.
    work: [Vec<Vec<f32>>; 3],
    /// The extra outputs the host takes (bit per [`EXTRA_OUTPUTS`] entry).
    taken: u32,
    /// Each pad's output this block: 0 the main, `n` extra output `n - 1` (taken).
    pad_out: [u8; PADS],
    /// Each extra output's frame being rendered, and the block just rendered (stereo, a
    /// block long).
    ext_frame: [(f32, f32); EXTRA_OUTPUTS.len()],
    ext: [Vec<Vec<f32>>; EXTRA_OUTPUTS.len()],
}

/// Levels a readout slot carries (3 × 8 bits, exact in an `f32`).
const PER_SLOT: usize = 3;
/// The quietest level a readout codes; below it reads as silence.
const FLOOR_DB: f32 = -72.0;

/// A peak as an 8-bit code: 0 is silence, 1–255 run evenly from [`FLOOR_DB`] to 0 dB.
fn level_code(peak: f32) -> u32 {
    if !(peak.is_finite() && peak > 0.0) {
        return 0;
    }
    let db = (20.0 * peak.log10()).min(0.0);
    if db < FLOOR_DB { 0 } else { 1 + ((db - FLOOR_DB) / -FLOOR_DB * 254.0).round() as u32 }
}

fn code_level(code: u32) -> f32 {
    if code == 0 { 0.0 } else { 10f32.powf((FLOOR_DB + (code.min(255) - 1) as f32 * -FLOOR_DB / 254.0) / 20.0) }
}

/// The levels a [`Juke`]'s readouts carry: the 16 pads, then bus A and bus B (after their
/// effects and returns), three to a slot as 8-bit dB codes (`a × 65536 + b × 256 + c`), linear
/// peaks out. NaN or out-of-range slots read as silence.
pub fn unpack_levels(readouts: &[f32; 8]) -> ([f32; PADS], [f32; 2]) {
    let mut all = [0.0f32; PADS + 2];
    for (i, &v) in readouts.iter().enumerate() {
        if !(v.is_finite() && (0.0..16_777_216.0).contains(&v)) {
            continue;
        }
        let n = v as u32;
        for (k, code) in [n >> 16, (n >> 8) & 0xFF, n & 0xFF].into_iter().enumerate() {
            if let Some(x) = all.get_mut(i * PER_SLOT + k) {
                *x = code_level(code);
            }
        }
    }
    let mut pads = [0.0; PADS];
    pads.copy_from_slice(&all[..PADS]);
    (pads, [all[PADS], all[PADS + 1]])
}

/// Runs `len` frames of the stereo buffer `io` through `fx` in order (empty slots pass through).
fn run_effects(fx: &mut [Option<Box<dyn Plugin>>], io: &mut [Vec<f32>], len: usize) {
    for f in fx.iter_mut().flatten() {
        f.process(io, len);
    }
}

impl Default for Juke {
    fn default() -> Self {
        Self::new()
    }
}

impl Juke {
    pub fn new() -> Juke {
        // the band-limited reader's table, made here rather than on the first pitched-up hit
        resample::warm();
        let mut voices = [Voice::new(1); VOICES];
        for (i, v) in voices.iter_mut().enumerate() {
            *v = Voice::new(0x5EED_0000 + i as u32 * 7919);
        }
        let mut j = Juke {
            p: Params::new(&JUKE_PARAMS),
            sr: 48_000.0,
            ch: 2,
            voices,
            events: EventQueue::new(),
            pending: [(0, 0, 0, false, u8::MAX); MAX_PENDING],
            pending_len: 0,
            declick: [0.0; 6],
            declick_coef: 0.0,
            counter: 0,
            robin: [0; PADS * LAYERS],
            samples: vec![None; PADS * LAYERS * ROBINS],
            released: Vec::with_capacity(PADS * LAYERS * ROBINS * 2),
            rng: Rng::new(0x4A55_4B45),
            level: Smoother::new(0.5),
            ret_a: Smoother::new(0.5),
            ret_b: Smoother::new(0.5),
            pad_peak: [0.0; PADS],
            bus_peak: [0.0; 2],
            fx: std::array::from_fn(|_| None),
            work: std::array::from_fn(|_| vec![vec![0.0; DEFAULT_BLOCK]; 2]),
            taken: 0,
            pad_out: [0; PADS],
            ext_frame: [(0.0, 0.0); EXTRA_OUTPUTS.len()],
            ext: std::array::from_fn(|_| vec![vec![0.0; DEFAULT_BLOCK]; 2]),
        };
        j.update();
        j
    }

    fn update(&mut self) {
        self.level.set(db_to_gain(self.p.v(G_LEVEL)));
        self.ret_a.set(db_to_gain(self.p.v(G_RETURN_A)));
        self.ret_b.set(db_to_gain(self.p.v(G_RETURN_B)));
    }

    #[inline]
    fn pv(&self, pad: usize, k: PadParam) -> f32 {
        self.p.v(pad * K + k as usize)
    }

    #[inline]
    fn pc(&self, pad: usize, k: PadParam) -> usize {
        self.p.choice(pad * K + k as usize)
    }

    fn slot(pad: usize, layer: usize, robin: usize) -> usize {
        (pad * LAYERS + layer) * ROBINS + robin
    }

    fn has_sample(&self, pad: usize, layer: usize, robin: usize) -> bool {
        self.samples.get(Self::slot(pad, layer, robin)).is_some_and(Option::is_some)
    }

    /// The (layer, robin) a hit at `vel` plays on `pad`, if the pad has samples.
    fn pick_sample(&mut self, pad: usize, vel: u8) -> Option<(usize, usize)> {
        let mut filled = [0usize; LAYERS];
        let mut n = 0;
        for layer in 0..LAYERS {
            if (0..ROBINS).any(|r| self.has_sample(pad, layer, r)) {
                if let Some(f) = filled.get_mut(n) {
                    *f = layer;
                }
                n += 1;
            }
        }
        if n == 0 {
            return None;
        }
        let pick = ((usize::from(vel.min(127)) * n) / 128).min(n - 1);
        let layer = filled.get(pick).copied().unwrap_or(0);
        let mut robins = [0usize; ROBINS];
        let mut m = 0;
        for r in 0..ROBINS {
            if self.has_sample(pad, layer, r) {
                if let Some(x) = robins.get_mut(m) {
                    *x = r;
                }
                m += 1;
            }
        }
        let counter = self.robin.get_mut(pad * LAYERS + layer)?;
        let robin = robins.get(*counter % m.max(1)).copied().unwrap_or(0);
        *counter = counter.wrapping_add(1);
        Some((layer, robin))
    }

    fn any_solo(&self) -> bool {
        (0..PADS).any(|pad| self.pv(pad, PadParam::Solo) >= 0.5)
    }

    #[inline]
    fn vv(&self, var: usize, k: VarParam) -> f32 {
        self.p.v(VAR_BASE + var * VK + k as usize)
    }

    /// The pad variant `var` plays, when it is on.
    fn var_pad(&self, var: usize) -> Option<usize> {
        (var < VARIANTS && self.vv(var, VarParam::Note) >= 0.0).then(|| self.p.choice(VAR_BASE + var * VK + VarParam::Pad as usize).min(PADS - 1))
    }

    fn schedule(&mut self, delay: u32, pad: usize, vel: u8, stacks: bool, var: Option<usize>) {
        if delay == 0 {
            self.trigger(pad, vel, stacks, var);
        } else if let Some(slot) = self.pending.get_mut(self.pending_len) {
            // Counted down from the next frame on.
            *slot = (delay, pad, vel, stacks, var.and_then(|v| u8::try_from(v).ok()).unwrap_or(u8::MAX));
            self.pending_len += 1;
        }
    }

    fn note_on_now(&mut self, note: u8, vel: u8) {
        if vel == 0 {
            self.note_off_now(note);
            return;
        }
        for pad in 0..PADS {
            if self.pv(pad, PadParam::Note).round() as i32 == i32::from(note) {
                // The pad's timing humanize: up to its amount late.
                let late = self.pv(pad, PadParam::HumTiming);
                let delay = if late > 0.0 { ms_to_samples(late * (self.rng.bipolar() * 0.5 + 0.5), self.sr).max(0.0) as u32 } else { 0 };
                self.schedule(delay, pad, vel, true, None);
            }
        }
        // Note variants on this note: their pad, with their own settings.
        for var in 0..VARIANTS {
            if self.vv(var, VarParam::Note).round() as i32 == i32::from(note)
                && let Some(pad) = self.var_pad(var)
            {
                let late = self.pv(pad, PadParam::HumTiming);
                let delay = if late > 0.0 { ms_to_samples(late * (self.rng.bipolar() * 0.5 + 0.5), self.sr).max(0.0) as u32 } else { 0 };
                self.schedule(delay, pad, vel, true, Some(var));
            }
        }
    }

    fn note_off_now(&mut self, note: u8) {
        let rel = decay60(40.0, self.sr);
        for pad in 0..PADS {
            let on_variant = (0..VARIANTS).any(|v| self.vv(v, VarParam::Note).round() as i32 == i32::from(note) && self.var_pad(v) == Some(pad));
            if (self.pv(pad, PadParam::Note).round() as i32 == i32::from(note) || on_variant) && self.pc(pad, PadParam::Mode) == 1 {
                for v in self.voices.iter_mut().filter(|v| v.active && v.pad == pad) {
                    v.releasing = true;
                    v.release = v.release.min(rel);
                }
            }
        }
    }

    /// Plays `pad` at `vel` (as note variant `var`, with its offsets, when given); with `stacks`,
    /// also fires the pads it stacks.
    fn trigger(&mut self, pad: usize, vel: u8, stacks: bool, var: Option<usize>) {
        if pad >= PADS || vel == 0 {
            return;
        }
        if self.pv(pad, PadParam::Mute) >= 0.5 || (self.any_solo() && self.pv(pad, PadParam::Solo) < 0.5) {
            return;
        }
        let sr = self.sr;
        if stacks {
            for (target, ms) in [(PadParam::Stack1, PadParam::Stack1Ms), (PadParam::Stack2, PadParam::Stack2Ms)] {
                let to = self.pc(pad, target);
                if to > 0 && to - 1 != pad {
                    let delay = ms_to_samples(self.pv(pad, ms), sr).max(0.0) as u32;
                    self.schedule(delay, to - 1, vel, false, None);
                }
            }
        }
        // Choke: the group's other pads fade within 4 ms.
        let group = self.pc(pad, PadParam::Choke);
        if group > 0 {
            let fast = decay60(4.0, sr);
            for other in 0..PADS {
                if other != pad && self.pc(other, PadParam::Choke) == group {
                    for v in self.voices.iter_mut().filter(|v| v.active && v.pad == other) {
                        v.releasing = true;
                        v.release = v.release.min(fast);
                    }
                }
            }
        }
        let source = self.pc(pad, PadParam::Source);
        let sample = if source == 1 { None } else { self.pick_sample(pad, vel) };
        let synth_on = source >= 1;
        if sample.is_none() && !synth_on {
            return;
        }
        let blend = self.pv(pad, PadParam::Blend) / 100.0;
        let (w_sample, w_synth) = match (sample.is_some(), synth_on) {
            (true, true) => ((1.0 - blend).sqrt(), blend.sqrt()),
            (true, false) => (1.0, 0.0),
            _ => (0.0, 1.0),
        };
        // Humanize: a little level and pitch per hit, kit-wide and the pad's own (and its cutoff).
        let h = self.p.v(G_HUMANIZE) / 100.0;
        let hum_db = h * 2.0 * self.rng.bipolar() + self.pv(pad, PadParam::HumLevel) * self.rng.bipolar();
        let hum_cents = h * 20.0 * self.rng.bipolar() + self.pv(pad, PadParam::HumPitch) * self.rng.bipolar();
        let hum_oct = self.pv(pad, PadParam::HumFilter) / 100.0 * self.rng.bipolar();
        let sens = self.pv(pad, PadParam::Velocity) / 100.0;
        let vel01 = f32::from(vel.min(127)) / 127.0;
        // A note variant's offsets (none: the pad as it is).
        let off = |k: VarParam, none: f32| var.map_or(none, |v| self.vv(v, k));
        let gain = db_to_gain(self.pv(pad, PadParam::Level) + self.pv(pad, PadParam::Trim) + hum_db + off(VarParam::Level, 0.0))
            * (1.0 - sens + sens * vel01);
        let pan = ((self.pv(pad, PadParam::Pan) + off(VarParam::Pan, 0.0)) / 100.0).clamp(-1.0, 1.0);
        let angle = (pan + 1.0) * 0.25 * std::f32::consts::PI;
        let semis =
            self.pv(pad, PadParam::Tune) + off(VarParam::Tune, 0.0) + (self.pv(pad, PadParam::Fine) + off(VarParam::Fine, 0.0) + hum_cents) / 100.0;
        let ratio = 2f32.powf(semis / 12.0);
        let voice_kind = self.pc(pad, PadParam::Voice);
        let (tone, snappy) = (self.pv(pad, PadParam::Tone) / 100.0, self.pv(pad, PadParam::Snappy) / 100.0);
        let cutoff = (self.pv(pad, PadParam::Cutoff) * 2f32.powf(hum_oct + off(VarParam::Cutoff, 0.0))).clamp(20.0, 20_000.0);
        let (filter, reso) = (self.pc(pad, PadParam::Filter), self.pv(pad, PadParam::Resonance) / 100.0);
        let reverse = self.pv(pad, PadParam::Reverse) >= 0.5;
        let step = match sample {
            Some((layer, robin)) => {
                let src_sr = self.samples.get(Self::slot(pad, layer, robin)).and_then(Option::as_ref).map_or(sr, |s| s.sample_rate());
                f64::from(sane_sr(src_sr) / sr * ratio)
            }
            None => 1.0,
        };
        let attack = ms_to_samples(self.pv(pad, PadParam::Attack), sr).max(0.0) as u32;
        let hold = ms_to_samples(self.pv(pad, PadParam::Hold), sr).max(0.0) as u32;
        let decay = decay60(self.pv(pad, PadParam::Decay) * off(VarParam::Decay, 100.0) / 100.0, sr);
        let (pitch_amt, pitch_coef) = (self.pv(pad, PadParam::PitchAmount), decay60(self.pv(pad, PadParam::PitchDecay), sr));
        let (fenv_amt, fenv_coef) = (self.pv(pad, PadParam::FilterEnv), decay60(self.pv(pad, PadParam::FilterDecay), sr));
        let drive = self.pv(pad, PadParam::Drive) / 100.0;
        let send = |k: PadParam, o: VarParam| ((self.pv(pad, k) + off(o, 0.0)) / 100.0).clamp(0.0, 1.0);
        let (send_a, send_b) = (send(PadParam::SendA, VarParam::SendA), send(PadParam::SendB, VarParam::SendB));
        self.counter += 1;
        let counter = self.counter;
        let idx = self
            .voices
            .iter()
            .position(|v| !v.active)
            .or_else(|| self.voices.iter().enumerate().min_by_key(|(_, v)| v.age).map(|(i, _)| i))
            .unwrap_or(0);
        let Some(v) = self.voices.get_mut(idx) else { return };
        if v.active {
            for (d, l) in self.declick.iter_mut().zip(v.last) {
                *d += l;
            }
        }
        let seed = v.rng.next_u32();
        *v = Voice::new(seed);
        v.active = true;
        v.pad = pad;
        v.age = counter;
        v.gain = if gain.is_finite() { gain } else { 0.0 };
        v.pan_l = angle.cos();
        v.pan_r = angle.sin();
        v.send_a = send_a;
        v.send_b = send_b;
        v.attack = attack;
        v.hold = hold;
        v.env = if attack == 0 { 1.0 } else { 0.0 };
        v.decay = decay;
        v.release = 1.0;
        v.pitch_amt = pitch_amt;
        v.pitch_env = 1.0;
        v.pitch_coef = pitch_coef;
        v.pitch_ratio = 2f32.powf(pitch_amt / 12.0);
        v.filter = filter;
        v.cutoff = cutoff;
        v.q = 0.7 + reso * 9.0;
        v.fenv_amt = fenv_amt;
        v.fenv = 1.0;
        v.fenv_coef = fenv_coef;
        v.drive = drive;
        v.sample = sample;
        v.w_sample = w_sample;
        v.pos = 0.0;
        v.step = step;
        v.reverse = reverse;
        v.w_synth = w_synth;
        v.synth = voice_kind;
        v.tone = tone;
        v.snappy = snappy;
        if synth_on {
            init_synth(v, voice_kind, ratio, sr);
        }
        if v.filter > 0 {
            set_filter(v, sr);
        }
    }

    fn release_all(&mut self, ms: f32) {
        let c = decay60(ms, self.sr);
        for v in self.voices.iter_mut().filter(|v| v.active) {
            v.releasing = true;
            v.release = v.release.min(c);
        }
    }

    fn apply(&mut self, kind: EventKind) {
        match kind {
            EventKind::On(n, v) => self.note_on_now(n, v),
            EventKind::Off(n) => self.note_off_now(n),
            EventKind::AllOff => self.release_all(30.0),
            EventKind::Sustain(_) | EventKind::Bend(_) | EventKind::Mod(_) | EventKind::ResetControllers => {}
        }
    }

    /// One frame: (left, right) of the dry pads plus the two bus inputs.
    #[inline]
    fn render(&mut self) -> (f32, f32, f32, f32, f32, f32) {
        let sr = self.sr;
        let (mut l, mut r, mut al, mut ar, mut bl, mut br) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for vi in 0..VOICES {
            let Some(v) = self.voices.get_mut(vi) else { continue };
            if !v.active {
                continue;
            }
            // Amp envelope: attack, hold, then the decay; a release (gate, choke) on top.
            if v.t < v.attack {
                v.env = (v.t + 1) as f32 / v.attack.max(1) as f32;
            } else if v.t >= v.attack.saturating_add(v.hold) {
                v.env *= v.decay;
            }
            if v.releasing {
                v.env *= v.release;
            }
            // Pitch envelope (a ratio that decays back to 1) and filter envelope.
            v.pitch_env *= v.pitch_coef;
            let pitch = if v.pitch_amt == 0.0 { 1.0 } else { 1.0 + (v.pitch_ratio - 1.0) * v.pitch_env };
            v.fenv *= v.fenv_coef;
            // left and right: a stereo sample keeps its two sides, anything else is the same on both
            let (mut yl, mut yr) = (0.0f32, 0.0f32);
            let mut stereo = false;
            let mut sample_done = true;
            if let Some((layer, robin)) = v.sample
                && let Some(Some(src)) = self.samples.get(Self::slot(v.pad, layer, robin))
                && v.pos < src.frames() as f64
            {
                let frames = src.frames();
                let at = if v.reverse { (frames as f64 - 1.0 - v.pos).max(0.0) } else { v.pos };
                // read band-limited at the step it plays at (pitched up, it would fold back)
                let step = v.step * f64::from(pitch);
                let l = src.channel(0).map_or(0.0, |x| resample::read(x, at, step));
                stereo = src.num_channels() >= 2;
                let r = if stereo { src.channel(1).map_or(0.0, |x| resample::read(x, at, step)) } else { l };
                yl += l * v.w_sample;
                yr += r * v.w_sample;
                v.pos += step;
                sample_done = false;
            }
            if v.w_synth > 0.0 {
                let s = synth_sample(v, pitch, sr) * v.w_synth;
                yl += s;
                yr += s;
            }
            if v.filter > 0 {
                if v.fenv_amt != 0.0 && v.t.is_multiple_of(32) {
                    set_filter(v, sr);
                }
                yl = v.filt.process_sample(yl);
                yr = if stereo { v.filt_r.process_sample(yr) } else { yl };
            }
            if v.drive > 0.0 {
                let g = 1.0 + v.drive * 8.0;
                let shape = |y: f32| (y * g).tanh() / g.tanh();
                yl = shape(yl);
                yr = if stereo { shape(yr) } else { yl };
            }
            let amp = v.env * v.gain;
            let (out_l, out_r) = (yl * amp, yr * amp);
            v.t = v.t.saturating_add(1);
            let past_attack = v.t > v.attack;
            if !out_l.is_finite() || !out_r.is_finite() || (past_attack && v.env < OFF) || (sample_done && v.w_synth == 0.0) {
                v.active = false;
                continue;
            }
            // Pan: a mono pad is placed, a stereo one balanced (each side kept on its side).
            let (ol, or) = (out_l * v.pan_l, out_r * v.pan_r);
            v.last = [ol, or, ol * v.send_a, or * v.send_a, ol * v.send_b, or * v.send_b];
            if let Some(pk) = self.pad_peak.get_mut(v.pad) {
                *pk = pk.max(ol.abs()).max(or.abs());
            }
            match self.pad_out.get(v.pad).copied().unwrap_or(0).checked_sub(1).and_then(|o| self.ext_frame.get_mut(usize::from(o))) {
                Some(e) => {
                    e.0 += ol;
                    e.1 += or;
                }
                None => {
                    l += ol;
                    r += or;
                }
            }
            al += ol * v.send_a;
            ar += or * v.send_a;
            bl += ol * v.send_b;
            br += or * v.send_b;
        }
        let d = self.declick;
        if d != [0.0; 6] {
            for x in &mut self.declick {
                *x = if x.abs() < 1e-7 { 0.0 } else { *x * self.declick_coef };
            }
        }
        (l + d[0], r + d[1], al + d[2], ar + d[3], bl + d[4], br + d[5])
    }

    fn tick_pending(&mut self) {
        let mut i = 0;
        while i < self.pending_len {
            let due = match self.pending.get_mut(i) {
                Some(slot) => {
                    slot.0 = slot.0.saturating_sub(1);
                    (slot.0 == 0).then_some((slot.1, slot.2, slot.3, slot.4))
                }
                None => None,
            };
            if let Some((pad, vel, stacks, var)) = due {
                // Remove by moving the last one in.
                let last = self.pending_len - 1;
                if let Some(&tail) = self.pending.get(last)
                    && let Some(slot) = self.pending.get_mut(i)
                {
                    *slot = tail;
                }
                self.pending_len = last;
                self.trigger(pad, vel, stacks, (var != u8::MAX).then_some(usize::from(var)));
            } else {
                i += 1;
            }
        }
    }
}

/// Sets up `v`'s synth part for `kind`, pitched by `ratio`.
fn init_synth(v: &mut Voice, kind: usize, ratio: f32, sr: f32) {
    let (tone, snappy) = (v.tone, v.snappy);
    v.sweep = 1.0;
    v.noise = 1.0;
    let bp = |f: f32, q: f32| Biquad::design(FilterType::BandPass, f, q, 0.0, sr);
    let hp = |f: f32| Biquad::design(FilterType::HighPass, f, 0.7, 0.0, sr);
    let lp = |f: f32| Biquad::design(FilterType::LowPass, f, 0.7, 0.0, sr);
    match kind {
        0 => {
            // Kick: a falling sine, a click shaped by Tone.
            v.freq = 50.0 * ratio;
            v.sweep_coef = decay60(60.0 + 120.0 * tone, sr);
            v.noise_coef = decay60(5.0, sr);
            v.sf1 = lp(2000.0 + 6000.0 * tone);
        }
        1 => {
            // Snare: a short body and a noise rattle; Snappy sets the rattle, Tone its brightness.
            v.freq = 185.0 * ratio;
            v.sweep_coef = decay60(30.0, sr);
            v.noise_coef = decay60(120.0 + 200.0 * snappy, sr);
            v.sf1 = hp(1200.0);
            v.sf2 = lp(3500.0 + 8000.0 * tone);
        }
        2 => {
            v.freq = 1100.0 * ratio;
            v.noise_coef = decay60(180.0 + 200.0 * snappy, sr);
            v.sweep_coef = decay60(20.0, sr);
            v.sf1 = bp((900.0 + 600.0 * tone) * ratio.sqrt(), 1.4);
        }
        3 => {
            v.freq = 110.0 * ratio;
            v.sweep_coef = decay60(150.0, sr);
            v.noise_coef = decay60(8.0, sr);
            v.sf1 = lp(3000.0 + 3000.0 * tone);
        }
        4..=6 => {
            // Hats and cymbal: a metallic square bank and noise; Tone sets the high-pass.
            v.freq = ratio;
            for (i, m) in v.metal.iter_mut().enumerate() {
                *m = i as f32 * 0.13;
            }
            let cut = if kind == 6 { 3500.0 } else { 5500.0 } + 4000.0 * tone;
            v.sf1 = hp(cut);
            v.sf2 = hp(cut);
            v.noise_coef = 1.0;
        }
        7 => {
            // Rim: a short high sine knock and a click.
            v.freq = 820.0 * ratio;
            v.sweep_coef = decay60(8.0, sr);
            v.noise_coef = decay60(4.0, sr);
            v.sf1 = bp(1700.0 + 1500.0 * tone, 2.0);
        }
        8 => {
            // Cowbell: two square partials through a band-pass.
            v.freq = 540.0 * ratio;
            v.sf1 = bp(2400.0 + 1200.0 * tone, 1.2);
            v.noise_coef = 1.0;
        }
        _ => {
            // Shaker: bright noise with a soft start.
            v.sf1 = hp(5000.0 + 4000.0 * tone);
            v.sf2 = lp(14_000.0);
            v.noise_coef = decay60(40.0 + 80.0 * snappy, sr);
        }
    }
}

/// The synth part's next sample (before the amp envelope).
#[inline]
fn synth_sample(v: &mut Voice, pitch: f32, sr: f32) -> f32 {
    let nyq = sr * 0.45;
    let adv = |phase: &mut f32, f: f32| {
        *phase += (f * pitch).min(nyq) / sr;
        *phase -= phase.floor();
    };
    match v.synth {
        0 | 3 => {
            v.sweep *= v.sweep_coef;
            let f = v.freq * (1.0 + if v.synth == 0 { 2.4 } else { 0.6 } * v.sweep);
            adv(&mut v.phase, f);
            let body = (v.phase * TAU).sin();
            let click = v.sf1.process_sample(v.rng.bipolar()) * v.noise * if v.synth == 0 { 0.2 + 0.6 * v.tone } else { 0.15 };
            v.noise *= v.noise_coef;
            body + click
        }
        1 => {
            v.sweep *= v.sweep_coef;
            adv(&mut v.phase, v.freq * (1.0 + 0.4 * v.sweep));
            let body = (v.phase * TAU).sin() * (0.8 - 0.4 * v.snappy);
            let rattle = v.sf2.process_sample(v.sf1.process_sample(v.rng.bipolar())) * v.noise * (0.4 + v.snappy);
            v.noise *= v.noise_coef;
            body + rattle
        }
        2 => {
            // Three quick bursts, then the tail.
            let gap = (sr * 0.011) as u32;
            let burst = if v.t < gap.saturating_mul(3) && v.t.is_multiple_of(gap.max(1)) { 1.0 } else { 0.0 };
            v.sweep = v.sweep * v.sweep_coef + burst;
            let env = v.sweep.min(1.0).max(if v.t >= gap.saturating_mul(2) { v.noise * 0.6 } else { 0.0 });
            if v.t >= gap.saturating_mul(2) {
                v.noise *= v.noise_coef;
            }
            v.sf1.process_sample(v.rng.bipolar()) * env * 1.8
        }
        4..=6 => {
            let scale = if v.synth == 6 { 1.0 } else { 1.9 } * v.freq;
            let mut metal = 0.0;
            for (m, f) in v.metal.iter_mut().zip(METAL) {
                *m += (f * scale * pitch).min(nyq) / sr;
                *m -= m.floor();
                metal += if *m < 0.5 { 1.0 } else { -1.0 };
            }
            let raw = metal / 6.0 * (1.0 - v.snappy * 0.5) + v.rng.bipolar() * v.snappy * 0.6;
            v.sf2.process_sample(v.sf1.process_sample(raw))
        }
        7 => {
            v.sweep *= v.sweep_coef;
            adv(&mut v.phase, v.freq);
            let knock = (v.phase * TAU).sin() * (0.5 + 0.5 * v.sweep);
            let click = v.sf1.process_sample(v.rng.bipolar()) * v.noise;
            v.noise *= v.noise_coef;
            knock * 0.8 + click
        }
        8 => {
            adv(&mut v.phase, v.freq);
            adv(&mut v.phase2, v.freq * 1.48);
            let sq = |p: f32| if p < 0.5 { 1.0 } else { -1.0 };
            v.sf1.process_sample((sq(v.phase) + sq(v.phase2)) * 0.5) * 1.5
        }
        _ => {
            let onset = (v.t as f32 / (sr * 0.006)).min(1.0);
            let y = v.sf2.process_sample(v.sf1.process_sample(v.rng.bipolar())) * (onset * (0.3 + 0.7 * v.noise));
            v.noise *= v.noise_coef;
            y
        }
    }
}

/// Sets `v`'s filter from its cutoff and filter envelope.
fn set_filter(v: &mut Voice, sr: f32) {
    let kind = match v.filter {
        1 => FilterType::LowPass,
        2 => FilterType::HighPass,
        _ => FilterType::BandPass,
    };
    let f = (v.cutoff * 2f32.powf(v.fenv_amt * v.fenv)).clamp(20.0, sr * 0.45);
    // New coefficients, the filter's state kept (a sweep, not a click).
    v.filt.set(kind, f, v.q, 0.0, sr);
    v.filt_r.set(kind, f, v.q, 0.0, sr);
}

impl Plugin for Juke {
    param_plumbing!(JUKE_INFO);

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.declick_coef = (-1.0 / (0.0015 * self.sr)).exp();
        self.declick = [0.0; 6];
        let block = max_block.clamp(1, 1 << 16);
        for w in self.work.iter_mut().chain(self.ext.iter_mut()) {
            for c in w.iter_mut() {
                c.resize(block, 0.0);
            }
        }
        for s in [&mut self.level, &mut self.ret_a, &mut self.ret_b] {
            s.set_time(20.0, self.sr);
        }
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        for v in &mut self.voices {
            v.active = false;
        }
        for fx in self.fx.iter_mut().flatten() {
            fx.reset();
        }
        self.pending_len = 0;
        self.events.clear();
        for s in [&mut self.level, &mut self.ret_a, &mut self.ret_b] {
            s.snap();
        }
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let mut evs = [(0usize, EventKind::AllOff); MAX_EVENTS];
        let count = {
            let sorted = self.events.sorted();
            for (d, s) in evs.iter_mut().zip(sorted) {
                *d = (s.offset, s.kind);
            }
            sorted.len().min(MAX_EVENTS)
        };
        self.events.clear();
        self.pad_peak = [0.0; PADS];
        self.bus_peak = [0.0; 2];
        for pad in 0..PADS {
            let o = self.pc(pad, PadParam::Output);
            let on = o > 0 && self.taken & (1u32 << (o - 1)) != 0;
            if let Some(x) = self.pad_out.get_mut(pad) {
                *x = if on { u8::try_from(o).unwrap_or(0) } else { 0 };
            }
        }
        for c in self.ext.iter_mut().flatten() {
            c.iter_mut().for_each(|x| *x = 0.0);
        }
        let block = self.work.iter().flat_map(|w| w.iter().map(Vec::len)).min().unwrap_or(0);
        if block == 0 {
            return;
        }
        let mut next = 0;
        let mut start = 0;
        while start < frames {
            let len = (frames - start).min(block);
            // The pads, dry and into the buses.
            for k in 0..len {
                let n = start + k;
                if self.pending_len > 0 {
                    self.tick_pending();
                }
                while next < count {
                    let Some(&(off, kind)) = evs.get(next) else { break };
                    if off > n && n + 1 < frames {
                        break;
                    }
                    self.apply(kind);
                    next += 1;
                }
                self.ext_frame = [(0.0, 0.0); EXTRA_OUTPUTS.len()];
                let (l, r, al, ar, bl, br) = self.render();
                for (e, (x, y)) in self.ext.iter_mut().zip(self.ext_frame) {
                    if let [el, er, ..] = e.as_mut_slice()
                        && let (Some(a), Some(b)) = (el.get_mut(n), er.get_mut(n))
                    {
                        *a = if x.is_finite() { x } else { 0.0 };
                        *b = if y.is_finite() { y } else { 0.0 };
                    }
                }
                for (w, (x, y)) in self.work.iter_mut().zip([(l, r), (al, ar), (bl, br)]) {
                    if let [wl, wr, ..] = w.as_mut_slice()
                        && let (Some(a), Some(b)) = (wl.get_mut(k), wr.get_mut(k))
                    {
                        *a = x;
                        *b = y;
                    }
                }
            }
            // Each bus through its effects, returned into the mix; the mix through the output's.
            let [dry, bus_a, bus_b] = &mut self.work;
            let (fx_a, rest) = self.fx.split_at_mut(FX_PER_BUS);
            let (fx_b, fx_out) = rest.split_at_mut(FX_PER_BUS);
            run_effects(fx_a, bus_a, len);
            run_effects(fx_b, bus_b, len);
            if let ([dl, dr, ..], [al, ar, ..], [bl, br, ..]) = (dry.as_mut_slice(), bus_a.as_slice(), bus_b.as_slice()) {
                for k in 0..len {
                    let (ga, gb) = (self.ret_a.next(), self.ret_b.next());
                    let a = (al.get(k).copied().unwrap_or(0.0) * ga, ar.get(k).copied().unwrap_or(0.0) * ga);
                    let b = (bl.get(k).copied().unwrap_or(0.0) * gb, br.get(k).copied().unwrap_or(0.0) * gb);
                    self.bus_peak[0] = self.bus_peak[0].max(a.0.abs()).max(a.1.abs());
                    self.bus_peak[1] = self.bus_peak[1].max(b.0.abs()).max(b.1.abs());
                    if let (Some(l), Some(r)) = (dl.get_mut(k), dr.get_mut(k)) {
                        *l += a.0 + b.0;
                        *r += a.1 + b.1;
                    }
                }
            }
            run_effects(fx_out, dry, len);
            if let [dl, dr, ..] = dry.as_slice() {
                for k in 0..len {
                    let g = self.level.next();
                    let (mut out_l, mut out_r) = (dl.get(k).copied().unwrap_or(0.0) * g, dr.get(k).copied().unwrap_or(0.0) * g);
                    if !(out_l.is_finite() && out_r.is_finite()) {
                        (out_l, out_r) = (0.0, 0.0);
                    }
                    let n = start + k;
                    match &mut *io {
                        [only] => {
                            if let Some(x) = only.get_mut(n) {
                                *x = (out_l + out_r) * FRAC_1_SQRT_2;
                            }
                        }
                        [left, right, rest @ ..] => {
                            if let Some(x) = left.get_mut(n) {
                                *x = out_l;
                            }
                            if let Some(x) = right.get_mut(n) {
                                *x = out_r;
                            }
                            for b in rest.iter_mut().take(ch.saturating_sub(2)) {
                                if let Some(x) = b.get_mut(n) {
                                    *x = 0.0;
                                }
                            }
                        }
                        [] => {}
                    }
                }
            }
            start += len;
        }
        for &(_, kind) in evs.iter().take(count).skip(next) {
            self.apply(kind);
        }
    }

    fn extra_outputs(&self) -> Vec<String> {
        EXTRA_OUTPUTS.iter().map(|s| (*s).to_string()).collect()
    }

    fn set_outputs_taken(&mut self, mask: u32) {
        self.taken = mask;
    }

    fn read_output(&mut self, index: usize, out: &mut [Vec<f32>], frames: usize) -> bool {
        let Some(src) = self.ext.get(index) else { return false };
        for (o, c) in out.iter_mut().zip(src.iter()) {
            for (d, s) in o.iter_mut().zip(c.iter().chain(std::iter::repeat(&0.0))).take(frames) {
                *d = *s;
            }
        }
        true
    }

    fn set_transport(&mut self, transport: &crate::Transport) {
        for fx in self.fx.iter_mut().flatten() {
            fx.set_transport(transport);
        }
    }

    fn set_offline(&mut self, offline: bool) {
        for fx in self.fx.iter_mut().flatten() {
            fx.set_offline(offline);
        }
    }

    fn set_child(&mut self, slot: usize, child: Option<Box<dyn Plugin>>) -> Option<Box<dyn Plugin>> {
        match self.fx.get_mut(slot) {
            Some(at) => std::mem::replace(at, child),
            None => child,
        }
    }

    fn child_mut(&mut self, slot: usize) -> Option<&mut (dyn Plugin + 'static)> {
        self.fx.get_mut(slot)?.as_deref_mut()
    }

    fn tail_samples(&self) -> usize {
        // The longest a hit rings: its attack and hold, then its decay (a time to -60 dB) on to the
        // -80 dB where a voice stops, made longer by the longest decay a note variant playing the
        // pad gives it; later by its own timing humanize and its stacks' delays.
        let longest = (0..PADS)
            .map(|pad| {
                let stretch = (0..VARIANTS).filter(|v| self.var_pad(*v) == Some(pad)).map(|v| self.vv(v, VarParam::Decay)).fold(100.0f32, f32::max);
                let decay = self.pv(pad, PadParam::Decay) * stretch / 100.0 * (OFF_DB / 60.0);
                let late = self.pv(pad, PadParam::HumTiming) + self.pv(pad, PadParam::Stack1Ms).max(self.pv(pad, PadParam::Stack2Ms));
                self.pv(pad, PadParam::Attack) + self.pv(pad, PadParam::Hold) + decay + late
            })
            .fold(0.0, f32::max);
        // A bus effect (a reverb, a delay) rings on after the pads.
        let fx = self.fx.iter().flatten().map(|f| f.tail_samples()).max().unwrap_or(0);
        (ms_to_samples(longest + 50.0, self.sr) as usize).saturating_add(fx)
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.events.push(offset, EventKind::On(note, velocity));
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.events.push(offset, EventKind::Off(note));
    }

    fn all_notes_off(&mut self) {
        self.events.push(0, EventKind::AllOff);
    }

    fn set_asset(&mut self, key: &str, asset: Option<Arc<dyn SampleSource>>) -> bool {
        let Some((pad, layer, robin)) = parse_sample_key(key) else { return false };
        let Some(slot) = self.samples.get_mut(Self::slot(pad, layer, robin)) else { return false };
        let old = std::mem::replace(slot, asset);
        for v in self.voices.iter_mut().filter(|v| v.active && v.pad == pad && v.sample == Some((layer, robin))) {
            v.active = false;
        }
        if let Some(old) = old {
            if self.released.len() < self.released.capacity() {
                self.released.push(old);
            } else {
                // The host stopped collecting: keep the last reference out of the audio thread's
                // way by leaking it rather than freeing here (never happens with a working host).
                std::mem::forget(old);
            }
        }
        true
    }

    fn take_released_asset(&mut self) -> Option<Arc<dyn SampleSource>> {
        self.released.pop()
    }

    /// The pads' and buses' peaks of the last block (see [`unpack_levels`]).
    fn readouts(&self, out: &mut [f32; 8]) {
        let level = |i: usize| {
            level_code(if i < PADS { self.pad_peak.get(i).copied().unwrap_or(0.0) } else { self.bus_peak.get(i - PADS).copied().unwrap_or(0.0) })
        };
        for (i, slot) in out.iter_mut().enumerate() {
            let at = i * PER_SLOT;
            *slot = ((level(at) << 16) | (level(at + 1) << 8) | level(at + 2)) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SampleBuffer;

    const SR: f32 = 48_000.0;

    fn juke() -> Juke {
        let mut j = Juke::new();
        j.prepare(SR, 512, 2);
        j
    }

    /// Runs `frames` frames in 512-frame blocks, `hits` (offset in the whole run, note, velocity)
    /// delivered in their blocks; returns (left, right).
    fn run(j: &mut Juke, frames: usize, hits: &[(usize, u8, u8)]) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (Vec::new(), Vec::new());
        let mut at = 0;
        while at < frames {
            let n = 512.min(frames - at);
            for &(off, note, vel) in hits {
                if (at..at + n).contains(&off) {
                    j.note_on(off - at, note, vel);
                }
            }
            let mut io = vec![vec![0.0; n]; 2];
            j.process(&mut io, n);
            l.extend_from_slice(&io[0]);
            r.extend_from_slice(&io[1]);
            at += n;
        }
        (l, r)
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    fn set(j: &mut Juke, id: &str, v: f32) {
        assert!(j.set_param(id, v), "{id}");
    }

    fn click(len: usize, value: f32) -> Arc<dyn SampleSource> {
        let mut x = vec![0.0; len];
        if let Some(s) = x.first_mut() {
            *s = value;
        }
        Arc::new(SampleBuffer { sample_rate: SR, channels: vec![x] })
    }

    fn onsets(x: &[f32], threshold: f32) -> Vec<usize> {
        let mut out = Vec::new();
        let mut quiet = true;
        for (i, v) in x.iter().enumerate() {
            if v.abs() > threshold && quiet {
                out.push(i);
                quiet = false;
            } else if v.abs() < threshold * 0.1 {
                quiet = true;
            }
        }
        out
    }

    #[test]
    fn every_default_pad_sounds_and_ends() {
        for pad in 0..PADS {
            let mut j = juke();
            let note = j.pv(pad, PadParam::Note) as u8;
            let (l, r) = run(&mut j, 48_000 * 8, &[(0, note, 110)]);
            let mix: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a + b).collect();
            assert!(peak(&mix[..4800]) > 0.01, "pad {} (note {note}) is silent", pad + 1);
            assert!(peak(&mix[48_000 * 7..]) < 1e-5, "pad {} rings on", pad + 1);
            assert!(mix.iter().all(|v| v.is_finite() && v.abs() < 4.0));
        }
    }

    /// Bug 26 of the MIDI writing parity list: a stolen voice stopped dead (a click); it now
    /// fades out over a few milliseconds.
    #[test]
    fn a_stolen_voice_fades_instead_of_clicking() {
        let mut j = juke();
        let mut hits: Vec<(usize, u8, u8)> = (0..VOICES).map(|i| (i * 7, 36, 127)).collect();
        // every voice busy with a kick when a quiet hat takes the oldest one
        hits.push((2400, 42, 1));
        let (l, _) = run(&mut j, 2600, &hits);
        let slope = l[2300..2399].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        let jump = l[2399..2410].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(jump < 2.0 * slope + 1e-3, "a step of {jump} against the kicks' own {slope}");
    }

    #[test]
    fn the_closed_hat_chokes_the_open_hat() {
        let mut free = juke();
        let (open, _) = run(&mut free, 24_000, &[(0, 46, 110)]);
        let mut choked = juke();
        let (cut, _) = run(&mut choked, 24_000, &[(0, 46, 110), (4800, 42, 1)]);
        // A velocity-1 closed hat is quiet; past its own short life, only the open hat could sound.
        assert!(peak(&open[12_000..]) > 1e-3, "the open hat rings");
        assert!(peak(&cut[12_000..]) < 1e-5, "cut by its group");
    }

    #[test]
    fn samples_pick_their_velocity_layer_and_round_robin() {
        let mut j = juke();
        set(&mut j, "p1_source", 0.0);
        set(&mut j, "p1_velocity", 0.0);
        assert!(j.set_asset("p1.v1.r1", Some(click(100, 0.25))));
        assert!(j.set_asset("p1.v2.r1", Some(click(100, 0.5))));
        assert!(j.set_asset("p1.v2.r2", Some(click(100, 0.75))));
        let level = |j: &mut Juke, vel: u8| {
            let (l, r) = run(j, 600, &[(0, 36, vel)]);
            l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()))
        };
        let soft = level(&mut j, 20);
        let hard1 = level(&mut j, 120);
        let hard2 = level(&mut j, 120);
        let hard3 = level(&mut j, 120);
        let g = db_to_gain(-6.0) * std::f32::consts::FRAC_1_SQRT_2;
        assert!((soft - 0.25 * g).abs() < 1e-3, "soft layer {soft}");
        assert!(
            (hard1 - 0.5 * g).abs() < 1e-3 && (hard2 - 0.75 * g).abs() < 1e-3 && (hard3 - 0.5 * g).abs() < 1e-3,
            "round-robin {hard1} {hard2} {hard3}"
        );
    }

    #[test]
    fn a_replaced_sample_goes_back_to_the_host() {
        let mut j = juke();
        let a = click(10, 1.0);
        assert!(j.set_asset("p2.v1.r1", Some(Arc::clone(&a))));
        assert!(j.set_asset("p2.v1.r1", Some(click(10, 0.5))));
        assert!(j.set_asset("p2.v1.r1", None));
        assert_eq!(j.take_released_asset().is_some() as u8 + j.take_released_asset().is_some() as u8, 2);
        assert!(j.take_released_asset().is_none());
        for bad in ["p0.v1.r1", "p17.v1.r1", "p1.v5.r1", "p1.v1.r5", "p1.v1", "x1.v1.r1", "p1.v1.r1.x", "ref0"] {
            assert!(!j.set_asset(bad, None), "{bad}");
        }
    }

    /// Doc 07's instrument rows: a stereo pad keeps its two sides (it was summed to mono), panned
    /// as a balance; a mono pad is placed as before.
    #[test]
    fn a_stereo_pad_stays_stereo() {
        let g = db_to_gain(-6.0) * std::f32::consts::FRAC_1_SQRT_2;
        let play = |left: f32, right: f32| {
            let mut j = juke();
            set(&mut j, "p1_source", 0.0);
            set(&mut j, "p1_decay", 2000.0);
            let wide: Arc<dyn SampleSource> = Arc::new(SampleBuffer { sample_rate: SR, channels: vec![vec![left; 200], vec![right; 200]] });
            assert!(j.set_asset("p1.v1.r1", Some(wide)));
            let (l, r) = run(&mut j, 100, &[(0, 36, 127)]);
            (l[50], r[50])
        };
        let (l, r) = play(0.5, -0.25);
        assert!((l - 0.5 * g).abs() < 0.01 && (r + 0.25 * g).abs() < 0.01, "{l} {r}");
        // dual mono plays as the mono pad did
        let (l, r) = play(0.5, 0.5);
        assert!((l - 0.5 * g).abs() < 0.01 && (r - 0.5 * g).abs() < 0.01, "{l} {r}");
    }

    /// A pad pitched up an octave reads its sample band-limited: a tone near the top of the sample
    /// does not fold back under the output's Nyquist.
    #[test]
    fn a_pitched_up_pad_does_not_alias() {
        let mut j = juke();
        set(&mut j, "p1_source", 0.0);
        set(&mut j, "p1_decay", 5000.0);
        set(&mut j, "p1_tune", 12.0);
        // 0.4 of the sample rate: an octave up, 0.8, folding to 0.2 of it
        let tone: Vec<f32> = (0..20_000).map(|i| (std::f32::consts::TAU * 0.4 * i as f32).sin() * 0.5).collect();
        assert!(j.set_asset("p1.v1.r1", Some(Arc::new(SampleBuffer { sample_rate: SR, channels: vec![tone] }))));
        let (l, _) = run(&mut j, 4000, &[(0, 36, 127)]);
        assert!(peak(&l[500..4000]) < 1e-3, "folded back at {}", peak(&l[500..4000]));
    }

    /// Doc 07 bug 30: the tail covers a note variant's longer decay, down to where a voice stops.
    #[test]
    fn the_tail_covers_a_variants_decay() {
        let mut j = juke();
        set(&mut j, "p1_decay", 1000.0);
        let plain = j.tail_samples();
        assert!(plain as f32 >= SR * 80.0 / 60.0, "to -80 dB: {plain}");
        set(&mut j, "var1_note", 60.0);
        set(&mut j, "var1_pad", 0.0);
        set(&mut j, "var1_decay", 400.0);
        let long = j.tail_samples();
        assert!(long as f32 >= SR * 4.0 * 80.0 / 60.0, "{long}");
        // the voice really rings past the pad's own tail, and not past the reported one
        set(&mut j, "p1_source", 1.0);
        let (l, _) = run(&mut j, long + 4096, &[(0, 60, 127)]);
        let last = l.iter().rposition(|v| v.abs() > 0.0).unwrap_or(0);
        assert!(last > plain && last <= long, "{last} within {plain}..{long}");
    }

    #[test]
    fn stacks_fire_after_their_delay() {
        let mut j = juke();
        set(&mut j, "p3_source", 0.0);
        set(&mut j, "p4_source", 0.0);
        assert!(j.set_asset("p3.v1.r1", Some(click(10, 1.0))));
        assert!(j.set_asset("p4.v1.r1", Some(click(10, 1.0))));
        set(&mut j, "p3_stack1", 4.0); // pad 4
        set(&mut j, "p3_stack1_ms", 10.0);
        let (l, _) = run(&mut j, 4800, &[(100, 38, 127)]);
        assert_eq!(onsets(&l, 0.01), vec![100, 100 + 480], "the snare, then its stacked pad 10 ms later");
    }

    #[test]
    fn mute_solo_and_gate() {
        let mut j = juke();
        set(&mut j, "p1_mute", 1.0);
        let (l, _) = run(&mut j, 4800, &[(0, 36, 120)]);
        assert_eq!(peak(&l), 0.0, "a muted pad is silent");
        let mut j = juke();
        set(&mut j, "p3_solo", 1.0);
        let (l, _) = run(&mut j, 4800, &[(0, 36, 120)]);
        assert_eq!(peak(&l), 0.0, "only the soloed pad plays");
        let (l, _) = run(&mut j, 4800, &[(0, 38, 120)]);
        assert!(peak(&l) > 0.01);

        // Gate: a note-off ends a long hit.
        let mut j = juke();
        set(&mut j, "p11_mode", 1.0);
        j.note_on(0, 49, 120);
        let mut io = vec![vec![0.0; 4800]; 2];
        j.process(&mut io, 4800);
        j.note_off(0, 49);
        let mut io = vec![vec![0.0; 9600]; 2];
        j.process(&mut io, 9600);
        assert!(peak(&io[0][4800..]) < 1e-5, "released within 100 ms");
    }

    #[test]
    fn pan_and_mono_fold_down() {
        let mut j = juke();
        set(&mut j, "p1_pan", -100.0);
        let (l, r) = run(&mut j, 4800, &[(0, 36, 120)]);
        assert!(peak(&l) > 0.01 && peak(&r) < 1e-6, "hard left");
        let mut j = Juke::new();
        j.prepare(SR, 512, 1);
        j.note_on(0, 36, 120);
        let mut io = vec![vec![0.0; 4800]];
        j.process(&mut io, 4800);
        assert!(peak(&io[0]) > 0.01);
    }

    #[test]
    fn sends_return_through_the_buses() {
        let dry = {
            let mut j = juke();
            set(&mut j, "p1_source", 0.0);
            assert!(j.set_asset("p1.v1.r1", Some(click(10, 1.0))));
            peak(&run(&mut j, 100, &[(0, 36, 127)]).0)
        };
        let mut j = juke();
        set(&mut j, "p1_source", 0.0);
        set(&mut j, "p1_send_a", 100.0);
        set(&mut j, "return_a", 0.0);
        assert!(j.set_asset("p1.v1.r1", Some(click(10, 1.0))));
        // Let the return's 20 ms glide settle before the hit.
        let wet = peak(&run(&mut j, 4900, &[(4800, 36, 127)]).0[4800..]);
        assert!((wet / dry - 2.0).abs() < 0.01, "dry plus a full send at unity: {}", wet / dry);
    }

    #[test]
    fn a_pads_trim_adds_to_its_level() {
        let hit = |trim: f32| {
            let mut j = juke();
            set(&mut j, "p1_source", 0.0);
            set(&mut j, "p1_trim", trim);
            assert!(j.set_asset("p1.v1.r1", Some(click(10, 1.0))));
            peak(&run(&mut j, 100, &[(0, 36, 127)]).0)
        };
        let (flat, up) = (hit(0.0), hit(6.0206));
        assert!((up / flat - 2.0).abs() < 0.01, "+6 dB of trim doubles the pad: {}", up / flat);
    }

    #[test]
    fn a_note_variant_plays_its_pad_with_its_own_offsets() {
        let hit = |note: u8, level: f32, tune: f32| {
            let mut j = juke();
            set(&mut j, "p1_source", 0.0);
            // A steady 200-frame sample: its length shows the pitch.
            let steady: Arc<dyn SampleSource> = Arc::new(SampleBuffer { sample_rate: SR, channels: vec![vec![0.5; 200]] });
            assert!(j.set_asset("p1.v1.r1", Some(steady)));
            set(&mut j, "p1_decay", 2000.0);
            set(&mut j, "var1_note", 60.0);
            set(&mut j, "var1_pad", 0.0);
            set(&mut j, "var1_level", level);
            set(&mut j, "var1_tune", tune);
            let out = run(&mut j, 400, &[(0, note, 127)]).0;
            // Frames until the click has played out: a pitch up shortens it.
            let last = out.iter().rposition(|x| x.abs() > 1e-4).unwrap_or(0);
            (peak(&out), last)
        };
        let (pad, pad_len) = hit(36, 0.0, 0.0);
        let (same, _) = hit(60, 0.0, 0.0);
        assert!((same / pad - 1.0).abs() < 0.01, "a variant with no offsets is its pad: {same} {pad}");
        let (down, _) = hit(60, -6.0206, 0.0);
        assert!((down / pad - 0.5).abs() < 0.01, "-6 dB: {}", down / pad);
        let (_, up_len) = hit(60, 0.0, 12.0);
        assert!((up_len as f32) < pad_len as f32 * 0.6, "an octave up plays in half the time: {up_len} vs {pad_len}");
        // Off (note -1), or a note it is not on: silence.
        let (none, _) = hit(61, 0.0, 0.0);
        assert_eq!(none, 0.0);
    }

    #[test]
    fn a_pads_own_humanize_varies_its_hits_and_leaves_the_others() {
        // Eight clicks on pad 1 (level and timing humanize) and on pad 2 (none).
        let hits = |pad_note: u8, hum: bool| {
            let mut j = juke();
            for p in ["p1", "p2"] {
                set(&mut j, &format!("{p}_source"), 0.0);
                assert!(j.set_asset(&format!("{p}.v1.r1"), Some(click(10, 1.0))));
            }
            if hum {
                set(&mut j, "p1_hum_level", 6.0);
                set(&mut j, "p1_hum_timing", 10.0);
            }
            let events: Vec<_> = (0..8).map(|k| (k * 4800, pad_note, 127)).collect();
            let out = run(&mut j, 8 * 4800, &events).0;
            let peaks: Vec<f32> = (0..8).map(|k| peak(&out[k * 4800..(k + 1) * 4800])).collect();
            let late: Vec<usize> = (0..8).map(|k| onsets(&out[k * 4800..(k + 1) * 4800], 0.01).first().copied().unwrap_or(0)).collect();
            (peaks, late)
        };
        let (flat, on_time) = hits(36, false);
        assert!(flat.windows(2).all(|w| (w[0] - w[1]).abs() < 1e-6), "no humanize: every hit alike");
        assert!(on_time.iter().all(|&l| l == 0));
        let (varied, late) = hits(36, true);
        assert!(varied.iter().any(|p| (p - flat[0]).abs() > 0.05), "level humanize varies the hits: {varied:?}");
        assert!(late.iter().any(|&l| l > 0) && late.iter().all(|&l| l <= 480 + 1), "up to 10 ms late: {late:?}");
        // Pad 2 has none of pad 1's.
        let (other, other_late) = hits(37, true);
        assert!(other.windows(2).all(|w| (w[0] - w[1]).abs() < 1e-6) && other_late.iter().all(|&l| l == 0));
    }

    #[test]
    fn bus_effects_shape_their_bus_and_the_output() {
        let gain = |db: f32| {
            let mut g = crate::create("gain").unwrap();
            g.prepare(SR, 512, 2);
            g.set_param("gain", db);
            g
        };
        let hit = |j: &mut Juke| peak(&run(j, 4900, &[(4800, 36, 127)]).0[4800..]);
        let setup = || {
            let mut j = juke();
            set(&mut j, "p1_source", 0.0);
            set(&mut j, "p1_send_a", 100.0);
            set(&mut j, "return_a", 0.0);
            assert!(j.set_asset("p1.v1.r1", Some(click(10, 1.0))));
            j
        };
        let mut j = setup();
        let plain = hit(&mut j);
        // Bus A's effect doubles the bus: dry + 2 × send = 3 × dry, against 2 × dry before.
        let mut j = setup();
        assert!(j.set_child(0, Some(gain(6.0206))).is_none());
        let louder = hit(&mut j);
        assert!((louder / plain - 1.5).abs() < 0.02, "bus effect: {}", louder / plain);
        // An output effect takes the whole kit.
        let mut j = setup();
        assert!(j.set_child(FX_SLOTS - 1, Some(gain(-6.0206))).is_none());
        assert!((hit(&mut j) / plain - 0.5).abs() < 0.02);
        // Its parameters reach it; emptying the slot hands it back; a slot out of range refuses.
        assert!(j.child_mut(FX_SLOTS - 1).is_some_and(|c| c.set_param("gain", 0.0)));
        assert!(j.set_child(FX_SLOTS - 1, None).is_some());
        assert!(j.set_child(FX_SLOTS, Some(gain(0.0))).is_some(), "no such slot: the child comes back");
        assert!(j.child_mut(0).is_none());
    }

    /// A pad set to an output plays there while the host takes it, and on the main output while
    /// it does not; the other pads stay on the main output.
    #[test]
    fn a_pad_plays_on_its_own_output_when_it_is_taken() {
        let mut j = juke();
        assert_eq!(j.extra_outputs().len(), 7);
        // Pad 1 (kick, note 36) to Out 3; pad 2 (note 38) stays on the main output.
        set(&mut j, "p1_output", 2.0);
        let hits = |j: &mut Juke, note: u8| {
            j.note_on(0, note, 120);
            let mut io = vec![vec![0.0; 512]; 2];
            j.process(&mut io, 512);
            let mut out = vec![vec![0.0; 512]; 2];
            assert!(j.read_output(1, &mut out, 512));
            j.all_notes_off();
            j.reset();
            (peak(&io[0]), peak(&out[0]))
        };
        let (main, out3) = hits(&mut j, 36);
        assert!(main > 0.01 && out3 == 0.0, "not taken: on the main output ({main}, {out3})");
        j.set_outputs_taken(0b10);
        let (main, out3) = hits(&mut j, 36);
        assert!(main == 0.0 && out3 > 0.01, "taken: on Out 3 alone ({main}, {out3})");
        let (main, out3) = hits(&mut j, 38);
        assert!(main > 0.01 && out3 == 0.0, "another pad stays on the main output");
        let mut out = vec![vec![0.0; 4]; 2];
        assert!(!j.read_output(7, &mut out, 4), "no eighth extra output");
    }

    #[test]
    fn processing_keeps_its_buffers() {
        let mut j = juke();
        for pad in 1..=PADS {
            assert!(j.set_asset(&sample_key(pad - 1, 0, 0), Some(click(4800, 0.5))));
        }
        let samples = (j.samples.as_ptr(), j.samples.capacity());
        let released = (j.released.as_ptr(), j.released.capacity());
        let mut io = vec![vec![0.0; 256]; 2];
        for blk in 0..1000usize {
            j.note_on(blk % 256, [36u8, 38, 42, 46, 49][blk % 5], 100);
            j.set_param("p1_source", (blk % 3) as f32);
            j.set_param("humanize", (blk % 100) as f32);
            j.process(&mut io, 256);
            if blk % 50 == 0 {
                j.reset();
            }
        }
        assert_eq!(samples, (j.samples.as_ptr(), j.samples.capacity()));
        assert_eq!(released, (j.released.as_ptr(), j.released.capacity()));
        assert!(io.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn pad_levels_reach_the_readouts() {
        let mut j = juke();
        let mut io = vec![vec![0.0; 2400]; 2];
        j.note_on(0, 38, 120);
        j.process(&mut io, 2400);
        let mut r = [f32::NAN; 8];
        j.readouts(&mut r);
        let (levels, buses) = unpack_levels(&r);
        assert!(levels[2] > 0.05, "the snare (pad 3) shows: {levels:?}");
        assert!(levels.iter().enumerate().all(|(i, &l)| i == 2 || l == 0.0), "only the snare: {levels:?}");
        assert_eq!(buses, [0.0; 2], "no sends, no bus level");
        assert_eq!(unpack_levels(&[f32::NAN, -1.0, 1e30, 0.0, 0.0, 0.0, 0.0, 0.0]), ([0.0; PADS], [0.0; 2]));
        // A send lights its bus.
        j.set_param("p3_send_b", 100.0);
        j.note_on(0, 38, 120);
        j.process(&mut io, 2400);
        j.readouts(&mut r);
        let (_, buses) = unpack_levels(&r);
        assert!(buses[1] > 0.01 && buses[0] == 0.0, "{buses:?}");
        // The codes keep a level within a third of a dB.
        for db in [-60.0f32, -24.0, -6.0, -0.5] {
            let x = 10f32.powf(db / 20.0);
            let back = 20.0 * code_level(level_code(x)).log10();
            assert!((back - db).abs() < 0.3, "{db} -> {back}");
        }
        assert_eq!(level_code(1.0e-5), 0);
    }

    #[test]
    fn sample_keys_round_trip() {
        for pad in 0..PADS {
            for layer in 0..LAYERS {
                for robin in 0..ROBINS {
                    assert_eq!(parse_sample_key(&sample_key(pad, layer, robin)), Some((pad, layer, robin)));
                }
            }
        }
    }

    #[test]
    fn humanize_is_repeatable() {
        let render = || {
            let mut j = juke();
            set(&mut j, "humanize", 100.0);
            run(&mut j, 9600, &[(0, 38, 100), (4800, 38, 100)]).0
        };
        assert_eq!(render(), render());
    }
}
