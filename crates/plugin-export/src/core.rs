//! The format-agnostic plug-in shell: what the VST3 and CLAP modules share.
//!
//! - [`Shared`]: one instance's parameter values as atomics, readable and writable from any
//!   thread (the host's UI/main thread asks for values and text while the audio thread runs),
//!   with value ↔ normalized ↔ text conversions and the versioned state blob.
//! - [`Engine`]: the audio-thread side, wrapping one `soundcraft_dsp` plug-in. The format modules
//!   stage a block's input (and sidechain key) into it, queue the block's parameter changes with
//!   their sample offsets, run it, and copy its output back. Everything it needs is allocated in
//!   [`Engine::activate`]; [`Engine::run`] never allocates, locks or panics, and processes under
//!   flush-to-zero exactly as FreeDAWm's own audio threads do (`soundcraft_sysmem::FlushDenormals`).
//!
//! The engines take no timed parameter changes themselves (`Plugin::set_param_at` is false for
//! every exported engine), so a change in the middle of a block splits the block there: the part before runs
//! with the old value, the rest with the new one (sample-accurate automation).

use crate::Export;
use crate::assets::{self, Loaded};
use soundcraft_dsp::analysis::Analysis;
use soundcraft_dsp::{MidiOut, MidiOutEvent, ParamInfo, Plugin, PluginInfo, SampleSource, Taper, Transport, Unit};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// Most channels on a main or sidechain bus (mono or stereo).
pub const MAX_CHANNELS: usize = 2;
/// Most parameter changes one block queues; more are dropped (hosts send far fewer).
pub const MAX_EVENTS: usize = 4096;
/// The largest block a host may announce (larger announcements are clamped to this and the
/// format modules split longer blocks).
pub const MAX_BLOCK: usize = 16_384;

/// The state blob's magic and its current version. Version 1: magic, version (u32), engine id
/// (u8 length + bytes), parameter count (u32), per parameter its `soundcraft_dsp` id (u8 length +
/// bytes) and value (f32), then the engine's own state (u32 length + bytes; empty when it keeps
/// none beyond its parameters). Little-endian throughout. A newer version is refused.
pub const STATE_MAGIC: &[u8; 4] = b"FDWM";
pub const STATE_VERSION: u32 = 1;
/// The largest state blob read (hostile input).
const MAX_STATE: usize = 16 << 20;
/// The editor's part of the state, after the engine's own state: magic, then (u32 length +
/// bytes) the preset name, the editor's stored state (base64, as FreeDAWm keeps a module's
/// `state`; empty for none), and the derived-parameter memory (u32 count, per entry its key and
/// f32 value). Builds that predate it ignore trailing bytes; a blob without it loads as "no
/// preset, no editor state".
pub const UI_MAGIC: &[u8; 4] = b"FDUI";

/// After the editor's trailer: the files loaded for the engine (Amp's impulse responses), as a
/// count and (asset key, path) pairs of long strings. A trailer without it (an older build's)
/// loads as "no files".
pub const ASSETS_MAGIC: &[u8; 4] = b"FDAS";

/// What the editor keeps about the module beyond its parameters, as FreeDAWm keeps it on the
/// module (`Insert::preset`, `Insert::state`, `Insert::memory`), saved with the plug-in's state.
/// Only the host's main/UI thread touches it (never the audio thread).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiMemory {
    /// The preset name the editor's header shows.
    pub preset: String,
    /// The editor's stored state (`uiState` JSON, base64), if any.
    pub state: Option<String>,
    /// The derived-parameter memory (Dist's per-circuit knobs).
    pub memory: BTreeMap<String, f32>,
    /// Files the engine works from, by asset key (Amp's impulse response per amp: `ir0`..), as
    /// FreeDAWm keeps them on the module (`Insert::assets`); loaded again with the state.
    pub assets: BTreeMap<String, String>,
}

/// Files loaded for the engine ([`Shared::set_user_asset`]): made ready on the main thread,
/// swapped in by the audio thread before its next block.
#[derive(Default)]
struct UserAssets {
    /// Waiting for the audio thread (it reads them, never drops them). `None` empties an
    /// instrument's slot (a cleared sample).
    pending: Vec<(String, Option<Arc<dyn SampleSource>>)>,
    /// What the engine was last handed, per key, and every asset it was handed since the last
    /// activation: kept alive here, so the audio thread never frees one.
    current: BTreeMap<String, Arc<dyn SampleSource>>,
    retired: Vec<Arc<dyn SampleSource>>,
}

/// The live values an editor shows, published by the audio thread after every block (atomics:
/// no lock, no allocation) and read by the editor: what FreeDAWm's own meters carry for a module
/// (`soundcraft_editors::meters::ModuleMeter`, peaks and gain reduction).
pub struct Meters {
    /// Blocks published since the instance was made (0: never ran).
    blocks: AtomicU32,
    /// Output peak per channel, the largest since the editor last took it.
    peak: [AtomicU32; 2],
    /// Gain reduction (dB), the largest since the editor last took it.
    gr_max: AtomicU32,
    /// The last block's input peak, output peak and gain reduction.
    in_peak: AtomicU32,
    out_peak: AtomicU32,
    gr: AtomicU32,
    /// The last block's `Plugin::readouts` (NaN: none).
    readouts: [AtomicU32; 8],
    /// The host tempo (BPM) of the last block.
    tempo: AtomicU32,
}

/// One reading of [`Meters`] (see there).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterReading {
    pub blocks: u32,
    pub peak: [f32; 2],
    pub gr_max: f32,
    pub in_peak: f32,
    pub out_peak: f32,
    pub gr: f32,
    pub readouts: [f32; 8],
}

fn bits(v: f32) -> u32 {
    v.to_bits()
}

fn load(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

/// A non-negative finite level (anything else is 0), whose bits order like its value.
fn level(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

impl Default for Meters {
    fn default() -> Self {
        let nan = || AtomicU32::new(bits(f32::NAN));
        Meters {
            blocks: AtomicU32::new(0),
            peak: [AtomicU32::new(0), AtomicU32::new(0)],
            gr_max: AtomicU32::new(0),
            in_peak: AtomicU32::new(0),
            out_peak: AtomicU32::new(0),
            gr: AtomicU32::new(0),
            readouts: [nan(), nan(), nan(), nan(), nan(), nan(), nan(), nan()],
            tempo: AtomicU32::new(bits(120.0)),
        }
    }
}

impl Meters {
    /// Audio thread: one block's values. Levels are clamped to finite non-negative values, a
    /// readout that is not finite is NaN.
    fn publish(&self, in_peak: f32, out: [f32; 2], gr: f32, readouts: &[f32; 8]) {
        let (in_peak, gr) = (level(in_peak), level(gr));
        for (slot, v) in self.peak.iter().zip(out) {
            slot.fetch_max(bits(level(v)), Ordering::Relaxed);
        }
        self.gr_max.fetch_max(bits(gr), Ordering::Relaxed);
        self.in_peak.store(bits(in_peak), Ordering::Relaxed);
        self.out_peak.store(bits(level(out[0]).max(level(out[1]))), Ordering::Relaxed);
        self.gr.store(bits(gr), Ordering::Relaxed);
        for (slot, v) in self.readouts.iter().zip(readouts) {
            slot.store(bits(if v.is_finite() { *v } else { f32::NAN }), Ordering::Relaxed);
        }
        self.blocks.fetch_add(1, Ordering::Release);
    }

    /// The editor's reading: the running maxima are taken (reset to 0), the rest is the last
    /// block's.
    pub fn take(&self) -> MeterReading {
        MeterReading {
            blocks: self.blocks.load(Ordering::Acquire),
            peak: [f32::from_bits(self.peak[0].swap(0, Ordering::Relaxed)), f32::from_bits(self.peak[1].swap(0, Ordering::Relaxed))],
            gr_max: f32::from_bits(self.gr_max.swap(0, Ordering::Relaxed)),
            in_peak: load(&self.in_peak),
            out_peak: load(&self.out_peak),
            gr: load(&self.gr),
            readouts: std::array::from_fn(|i| self.readouts.get(i).map_or(f32::NAN, load)),
        }
    }

    /// The host tempo of the last block (120 before any).
    pub fn tempo(&self) -> f32 {
        let t = load(&self.tempo);
        if t.is_finite() && t > 0.0 { t } else { 120.0 }
    }
}

/// What an editor sends the host: a parameter edit's begin, a value, or its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Begin,
    Value,
    End,
}

/// A fixed-size single-producer single-consumer queue of parameter edits from the editor (the
/// host's UI thread) to whoever tells the host about them (CLAP: `params.flush` or `process`,
/// which may run on the audio thread). Lock-free and allocation-free on both sides: each edit is
/// one `u64` (kind, parameter index, value bits). A full queue drops the edit (the value itself
/// still reaches the engine through [`Shared::set_from_outside`]).
pub struct EditQueue {
    slots: Box<[AtomicU64]>,
    /// Next slot to read (consumer) and to write (producer), unwrapped.
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl EditQueue {
    pub fn new(capacity: usize) -> EditQueue {
        EditQueue { slots: (0..capacity.max(2)).map(|_| AtomicU64::new(0)).collect(), head: AtomicUsize::new(0), tail: AtomicUsize::new(0) }
    }

    /// Producer: queues an edit; `false` when the queue is full.
    pub fn push(&self, kind: EditKind, index: usize, value: f32) -> bool {
        let Ok(index) = u32::try_from(index) else { return false };
        if index >= 1 << 30 {
            return false;
        }
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= self.slots.len() {
            return false;
        }
        let k: u64 = match kind {
            EditKind::Begin => 1,
            EditKind::Value => 2,
            EditKind::End => 3,
        };
        let word = (k << 62) | (u64::from(index) << 32) | u64::from(value.to_bits());
        if let Some(slot) = self.slots.get(tail % self.slots.len()) {
            slot.store(word, Ordering::Relaxed);
        }
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        true
    }

    /// Consumer: the oldest edit, if any.
    pub fn pop(&self) -> Option<(EditKind, usize, f32)> {
        let head = self.head.load(Ordering::Relaxed);
        if head == self.tail.load(Ordering::Acquire) {
            return None;
        }
        let word = self.slots.get(head % self.slots.len()).map_or(0, |s| s.load(Ordering::Relaxed));
        self.head.store(head.wrapping_add(1), Ordering::Release);
        let kind = match word >> 62 {
            1 => EditKind::Begin,
            2 => EditKind::Value,
            _ => EditKind::End,
        };
        Some((kind, ((word >> 32) & 0x3FFF_FFFF) as usize, f32::from_bits(word as u32)))
    }

    pub fn is_empty(&self) -> bool {
        self.head.load(Ordering::Acquire) == self.tail.load(Ordering::Acquire)
    }
}

/// Most extra stereo outputs an instrument offers (Juke has seven).
pub const MAX_EXTRA_OUTPUTS: usize = 15;
/// Most MIDI events one host block carries out of the plug-in (Shale's note per hit); more are
/// dropped.
pub const MAX_MIDI_OUT: usize = 1024;

/// What the engine keeps beside its parameters, worked out for it off the audio thread
/// (`soundcraft_dsp::prepare_state`: CleanQ's ceiling, CopyQ's target and source) and handed over
/// between blocks (`Plugin::set_prepared_state`, which copies and never allocates).
#[derive(Default)]
pub(crate) struct Prepared {
    data: Vec<f64>,
    /// Not yet handed to the engine.
    pub(crate) fresh: bool,
}

/// One instance's parameters, shared between the host's threads.
pub struct Shared {
    pub export: &'static Export,
    pub info: &'static PluginInfo,
    /// Plain values (`f32` bits), index order of `info.params`.
    values: Box<[AtomicU32]>,
    /// Parameter ids by index ([`crate::ids::param_id`]).
    ids: Box<[u32]>,
    /// `(id, index)` sorted by id.
    by_id: Box<[(u32, usize)]>,
    /// Bumped whenever values change from outside the audio thread (state load, CLAP flush while
    /// inactive): the engine then re-reads every value.
    generation: AtomicU32,
    latency: AtomicU32,
    tail: AtomicU32,
    active: AtomicBool,
    /// Channels the engine runs (1 or 2), set at activation.
    channels: AtomicU32,
    /// The sample rate of the last activation (f32 bits).
    sample_rate: AtomicU32,
    /// The live values for the editor.
    pub meters: Meters,
    /// The engine's analysis streams (spectrum, scope, live values), replaced at activation.
    analysis: Mutex<Option<Arc<Analysis>>>,
    /// The editor's part of the state (main/UI thread only).
    ui: Mutex<UiMemory>,
    /// Loaded files for the engine (see [`UserAssets`]); `assets_fresh` while some wait.
    user_assets: Mutex<UserAssets>,
    assets_fresh: AtomicBool,
    /// An instrument's loaded samples by key, with what its window shows of them.
    loaded: Mutex<BTreeMap<String, Loaded>>,
    /// What the last background load said (for the editor), and loads still running.
    load_note: Mutex<Option<String>>,
    loading: AtomicUsize,
    /// This instance (for the loader threads).
    me: Weak<Shared>,
    /// Edits from the editor for the host (CLAP output events).
    pub edits: EditQueue,
    /// The engine's own state (`Plugin::save_state` / `load_state`; empty: the engine's
    /// default). CleanQ and CopyQ keep one: as in FreeDAWm, where the session's copy is the source
    /// of truth and the engine only takes it in, the shell's copy here is what is saved, and what
    /// a new engine is given at activation. Main thread.
    engine_state: Mutex<Vec<u8>>,
    /// The engine state made ready for the running engine (see [`Prepared`]).
    pub(crate) prepared: Mutex<Prepared>,
    /// One-off actions asked for (`Plugin::action`), bit `n` for `soundcraft_dsp::plugin_actions`
    /// entry `n`, run before the next block.
    actions: AtomicU32,
    /// An instrument's stereo outputs besides the main one (`Plugin::extra_outputs`: Juke's
    /// "Out 2" .. "Out 8"), at most [`MAX_EXTRA_OUTPUTS`].
    extra_outputs: Box<[String]>,
    /// Which extra outputs the host takes (bit `n`: output `n`): the VST3 buses it activated,
    /// every one for CLAP. A pad sent to an output not taken plays through the main one.
    outputs_taken: AtomicU32,
}

impl Shared {
    /// The shared state of a fresh instance of `export` (`None` if its engine is missing or two
    /// parameter ids collide).
    pub fn new(export: &'static Export) -> Option<Arc<Shared>> {
        let info = export.info()?;
        let ids: Box<[u32]> = info.params.iter().map(|p| crate::ids::param_id(p.id)).collect();
        let mut by_id: Vec<(u32, usize)> = ids.iter().copied().zip(0..).collect();
        by_id.sort_unstable();
        if by_id.windows(2).any(|w| w[0].0 == w[1].0) {
            return None;
        }
        let extra_outputs: Box<[String]> = match info.is_instrument {
            true => soundcraft_dsp::create(export.id)?.extra_outputs().into_iter().take(MAX_EXTRA_OUTPUTS).collect(),
            false => Box::default(),
        };
        Some(Arc::new_cyclic(|me| Shared {
            export,
            info,
            values: info.params.iter().map(|p| AtomicU32::new(p.default.to_bits())).collect(),
            ids,
            by_id: by_id.into_boxed_slice(),
            generation: AtomicU32::new(0),
            latency: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            active: AtomicBool::new(false),
            channels: AtomicU32::new(2),
            sample_rate: AtomicU32::new(48_000f32.to_bits()),
            meters: Meters::default(),
            analysis: Mutex::new(None),
            ui: Mutex::new(UiMemory::default()),
            user_assets: Mutex::new(UserAssets::default()),
            assets_fresh: AtomicBool::new(false),
            loaded: Mutex::new(BTreeMap::new()),
            load_note: Mutex::new(None),
            loading: AtomicUsize::new(0),
            me: me.clone(),
            edits: EditQueue::new(4096),
            engine_state: Mutex::new(Vec::new()),
            prepared: Mutex::new(Prepared::default()),
            actions: AtomicU32::new(0),
            extra_outputs,
            outputs_taken: AtomicU32::new(0),
        }))
    }

    /// An instrument's stereo outputs besides its main one (Juke's "Out 2" .. "Out 8"): the
    /// host's audio output buses / ports 1 and up.
    pub fn extra_outputs(&self) -> &[String] {
        &self.extra_outputs
    }

    /// Says whether the host takes extra output `index` (a VST3 bus it activated; CLAP hosts take
    /// every port). Any thread.
    pub fn set_output_taken(&self, index: usize, taken: bool) {
        if index < self.extra_outputs.len() {
            let bit = 1u32 << index;
            if taken {
                self.outputs_taken.fetch_or(bit, Ordering::AcqRel);
            } else {
                self.outputs_taken.fetch_and(!bit, Ordering::AcqRel);
            }
        }
    }

    /// The engine's own state (empty: none, the engine's default). Main thread.
    pub fn engine_state(&self) -> Vec<u8> {
        self.engine_state.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Replaces the engine's own state (CleanQ's ceiling, CopyQ's targets: what FreeDAWm's editors
    /// keep as the module's stored state), for the running engine from its next block and for
    /// every later activation, and saved with the plug-in's state. Main thread (it allocates).
    pub fn set_engine_state(&self, state: Vec<u8>) {
        let prepared = soundcraft_dsp::prepare_state(self.export.id, &state);
        *self.engine_state.lock().unwrap_or_else(PoisonError::into_inner) = state;
        if let Some(data) = prepared {
            let mut p = self.prepared.lock().unwrap_or_else(PoisonError::into_inner);
            p.data = data;
            p.fresh = true;
        }
    }

    /// The one-off actions this plug-in's engine takes (`soundcraft_dsp::plugin_actions`: the
    /// meters' `reset`, CopyQ's `reset_measure`, LevelUp's `reset_delivery`).
    pub fn actions(&self) -> &'static [&'static str] {
        soundcraft_dsp::plugin_actions(self.export.id)
    }

    /// Asks the engine to run action `name` before its next block (any thread; an editor's
    /// button). `false` for an action this engine does not have.
    pub fn request_action(&self, name: &str) -> bool {
        match self.actions().iter().position(|a| *a == name).filter(|i| *i < 32) {
            Some(i) => {
                self.actions.fetch_or(1 << i, Ordering::AcqRel);
                true
            }
            None => false,
        }
    }

    pub fn count(&self) -> usize {
        self.info.params.len()
    }

    pub fn param(&self, index: usize) -> Option<&'static ParamInfo> {
        self.info.params.get(index)
    }

    /// The parameter id at `index`.
    pub fn id_at(&self, index: usize) -> Option<u32> {
        self.ids.get(index).copied()
    }

    /// The index of parameter id `id`.
    pub fn index_of(&self, id: u32) -> Option<usize> {
        self.by_id.binary_search_by_key(&id, |e| e.0).ok().and_then(|i| self.by_id.get(i)).map(|e| e.1)
    }

    /// The index of the engine's own bypass switch (`bypass`), which hosts use as their bypass.
    pub fn bypass_index(&self) -> Option<usize> {
        self.info.params.iter().position(|p| p.id == "bypass" && p.unit == Unit::Toggle)
    }

    /// The current plain value at `index` (0 for none).
    pub fn value(&self, index: usize) -> f32 {
        self.values.get(index).map_or(0.0, |v| f32::from_bits(v.load(Ordering::Relaxed)))
    }

    /// Stores a plain value (clamped into range). The audio thread uses this for changes it has
    /// already applied; use [`Shared::set_from_outside`] for anything the engine must pick up.
    pub fn store(&self, index: usize, value: f32) {
        if let (Some(slot), Some(p)) = (self.values.get(index), self.param(index)) {
            slot.store(p.clamp(value).to_bits(), Ordering::Relaxed);
        }
    }

    /// Stores a plain value the engine has not seen (it applies it before its next block).
    pub fn set_from_outside(&self, index: usize, value: f32) {
        self.store(index, value);
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn latency(&self) -> u32 {
        self.latency.load(Ordering::Relaxed)
    }

    pub fn tail(&self) -> u32 {
        self.tail.load(Ordering::Relaxed)
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// The channels the engine runs (2 before the first activation).
    pub fn channels(&self) -> usize {
        self.channels.load(Ordering::Relaxed) as usize
    }

    /// The sample rate of the last activation (48 kHz before the first).
    pub fn sample_rate(&self) -> f32 {
        f32::from_bits(self.sample_rate.load(Ordering::Relaxed))
    }

    /// The engine's analysis streams, if it has any (from its last activation).
    pub fn analysis(&self) -> Option<Arc<Analysis>> {
        self.analysis.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The editor's part of the state (main/UI thread).
    pub fn ui_memory(&self) -> UiMemory {
        self.ui.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Changes the editor's part of the state (main/UI thread).
    pub fn edit_ui_memory(&self, f: impl FnOnce(&mut UiMemory)) {
        f(&mut self.ui.lock().unwrap_or_else(PoisonError::into_inner));
    }

    /// The index of the parameter whose `soundcraft_dsp` id is `id`.
    pub fn index_of_name(&self, id: &str) -> Option<usize> {
        self.info.params.iter().position(|p| p.id == id)
    }

    /// Whether the parameter is stepped (a toggle or a choice) and its number of steps.
    pub fn step_count(&self, index: usize) -> i32 {
        match self.param(index) {
            Some(p) if matches!(p.unit, Unit::Toggle | Unit::Choice) => (p.max - p.min).round().max(0.0) as i32,
            _ => 0,
        }
    }

    /// The parameter's unit label as hosts show it next to the value.
    pub fn units(&self, index: usize) -> &'static str {
        match self.param(index).map(|p| p.unit) {
            Some(Unit::Db) => "dB",
            Some(Unit::Hz) => "Hz",
            Some(Unit::Ms) => "ms",
            Some(Unit::Percent) => "%",
            Some(Unit::Ratio) => ":1",
            Some(Unit::Semitones) => "st",
            Some(Unit::Cents) => "ct",
            Some(Unit::Seconds) => "s",
            _ => "",
        }
    }

    /// Plain → normalized 0..1 (the parameter's taper; steps for toggles and choices), in `f64`.
    pub fn normalized(&self, index: usize, plain: f64) -> f64 {
        let Some(p) = self.param(index) else { return 0.0 };
        let (min, max) = (f64::from(p.min), f64::from(p.max));
        if max.partial_cmp(&min) != Some(std::cmp::Ordering::Greater) {
            return 0.0;
        }
        let v = if plain.is_nan() { f64::from(p.default) } else { plain.clamp(min, max) };
        let n = match (p.unit, p.taper) {
            (Unit::Toggle | Unit::Choice, _) => (v.round() - min) / (max - min),
            (_, Taper::Log) if min > 0.0 => (v / min).ln() / (max / min).ln(),
            _ => (v - min) / (max - min),
        };
        if n.is_finite() { n.clamp(0.0, 1.0) } else { 0.0 }
    }

    /// Normalized → plain in `f64` (no snapping to `f32`).
    pub fn plain_f64(&self, index: usize, normalized: f64) -> f64 {
        let Some(p) = self.param(index) else { return 0.0 };
        let (min, max) = (f64::from(p.min), f64::from(p.max));
        let n = if normalized.is_nan() { 0.0 } else { normalized.clamp(0.0, 1.0) };
        let v = match (p.unit, p.taper) {
            (Unit::Toggle | Unit::Choice, _) => min + (n * (max - min)).round(),
            (_, Taper::Log) if min > 0.0 => min * (max / min).powf(n),
            _ => min + (max - min) * n,
        };
        if v.is_finite() { v.clamp(min, max) } else { f64::from(p.default) }
    }

    /// Normalized → the plain `f32` the engine gets: of the `f32` values next to the exact answer
    /// (and zero, where cancellation can land a hair off it), the one whose normalized value is
    /// closest, so a plain value sent through normalized form (VST3) arrives bit for bit.
    pub fn plain(&self, index: usize, normalized: f64) -> f32 {
        let Some(p) = self.param(index) else { return 0.0 };
        let x = self.plain_f64(index, normalized);
        let c = x as f32;
        if matches!(p.unit, Unit::Toggle | Unit::Choice) {
            return p.clamp(c);
        }
        let mut best = p.clamp(c);
        let mut best_err = (self.normalized(index, f64::from(best)) - normalized).abs();
        let zero = (p.min <= 0.0 && p.max >= 0.0).then_some(0.0f32);
        for cand in [Some(c.next_up()), Some(c.next_down()), zero].into_iter().flatten() {
            let cand = p.clamp(cand);
            let err = (self.normalized(index, f64::from(cand)) - normalized).abs();
            if err < best_err {
                best = cand;
                best_err = err;
            }
        }
        best
    }

    /// The text of a plain value, as FreeDAWm shows it (`ParamInfo::format`).
    pub fn text(&self, index: usize, plain: f32) -> String {
        self.param(index).map(|p| p.format(plain)).unwrap_or_default()
    }

    /// A plain value from text: a choice's label, On/Off, or the number in it (in the units
    /// [`Shared::text`] shows; a parameter with its own display is searched for the value whose
    /// text shows that number). `None` when nothing in the text fits.
    pub fn parse(&self, index: usize, text: &str) -> Option<f32> {
        let p = self.param(index)?;
        let t = text.trim();
        match p.unit {
            Unit::Choice => {
                if let Some(i) = p.choices.iter().position(|c| c.eq_ignore_ascii_case(t)) {
                    return Some(p.clamp(i as f32 + p.min));
                }
            }
            Unit::Toggle => match t.to_ascii_lowercase().as_str() {
                "on" | "true" | "yes" => return Some(p.max),
                "off" | "false" | "no" => return Some(p.min),
                _ => {}
            },
            _ => {}
        }
        if t.is_empty() {
            return None;
        }
        // Exactly one of the values' texts (choices, custom displays at their round values).
        if p.display.is_some()
            && let Some(v) = (0..=1000).map(|k| self.plain_f64(index, f64::from(k) / 1000.0) as f32).find(|v| p.format(*v) == t)
        {
            return Some(v);
        }
        let lower = t.to_ascii_lowercase();
        if lower.contains("inf") && p.unit == Unit::Db {
            return Some(if lower.starts_with('-') || lower.starts_with('\u{2212}') { p.min } else { p.max });
        }
        let x = first_number(t)?;
        if p.display.is_some() {
            // The value whose text shows the number closest to the one typed: a coarse pass over
            // the travel, then a fine one around the best step, which stops at a value that shows
            // exactly the text typed (so text -> value -> text gives the same text back).
            const COARSE: u32 = 2000;
            const FINE: u32 = 1000;
            let shown_err = |n: f64| -> Option<(f64, f32)> {
                let v = self.plain_f64(index, n) as f32;
                first_number(&p.format(v)).map(|shown| ((shown - x).abs(), v))
            };
            let mut best: Option<(f64, f32, u32)> = None;
            for k in 0..=COARSE {
                if let Some((err, v)) = shown_err(f64::from(k) / f64::from(COARSE))
                    && best.is_none_or(|(e, _, _)| err < e)
                {
                    best = Some((err, v, k));
                }
            }
            let (mut err, mut value, k) = best?;
            let lo = f64::from(k.saturating_sub(1)) / f64::from(COARSE);
            let hi = f64::from((k + 1).min(COARSE)) / f64::from(COARSE);
            for j in 0..=FINE {
                let n = lo + (hi - lo) * f64::from(j) / f64::from(FINE);
                let v = self.plain_f64(index, n) as f32;
                if p.format(v) == t {
                    return Some(p.clamp(v));
                }
                if let Some((e, v)) = shown_err(n)
                    && e < err
                {
                    (err, value) = (e, v);
                }
            }
            return Some(p.clamp(value));
        }
        let scale = match p.unit {
            Unit::Hz if lower.contains("khz") || lower.trim_end().ends_with('k') => 1000.0,
            Unit::Ms if lower.ends_with(" s") || (lower.ends_with('s') && !lower.ends_with("ms")) => 1000.0,
            _ => 1.0,
        };
        let v = (x * scale) as f32;
        v.is_finite().then(|| p.clamp(v))
    }

    /// The start of [`Shared::save_state`]'s blob: the header and every parameter's value (a
    /// blob that starts with it holds the current values).
    pub fn values_part(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.count() * 24);
        out.extend_from_slice(STATE_MAGIC);
        out.extend_from_slice(&STATE_VERSION.to_le_bytes());
        push_str(&mut out, self.export.id);
        out.extend_from_slice(&u32::try_from(self.count()).unwrap_or(0).to_le_bytes());
        for (i, p) in self.info.params.iter().enumerate() {
            push_str(&mut out, p.id);
            out.extend_from_slice(&self.value(i).to_le_bytes());
        }
        out
    }

    /// Every parameter's current value and the engine's own state as the versioned blob.
    pub fn save_state(&self, engine_state: &[u8]) -> Vec<u8> {
        let mut out = self.values_part();
        out.reserve(engine_state.len() + 64);
        out.extend_from_slice(&u32::try_from(engine_state.len()).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(engine_state);
        let ui = self.ui_memory();
        out.extend_from_slice(UI_MAGIC);
        push_long(&mut out, ui.preset.as_bytes());
        push_long(&mut out, ui.state.as_deref().unwrap_or("").as_bytes());
        out.extend_from_slice(&u32::try_from(ui.memory.len()).unwrap_or(0).to_le_bytes());
        for (k, v) in &ui.memory {
            push_long(&mut out, k.as_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        let files: Vec<(String, String)> = ui.assets.into_iter().collect();
        out.extend_from_slice(&assets::encode_paths(&files));
        out
    }

    /// Loads `path` (or, with `None`, goes back to the built-in) as the engine's asset `key`
    /// (Amp: `ir0`..`ir6`; LevelUp's reference tracks: `ref0`..`ref3`): read and made ready here, at the engine's sample rate, handed to
    /// the audio thread for its next block, and its path kept in the state. Main thread. A file
    /// that cannot be read or decoded changes nothing.
    pub fn set_user_asset(&self, key: &str, path: Option<&str>) -> Result<(), String> {
        let rate = f64::from(self.sample_rate());
        let instrument = self.info.is_instrument;
        // An instrument's samples and user wavetable (see `crate::assets`): rate-independent.
        let (asset, shown) = match path {
            Some(p) if instrument => {
                let l = assets::load(key, p)?;
                (Some(Arc::clone(&l.asset)), Some(l))
            }
            Some(p) => (Some(crate::irs::user_asset(key, p, rate)?), None),
            None if self.export.id == "fs_amp" => (crate::irs::amp_assets(rate).into_iter().find(|(k, _)| *k == key).map(|(_, a)| a), None),
            None => (None, None),
        };
        self.edit_ui_memory(|m| match path {
            Some(p) => {
                m.assets.insert(key.to_string(), p.to_string());
            }
            None => {
                m.assets.remove(key);
            }
        });
        if instrument {
            let mut loaded = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
            match shown {
                Some(l) => {
                    loaded.insert(key.to_string(), l);
                }
                None => {
                    loaded.remove(key);
                }
            }
        }
        // A cleared slot is emptied in the engine too (an instrument's sample, a LevelUp
        // reference); Amp's cleared IR is its built-in cabinet, handed over like any other.
        {
            let mut u = self.user_assets.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.assets_fresh.load(Ordering::Acquire) {
                u.pending.clear();
            }
            // What no engine holds any more is freed here, on this thread.
            u.retired.retain(|a| Arc::strong_count(a) > 1);
            u.pending.retain(|(k, _)| k != key);
            u.pending.push((key.to_string(), asset.clone()));
            let old = match asset {
                Some(a) => u.current.insert(key.to_string(), a),
                None => u.current.remove(key),
            };
            if let Some(old) = old {
                u.retired.push(old);
            }
            self.assets_fresh.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Frees the assets no engine holds any more (the editor calls it from its frames; never
    /// waits).
    pub fn collect_released(&self) {
        if let Ok(mut u) = self.user_assets.try_lock() {
            u.retired.retain(|a| Arc::strong_count(a) > 1);
        }
    }

    /// An instrument's loaded samples now, by key (what its window shows).
    pub fn held_assets(&self) -> BTreeMap<String, Loaded> {
        self.loaded.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The files the engine works from, by key (saved with the state).
    pub fn asset_paths(&self) -> Vec<(String, String)> {
        self.ui_memory().assets.into_iter().collect()
    }

    /// Loads each `(key, path)` with [`Shared::set_user_asset`] on a thread of its own (off
    /// the UI and audio threads); what went wrong is kept for the editor
    /// ([`Shared::take_load_note`]). `done` runs on that thread for each file loaded.
    pub fn load_files(&self, items: Vec<(String, String)>, done: Option<Box<dyn Fn(&str) + Send>>) {
        let Some(me) = self.me.upgrade() else { return };
        if items.is_empty() {
            return;
        }
        me.loading.fetch_add(1, Ordering::AcqRel);
        let spawned = std::thread::Builder::new().name("plugin-sample-load".into()).spawn({
            let me = Arc::clone(&me);
            move || {
                let mut failed = Vec::new();
                let n = items.len();
                for (key, path) in items {
                    match me.set_user_asset(&key, Some(&path)) {
                        Ok(()) => {
                            if let Some(d) = &done {
                                d(&key);
                            }
                        }
                        Err(e) => failed.push(e),
                    }
                }
                let note = match failed.first() {
                    Some(e) if failed.len() == 1 => e.clone(),
                    Some(e) => format!("{e} (and {} more not loaded)", failed.len() - 1),
                    None if n == 1 => String::new(),
                    None => format!("Loaded {n} samples"),
                };
                *me.load_note.lock().unwrap_or_else(PoisonError::into_inner) = (!note.is_empty()).then_some(note);
                me.loading.fetch_sub(1, Ordering::AcqRel);
            }
        });
        if spawned.is_err() {
            me.loading.fetch_sub(1, Ordering::AcqRel);
            *me.load_note.lock().unwrap_or_else(PoisonError::into_inner) = Some("The file could not be loaded (no thread)".into());
        }
    }

    /// Whether files are still loading.
    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Acquire) > 0
    }

    /// What the last background load said, once.
    pub fn take_load_note(&self) -> Option<String> {
        self.load_note.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Restores a [`Shared::save_state`] blob: every parameter it names (unknown ones are
    /// skipped, ones it lacks go back to their defaults) and the engine's own state, for the
    /// engine to pick up before its next block. Returns the engine's own state. `None` (and
    /// nothing changed) for a blob that is not this plug-in's, is newer than this build or is
    /// malformed. The data is hostile.
    pub fn load_state(&self, data: &[u8]) -> Option<Vec<u8>> {
        if data.len() > MAX_STATE {
            return None;
        }
        let mut r = Reader { data, pos: 0 };
        if r.take(4)? != STATE_MAGIC {
            return None;
        }
        let version = r.u32()?;
        if version == 0 || version > STATE_VERSION {
            return None;
        }
        if r.string()? != self.export.id {
            return None;
        }
        let n = usize::try_from(r.u32()?).ok()?;
        let mut values: Vec<f32> = self.info.params.iter().map(|p| p.default).collect();
        for _ in 0..n {
            let id = r.string()?;
            let v = f32::from_le_bytes(r.take(4)?.try_into().ok()?);
            if let Some(i) = self.info.params.iter().position(|p| p.id == id)
                && let (Some(slot), Some(p)) = (values.get_mut(i), self.param(i))
            {
                *slot = p.clamp(v);
            }
        }
        let len = usize::try_from(r.u32()?).ok()?;
        let engine_state = r.take(len)?.to_vec();
        // Nothing after the engine's state: a blob from before the editor (no preset, no editor
        // state). Anything else must be a whole editor trailer.
        let ui = if r.pos == data.len() {
            UiMemory::default()
        } else if r.take(4) == Some(UI_MAGIC.as_slice()) {
            read_ui(&mut r)?
        } else {
            return None;
        };
        let files = ui.assets.clone();
        *self.ui.lock().unwrap_or_else(PoisonError::into_inner) = ui;
        for (i, v) in values.into_iter().enumerate() {
            self.store(i, v);
        }
        // An instrument's samples the new state does not name are let go of.
        for key in self.held_assets().into_keys().filter(|k| !files.contains_key(k)) {
            let _ = self.set_user_asset(&key, None);
        }
        // The files the state names, made ready again (a missing one keeps its path, so it
        // loads once the file is back, and the built-in plays meanwhile).
        for (key, path) in &files {
            if self.set_user_asset(key, Some(path)).is_err() {
                self.edit_ui_memory(|m| {
                    m.assets.insert(key.clone(), path.clone());
                });
            }
        }
        self.set_engine_state(engine_state.clone());
        self.generation.fetch_add(1, Ordering::Release);
        Some(engine_state)
    }
}

/// Hands asset `key` to the engine: Lift's one sample ([`assets::SAMPLE`]) by `set_sample`,
/// every other by `set_asset`. The shared store keeps each one alive, so nothing is freed here.
fn hand_asset(dsp: &mut dyn Plugin, key: &str, a: Option<Arc<dyn SampleSource>>) {
    if key == assets::SAMPLE {
        dsp.set_sample(a);
    } else {
        dsp.set_asset(key, a);
    }
}

/// The editor's trailer (see [`UI_MAGIC`]), after its magic.
fn read_ui(r: &mut Reader) -> Option<UiMemory> {
    const MAX_ENTRIES: usize = 4096;
    let preset = String::from_utf8_lossy(r.long()?).into_owned();
    let state = String::from_utf8_lossy(r.long()?).into_owned();
    let n = usize::try_from(r.u32()?).ok()?.min(MAX_ENTRIES);
    let mut memory = BTreeMap::new();
    for _ in 0..n {
        let k = String::from_utf8_lossy(r.long()?).into_owned();
        let v = f32::from_le_bytes(r.take(4)?.try_into().ok()?);
        if v.is_finite() {
            memory.insert(k, v);
        }
    }
    // The loaded files: a section of their own after the trailer (older trailers end before
    // it); anything else after the trailer must be a whole such section.
    let mut assets = BTreeMap::new();
    if r.pos != r.data.len() {
        if r.take(4)? != ASSETS_MAGIC {
            return None;
        }
        for _ in 0..usize::try_from(r.u32()?).ok()?.min(MAX_ENTRIES) {
            let k = String::from_utf8_lossy(r.long()?).into_owned();
            let path = String::from_utf8_lossy(r.long()?).into_owned();
            assets.insert(k, path);
        }
        if r.pos != r.data.len() {
            return None;
        }
    }
    Some(UiMemory { preset, state: (!state.is_empty()).then_some(state), memory, assets })
}

fn push_long(out: &mut Vec<u8>, b: &[u8]) {
    let n = b.len().min(1 << 20);
    out.extend_from_slice(&u32::try_from(n).unwrap_or(0).to_le_bytes());
    out.extend_from_slice(b.get(..n).unwrap_or(&[]));
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    let n = b.len().min(255);
    out.push(n as u8);
    out.extend_from_slice(b.get(..n).unwrap_or(&[]));
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let s = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(s)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn long(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u32()?).ok()?;
        self.take(n)
    }
    fn string(&mut self) -> Option<&'a str> {
        let n = usize::from(*self.take(1)?.first()?);
        std::str::from_utf8(self.take(n)?).ok()
    }
}

/// The first decimal number in `s` (a typographic minus counts as one).
fn first_number(s: &str) -> Option<f64> {
    let s = s.replace('\u{2212}', "-");
    let b = s.as_bytes();
    let start = b.iter().position(|c| c.is_ascii_digit() || *c == b'.' || *c == b'-' || *c == b'+')?;
    let mut end = start + 1;
    let mut seen_e = false;
    while let Some(&c) = b.get(end) {
        let ok = c.is_ascii_digit()
            || c == b'.'
            || ((c == b'e' || c == b'E') && !seen_e && b.get(end + 1).is_some_and(|n| n.is_ascii_digit() || *n == b'-' || *n == b'+'))
            || ((c == b'-' || c == b'+') && matches!(b.get(end - 1), Some(b'e' | b'E')));
        if !ok {
            break;
        }
        seen_e |= c == b'e' || c == b'E';
        end += 1;
    }
    s.get(start..end)?.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// A parameter change queued for the next block.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ParamEvent {
    offset: u32,
    /// Arrival order, so changes at the same offset apply in the order the host gave them.
    seq: u32,
    index: u32,
    value: f32,
}

/// A MIDI 1.0 channel message queued for the next block (an instrument's notes).
#[derive(Debug, Clone, Copy, PartialEq)]
struct MidiEvent {
    offset: u32,
    seq: u32,
    msg: [u8; 3],
}

/// The audio-thread side of one instance.
pub struct Engine {
    shared: Arc<Shared>,
    dsp: Option<Box<dyn Plugin>>,
    channels: usize,
    max_block: usize,
    offline: bool,
    input: Vec<Vec<f32>>,
    key: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    work: Vec<Vec<f32>>,
    work_key: Vec<Vec<f32>>,
    /// The value the engine was last given, per parameter.
    applied: Vec<f32>,
    seen_generation: u32,
    events: Vec<ParamEvent>,
    /// The sidechain has carried signal since activation (see [`Engine::stage_key`]).
    key_live: bool,
    /// A panic left the engine in an unknown state: silent until the next activation.
    poisoned: bool,
    /// MIDI for the next block (instruments), in arrival order.
    midi_in: Vec<MidiEvent>,
    /// The engine's MIDI output of one `process` call (the host side of `Plugin::midi_out`).
    midi_ring: MidiOut,
    /// The MIDI the engine emitted in the last [`Engine::run`], offsets from that run's start.
    midi_out: Vec<MidiOutEvent>,
    /// The extra outputs of the last [`Engine::run`] (output, channel, frames), and one output's
    /// part of a stretch as the engine hands it over.
    extra: Vec<Vec<Vec<f32>>>,
    extra_part: Vec<Vec<f32>>,
    /// The taken outputs the engine was last told of.
    taken: u32,
}

impl Engine {
    pub fn new(shared: Arc<Shared>) -> Engine {
        Engine {
            shared,
            dsp: None,
            channels: 2,
            max_block: 0,
            offline: false,
            input: Vec::new(),
            key: Vec::new(),
            output: Vec::new(),
            work: Vec::new(),
            work_key: Vec::new(),
            applied: Vec::new(),
            seen_generation: 0,
            events: Vec::new(),
            key_live: false,
            poisoned: false,
            midi_in: Vec::new(),
            midi_ring: MidiOut::new(),
            midi_out: Vec::new(),
            extra: Vec::new(),
            extra_part: Vec::new(),
            taken: 0,
        }
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// Whether the next activation is for an offline render (VST3 `kOffline`, CLAP render mode).
    pub fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn max_block(&self) -> usize {
        self.max_block
    }

    pub fn is_active(&self) -> bool {
        self.dsp.is_some()
    }

    /// Makes a fresh engine for `sample_rate`, blocks of up to `max_block` frames and `channels`
    /// (1 or 2) channels, hands Amp its impulse responses and every current parameter value.
    /// Allocates: never on the audio thread. `false` when the engine cannot be made.
    pub fn activate(&mut self, sample_rate: f64, max_block: usize, channels: usize) -> bool {
        self.dsp = None;
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate } else { 48_000.0 };
        let mb = max_block.clamp(1, MAX_BLOCK);
        let ch = channels.clamp(1, MAX_CHANNELS);
        let Some(mut dsp) = soundcraft_dsp::create(self.shared.export.id) else { return false };
        dsp.set_offline(self.offline);
        dsp.prepare(sr as f32, mb, ch);
        // Every asset the engine is handed is also kept in the shared store (the built-in ones
        // too), so one it lets go of is never freed on the audio thread. Files loaded for it are
        // made ready again at this rate (the old engine is gone: nothing it held is in use).
        {
            let mut u = self.shared.user_assets.lock().unwrap_or_else(PoisonError::into_inner);
            // An instrument's samples do not depend on the rate: the ones made are kept.
            let made = std::mem::take(&mut u.current);
            *u = UserAssets::default();
            self.shared.assets_fresh.store(false, Ordering::Release);
            if self.shared.export.id == "fs_amp" {
                for (key, asset) in crate::irs::amp_assets(f64::from(sr as f32)) {
                    dsp.set_asset(key, Some(Arc::clone(&asset)));
                    u.retired.push(asset);
                }
            }
            for (key, path) in self.shared.ui_memory().assets {
                let a = match made.get(&key) {
                    Some(a) if self.shared.info.is_instrument => Ok(Arc::clone(a)),
                    _ if self.shared.info.is_instrument => assets::load(&key, &path).map(|l| l.asset),
                    _ => crate::irs::user_asset(&key, &path, f64::from(sr as f32)),
                };
                if let Ok(a) = a {
                    hand_asset(dsp.as_mut(), &key, Some(Arc::clone(&a)));
                    u.current.insert(key, a);
                }
            }
            drop(made);
        }
        // The engine's own state (CleanQ, CopyQ): its `load_state` also takes in what
        // `set_prepared_state` would, so a pending hand-over is done with.
        let state = self.shared.engine_state();
        self.shared.prepared.lock().unwrap_or_else(PoisonError::into_inner).fresh = false;
        if !state.is_empty() {
            dsp.load_state(&state);
        }
        self.seen_generation = self.shared.generation();
        self.applied = (0..self.shared.count()).map(|i| self.shared.value(i)).collect();
        for (i, p) in self.shared.info.params.iter().enumerate() {
            let v = self.applied.get(i).copied().unwrap_or(p.default);
            if dsp.param(p.id) != Some(v) {
                dsp.set_param(p.id, v);
            }
        }
        let frames = || vec![0.0f32; mb];
        self.input = (0..ch).map(|_| frames()).collect();
        self.key = (0..ch).map(|_| frames()).collect();
        self.output = (0..ch).map(|_| frames()).collect();
        self.work = (0..ch).map(|_| frames()).collect();
        self.work_key = (0..ch).map(|_| frames()).collect();
        self.events = Vec::with_capacity(MAX_EVENTS);
        self.midi_in = Vec::with_capacity(MAX_EVENTS);
        self.midi_out = Vec::with_capacity(MAX_MIDI_OUT);
        self.extra = (0..self.shared.extra_outputs.len()).map(|_| (0..2).map(|_| frames()).collect()).collect();
        self.extra_part = (0..2).map(|_| frames()).collect();
        self.taken = self.shared.outputs_taken.load(Ordering::Acquire);
        dsp.set_outputs_taken(self.taken);
        self.shared.actions.store(0, Ordering::Release);
        self.channels = ch;
        self.max_block = mb;
        self.key_live = false;
        self.poisoned = false;
        self.shared.latency.store(u32::try_from(dsp.latency()).unwrap_or(u32::MAX), Ordering::Relaxed);
        self.shared.tail.store(u32::try_from(dsp.tail_samples()).unwrap_or(u32::MAX), Ordering::Relaxed);
        self.shared.channels.store(ch as u32, Ordering::Relaxed);
        self.shared.sample_rate.store((sr as f32).to_bits(), Ordering::Relaxed);
        *self.shared.analysis.lock().unwrap_or_else(PoisonError::into_inner) = dsp.analysis();
        self.dsp = Some(dsp);
        self.shared.active.store(true, Ordering::Release);
        true
    }

    /// Drops the engine (its own state lives on in [`Shared`]). Off the audio thread.
    pub fn deactivate(&mut self) {
        self.dsp = None;
        self.shared.active.store(false, Ordering::Release);
    }

    /// Back to rest (CLAP `reset`, VST3 processing restarted): the engine's own reset.
    pub fn reset(&mut self) {
        if let Some(d) = self.dsp.as_mut() {
            d.reset();
        }
        self.key_live = false;
    }

    /// Silences the instance after a panic, until it is activated again.
    pub fn poison(&mut self) {
        self.poisoned = true;
    }

    /// The host's transport for the next block (tempo-synced Delay reads it).
    pub fn set_transport(&mut self, t: &Transport) {
        if t.tempo.is_finite() && t.tempo > 0.0 {
            self.shared.meters.tempo.store(bits(t.tempo as f32), Ordering::Relaxed);
        }
        if let Some(d) = self.dsp.as_mut() {
            d.set_transport(t);
        }
    }

    /// Input channel `ch` of the next block: write up to `max_block` frames into it.
    pub fn input_mut(&mut self, ch: usize) -> Option<&mut [f32]> {
        self.input.get_mut(ch).map(Vec::as_mut_slice)
    }

    /// Sidechain channel `ch` of the next block.
    pub fn key_mut(&mut self, ch: usize) -> Option<&mut [f32]> {
        self.key.get_mut(ch).map(Vec::as_mut_slice)
    }

    /// The output of the last block, channel `ch`.
    pub fn output(&self, ch: usize) -> Option<&[f32]> {
        self.output.get(ch).map(Vec::as_slice)
    }

    /// Queues a parameter change `offset` frames into the next block (plain value). Dropped when
    /// the queue is full. Audio thread: no allocation.
    pub fn queue_change(&mut self, offset: u32, index: usize, value: f32) {
        if self.events.len() < self.events.capacity()
            && let Ok(index) = u32::try_from(index)
        {
            let seq = u32::try_from(self.events.len()).unwrap_or(u32::MAX);
            self.events.push(ParamEvent { offset, seq, index, value });
        }
    }

    /// Queues a MIDI 1.0 channel message `offset` frames into the next block (an instrument's
    /// note on/off, controller, pitch bend…), delivered with the parameter changes' block
    /// splitting so it lands on its sample. Dropped when the queue is full. Audio thread.
    pub fn queue_midi(&mut self, offset: u32, msg: [u8; 3]) {
        if self.midi_in.len() < self.midi_in.capacity() {
            let seq = u32::try_from(self.midi_in.len()).unwrap_or(u32::MAX);
            self.midi_in.push(MidiEvent { offset, seq, msg });
        }
    }

    /// Channel `ch` (0 or 1) of extra output `index` from the last [`Engine::run`] (an
    /// instrument's "Out 2" and up), `max_block` frames.
    pub fn extra_output(&self, index: usize, ch: usize) -> Option<&[f32]> {
        self.extra.get(index)?.get(ch).map(Vec::as_slice)
    }

    /// The MIDI the engine emitted in the last [`Engine::run`] (Shale's note per hit), offsets
    /// from that run's first frame, in order.
    pub fn midi_out(&self) -> &[MidiOutEvent] {
        &self.midi_out
    }

    /// Runs `frames` (at most `max_block`) frames from the staged input to the output, applying
    /// the queued changes at their offsets. `key` says the host connected the sidechain bus and
    /// staged it: the engine is keyed from it once it has carried any signal since activation
    /// (until then, and without one, the engine keys from its own input, as an unrouted
    /// sidechain should sound). `last` says this is the host block's last chunk: changes queued
    /// past its end are applied after it; otherwise they move `frames` earlier for the next chunk
    /// (a host block longer than `max_block` runs as several chunks). Audio thread: never
    /// allocates, locks or panics.
    pub fn run(&mut self, frames: usize, key: bool, last: bool) {
        let _ftz = soundcraft_sysmem::FlushDenormals::new();
        let n = frames.min(self.max_block);
        let ch = self.channels;
        if key && !self.key_live {
            self.key_live = self.key.iter().take(ch).any(|k| k.iter().take(n).any(|s| *s != 0.0));
        }
        let use_key = key && self.key_live;
        self.midi_out.clear();
        let Some(dsp) = self.dsp.as_mut().filter(|_| !self.poisoned) else {
            for o in &mut self.output {
                o.iter_mut().take(n).for_each(|s| *s = 0.0);
            }
            for o in self.extra.iter_mut().flatten() {
                o.iter_mut().take(n).for_each(|s| *s = 0.0);
            }
            self.events.clear();
            self.midi_in.clear();
            return;
        };
        let params = self.shared.info.params;
        // The engine's own state, made ready off the audio thread (never blocks: a hand-over
        // being written now is taken at the next block).
        if let Ok(mut p) = self.shared.prepared.try_lock()
            && p.fresh
        {
            p.fresh = false;
            dsp.set_prepared_state(&p.data);
        }
        // Files loaded since the last block (made ready on the main thread; the shared copy
        // keeps every one alive, so nothing is freed here).
        if self.shared.assets_fresh.load(Ordering::Acquire)
            && let Ok(u) = self.shared.user_assets.try_lock()
        {
            for (key, a) in &u.pending {
                hand_asset(dsp.as_mut(), key, a.clone());
            }
            self.shared.assets_fresh.store(false, Ordering::Release);
        }
        // (the shared store still holds each one: letting go here frees nothing)
        while dsp.take_released_asset().is_some() {}
        // Actions asked for since the last block.
        let mut asked = self.shared.actions.swap(0, Ordering::AcqRel);
        while asked != 0 {
            let i = asked.trailing_zeros() as usize;
            asked &= asked - 1;
            if let Some(name) = soundcraft_dsp::plugin_actions(self.shared.export.id).get(i) {
                dsp.action(name);
            }
        }
        let midi_out = self.shared.info.midi_out;
        let taken = self.shared.outputs_taken.load(Ordering::Acquire);
        if taken != self.taken {
            self.taken = taken;
            dsp.set_outputs_taken(taken);
        }
        // Values changed from outside the audio thread (a state load).
        let g = self.shared.generation();
        if g != self.seen_generation {
            self.seen_generation = g;
            for (i, p) in params.iter().enumerate() {
                let v = self.shared.value(i);
                if let Some(a) = self.applied.get_mut(i)
                    && *a != v
                {
                    *a = v;
                    dsp.set_param(p.id, v);
                }
            }
        }
        let in_peak = self.input.iter().take(ch).flat_map(|c| c.iter().take(n)).fold(0.0f32, |m, x| m.max(x.abs()));
        self.events.sort_unstable_by_key(|e| (e.offset, e.seq));
        self.midi_in.sort_unstable_by_key(|e| (e.offset, e.seq));
        let mut next = 0usize;
        let mut next_midi = 0usize;
        let mut pos = 0usize;
        while pos < n {
            while let Some(e) = self.events.get(next).filter(|e| e.offset as usize <= pos) {
                let i = e.index as usize;
                if let (Some(p), Some(a)) = (params.get(i), self.applied.get_mut(i)) {
                    let v = p.clamp(e.value);
                    // A value the engine already has is not sent again (hosts re-send every value).
                    if *a != v {
                        *a = v;
                        dsp.set_param(p.id, v);
                    }
                    self.shared.store(i, v);
                }
                next += 1;
            }
            let end = self.events.get(next).map_or(n, |e| (e.offset as usize).clamp(pos + 1, n));
            let len = end - pos;
            // This stretch's MIDI, at offsets within it (earlier offsets than `pos` land at 0).
            while let Some(e) = self.midi_in.get(next_midi).filter(|e| (e.offset as usize) < end) {
                dsp.midi_raw((e.offset as usize).saturating_sub(pos), e.msg);
                next_midi += 1;
            }
            for (w, i) in self.work.iter_mut().zip(&self.input).take(ch) {
                if let (Some(d), Some(s)) = (w.get_mut(..len), i.get(pos..end)) {
                    d.copy_from_slice(s);
                }
            }
            if use_key {
                for (w, k) in self.work_key.iter_mut().zip(&self.key).take(ch) {
                    if let (Some(d), Some(s)) = (w.get_mut(..len), k.get(pos..end)) {
                        d.copy_from_slice(s);
                    }
                }
                dsp.process_with_sidechain(&mut self.work, len, Some(self.work_key.as_slice()));
            } else if self.shared.info.sidechain {
                dsp.process_with_sidechain(&mut self.work, len, None);
            } else {
                dsp.process(&mut self.work, len);
            }
            // A NaN or infinity never reaches the host's mix (it would poison it, as FreeDAWm's own
            // output stage also guards against): such samples go out as silence and the engine is
            // reset so it can recover. Finite output passes untouched, to the bit.
            let mut poisoned = false;
            for (o, w) in self.output.iter_mut().zip(&self.work).take(ch) {
                if let (Some(d), Some(s)) = (o.get_mut(pos..end), w.get(..len)) {
                    for (d, s) in d.iter_mut().zip(s) {
                        if s.is_finite() {
                            *d = *s;
                        } else {
                            *d = 0.0;
                            poisoned = true;
                        }
                    }
                }
            }
            // The extra outputs of this stretch (silence for one the engine does not fill).
            for (k, out) in self.extra.iter_mut().enumerate() {
                let got = dsp.read_output(k, &mut self.extra_part, len);
                for (o, w) in out.iter_mut().zip(&self.extra_part) {
                    if let (Some(d), Some(s)) = (o.get_mut(pos..end), w.get(..len)) {
                        for (d, s) in d.iter_mut().zip(s) {
                            let ok = got && s.is_finite();
                            poisoned |= got && !s.is_finite();
                            *d = if ok { *s } else { 0.0 };
                        }
                    }
                }
            }
            if poisoned {
                dsp.reset();
            }
            if midi_out {
                self.midi_ring.clear();
                dsp.midi_out(&mut self.midi_ring);
                for e in self.midi_ring.events() {
                    if self.midi_out.len() < self.midi_out.capacity() {
                        let offset = e.offset.saturating_add(u32::try_from(pos).unwrap_or(u32::MAX));
                        self.midi_out.push(MidiOutEvent { offset, msg: e.msg });
                    }
                }
            }
            pos = end;
        }
        if last {
            // Changes past the block's end take effect from the next block.
            while let Some(e) = self.events.get(next) {
                let i = e.index as usize;
                if let (Some(p), Some(a)) = (params.get(i), self.applied.get_mut(i)) {
                    let v = p.clamp(e.value);
                    // A value the engine already has is not sent again (hosts re-send every value).
                    if *a != v {
                        *a = v;
                        dsp.set_param(p.id, v);
                    }
                    self.shared.store(i, v);
                }
                next += 1;
            }
            self.events.clear();
            // MIDI past the block's end starts the next block.
            while let Some(e) = self.midi_in.get(next_midi) {
                dsp.midi_raw(0, e.msg);
                next_midi += 1;
            }
            self.midi_in.clear();
        } else {
            // The rest belong to the following chunks: drop the applied ones, shift the others.
            self.events.drain(..next.min(self.events.len()));
            self.midi_in.drain(..next_midi.min(self.midi_in.len()));
            let shift = u32::try_from(n).unwrap_or(u32::MAX);
            for e in &mut self.events {
                e.offset = e.offset.saturating_sub(shift);
            }
            for e in &mut self.midi_in {
                e.offset = e.offset.saturating_sub(shift);
            }
        }
        self.shared.latency.store(u32::try_from(dsp.latency()).unwrap_or(u32::MAX), Ordering::Relaxed);
        self.shared.tail.store(u32::try_from(dsp.tail_samples()).unwrap_or(u32::MAX), Ordering::Relaxed);
        if n > 0 {
            let peak = |c: usize| self.output.get(c.min(ch.saturating_sub(1))).map_or(0.0, |o| o.iter().take(n).fold(0.0f32, |m, x| m.max(x.abs())));
            let mut readouts = [f32::NAN; 8];
            dsp.readouts(&mut readouts);
            self.shared.meters.publish(in_peak, [peak(0), peak(1)], dsp.gain_reduction_db(), &readouts);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EXPORTS;

    #[test]
    fn every_export_has_its_engine_and_unique_param_ids() {
        for e in &EXPORTS {
            let s = Shared::new(e).unwrap_or_else(|| panic!("{}", e.id));
            assert!(s.count() > 0);
            // The FireStation engines have their own bypass switch (the host's bypass); FreeDAWm's
            // other designs have none, and hosts bypass them themselves.
            let has_bypass = s.info.params.iter().any(|p| p.id == "bypass");
            assert_eq!(s.bypass_index().is_some(), has_bypass, "{}", e.id);
            assert_eq!(has_bypass, e.id.starts_with("fs_"), "{}", e.id);
        }
    }

    /// A plain value through normalized form and back arrives bit for bit (what a VST3 host's
    /// `plainParamToNormalized` → processor path relies on), across every parameter's range.
    #[test]
    fn plain_survives_the_normalized_round_trip() {
        for e in &EXPORTS {
            let s = Shared::new(e).unwrap();
            for (i, p) in s.info.params.iter().enumerate() {
                let mut vals = vec![p.min, p.max, p.default, 0.0f32.clamp(p.min, p.max)];
                for k in 0..=200 {
                    vals.push(p.clamp(p.min + (p.max - p.min) * k as f32 / 200.0));
                    vals.push(p.from_normalized(k as f32 / 200.0));
                }
                for v in vals {
                    let v = p.clamp(v);
                    let back = s.plain(i, s.normalized(i, f64::from(v)));
                    assert_eq!(back.to_bits(), v.to_bits(), "{}.{}: {v} -> {back}", e.id, p.id);
                }
            }
        }
    }

    #[test]
    fn text_round_trips_for_every_parameter() {
        for e in &EXPORTS {
            let s = Shared::new(e).unwrap();
            for (i, p) in s.info.params.iter().enumerate() {
                for k in (0..=99).map(|k| f64::from(k) / 99.0) {
                    let v = s.plain(i, k);
                    let t = s.text(i, v);
                    let back = s.parse(i, &t).unwrap_or_else(|| panic!("{}.{}: no value from {t:?}", e.id, p.id));
                    assert_eq!(s.text(i, back), t, "{}.{}: {v} shows {t:?}, read back as {back}", e.id, p.id);
                }
            }
        }
    }

    #[test]
    fn engine_state_rides_with_the_blob_and_actions_queue() {
        let e = crate::export("fs_copyq").unwrap();
        let s = Shared::new(e).unwrap();
        assert!(s.engine_state().is_empty());
        s.set_engine_state(b"not a CopyQ state".to_vec());
        assert!(s.prepared.lock().unwrap().fresh, "prepared for the running engine");
        let blob = s.save_state(&s.engine_state());
        let t = Shared::new(e).unwrap();
        assert_eq!(t.load_state(&blob).as_deref(), Some(&b"not a CopyQ state"[..]));
        assert_eq!(t.engine_state(), b"not a CopyQ state");
        assert!(t.request_action("reset_measure"));
        assert!(!t.request_action("reset"));
        assert_eq!(t.actions.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn state_round_trips_and_refuses_strangers() {
        let s = Shared::new(&EXPORTS[0]).unwrap();
        for i in 0..s.count() {
            s.set_from_outside(i, s.plain(i, 0.3));
        }
        let blob = s.save_state(&[1, 2, 3]);
        let t = Shared::new(&EXPORTS[0]).unwrap();
        let g = t.generation();
        assert_eq!(t.load_state(&blob), Some(vec![1, 2, 3]));
        assert_ne!(t.generation(), g, "the engine is told to re-read");
        for i in 0..s.count() {
            assert_eq!(s.value(i).to_bits(), t.value(i).to_bits());
        }
        let other = Shared::new(&EXPORTS[1]).unwrap();
        assert_eq!(other.load_state(&blob), None, "another plug-in's state");
        // The editor's trailer starts where a blob from before it ended: that prefix loads.
        // So does one that ends before the loaded files' section (an older build's trailer).
        let v1 = blob.windows(4).rposition(|w| w == UI_MAGIC).unwrap();
        let v2 = blob.windows(4).rposition(|w| w == ASSETS_MAGIC).unwrap();
        for cut in (0..blob.len()).filter(|c| *c != v1 && *c != v2) {
            assert_eq!(t.load_state(&blob[..cut]), None, "truncated at {cut}");
        }
        assert_eq!(t.load_state(&blob[..v1]), Some(vec![1, 2, 3]));
        assert_eq!(t.load_state(&blob[..v2]), Some(vec![1, 2, 3]));
        let mut newer = blob.clone();
        newer[4] = 2;
        assert_eq!(t.load_state(&newer), None);
    }

    #[test]
    fn the_editors_part_round_trips_with_the_state() {
        let s = Shared::new(&EXPORTS[2]).unwrap();
        let ui = UiMemory {
            preset: "Klon Noon".into(),
            state: Some("eyJ0YWIiOjF9".into()),
            memory: [("drive.0".to_string(), 0.25f32), ("tone.3".to_string(), -1.5)].into_iter().collect(),
            assets: BTreeMap::new(),
        };
        s.edit_ui_memory(|m| *m = ui.clone());
        let blob = s.save_state(&[]);
        let t = Shared::new(&EXPORTS[2]).unwrap();
        assert!(t.load_state(&blob).is_some());
        assert_eq!(t.ui_memory(), ui);
        // A blob without the trailer clears it.
        let v1 = blob.windows(4).rposition(|w| w == UI_MAGIC).unwrap();
        assert!(t.load_state(&blob[..v1]).is_some());
        assert_eq!(t.ui_memory(), UiMemory::default());
    }

    /// A WAV file of 32-bit float mono samples.
    fn write_wav(path: &std::path::Path, rate: u32, samples: &[f32]) {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&3u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        std::fs::write(path, b).unwrap();
    }

    /// Amp through its IR cabinet: the output of `blocks` blocks of a test tone.
    fn amp_through(engine: &mut Engine, blocks: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for b in 0..blocks {
            for ch in 0..2 {
                let input = engine.input_mut(ch).unwrap();
                for (i, s) in input.iter_mut().enumerate() {
                    *s = (((b * 256 + i) as f32) * 0.05).sin() * 0.3;
                }
            }
            engine.run(256, false, false);
            out.extend_from_slice(engine.output(0).unwrap());
        }
        out
    }

    /// Plumb starts on Key C in a plug-in (no song to follow), and says so to the host.
    #[test]
    fn plumb_starts_on_key_c() {
        let s = Shared::new(crate::export("autopitch").unwrap()).unwrap();
        let k = s.index_of_name("key").unwrap();
        assert_eq!(s.info.params[k].default, 1.0);
        assert_eq!(s.info.params[k].format(s.info.params[k].default), "C");
        assert_eq!(soundcraft_dsp::plugin_info("autopitch").unwrap().params[k].default, 0.0, "FreeDAWm's own Plumb still follows the song");
        assert_eq!(s.value(k), 1.0, "a fresh Plumb is on C");
    }

    /// Clearing a LevelUp reference reaches the engine: the slot is handed over empty, not left
    /// playing the old file until the project reopens.
    #[test]
    fn a_cleared_reference_is_emptied_in_the_engine() {
        let dir = std::env::temp_dir().join(format!("plugin-export-ref-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ref.wav");
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        write_wav(&file, 48_000, &tone);
        let s = Shared::new(crate::export("fs_levelup").unwrap()).unwrap();
        s.set_user_asset("ref0", Some(&file.display().to_string())).unwrap();
        assert!(s.user_assets.lock().unwrap().current.contains_key("ref0"));
        s.set_user_asset("ref0", None).unwrap();
        let u = s.user_assets.lock().unwrap();
        assert!(!u.current.contains_key("ref0"), "the cleared reference is still held as current");
        assert!(matches!(u.pending.iter().find(|(k, _)| k == "ref0"), Some((_, None))), "the engine is not told to empty ref0");
        drop(u);
        assert!(!s.ui_memory().assets.contains_key("ref0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_loaded_impulse_response_reaches_the_engine_and_the_state() {
        use soundcraft_dsp::plugins::fs::amp::amp_engine_dsp::{Role, param};
        use soundcraft_dsp::plugins::fs::amp::{AMP_PARAMS, IR_KEYS};
        let dir = std::env::temp_dir().join(format!("plugin-export-ir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("dirac.wav");
        let mut ir = vec![0.0f32; 480];
        ir[0] = 1.0;
        write_wav(&file, 48_000, &ir);
        let path = file.display().to_string();

        let export = crate::export("fs_amp").unwrap();
        let s = Shared::new(export).unwrap();
        // The first amp, its cabinet on IR.
        let cab = param(0, Role::Cab).and_then(|i| AMP_PARAMS.get(i)).unwrap();
        let ci = s.index_of_name(cab.id).unwrap();
        s.set_from_outside(ci, 1.0);
        let mut e = Engine::new(Arc::clone(&s));
        assert!(e.activate(48_000.0, 256, 2));
        let built_in = amp_through(&mut e, 40);

        // A bad file changes nothing.
        assert!(s.set_user_asset(IR_KEYS[0], Some(&dir.join("missing.wav").display().to_string())).is_err());
        assert!(s.ui_memory().assets.is_empty());

        // The file plays from the next block on and is in the state.
        s.set_user_asset(IR_KEYS[0], Some(&path)).unwrap();
        let mut fresh = Engine::new(Arc::clone(&s));
        assert!(fresh.activate(48_000.0, 256, 2));
        let reference = amp_through(&mut fresh, 40);
        let mut again = Engine::new(Arc::clone(&s));
        assert!(again.activate(48_000.0, 256, 2));
        s.set_user_asset(IR_KEYS[0], Some(&path)).unwrap();
        let swapped = amp_through(&mut again, 40);
        assert!(reference != built_in, "the file's response sounds different from the built-in");
        assert_eq!(swapped, reference, "loaded while running, it plays as when loaded first");
        assert_eq!(s.ui_memory().assets.get(IR_KEYS[0]), Some(&path));

        // Saved and restored: a new instance plays the file.
        let blob = s.save_state(&[]);
        let t = Shared::new(export).unwrap();
        assert!(t.load_state(&blob).is_some());
        assert_eq!(t.ui_memory().assets.get(IR_KEYS[0]), Some(&path));
        let mut restored = Engine::new(Arc::clone(&t));
        assert!(restored.activate(48_000.0, 256, 2));
        assert_eq!(amp_through(&mut restored, 40), reference);

        // Back to the built-in.
        s.set_user_asset(IR_KEYS[0], None).unwrap();
        assert!(s.ui_memory().assets.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn edits_queue_in_order_and_refuse_when_full() {
        let q = EditQueue::new(4);
        assert!(q.push(EditKind::Begin, 3, 0.0));
        assert!(q.push(EditKind::Value, 3, -2.5));
        assert!(q.push(EditKind::End, 3, 0.0));
        assert!(q.push(EditKind::Value, (1 << 30) - 1, f32::MAX));
        assert!(!q.push(EditKind::Value, 1, 1.0), "full");
        assert_eq!(q.pop(), Some((EditKind::Begin, 3, 0.0)));
        assert_eq!(q.pop(), Some((EditKind::Value, 3, -2.5)));
        assert_eq!(q.pop(), Some((EditKind::End, 3, 0.0)));
        assert_eq!(q.pop(), Some((EditKind::Value, (1 << 30) - 1, f32::MAX)));
        assert_eq!(q.pop(), None);
        assert!(q.is_empty());
        assert!(!q.push(EditKind::Value, 1 << 30, 0.0), "index out of range");
    }

    #[test]
    fn meters_take_the_running_maxima() {
        let m = Meters::default();
        assert_eq!(m.take().blocks, 0);
        m.publish(0.5, [0.25, f32::NAN], 3.0, &[1.0, f32::INFINITY, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        m.publish(0.1, [0.75, 0.5], 1.0, &[2.0; 8]);
        let r = m.take();
        assert_eq!(r.blocks, 2);
        assert_eq!(r.peak, [0.75, 0.5]);
        assert_eq!(r.gr_max, 3.0);
        assert_eq!((r.in_peak, r.out_peak, r.gr), (0.1, 0.75, 1.0));
        assert_eq!(r.readouts, [2.0; 8]);
        let again = m.take();
        assert_eq!(again.peak, [0.0, 0.0]);
        assert_eq!(again.gr_max, 0.0);
    }
}
