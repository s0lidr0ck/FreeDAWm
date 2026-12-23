//! The plug-ins' own editors: FreeDAWm's FireStation editors (`soundcraft_editors`'s
//! [`StandaloneEditor`]) drawn with egui in the host's window (`soundcraft_plugin_window`),
//! against an [`EditorHost`] made of the instance's [`Shared`] store. The VST3 view and the CLAP
//! `clap.gui` extension (in `vst3.rs` / `clap.rs`) are thin shells over [`Gui`]; this module has
//! no unsafe code.
//!
//! - **Parameters.** The editor reads every value from [`Shared`] each frame (so host automation
//!   and the host's generic editor show at once) and repaints at about 30 Hz while open. An edit
//!   goes to the engine through [`Shared::set_from_outside`] (atomics: the engine takes it
//!   before its next block, no lock on the audio thread) and to the host through the shell's
//!   [`Link`] as begin / perform / end (VST3 `IComponentHandler`, CLAP gesture and value
//!   events).
//! - **Meters.** What the audio thread published after its last block ([`crate::core::Meters`],
//!   atomics) and the engine's analysis streams, as FreeDAWm's own Mix window feeds the editor.
//! - **Presets.** The editors' factory presets, and user presets in FreeDAWm's own preset folder
//!   (`<FreeDAWm settings folder>/Presets/<plugin>`, the same files the app lists and writes).
//! - **The editor's own state** (preset name, its stored UI state, the derived-parameter memory)
//!   lives in [`Shared`] and is saved with the plug-in's state.
//! - **Instruments** (Burley, Steeple, Cicada, Lift, Pantry, Juke) draw their FreeDAWm windows
//!   (`soundcraft_editors::instruments`) against an `InstrumentHost` made of the same store: their
//!   parameter changes are gestures as above; a sample, a Pantry note, a Juke cell or Cicada's
//!   user wavetable is loaded from a file picked in the window (or dropped on it, where the
//!   window receives drops) off the UI thread and handed to the engine as Amp's impulse
//!   responses are ([`Shared::set_user_asset`], [`crate::assets`]), its path saved with the state.
//!   What needs a whole FreeDAWm session (the modulation matrix, the step sequencer, recording
//!   from a selection, kit downloads) says so.

use crate::core::Shared;
use serde_json::{Map, Value};
use soundcraft_editors::editor_kit::presets::DirtyRef;
use soundcraft_editors::editor_kit::standalone::{StandaloneEditor, fonts_and_theme};
use soundcraft_editors::editor_kit::{EditorHost, GestureEvent, Host, ParamGestures};
use soundcraft_editors::instrument_host::{DropTarget, InstOp, InstrumentHost, WindowSwitches};
use soundcraft_editors::instruments;
use soundcraft_editors::meters::{Meters, ModuleMeter};
use soundcraft_model::{Insert, ModuleId, SourceAudio, SourceId, TrackId};
use soundcraft_plugin_window::{Driver, PluginWindow, RawParent, ResizeFn, UiFn, WindowOptions, egui, request_resize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The plug-ins that open their FreeDAWm editor; every other one shows the host's generic
/// parameter editor. Adding one is a line here, once its editor runs standalone
/// (`soundcraft_editors::editor_kit::standalone::PLUGINS`).
pub const EDITORS: &[&str] = &[
    "fs_comp",
    "fs_delay",
    "fs_dist",
    "fs_twine",
    "fs_amp",
    "fs_sat",
    "fs_tape",
    "fs_filter",
    "fs_reverb",
    "fs_chamber",
    "fs_mod",
    "fs_pitch",
    "fs_transient",
    "fs_swale",
    "fs_sift",
    "fs_manners",
    "fs_vint",
    "rez",
    "lull",
    "sprawl",
    "keel",
    "heft",
    "spectrum",
    "loudness",
    "phase_meter",
    "tuner",
    "autopitch",
    "fs_shale",
    "fs_levelup",
    "fs_copyq",
    "fs_cleanq",
];

/// The module id the editor's snapshot carries (a plug-in has one module).
const MODULE: ModuleId = ModuleId(1);

/// The track an instrument window draws for (a plug-in has one).
const TRACK: TrackId = TrackId(1);

/// How often an open editor redraws without input (meters, automation).
const REFRESH: Duration = Duration::from_millis(33);

/// How long a status message stays up.
const STATUS_FOR: Duration = Duration::from_secs(4);

/// Whether `id` opens its own editor: an effect of [`EDITORS`], or one of the instruments with a
/// window (`soundcraft_editors::instruments::INSTRUMENTS`).
pub fn has_editor(id: &str) -> bool {
    EDITORS.contains(&id) || instruments::has_window(id)
}

/// Whether `id` draws an instrument window.
fn is_instrument(id: &str) -> bool {
    instruments::has_window(id)
}

/// What the editor tells the plug-in's host. Called on the host's UI thread (from inside a
/// frame), never from the audio thread.
pub trait Link: Send + Sync {
    /// The user starts changing parameter `index` (VST3 `beginEdit`, CLAP gesture begin).
    fn begin(&self, index: usize);
    /// Its new plain value (VST3 `performEdit` normalized, CLAP a parameter-value event).
    fn perform(&self, index: usize, plain: f32);
    /// The change is over (VST3 `endEdit`, CLAP gesture end).
    fn end(&self, index: usize);
    /// The editor's own part of the state changed (preset name, UI state): the project should
    /// be saved.
    fn state_changed(&self) {}
}

/// `points` of editor in host units at `scale` (pixels on Windows and Linux, points on macOS).
pub fn to_host(points: egui::Vec2, scale: f32) -> (u32, u32) {
    let s = if cfg!(target_os = "macos") || !scale.is_finite() || scale <= 0.0 { 1.0 } else { scale };
    ((points.x * s).round().max(1.0) as u32, (points.y * s).round().max(1.0) as u32)
}

/// The size the editor asks for now (it can follow a parameter: Dist's circuit), in host units
/// at `scale`; `None` for a plug-in without an editor.
pub fn wanted_size(shared: &Shared, scale: f32) -> Option<(u32, u32)> {
    if !has_editor(shared.export.id) {
        return None;
    }
    if is_instrument(shared.export.id) {
        return instruments::size(shared.export.id).map(|s| to_host(s, scale));
    }
    let ed = StandaloneEditor::new(shared.export.id)?;
    Some(to_host(ed.size(&snapshot(shared)), scale))
}

/// The size a fresh instance's editor opens at (default parameters), in host units at `scale`.
pub fn default_size(id: &str, scale: f32) -> Option<(u32, u32)> {
    if !has_editor(id) {
        return None;
    }
    if is_instrument(id) {
        return instruments::size(id).map(|s| to_host(s, scale));
    }
    let ed = StandaloneEditor::new(id)?;
    Some(to_host(ed.size(&Insert::new(id)), scale))
}

/// FreeDAWm's plug-in preset folder: `Presets` in its settings folder (`$FREEDAWM_CONFIG_DIR`
/// when set, else the platform's per-user one), as the app's Library keeps it.
pub fn preset_root() -> Option<PathBuf> {
    let env = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let config = if let Some(dir) = env("FREEDAWM_CONFIG_DIR").or_else(|| env("SOUNDCRAFT_CONFIG_DIR")) {
        PathBuf::from(dir)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(env("HOME")?).join("Library").join("Application Support").join("FreeDAWm")
    } else if cfg!(windows) {
        PathBuf::from(env("APPDATA")?).join("FreeDAWm")
    } else {
        env("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config")))?.join("freedawm")
    };
    Some(config.join("Presets"))
}

/// The module as FreeDAWm keeps it, from the shared store.
fn snapshot(shared: &Shared) -> Insert {
    let mut ins = Insert::new(shared.info.id);
    ins.id = MODULE;
    refresh(&mut ins, shared);
    ins
}

/// Brings `ins` up to the shared store: every parameter value, the preset name, the editor's
/// stored state and memory.
fn refresh(ins: &mut Insert, shared: &Shared) {
    for (i, p) in shared.info.params.iter().enumerate() {
        let v = shared.value(i);
        match ins.params.get_mut(p.id) {
            Some(slot) => *slot = v,
            None => {
                ins.params.insert(p.id.to_string(), v);
            }
        }
    }
    if let Some(b) = shared.bypass_index() {
        ins.bypass = shared.value(b) >= 0.5;
    }
    let ui = shared.ui_memory();
    if !ui.preset.is_empty() {
        ins.preset = ui.preset;
    }
    ins.state = module_state(shared, ui.state);
    ins.memory = ui.memory;
    ins.assets = ui.assets;
}

/// Whether the engine's own state is the module's stored state (CopyQ's targets, CleanQ's
/// ceiling: engines that make it ready for the audio thread), as FreeDAWm keeps it in
/// `Insert::state`; every other editor keeps its UI state there.
fn engine_owns_state(shared: &Shared) -> bool {
    soundcraft_dsp::plugins::fs::engine(shared.export.id).is_some_and(|e| e.prepare_state.is_some())
}

/// What the editor sees as `Insert::state`: the engine's state for [`engine_owns_state`]
/// engines, else the editor's own stored state.
fn module_state(shared: &Shared, ui_state: Option<String>) -> Option<String> {
    if engine_owns_state(shared) {
        let st = shared.engine_state();
        (!st.is_empty()).then(|| soundcraft_model::b64::encode(&st))
    } else {
        ui_state
    }
}

/// Whether rfd has a dialog to show: always on Windows and macOS; on Linux the desktop portal
/// (on the session bus) or zenity.
fn file_dialog_available() -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    let on_path = |name: &str| std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(name).is_file()));
    std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() || on_path("zenity")
}

/// The editor's [`EditorHost`]: the shared store, and the shell's link to the host.
struct PlugHost {
    shared: Arc<Shared>,
    link: Arc<dyn Link>,
    ins: Insert,
    gestures: ParamGestures,
    dirty: Option<DirtyRef>,
    status: Option<(String, Instant)>,
    presets: Option<PathBuf>,
    /// An instrument's samples as the window sees them: the source id it is shown under, its
    /// key, the audio made once for the waveform, and the sample that audio was made from.
    sources: Vec<(SourceId, String, Option<Arc<SourceAudio>>, Arc<dyn soundcraft_dsp::SampleSource>)>,
    /// Where files dropped on the window go, this frame.
    drops: Vec<(egui::Rect, DropTarget)>,
    /// Juke cells loaded since the last frame (their pad then plays its sample).
    loaded: Arc<Mutex<Vec<String>>>,
}

/// The system's open dialog (rfd, as the app uses it), modal on the editor's thread: one file,
/// or with `many` several. Empty when cancelled.
fn pick_files(title: &str, exts: &[&str], many: bool) -> Vec<String> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if !exts.is_empty() {
        dialog = dialog.add_filter("Supported files", exts);
    }
    let picked = if many { dialog.pick_files().unwrap_or_default() } else { dialog.pick_file().into_iter().collect() };
    picked.into_iter().map(|p| p.display().to_string()).collect()
}

impl PlugHost {
    /// Puts `msg` on the status line (empty: clears it).
    fn say(&mut self, msg: String) {
        self.status = (!msg.is_empty()).then(|| (msg, Instant::now()));
    }

    fn new(shared: Arc<Shared>, link: Arc<dyn Link>) -> PlugHost {
        PlugHost {
            ins: snapshot(&shared),
            shared,
            link,
            gestures: ParamGestures::default(),
            dirty: None,
            status: None,
            presets: preset_root(),
            sources: Vec::new(),
            drops: Vec::new(),
            loaded: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// The instrument as its window draws it: the shared store, and its samples by the source
    /// ids it shows them under (Lift's `sample`, the keyed ones in `samples`).
    fn instrument_now(&mut self) -> Insert {
        refresh(&mut self.ins, &self.shared);
        let mut ins = self.ins.clone();
        let held = self.shared.held_assets();
        let mut sources = Vec::with_capacity(held.len());
        for (next, (key, l)) in (1u64..).zip(held.iter()) {
            let id = SourceId(next);
            // The waveform's audio, made once per sample.
            let audio = self
                .sources
                .iter()
                .find(|(_, k, a, from)| k == key && a.is_some() && Arc::ptr_eq(from, &l.asset))
                .and_then(|(_, _, a, _)| a.clone())
                .or_else(|| {
                    l.audio.as_ref().map(|b| {
                        let buf = soundcraft_audio_io::AudioBuffer { sample_rate: b.sample_rate.max(1.0) as u32, channels: b.channels.clone() };
                        Arc::new(SourceAudio::new(buf))
                    })
                });
            sources.push((id, key.clone(), audio, Arc::clone(&l.asset)));
            if key == crate::assets::SAMPLE {
                ins.sample = Some(id);
            } else if key != soundcraft_dsp::PREPARED_ASSET_KEY {
                ins.samples.insert(key.clone(), id);
            }
        }
        self.sources = sources;
        ins
    }

    /// Loads `items` (`(key, path)`) off this thread; the status line says what happened.
    fn load(&mut self, items: Vec<(String, String)>) {
        if items.is_empty() {
            return;
        }
        let what = if items.len() == 1 {
            std::path::Path::new(&items[0].1).file_name().and_then(|n| n.to_str()).unwrap_or("the file").to_string()
        } else {
            format!("{} files", items.len())
        };
        self.say(format!("Loading {what}…"));
        let loaded = Arc::clone(&self.loaded);
        let juke = self.shared.export.id == "juke";
        let done: Option<Box<dyn Fn(&str) + Send>> = juke.then(|| {
            Box::new(move |key: &str| loaded.lock().unwrap_or_else(PoisonError::into_inner).push(key.to_string())) as Box<dyn Fn(&str) + Send>
        });
        self.shared.load_files(items, done);
    }

    /// What happened since the last frame: Juke pads given a sample play it (as FreeDAWm's
    /// `mix.kit_sample_load` does, one edit for the host), and the load's message.
    fn after_loads(&mut self) {
        let keys = std::mem::take(&mut *self.loaded.lock().unwrap_or_else(PoisonError::into_inner));
        for key in keys {
            if let Some((pad, _, _)) = soundcraft_dsp::plugins::juke::parse_sample_key(&key) {
                let id = format!("p{}_source", pad + 1);
                if self.shared.index_of_name(&id).is_some_and(|i| self.shared.value(i).round() as i64 == 1) {
                    let list = [(id.as_str(), 0.0f32)];
                    self.apply(&list);
                    self.gestures.set(&list);
                    self.forward();
                }
            }
        }
        if let Some(note) = self.shared.take_load_note() {
            self.say(note);
        } else if self.status.as_ref().is_some_and(|(m, _)| m.starts_with("Loading ")) && !self.shared.is_loading() {
            self.status = None;
        }
        self.shared.collect_released();
    }

    /// The keys of the instrument's samples whose key starts with `prefix`.
    fn keys_with(&self, prefix: &str) -> Vec<String> {
        self.shared.held_assets().into_keys().filter(|k| k.starts_with(prefix)).collect()
    }

    /// Files dropped on the window this frame, routed to the drop target under the pointer (else
    /// to the instrument's own place for a file: Lift's sample, Pantry's notes, Cicada's table).
    fn take_drops(&mut self, ctx: &egui::Context) {
        let (files, at) = ctx.input(|i| (i.raw.dropped_files.clone(), i.pointer.latest_pos()));
        let paths: Vec<String> = files.iter().map(|f| f.path().display().to_string()).filter(|p| !p.is_empty()).collect();
        if paths.is_empty() {
            return;
        }
        let target = at.and_then(|p| self.drops.iter().rev().find(|(r, _)| r.contains(p)).map(|(_, t)| *t)).or(match self.shared.export.id {
            "sampler" => Some(DropTarget::Sample),
            "multisampler" => Some(DropTarget::Multisample),
            "wavetable_synth" => Some(DropTarget::Wavetable),
            _ => None,
        });
        let first = paths.first().cloned().unwrap_or_default();
        match target {
            Some(DropTarget::Sample) => self.load(vec![(crate::assets::SAMPLE.into(), first)]),
            Some(DropTarget::Wavetable) => self.load(vec![(soundcraft_dsp::PREPARED_ASSET_KEY.into(), first)]),
            Some(DropTarget::Multisample) => self.import_notes(&paths),
            Some(DropTarget::KitCell { pad, layer, robin }) => self.load(vec![(soundcraft_dsp::plugins::juke::sample_key(pad, layer, robin), first)]),
            Some(DropTarget::KitImport { .. }) => {
                self.say("Importing a kit folder or a drum take is in FreeDAWm: drop a sample on a pad's cell".into())
            }
            None => self.say("Drop the file on a pad's sample cell".into()),
        }
    }

    /// Pantry: `paths` placed by their names (as FreeDAWm's Import), loaded.
    fn import_notes(&mut self, paths: &[String]) {
        let held = self.keys_with("n");
        let (placed, left) = crate::assets::pantry_places(paths, &held);
        if placed.is_empty() {
            self.say("No sample there says its note and velocity in its name (as `Piano C3 v95.wav` or `060_C3_v095_rr1.wav`)".into());
            return;
        }
        self.load(placed);
        if left > 0 {
            self.say(format!("Loading {} samples ({left} without a note in the name, or more than fit, left out)…", paths.len() - left));
        }
    }
    /// Applies `list` to the store (the engine takes it before its next block) and the snapshot.
    fn apply(&mut self, list: &[(&str, f32)]) {
        for (id, v) in list {
            let Some(i) = self.shared.index_of_name(id) else { continue };
            let Some(p) = self.shared.param(i) else { continue };
            if !v.is_finite() {
                continue;
            }
            let v = p.clamp(*v);
            self.shared.set_from_outside(i, v);
            if let Some(slot) = self.ins.params.get_mut(*id) {
                *slot = v;
            }
        }
    }

    /// Sends the gestures made since the last call to the host.
    fn forward(&mut self) {
        for e in self.gestures.drain() {
            let (GestureEvent::Begin(id) | GestureEvent::Perform(id, _) | GestureEvent::End(id)) = &e;
            let Some(i) = self.shared.index_of_name(id) else { continue };
            match e {
                GestureEvent::Begin(_) => self.link.begin(i),
                GestureEvent::Perform(_, v) => {
                    if v.is_finite() {
                        self.link.perform(i, self.shared.param(i).map_or(v, |p| p.clamp(v)));
                    }
                }
                GestureEvent::End(_) => self.link.end(i),
            }
        }
    }

    fn set_ui(&mut self, f: impl FnOnce(&mut crate::core::UiMemory)) {
        self.shared.edit_ui_memory(f);
        let ui = self.shared.ui_memory();
        if !ui.preset.is_empty() {
            self.ins.preset = ui.preset;
        }
        self.ins.state = module_state(&self.shared, ui.state);
        self.ins.memory = ui.memory;
        self.ins.assets = ui.assets;
        self.link.state_changed();
    }

    fn owned(list: &Map<String, Value>) -> Vec<(String, f32)> {
        list.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()? as f32))).collect()
    }
}

impl EditorHost for PlugHost {
    fn set_params(&mut self, _host: &Host, list: &[(&str, f32)]) {
        self.apply(list);
        self.gestures.set(list);
        self.forward();
    }

    fn set_params_merged(&mut self, _host: &Host, list: &[(&str, f32)], _gesture: &str) {
        self.apply(list);
        self.gestures.merged(list);
        self.forward();
    }

    fn end_gesture(&mut self) {
        self.gestures.end();
        self.forward();
    }

    /// A preset is one complete edit per parameter (inside a gesture still open, part of it).
    fn recall_preset(&mut self, _host: &Host, name: &str, params: &Map<String, Value>, _gesture: &str) {
        let owned = Self::owned(params);
        let list: Vec<(&str, f32)> = owned.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        self.apply(&list);
        self.gestures.set(&list);
        self.forward();
        let name = name.to_string();
        self.set_ui(|m| m.preset = name);
    }

    fn name_preset(&mut self, _host: &Host, name: &str) {
        let name = name.to_string();
        self.set_ui(|m| m.preset = name);
    }

    fn restore_with_memory(&mut self, host: &Host, params: &Map<String, Value>, memory: &BTreeMap<String, f32>) {
        let memory = memory.clone();
        self.set_ui(|m| m.memory = memory);
        let owned = Self::owned(params);
        let list: Vec<(&str, f32)> = owned.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        self.set_params(host, &list);
    }

    fn set_state(&mut self, _host: &Host, bytes: &[u8], _gesture: Option<&str>) {
        if engine_owns_state(&self.shared) {
            // Made ready here and handed to the audio thread before its next block.
            self.shared.set_engine_state(bytes.to_vec());
            self.set_ui(|_| {});
            return;
        }
        let state = soundcraft_model::b64::encode(bytes);
        self.set_ui(|m| m.state = Some(state));
    }

    /// LevelUp's reference tracks: decoded, resampled and measured here, handed to the engine as
    /// its `ref0`..`ref3` asset, the path kept in the state (as Amp's impulse responses).
    fn load_reference(&mut self, _host: &Host, slot: usize, path: Option<&str>) -> Result<(), String> {
        let key = soundcraft_dsp::REFERENCE_KEYS.get(slot).ok_or_else(|| format!("no reference slot {}", slot + 1))?;
        if usize::from(self.shared.info.references) <= slot {
            return Err("This plug-in has no reference tracks".into());
        }
        self.shared.set_user_asset(key, path)?;
        self.set_ui(|_| {});
        Ok(())
    }

    /// The DAW commands an editor runs that the plug-in can do on its own: CopyQ's targets
    /// (`mix.module_copyq`, written into its state) and measuring a profile from a file or a
    /// factory slope (`mix.copyq_measure`). What needs a FreeDAWm session (measuring the edit
    /// selection, Freeze, adding a CleanQ) is refused with a message.
    fn command(&mut self, host: &Host, id: &str, params: Value, _merge: Option<&str>) -> Result<Value, String> {
        match id {
            "mix.module_copyq" if self.shared.export.id == "fs_copyq" => {
                let (st, out) = copyq::set_match(&self.shared.engine_state(), &params)?;
                self.set_state(host, &st, None);
                Ok(out)
            }
            "mix.copyq_measure" => copyq::measure(&params),
            "mix.module_guides" | "mix.module_ceiling" if self.shared.export.id == "fs_cleanq" => {
                let (st, out) = cleanq::edit(id, &self.shared.engine_state(), &params)?;
                self.set_state(host, &st, None);
                Ok(out)
            }
            // The plain store of the module's state (CleanQ's bookkeeping).
            "mix.module_state" if engine_owns_state(&self.shared) => {
                let bytes = match params.get("state") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::String(b)) => soundcraft_model::b64::decode(b).ok_or("`state` must be base64")?,
                    Some(_) => return Err("`state` must be base64 or null".into()),
                };
                let n = bytes.len();
                self.set_state(host, &bytes, None);
                Ok(serde_json::json!({"bytes": n}))
            }
            "mix.module_add" => Err("Adding a module works inside FreeDAWm".into()),
            _ => Err("This works inside FreeDAWm".into()),
        }
    }

    fn can_pick_open(&self) -> bool {
        file_dialog_available()
    }

    fn set_ui_state(&mut self, _host: &Host, entries: &[(&str, Value)]) {
        let mut m = soundcraft_editors::editor_kit::ui_state(&self.ins);
        for (k, v) in entries {
            m.insert((*k).to_string(), v.clone());
        }
        let state = soundcraft_model::b64::encode(Value::Object(m).to_string().as_bytes());
        self.set_ui(|u| u.state = Some(state));
    }

    fn action(&mut self, _host: &Host, name: &str) {
        // The engine's one-off actions (a meter's reset…) run before its next block.
        if !self.shared.request_action(name) {
            self.say(format!("{name}: not available in the plug-in"));
        }
    }

    /// The module's own bypass (Plumb's header): the plug-in's bypass parameter, one edit the
    /// host records. Engines without one (the host bypasses them itself) ignore it.
    fn set_bypass(&mut self, host: &Host, on: bool) {
        if let Some(name) = self.shared.bypass_index().and_then(|b| self.shared.info.params.get(b)).map(|p| p.id) {
            self.set_params(host, &[(name, if on { 1.0 } else { 0.0 })]);
        }
    }

    /// Amp's Load IR…: the file is decoded and made ready here (the editor's thread, never the
    /// audio thread), handed to the engine for its next block and kept in the plug-in's state;
    /// the amp's Cabinet goes to IR, one edit the host records, as in FreeDAWm.
    fn load_impulse(&mut self, host: &Host, amp: usize, path: &str) {
        use soundcraft_dsp::plugins::fs::amp::amp_engine_dsp::{Role, param};
        use soundcraft_dsp::plugins::fs::amp::{AMP_PARAMS, IR_KEYS};
        let Some(key) = IR_KEYS.get(amp) else { return };
        match self.shared.set_user_asset(key, Some(path)) {
            Ok(()) => {
                if let Some(cab) = param(amp, Role::Cab).and_then(|i| AMP_PARAMS.get(i)) {
                    self.set_params(host, &[(cab.id, 1.0)]);
                }
                let name = std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
                self.say(format!("Impulse response loaded: {name}"));
            }
            Err(err) => self.say(format!("Could not load the impulse response: {err}")),
        }
    }

    fn live_module(&self, _host: &Host) -> Option<Insert> {
        let mut ins = self.ins.clone();
        refresh(&mut ins, &self.shared);
        Some(ins)
    }

    fn preset_root(&self) -> Option<PathBuf> {
        self.presets.clone()
    }

    fn dirty_ref(&mut self, _host: &Host) -> Option<&mut DirtyRef> {
        self.dirty.as_mut()
    }

    fn put_dirty_ref(&mut self, _host: &Host, r: DirtyRef) {
        self.dirty = Some(r);
    }

    fn status(&mut self, msg: String) {
        self.say(msg);
    }

    /// The system's open-file dialog (rfd, as the app uses it), modal on the editor's thread.
    /// On Linux it asks the desktop portal, then zenity; with neither there is no dialog, and the
    /// status line says so.
    fn pick_open(&mut self, purpose: &str, exts: &[&str]) -> Option<String> {
        let title = match purpose {
            "mix.module_ir" => "Load Impulse Response",
            "mix.sampler_load" | "mix.kit_sample_load" => "Load Sample",
            "mix.wavetable_import" => "Import Wavetable",
            _ => "Open File",
        };
        let picked = pick_files(title, exts, false).into_iter().next();
        if picked.is_none() && !file_dialog_available() {
            self.say("No file dialog on this system: install xdg-desktop-portal (or zenity) to load files".into());
        }
        picked
    }

    fn take_script_tab(&mut self, _host: &Host) -> Option<String> {
        None
    }

    fn channels(&self, _host: &Host) -> usize {
        self.shared.channels()
    }

    fn tempo_bpm(&self) -> f32 {
        self.shared.meters.tempo()
    }
}

/// The instrument windows' host: the same store, and the instrument's samples.
impl InstrumentHost for PlugHost {
    fn op(&mut self, _track: TrackId, op: InstOp, merge: Option<&str>) -> Result<Value, String> {
        use soundcraft_dsp::plugins::juke;
        let juke_key = |p: &Value| -> Option<String> {
            let n = |k: &str, d: u64| p.get(k).and_then(Value::as_u64).unwrap_or(d) as usize;
            let (pad, layer, robin) = (n("pad", 0), n("layer", 1), n("robin", 1));
            (pad >= 1 && layer >= 1 && robin >= 1).then(|| juke::sample_key(pad - 1, layer - 1, robin - 1))
        };
        match op {
            InstOp::Param { param, value } => {
                let list = [(param.as_str(), value)];
                self.apply(&list);
                match merge {
                    Some(_) => self.gestures.merged(&list),
                    None => self.gestures.set(&list),
                }
                self.forward();
                Ok(Value::Null)
            }
            InstOp::Recall { params, preset, modulation, .. } => {
                let owned = Self::owned(&params);
                let list: Vec<(&str, f32)> = owned.iter().map(|(k, v)| (k.as_str(), *v)).collect();
                self.apply(&list);
                self.gestures.set(&list);
                self.forward();
                let name = preset.clone();
                self.set_ui(|m| m.preset = name);
                if modulation.as_ref().is_some_and(|m| !m.is_null()) {
                    self.say(format!("{preset}: its modulation patch plays in FreeDAWm (the plug-in takes its settings)"));
                }
                Ok(Value::Null)
            }
            InstOp::SampleLoad { path } => {
                self.load(vec![(crate::assets::SAMPLE.into(), path)]);
                Ok(Value::Null)
            }
            InstOp::SampleClear => {
                self.shared.set_user_asset(crate::assets::SAMPLE, None)?;
                Ok(Value::Null)
            }
            InstOp::WavetableClear => {
                self.shared.set_user_asset(soundcraft_dsp::PREPARED_ASSET_KEY, None)?;
                Ok(Value::Null)
            }
            InstOp::Command { id: "mix.kit_sample_load", params } => {
                let key = juke_key(&params).ok_or("no such pad")?;
                let path = params.get("path").and_then(Value::as_str).ok_or("no file")?.to_string();
                self.load(vec![(key, path)]);
                Ok(Value::Null)
            }
            InstOp::Command { id: "mix.kit_sample_clear", params } => {
                let pad = params.get("pad").and_then(Value::as_u64).unwrap_or(0) as usize;
                let prefix = match (params.get("layer").and_then(Value::as_u64), params.get("robin").and_then(Value::as_u64)) {
                    (Some(l), Some(r)) => juke_key(&serde_json::json!({"pad": pad, "layer": l, "robin": r})).unwrap_or_default(),
                    (Some(l), None) => format!("p{pad}.v{l}."),
                    _ => format!("p{pad}."),
                };
                for key in self.keys_with(&prefix) {
                    self.shared.set_user_asset(&key, None)?;
                }
                Ok(Value::Null)
            }
            InstOp::Command { id: "mix.multisample_import", params } => {
                let paths: Vec<String> = params
                    .get("paths")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                self.import_notes(&paths);
                Ok(Value::Null)
            }
            InstOp::Command { id: "mix.multisample_clear", .. } => {
                for key in self.keys_with("n") {
                    self.shared.set_user_asset(&key, None)?;
                }
                Ok(Value::Null)
            }
            InstOp::Command { id, .. } => Err(format!("{}: in FreeDAWm (not in the plug-in)", command_name(id))),
            InstOp::Surprise
            | InstOp::ModAdd { .. }
            | InstOp::ModSet { .. }
            | InstOp::ModRemove { .. }
            | InstOp::MacroAssign { .. }
            | InstOp::MacroName { .. } => Err("The modulation matrix and macros play in FreeDAWm: the plug-in plays the synth without them".into()),
            InstOp::SampleFromSelection | InstOp::SampleEdit { .. } => {
                Err("Recording from a selection and editing the sample are in FreeDAWm".into())
            }
        }
    }

    fn end_gesture(&mut self) {
        self.gestures.end();
        self.forward();
    }

    fn status(&mut self, msg: String) {
        self.say(msg);
    }

    fn instrument(&self, track: TrackId) -> Option<Insert> {
        (track == TRACK).then(|| {
            let mut ins = self.ins.clone();
            refresh(&mut ins, &self.shared);
            for (id, key, _, _) in &self.sources {
                if key == crate::assets::SAMPLE {
                    ins.sample = Some(*id);
                } else if key != soundcraft_dsp::PREPARED_ASSET_KEY {
                    ins.samples.insert(key.clone(), *id);
                }
            }
            ins
        })
    }

    fn source(&self, id: SourceId) -> Option<Arc<SourceAudio>> {
        self.sources.iter().find(|s| s.0 == id).and_then(|s| s.2.clone())
    }

    fn source_name(&self, id: SourceId) -> Option<String> {
        let key = &self.sources.iter().find(|s| s.0 == id)?.1;
        self.shared.held_assets().get(key).map(|l| l.name.clone())
    }

    fn preset_root(&self) -> Option<PathBuf> {
        self.presets.clone()
    }

    fn can_pick_open(&self) -> bool {
        EditorHost::can_pick_open(self)
    }

    fn pick_open(&mut self, purpose: &str, exts: &[&str]) -> Option<String> {
        EditorHost::pick_open(self, purpose, exts)
    }

    fn drop_target(&mut self, r: egui::Rect, _track: TrackId, target: DropTarget) {
        self.drops.push((r, target));
    }

    fn window_switches(&self, _track: TrackId) -> Option<WindowSwitches> {
        None
    }

    fn import_wavetable(&mut self, _track: TrackId, path: Option<String>) {
        let path = path.or_else(|| EditorHost::pick_open(self, "mix.wavetable_import", crate::assets::AUDIO_EXTS));
        if let Some(p) = path {
            self.load(vec![(soundcraft_dsp::PREPARED_ASSET_KEY.into(), p)]);
        }
    }

    fn pantry_dialog(&mut self, _track: TrackId, save: bool) {
        if save {
            self.say("Saving an instrument to the Library is in FreeDAWm".into());
            return;
        }
        let paths = pick_files("Load Samples (named by note and velocity)", crate::assets::AUDIO_EXTS, true);
        if paths.is_empty() && !file_dialog_available() {
            self.say("No file dialog on this system: install xdg-desktop-portal (or zenity) to load files".into());
        }
        if !paths.is_empty() {
            self.import_notes(&paths);
        }
    }

    fn instrument_levels(&self, _track: TrackId) -> Option<[f32; 8]> {
        let r = self.shared.meters.take();
        (r.blocks > 0).then_some(r.readouts)
    }
}

/// A FreeDAWm command's id as the user reads it (`mix.kit_import_folder` → "kit import folder").
fn command_name(id: &str) -> String {
    let s = id.split('.').next_back().unwrap_or(id).replace('_', " ");
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// What the window's UI closure owns: the editor (none for an instrument window), its host, and
/// the size last asked for.
struct Frame {
    ed: Option<StandaloneEditor>,
    host: PlugHost,
    frame: u64,
    asked: Option<egui::Vec2>,
}

impl Frame {
    /// The live values as FreeDAWm's meters carry them (`None` before the engine ever ran).
    fn meters(&self) -> Option<Meters> {
        let r = self.host.shared.meters.take();
        if r.blocks == 0 {
            return None;
        }
        let m = ModuleMeter { module: MODULE, in_peak: r.in_peak, out_peak: r.out_peak, gr_db: r.gr, readouts: r.readouts };
        let analysis = self.host.shared.analysis().map(|a| vec![(MODULE, a)]).unwrap_or_default();
        Some(Meters { modules: vec![m], analysis })
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        self.frame += 1;
        if self.frame == 1 {
            // The app's fonts and theme; they take effect from the next frame.
            fonts_and_theme(ui.ctx());
            ui.ctx().request_repaint();
            return;
        }
        ui.set_style(ui.ctx().global_style());
        let Some(ed) = self.ed.as_mut() else {
            self.draw_instrument(ui);
            return;
        };
        refresh(&mut self.host.ins, &self.host.shared);
        let ins = self.host.ins.clone();
        let want = ed.size(&ins);
        let have = ui.ctx().content_rect().size();
        if ((want - have).abs().max_elem() > 0.5) && self.asked != Some(want) {
            self.asked = Some(want);
            request_resize(ui.ctx(), to_host(want, ui.ctx().pixels_per_point()));
        }
        let meters = self.meters();
        let sr = f64::from(self.host.shared.sample_rate());
        let Some(ed) = self.ed.as_mut() else { return };
        let rect = ed.ui(&mut self.host, ui, &ins, meters.as_ref(), sr);
        self.status_line(ui, rect);
        ui.ctx().request_repaint_after(REFRESH);
    }

    /// An instrument's window: the store's values and samples, the meters the engine published.
    fn draw_instrument(&mut self, ui: &mut egui::Ui) {
        self.host.after_loads();
        let ins = self.host.instrument_now();
        self.host.drops.clear();
        // A window drawn taller than it opens (Lift with more rows showing) scrolls rather than
        // hiding its lower controls.
        let rect = egui::ScrollArea::both()
            .id_salt("instrument-window")
            .auto_shrink([false, false])
            .show(ui, |ui| instruments::ui(&mut self.host, ui, TRACK, &ins, false))
            .inner;
        self.host.take_drops(ui.ctx());
        self.status_line(ui, rect);
        ui.ctx().request_repaint_after(REFRESH);
    }

    /// The status line along the editor's bottom edge, while a message is fresh.
    fn status_line(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        if let Some((msg, at)) = &self.host.status {
            if at.elapsed() < STATUS_FOR {
                let r = egui::Rect::from_min_size(rect.left_bottom() - egui::vec2(0.0, 22.0), egui::vec2(rect.width(), 22.0));
                ui.painter().rect_filled(r, 0.0, egui::Color32::from_black_alpha(200));
                ui.painter().text(
                    r.left_center() + egui::vec2(8.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    msg,
                    egui::FontId::proportional(12.0),
                    egui::Color32::WHITE,
                );
                ui.ctx().request_repaint_after(STATUS_FOR.saturating_sub(at.elapsed()));
            } else {
                self.host.status = None;
            }
        }
    }
}

/// How to open a [`Gui`].
pub struct Open {
    pub parent: RawParent,
    /// The host's content scale.
    pub scale: f32,
    pub driver: Driver,
    /// The window's size in host units (what the host was told, or set).
    pub size: (u32, u32),
    /// Forwards the editor's resize requests to the host.
    pub on_resize: ResizeFn,
}

/// An open editor in the host's window. Every call on the host's UI thread.
pub struct Gui {
    window: PluginWindow,
}

impl Gui {
    /// Opens `shared`'s editor in `o.parent`, telling the host through `link`.
    pub fn open(shared: Arc<Shared>, link: Arc<dyn Link>, o: Open) -> Result<Gui, String> {
        if !has_editor(shared.export.id) {
            return Err(format!("{} has no editor", shared.export.id));
        }
        let ed = match is_instrument(shared.export.id) {
            true => None,
            false => Some(StandaloneEditor::new(shared.export.id).ok_or_else(|| format!("{} has no standalone editor", shared.export.id))?),
        };
        let host = PlugHost::new(shared, link);
        let mut frame = Frame { ed, host, frame: 0, asked: None };
        let ui: UiFn = Box::new(move |ui: &mut egui::Ui| frame.draw(ui));
        let opts = WindowOptions {
            size: o.size,
            scale: o.scale,
            fonts: None,
            style: None,
            driver: o.driver,
            frame_rate: 60,
            follow_parent: true,
            min_size: (64, 64),
            max_size: (8192, 8192),
            on_resize_request: Some(o.on_resize),
        };
        PluginWindow::open_with(o.parent, opts, ui).map(|window| Gui { window })
    }

    /// Runs due work (host-driven windows: from the host's timer and fd callbacks).
    pub fn tick(&self) {
        self.window.tick();
    }

    /// The X connection's fd to watch (Linux), for the host's run loop.
    pub fn event_fd(&self) -> Option<i32> {
        self.window.event_fd()
    }

    pub fn set_size(&self, size: (u32, u32)) {
        self.window.set_size(size.0, size.1);
    }

    pub fn set_scale(&self, scale: f32) {
        self.window.set_scale(scale);
    }

    pub fn set_visible(&self, visible: bool) {
        self.window.set_visible(visible);
    }

    /// Frames drawn so far (tests).
    pub fn frames_drawn(&self) -> u64 {
        self.window.frames_drawn()
    }

    /// Closes the window (also on drop).
    pub fn close(self) {
        self.window.close();
    }
}

/// The editor slot of a plug-in instance, as the format shells use it: the window (once the host
/// gave a parent), the size and scale the host set, all on the host's UI thread.
///
/// The host may call back into the plug-in from inside a frame (a resize request answered at once
/// with `onSize` / `set_size`), so the window is only ever reached through `try_lock`: a size set
/// while a frame runs is kept and applied right after it.
pub struct Slot {
    gui: Mutex<Option<Gui>>,
    /// Host units, `width << 32 | height`; 0 until known.
    size: AtomicU64,
    /// The host's content scale (`f32` bits).
    scale: AtomicU32,
    /// A size or scale set while the window was busy, for the next tick.
    pending: AtomicBool,
    visible: AtomicBool,
}

impl Default for Slot {
    fn default() -> Self {
        Slot {
            gui: Mutex::new(None),
            size: AtomicU64::new(0),
            scale: AtomicU32::new(1f32.to_bits()),
            pending: AtomicBool::new(false),
            visible: AtomicBool::new(true),
        }
    }
}

impl Slot {
    pub fn scale(&self) -> f32 {
        f32::from_bits(self.scale.load(Ordering::Relaxed))
    }

    /// The editor's size in host units: what the host last set, else what the editor asks for.
    pub fn size(&self, shared: &Shared) -> (u32, u32) {
        let s = self.size.load(Ordering::Relaxed);
        if s != 0 {
            return ((s >> 32) as u32, s as u32);
        }
        wanted_size(shared, self.scale()).unwrap_or((640, 400))
    }

    /// The size the editor asks for now (VST3 `checkSizeConstraint`, CLAP `adjust_size`): its
    /// layouts are fixed, so any request becomes that.
    pub fn constrain(&self, shared: &Shared) -> (u32, u32) {
        wanted_size(shared, self.scale()).unwrap_or_else(|| self.size(shared))
    }

    /// The host set the window's size.
    pub fn set_size(&self, size: (u32, u32)) {
        let (w, h) = (size.0.clamp(1, 16_384), size.1.clamp(1, 16_384));
        self.size.store(u64::from(w) << 32 | u64::from(h), Ordering::Relaxed);
        self.with(|g| g.set_size((w, h)));
    }

    /// The host set its content scale.
    pub fn set_scale(&self, scale: f32) -> bool {
        if !scale.is_finite() || scale <= 0.0 || scale > 8.0 {
            return false;
        }
        self.scale.store(scale.to_bits(), Ordering::Relaxed);
        self.with(|g| g.set_scale(scale));
        true
    }

    pub fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::Relaxed);
        self.with(|g| g.set_visible(visible));
    }

    /// Runs `f` on the open window now, or marks the size, scale and visibility to be applied at
    /// the next tick when a frame is running.
    fn with(&self, f: impl FnOnce(&Gui)) {
        match self.gui.try_lock() {
            Ok(g) => {
                if let Some(g) = g.as_ref() {
                    f(g);
                }
            }
            Err(std::sync::TryLockError::Poisoned(p)) => {
                if let Some(g) = p.into_inner().as_ref() {
                    f(g);
                }
            }
            Err(std::sync::TryLockError::WouldBlock) => self.pending.store(true, Ordering::Release),
        }
    }

    /// Opens the editor in `parent`. Returns the fd to watch (Linux, host-driven windows).
    pub fn open(
        &self,
        shared: Arc<Shared>,
        link: Arc<dyn Link>,
        parent: RawParent,
        driver: Driver,
        on_resize: ResizeFn,
    ) -> Result<Option<i32>, String> {
        let mut slot = self.gui.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = slot.take() {
            old.close();
        }
        let size = self.size(&shared);
        let gui = Gui::open(shared, link, Open { parent, scale: self.scale(), driver, size, on_resize })?;
        if !self.visible.load(Ordering::Relaxed) {
            gui.set_visible(false);
        }
        let fd = gui.event_fd();
        *slot = Some(gui);
        Ok(fd)
    }

    pub fn is_open(&self) -> bool {
        match self.gui.try_lock() {
            Ok(g) => g.is_some(),
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().is_some(),
            Err(std::sync::TryLockError::WouldBlock) => true,
        }
    }

    /// The host's timer or fd callback: one round of the window's work, then what was set while
    /// it was busy.
    pub fn tick(&self) {
        let Ok(g) = self.gui.try_lock() else { return };
        let Some(g) = g.as_ref() else { return };
        g.tick();
        if self.pending.swap(false, Ordering::AcqRel) {
            let s = self.size.load(Ordering::Relaxed);
            if s != 0 {
                g.set_size(((s >> 32) as u32, s as u32));
            }
            g.set_scale(self.scale());
            g.set_visible(self.visible.load(Ordering::Relaxed));
        }
    }

    /// Frames the open window drew (0 when closed).
    pub fn frames_drawn(&self) -> u64 {
        self.gui.try_lock().ok().and_then(|g| g.as_ref().map(Gui::frames_drawn)).unwrap_or(0)
    }

    /// Closes the window, if open.
    pub fn close(&self) {
        let gui = self.gui.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(g) = gui {
            g.close();
        }
        self.pending.store(false, Ordering::Relaxed);
        self.visible.store(true, Ordering::Relaxed);
    }

    /// Forgets the size the host set (a new editor asks for its own).
    pub fn forget_size(&self) {
        self.size.store(0, Ordering::Relaxed);
    }
}

/// CleanQ's DAW commands, done inside the plug-in (`crates/engine/src/cmd/module_ceiling.rs`
/// does them in FreeDAWm): the guides and the ceiling, kept in its state next to each other.
/// The editor's Learn lays its ceiling through `mix.module_ceiling` too.
mod cleanq {
    use serde_json::{Value, json};
    use soundcraft_dsp::plugins::fs::cleanq::clean_q_ceiling::{self as cl, Ceiling, GRID_N, NUM_NODES, Point};
    use soundcraft_dsp::plugins::fs::cleanq::clean_q_ceiling_state::CeilingState;
    use soundcraft_dsp::plugins::fs::cleanq::clean_q_guide_templates::{self as templates, TEMPLATES};
    use soundcraft_dsp::plugins::fs::cleanq::clean_q_guides::Guides;

    /// `mix.module_guides` or `mix.module_ceiling` on `state`: the new state and the answer.
    pub fn edit(id: &str, state: &[u8], p: &Value) -> Result<(Vec<u8>, Value), String> {
        let mut st = CeilingState::read(state).unwrap_or_default();
        let out = if id == "mix.module_guides" { guides(&mut st, p)? } else { ceiling(&mut st, p)? };
        Ok((st.write(), out))
    }

    fn guides(st: &mut CeilingState, p: &Value) -> Result<Value, String> {
        let template = match p.get("template") {
            None | Some(Value::Null) => None,
            Some(Value::String(k)) => Some(templates::template(k).ok_or_else(|| {
                let ids: Vec<&str> = TEMPLATES.iter().map(|t| t.id).collect();
                format!("no guide template `{k}` (one of: {})", ids.join(", "))
            })?),
            Some(_) => return Err("`template` must be a template's id or name".into()),
        };
        let replace = p.get("replace").and_then(Value::as_bool).unwrap_or(false);
        let mut out = json!({});
        match (template, p.get("guides")) {
            (Some(_), Some(g)) if !g.is_null() => return Err("give `guides` or `template`, not both".into()),
            (Some(tpl), _) => {
                let a = templates::apply(&mut st.guides, tpl, replace);
                out = json!({"added": a.added, "skipped": a.skipped, "full": a.full});
            }
            (None, Some(Value::Null)) => st.guides = Guides::default(),
            (None, Some(v @ Value::Array(_))) => st.guides = Guides::from_json(v),
            (None, _) => return Err("`guides` (an array, or null) or a `template` required".into()),
        }
        out["guides"] = json!(st.guides.list.len());
        Ok(out)
    }

    fn ceiling(st: &mut CeilingState, p: &Value) -> Result<Value, String> {
        st.shape = match (p.get("learn"), p.get("points")) {
            (Some(_), Some(_)) => return Err("give `learn` or `points`, not both".into()),
            (Some(l), None) => {
                let grid: Vec<f64> =
                    l.as_array().ok_or("`learn` must be an array of numbers")?.iter().filter_map(Value::as_f64).filter(|d| d.is_finite()).collect();
                if grid.is_empty() {
                    return Err("Nothing captured yet: play something first.".into());
                }
                if grid.len() != GRID_N {
                    return Err(format!("`learn` must hold {GRID_N} finite values"));
                }
                let c = cl::auto_ceiling(&grid);
                if !c.is_valid() {
                    return Err("Not enough signal to generate from.".into());
                }
                c
            }
            (None, Some(Value::Null)) => Ceiling::default(),
            (None, Some(v)) => {
                let arr = v.as_array().filter(|a| a.len() == NUM_NODES).ok_or_else(|| format!("a ceiling is always {NUM_NODES} [hz, db] nodes"))?;
                let mut c = Ceiling::default();
                for pt in arr {
                    let pair = pt.as_array().filter(|a| a.len() == 2).ok_or("each point is [hz, db]")?;
                    let (Some(hz), Some(db)) = (pair.first().and_then(Value::as_f64), pair.get(1).and_then(Value::as_f64)) else {
                        return Err("each point is [hz, db]".into());
                    };
                    if !hz.is_finite() || !db.is_finite() {
                        return Err("points must be finite".into());
                    }
                    c.pts.push(Point { hz: hz.clamp(cl::GRID_LO, cl::GRID_HI), db: db.clamp(-120.0, 0.0) });
                }
                c.sort();
                c
            }
            (None, None) => return Err("`learn` or `points` required".into()),
        };
        let points = if st.shape.pts.is_empty() { Value::Null } else { json!(st.shape.pts.iter().map(|p| [p.hz, p.db]).collect::<Vec<_>>()) };
        Ok(json!({"points": points}))
    }
}

/// CopyQ's DAW commands, done inside the plug-in (`crates/engine/src/cmd/copyq.rs` does them
/// in FreeDAWm): the same parameters and answers.
mod copyq {
    use serde_json::{Value, json};
    use soundcraft_dsp::plugins::fs::copyq::measure::{MAX_MEASURE_FRAMES, measure_audio};
    use soundcraft_dsp::plugins::fs::copyq::profile::{ALL, CopyQState, LOUD, MAX_TARGETS, Profile, QUIET, clean_name, factory_profiles};

    /// The largest file measured.
    const MAX_FILE_BYTES: u64 = 1 << 30;

    fn profile(v: &Value, what: &str) -> Result<Profile, String> {
        let p = Profile::from_value(v).ok_or_else(|| format!("{what} is not a CopyQ profile"))?;
        if !p.is_measured() {
            return Err(format!("{what} was measured from no sound"));
        }
        Ok(p)
    }

    /// `mix.module_copyq`: the new state (from `state`, CopyQ's current one) and the answer.
    /// Only `targets`: a frozen `source` comes from the session's measuring (Freeze).
    pub fn set_match(state: &[u8], p: &Value) -> Result<(Vec<u8>, Value), String> {
        if p.get("source").is_some() {
            return Err("Freeze works inside FreeDAWm".into());
        }
        let targets = match p.get("targets") {
            None => return Err("No targets given".into()),
            Some(Value::Null) => Vec::new(),
            Some(Value::Array(list)) => {
                if list.len() > MAX_TARGETS {
                    return Err(format!("at most {MAX_TARGETS} targets"));
                }
                let mut out = Vec::with_capacity(list.len());
                for (i, item) in list.iter().enumerate() {
                    let what = format!("target {}", i + 1);
                    let prof = profile(item.get("profile").ok_or_else(|| format!("{what} has no profile"))?, &what)?;
                    let weight = match item.get("weight") {
                        None | Some(Value::Null) => 1.0,
                        Some(w) => w
                            .as_f64()
                            .filter(|w| w.is_finite())
                            .map(|w| w.clamp(0.0, 1.0) as f32)
                            .ok_or_else(|| format!("{what}'s weight must be a number"))?,
                    };
                    out.push((weight, prof));
                }
                out
            }
            Some(_) => return Err("targets must be a list".into()),
        };
        let mut st = CopyQState::read(state).unwrap_or_default();
        st.targets = targets;
        let answer = json!({
            "targets": st.targets.iter().map(|(w, p)| json!({"name": p.name, "weight": w})).collect::<Vec<_>>(),
            "source": st.source.as_ref().map(|p| p.name.clone()),
        });
        Ok((st.write(), answer))
    }

    /// `mix.copyq_measure` from `{path}` or `{factory}` (a selection needs the session).
    pub fn measure(p: &Value) -> Result<Value, String> {
        let gate = p.get("gate").and_then(Value::as_f64).map_or(24.0, |g| g as f32).clamp(6.0, 60.0);
        let factory: Vec<String> = factory_profiles().into_iter().map(|f| f.name).collect();
        let given = p.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty());
        let mut profile = if let Some(want) = p.get("factory").and_then(Value::as_str) {
            factory_profiles().into_iter().find(|f| f.name.eq_ignore_ascii_case(want.trim())).ok_or_else(|| format!("no factory profile `{want}`"))?
        } else if let Some(path) = p.get("path").and_then(Value::as_str) {
            let file = std::path::Path::new(path);
            let shown = file.file_name().and_then(|n| n.to_str()).unwrap_or("file");
            let len = std::fs::metadata(file).map_err(|e| format!("{shown}: {e}"))?.len();
            if len > MAX_FILE_BYTES {
                return Err(format!("{shown}: too large to measure"));
            }
            let bytes = std::fs::read(file).map_err(|e| format!("{shown}: {e}"))?;
            let ext = file.extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase);
            let (_, buf) = soundcraft_audio_io::decode(&bytes, ext.as_deref()).map_err(|e| format!("{shown}: {e}"))?;
            let stem = file.file_stem().and_then(|n| n.to_str()).unwrap_or("Profile");
            let channels: Vec<&[f32]> = buf.channels.iter().map(Vec::as_slice).collect();
            let prof = measure_audio(&channels, f64::from(buf.sample_rate), 0, MAX_MEASURE_FRAMES, gate, given.unwrap_or(stem));
            if !prof.is_measured() {
                return Err(format!("`{shown}` is silent or too short to measure"));
            }
            prof
        } else {
            return Err("Measuring the edit selection works inside FreeDAWm: measure a file".into());
        };
        if let Some(n) = given {
            profile.name = clean_name(n);
        }
        Ok(json!({
            "profile": profile.to_value(),
            "name": profile.name,
            "seconds": profile.seconds.get(ALL).copied().unwrap_or(0.0),
            "stereo": profile.stereo,
            "loud": profile.has_level(LOUD),
            "quiet": profile.has_level(QUIET),
            "factory": factory,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_editor_runs_standalone_and_every_other_plug_in_has_none() {
        for e in &crate::EXPORTS {
            let s = Shared::new(e).unwrap();
            let want = (soundcraft_editors::editor_kit::standalone::PLUGINS.contains(&e.id) && has_editor(e.id)) || instruments::has_window(e.id);
            assert_eq!(wanted_size(&s, 1.0).is_some(), want, "{}", e.id);
        }
        for id in EDITORS {
            assert!(soundcraft_editors::editor_kit::standalone::PLUGINS.contains(id), "{id} is not a standalone editor");
        }
    }

    /// The editor's bypass is the bypass parameter, recorded by the host as one edit; an
    /// engine without one ignores it.
    #[test]
    fn the_editor_bypass_is_the_bypass_parameter() {
        #[derive(Default)]
        struct Seen(Mutex<Vec<(char, usize, f32)>>);
        impl Link for Seen {
            fn begin(&self, i: usize) {
                self.0.lock().unwrap().push(('b', i, 0.0));
            }
            fn perform(&self, i: usize, v: f32) {
                self.0.lock().unwrap().push(('p', i, v));
            }
            fn end(&self, i: usize) {
                self.0.lock().unwrap().push(('e', i, 0.0));
            }
        }
        for id in ["fs_shale", "autopitch"] {
            let shared = Shared::new(crate::export(id).unwrap()).unwrap();
            let seen = Arc::new(Seen::default());
            let mut ph = PlugHost { presets: None, ..PlugHost::new(Arc::clone(&shared), seen.clone()) };
            let ins = ph.ins.clone();
            let host = Host {
                track: soundcraft_model::TrackId(0),
                ins: &ins,
                info: shared.info,
                meters: None,
                sr: 48_000.0,
                rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
                session: Arc::new(soundcraft_model::Session::default()),
            };
            ph.set_bypass(&host, true);
            match shared.bypass_index() {
                Some(b) => {
                    assert_eq!(shared.value(b), 1.0, "{id}");
                    assert_eq!(*seen.0.lock().unwrap(), vec![('b', b, 0.0), ('p', b, 1.0), ('e', b, 0.0)], "{id}");
                    ph.set_bypass(&host, false);
                    assert_eq!(shared.value(b), 0.0, "{id}");
                }
                None => assert!(seen.0.lock().unwrap().is_empty(), "{id}"),
            }
        }
    }

    /// CopyQ's targets are set in the plug-in: measured from a factory slope, written into the
    /// engine's state (made ready for the audio thread) and seen by the editor as its module
    /// state; what needs the session is refused.
    #[test]
    fn copyq_matches_inside_the_plug_in() {
        use soundcraft_dsp::plugins::fs::copyq::profile::{CopyQState, factory_profiles};
        let shared = Shared::new(crate::export("fs_copyq").unwrap()).unwrap();
        struct Quiet;
        impl Link for Quiet {
            fn begin(&self, _: usize) {}
            fn perform(&self, _: usize, _: f32) {}
            fn end(&self, _: usize) {}
        }
        let mut ph = PlugHost { presets: None, ..PlugHost::new(Arc::clone(&shared), Arc::new(Quiet)) };
        let ins = ph.ins.clone();
        let host = Host {
            track: soundcraft_model::TrackId(0),
            ins: &ins,
            info: shared.info,
            meters: None,
            sr: 48_000.0,
            rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
            session: Arc::new(soundcraft_model::Session::default()),
        };
        assert!(EditorHost::can_pick_open(&ph) || cfg!(target_os = "linux"));
        let name = factory_profiles()[0].name.clone();
        let m = ph.command(&host, "mix.copyq_measure", serde_json::json!({"factory": name}), None).unwrap();
        let r = ph.command(&host, "mix.module_copyq", serde_json::json!({"targets": [{"profile": m["profile"], "weight": 0.5}]}), None).unwrap();
        assert_eq!(r["targets"][0]["name"], serde_json::json!(name));
        let st = CopyQState::read(&shared.engine_state()).unwrap();
        assert_eq!(st.targets.len(), 1);
        assert_eq!(st.targets[0].0, 0.5);
        assert_eq!(ph.ins.state_bytes(), Some(shared.engine_state()), "the editor sees it as the module's state");
        assert!(shared.prepared.lock().unwrap().fresh, "made ready for the audio thread");
        // Saved with the plug-in.
        let blob = shared.save_state(&shared.engine_state());
        let t = Shared::new(crate::export("fs_copyq").unwrap()).unwrap();
        assert!(t.load_state(&blob).is_some());
        assert_eq!(t.engine_state(), shared.engine_state());
        // The session's parts are refused.
        assert!(ph.command(&host, "mix.module_copyq", serde_json::json!({"source": m["profile"]}), None).is_err());
        assert!(ph.command(&host, "mix.copyq_measure", serde_json::json!({}), None).is_err());
        assert!(ph.command(&host, "mix.module_add", serde_json::json!({"plugin": "fs_cleanq"}), None).is_err());
        assert!(ph.load_reference(&host, 0, Some("/nonexistent.wav")).is_err(), "CopyQ has no reference slots");
    }

    /// CleanQ's guides and ceiling are edited in the plug-in's state (what Learn and Draw write),
    /// made ready for the audio thread, and the plain state store works.
    #[test]
    fn cleanq_edits_its_state_inside_the_plug_in() {
        use soundcraft_dsp::plugins::fs::cleanq::clean_q_ceiling::{GRID_N, NUM_NODES};
        use soundcraft_dsp::plugins::fs::cleanq::clean_q_ceiling_state::CeilingState;
        let shared = Shared::new(crate::export("fs_cleanq").unwrap()).unwrap();
        struct Quiet;
        impl Link for Quiet {
            fn begin(&self, _: usize) {}
            fn perform(&self, _: usize, _: f32) {}
            fn end(&self, _: usize) {}
        }
        let mut ph = PlugHost { presets: None, ..PlugHost::new(Arc::clone(&shared), Arc::new(Quiet)) };
        let ins = ph.ins.clone();
        let host = Host {
            track: soundcraft_model::TrackId(0),
            ins: &ins,
            info: shared.info,
            meters: None,
            sr: 48_000.0,
            rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
            session: Arc::new(soundcraft_model::Session::default()),
        };
        let r = ph.command(&host, "mix.module_guides", serde_json::json!({"template": "male_vocal"}), Some("g")).unwrap();
        assert!(r["added"].as_u64().unwrap() > 0);
        let st = CeilingState::read(&shared.engine_state()).unwrap();
        assert_eq!(st.guides.list.len() as u64, r["guides"].as_u64().unwrap());
        // Learn: a capture that turns lays a ceiling; the guides stay.
        let grid: Vec<f64> = (0..GRID_N).map(|i| -40.0 - 20.0 * ((i as f64) / 40.0).sin().abs()).collect();
        let r = ph.command(&host, "mix.module_ceiling", serde_json::json!({"learn": grid}), None).unwrap();
        assert_eq!(r["points"].as_array().unwrap().len(), NUM_NODES);
        let st = CeilingState::read(&shared.engine_state()).unwrap();
        assert!(st.shape.is_valid());
        assert!(!st.guides.list.is_empty());
        assert!(shared.prepared.lock().unwrap().fresh, "the ceiling is made ready for the audio thread");
        assert_eq!(ph.ins.state_bytes(), Some(shared.engine_state()));
        // Draw, then Clear.
        let pts: Vec<[f64; 2]> = (0..NUM_NODES).map(|i| [20.0 * 1.5f64.powi(i as i32), -30.0]).collect();
        ph.command(&host, "mix.module_ceiling", serde_json::json!({"points": pts}), Some("ceiling")).unwrap();
        assert!(CeilingState::read(&shared.engine_state()).unwrap().shape.is_valid());
        let r = ph.command(&host, "mix.module_ceiling", serde_json::json!({"points": null}), None).unwrap();
        assert!(r["points"].is_null());
        assert!(ph.command(&host, "mix.module_ceiling", serde_json::json!({"points": [[1.0, 2.0]]}), None).is_err());
        // The plain store.
        let before = shared.engine_state();
        let b64 = soundcraft_model::b64::encode(&before);
        assert_eq!(ph.command(&host, "mix.module_state", serde_json::json!({"state": b64}), None).unwrap()["bytes"], serde_json::json!(before.len()));
        assert_eq!(shared.engine_state(), before);
        assert!(ph.command(&host, "edit.undo", serde_json::json!({}), None).is_err(), "undo is the host's");
    }

    /// The instruments' windows: host operations load samples off the UI thread into the running
    /// engine, which then plays exactly what `soundcraft_dsp`'s engine plays given the same
    /// sample; the state names the files and loads them again.
    mod instruments_host {
        use super::super::*;
        use crate::core::Engine;
        use soundcraft_dsp::SampleSource;

        #[derive(Debug)]
        struct Dropped(std::path::PathBuf);
        impl egui::DroppedFile for Dropped {
            fn path(&self) -> &std::path::Path {
                &self.0
            }
            fn bytes(&self) -> Result<Vec<u8>, String> {
                std::fs::read(&self.0).map_err(|e| e.to_string())
            }
        }

        struct NoLink;
        impl Link for NoLink {
            fn begin(&self, _: usize) {}
            fn perform(&self, _: usize, _: f32) {}
            fn end(&self, _: usize) {}
        }

        const BLOCK: usize = 256;

        fn dir() -> std::path::PathBuf {
            let d = std::env::temp_dir().join(format!("plugin-export-inst-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&d);
            d
        }

        /// A decaying stereo tone, written as a 48 kHz WAV named `name`; its path.
        fn tone(name: &str, freq: f32) -> String {
            let n = 24_000;
            let one: Vec<f32> =
                (0..n).map(|i| 0.5 * (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * (1.0 - i as f32 / n as f32)).collect();
            let buf = soundcraft_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![one.clone(), one] };
            let opts = soundcraft_audio_io::EncodeOptions {
                format: soundcraft_audio_io::FileFormat::Wav,
                bit_depth: soundcraft_audio_io::BitDepth::Float32,
                dither: false,
                bwf: None,
                bitrate_kbps: 0,
            };
            let path = dir().join(name);
            std::fs::write(&path, soundcraft_audio_io::encode(&buf, &opts).unwrap()).unwrap();
            path.display().to_string()
        }

        fn shared(id: &str) -> Arc<Shared> {
            Shared::new(crate::EXPORTS.iter().find(|e| e.id == id).unwrap()).unwrap()
        }

        fn wait(s: &Shared) {
            let t = Instant::now();
            while s.is_loading() && t.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!s.is_loading(), "the load never finished");
        }

        /// Notes the instrument plays (Juke's first pad, else a chord).
        fn notes(id: &str) -> Vec<(usize, [u8; 3])> {
            match id {
                "juke" => vec![(300, [0x99, 36, 110]), (9_000, [0x89, 36, 0]), (12_000, [0x99, 36, 64])],
                _ => vec![(300, [0x90, 48, 100]), (311, [0x90, 60, 95]), (300 + 9_000, [0x80, 48, 0]), (311 + 9_000, [0x80, 60, 0])],
            }
        }

        const FRAMES: usize = 24_000;

        /// The shell's engine over `FRAMES` frames, in `BLOCK` blocks, playing `notes`.
        fn run_shell(e: &mut Engine, notes: &[(usize, [u8; 3])]) -> Vec<Vec<f32>> {
            let mut out = vec![Vec::new(), Vec::new()];
            let mut start = 0;
            while start < FRAMES {
                for (at, m) in notes.iter().filter(|(at, _)| (start..start + BLOCK).contains(at)) {
                    e.queue_midi((at - start) as u32, *m);
                }
                e.run(BLOCK, false, true);
                for (c, o) in out.iter_mut().enumerate() {
                    o.extend_from_slice(e.output(c).unwrap());
                }
                start += BLOCK;
            }
            out
        }

        /// `soundcraft_dsp`'s engine with `samples` handed over and `params` set, playing `notes`.
        fn run_dsp(id: &str, samples: &[(&str, Arc<dyn SampleSource>)], params: &[(&str, f32)], notes: &[(usize, [u8; 3])]) -> Vec<Vec<f32>> {
            let _ftz = soundcraft_sysmem::FlushDenormals::new();
            let mut d = soundcraft_dsp::create(id).unwrap();
            d.prepare(48_000.0, BLOCK, 2);
            for (k, a) in samples {
                if *k == crate::assets::SAMPLE {
                    d.set_sample(Some(a.clone()));
                } else {
                    d.set_asset(k, Some(a.clone()));
                }
            }
            for (k, v) in params {
                d.set_param(k, *v);
            }
            let mut out = vec![Vec::new(), Vec::new()];
            let mut start = 0;
            while start < FRAMES {
                for (at, m) in notes.iter().filter(|(at, _)| (start..start + BLOCK).contains(at)) {
                    d.midi_raw(at - start, *m);
                }
                let mut io = vec![vec![0.0f32; BLOCK]; 2];
                d.process(&mut io, BLOCK);
                for (o, i) in out.iter_mut().zip(&io) {
                    o.extend_from_slice(i);
                }
                start += BLOCK;
            }
            out
        }

        fn decoded(path: &str) -> Arc<dyn SampleSource> {
            Arc::new(crate::assets::decode(path).unwrap()) as Arc<dyn SampleSource>
        }

        fn audible(o: &[Vec<f32>]) -> bool {
            o.iter().flatten().any(|v| v.abs() > 1e-3)
        }

        #[test]
        fn sample_loads_through_the_host_play_as_the_engine_does_and_come_back_with_the_state() {
            let kick = tone("kick.wav", 90.0);
            let c3 = tone("Keys C3 v100.wav", 130.81);
            let c4 = tone("Keys C4 v100.wav", 261.63);
            let table = tone("table.wav", 187.5);
            for id in ["sampler", "juke", "multisampler", "wavetable_synth"] {
                let s = shared(id);
                // The engine runs (activated) before the load: the samples reach it between blocks.
                let mut e = Engine::new(Arc::clone(&s));
                assert!(e.activate(48_000.0, BLOCK, 2));
                let plain = {
                    let mut p = Engine::new(shared(id));
                    assert!(p.activate(48_000.0, BLOCK, 2));
                    run_shell(&mut p, &notes(id))
                };
                let mut host = PlugHost::new(Arc::clone(&s), Arc::new(NoLink));
                let (samples, params): (Vec<(&str, Arc<dyn SampleSource>)>, Vec<(&str, f32)>) = match id {
                    "sampler" => {
                        host.op(TRACK, InstOp::SampleLoad { path: kick.clone() }, None).unwrap();
                        (vec![(crate::assets::SAMPLE, decoded(&kick))], vec![])
                    }
                    "juke" => {
                        let p = serde_json::json!({"pad": 1, "layer": 1, "robin": 1, "path": kick});
                        host.op(TRACK, InstOp::Command { id: "mix.kit_sample_load", params: p }, None).unwrap();
                        (vec![("p1.v1.r1", decoded(&kick))], vec![("p1_source", 0.0)])
                    }
                    "multisampler" => {
                        let p = serde_json::json!({"paths": [c3, c4]});
                        host.op(TRACK, InstOp::Command { id: "mix.multisample_import", params: p }, None).unwrap();
                        (vec![("n60.v100.r1", decoded(&c3)), ("n72.v100.r1", decoded(&c4))], vec![])
                    }
                    _ => {
                        host.import_wavetable(TRACK, Some(table.clone()));
                        (vec![(soundcraft_dsp::PREPARED_ASSET_KEY, crate::assets::wavetable(&table).unwrap())], vec![])
                    }
                };
                wait(&s);
                // The frame after a load: Juke's pad now plays its sample (one host edit).
                host.after_loads();
                assert_eq!(s.asset_paths().len(), samples.len(), "{id}: {:?}", s.asset_paths());
                let got = run_shell(&mut e, &notes(id));
                let want = run_dsp(id, &samples, &params, &notes(id));
                assert!(audible(&got), "{id}: silent after the load");
                assert!(got != plain, "{id}: the load changed nothing");
                assert!(got == want, "{id}: not bit-identical to the engine given the same samples");
                // The state names the files; a new instance loads them again and plays the same.
                let blob = s.save_state(&[]);
                let s2 = shared(id);
                assert!(s2.load_state(&blob).is_some(), "{id}: state refused");
                wait(&s2);
                assert_eq!(s2.asset_paths(), s.asset_paths(), "{id}: paths");
                let mut e2 = Engine::new(Arc::clone(&s2));
                assert!(e2.activate(48_000.0, BLOCK, 2));
                assert!(run_shell(&mut e2, &notes(id)) == want, "{id}: the reloaded state plays differently");
                // Clearing lets the samples go (and the state forgets them).
                match id {
                    "sampler" => host.op(TRACK, InstOp::SampleClear, None).map(|_| ()),
                    "juke" => host.op(TRACK, InstOp::cmd("mix.kit_sample_clear", serde_json::json!({"pad": 1})), None).map(|_| ()),
                    "multisampler" => host.op(TRACK, InstOp::cmd("mix.multisample_clear", serde_json::json!({})), None).map(|_| ()),
                    _ => host.op(TRACK, InstOp::WavetableClear, None).map(|_| ()),
                }
                .unwrap();
                assert!(s.asset_paths().is_empty() && s.held_assets().is_empty(), "{id}: cleared");
                eprintln!("{id}: loaded through the host, bit-identical to the engine, restored by the state");
            }
        }

        #[test]
        fn files_dropped_on_the_window_go_where_they_are_dropped() {
            let kick = tone("drop.wav", 110.0);
            let s = shared("sampler");
            let host = PlugHost::new(Arc::clone(&s), Arc::new(NoLink));
            let mut frame = Frame { ed: None, host, frame: 0, asked: None };
            let ctx = egui::Context::default();
            for k in 0..3 {
                let mut raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0))),
                    ..Default::default()
                };
                raw.events.push(egui::Event::PointerMoved(egui::pos2(300.0, 200.0)));
                if k == 2 {
                    raw.dropped_files.push(Arc::new(Dropped(kick.clone().into())));
                }
                let mut out = ctx.run_ui(raw, |ui| frame.draw(ui));
                out.textures_delta.clear();
            }
            wait(&s);
            assert_eq!(s.asset_paths(), vec![(crate::assets::SAMPLE.to_string(), kick)]);
        }
    }

    #[test]
    fn sizes_are_host_units() {
        let v = egui::vec2(600.0, 400.4);
        assert_eq!(to_host(v, 1.0), (600, 400));
        if cfg!(target_os = "macos") {
            assert_eq!(to_host(v, 2.0), (600, 400));
        } else {
            assert_eq!(to_host(v, 2.0), (1200, 801));
            assert_eq!(to_host(v, f32::NAN), (600, 400));
        }
    }
}
