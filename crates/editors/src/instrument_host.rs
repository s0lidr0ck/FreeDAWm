//! [`InstrumentHost`]: everything the built-in instruments' windows ask of whoever hosts them —
//! Burley, Cicada and Steeple ([`crate::synth_face`]), Lift ([`crate::lift`]), Pantry
//! ([`crate::pantry`]) and Juke ([`crate::juke_window`]) — so the same window draws inside
//! FreeDAWm (the app's adapter in `soundcraft-ui-egui`: each operation is the command it always
//! was, a gesture a merged undo step) or inside a plug-in wrapper (a VST3 / CLAP host: one
//! instrument, its parameters through begin / perform / end, its samples loaded from files it
//! decodes itself).
//!
//! A window reads the instrument from the [`Insert`] it is drawn with (parameters, preset name,
//! stored state, modulation patch, kit layout, sample ids) and the audio it plays through
//! [`InstrumentHost::source`]; it changes it only through [`InstrumentHost::op`] with an
//! [`InstOp`], a typed operation on the instrument's state. [`InstOp::command`] is the app's
//! command for each one (the app runs exactly that); a plug-in host carries out the operations it
//! can on its own copy of the state and answers the others with an error the window shows.
//!
//! Gestures: an op with `merge` is one step of an open gesture (a drag: the app merges it into
//! one undo step under that key; a plug-in host begins the parameter's edit on the first one),
//! [`InstrumentHost::end_gesture`] ends every open one. An op without `merge` is a complete edit.

use serde_json::{Map, Value, json};
use soundcraft_dsp::plugins::synth_mod::LiveRead;
use soundcraft_model::{Insert, SourceAudio, SourceId, TrackId};
use std::path::PathBuf;
use std::sync::Arc;

/// One change to an instrument's state, as the windows ask for it. [`Self::command`] is what the
/// app runs for it.
#[derive(Clone, Debug, PartialEq)]
pub enum InstOp {
    /// Sets parameter `param` to `value` (`mix.instrument_param`).
    Param { param: String, value: f32 },
    /// Loads factory or user preset `preset` of `plugin`: every parameter in `params`, the name,
    /// and its modulation patch (`None`: the patch is cleared) (`mix.instrument`).
    Recall { plugin: String, params: Map<String, Value>, preset: String, modulation: Option<Value> },
    /// A random patch for the synth (`mix.mod_surprise`).
    Surprise,
    /// Patches modulation source `source` to `dest` (`mix.mod_add`).
    ModAdd { source: String, dest: String },
    /// Moves modulation slot `slot` to `dest` and / or sets its `amount` (`mix.mod_set`).
    ModSet { slot: usize, dest: Option<String>, amount: Option<f32> },
    /// Removes modulation slot `slot` (`mix.mod_remove`).
    ModRemove { slot: usize },
    /// Macro `index` (from 1) drives `dest` over `from`..`to` (`None`: kept or the default), or
    /// (`remove`) stops driving it (`mix.macro_assign`).
    MacroAssign { index: usize, dest: String, from: Option<f32>, to: Option<f32>, remove: bool },
    /// Names macro `index` (from 1) (`mix.macro_name`).
    MacroName { index: usize, name: String },
    /// Cicada goes back to its built-in tables (`mix.wavetable_clear`).
    WavetableClear,
    /// Lift: loads the audio file at `path` as the sample (`mix.sampler_load`).
    SampleLoad { path: String },
    /// Lift: the edit selection becomes the sample (`mix.sampler_from_selection`; a session only).
    SampleFromSelection,
    /// Lift: no sample (`mix.sampler_clear`).
    SampleClear,
    /// Lift: one of the sample tools (`mix.sampler_edit`: `op` "reverse", "normalize", ...).
    SampleEdit { op: String },
    /// Any other operation of the instrument's command set: `id` with its parameters (the track
    /// is added). Juke's kit and Pantry's zones use these; a plug-in host does the ones it knows.
    Command { id: &'static str, params: Value },
}

impl InstOp {
    /// The app's command for this operation on the instrument of `track`: its id and parameters.
    pub fn command(&self, track: TrackId) -> (&'static str, Value) {
        let t = track.0;
        match self {
            Self::Param { param, value } => ("mix.instrument_param", json!({"track": t, "param": param, "value": value})),
            Self::Recall { plugin, params, preset, modulation } => {
                let mut p = json!({"track": t, "plugin": plugin, "params": params, "preset": preset});
                if let (Some(m), Some(o)) = (modulation, p.as_object_mut()) {
                    o.insert("modulation".into(), m.clone());
                }
                ("mix.instrument", p)
            }
            Self::Surprise => ("mix.mod_surprise", json!({"track": t})),
            Self::ModAdd { source, dest } => ("mix.mod_add", json!({"track": t, "source": source, "dest": dest})),
            Self::ModSet { slot, dest, amount } => {
                let mut p = json!({"track": t, "slot": slot});
                if let Some(o) = p.as_object_mut() {
                    if let Some(d) = dest {
                        o.insert("dest".into(), json!(d));
                    }
                    if let Some(a) = amount {
                        o.insert("amount".into(), json!(a));
                    }
                }
                ("mix.mod_set", p)
            }
            Self::ModRemove { slot } => ("mix.mod_remove", json!({"track": t, "slot": slot})),
            Self::MacroAssign { index, dest, from, to, remove } => {
                let mut p = json!({"track": t, "macro": index, "dest": dest});
                if let Some(o) = p.as_object_mut() {
                    if *remove {
                        o.insert("remove".into(), json!(true));
                    }
                    if let Some(f) = from {
                        o.insert("from".into(), json!(f));
                    }
                    if let Some(x) = to {
                        o.insert("to".into(), json!(x));
                    }
                }
                ("mix.macro_assign", p)
            }
            Self::MacroName { index, name } => ("mix.macro_name", json!({"track": t, "macro": index, "name": name})),
            Self::WavetableClear => ("mix.wavetable_clear", json!({"track": t})),
            Self::SampleLoad { path } => ("mix.sampler_load", json!({"track": t, "path": path})),
            Self::SampleFromSelection => ("mix.sampler_from_selection", json!({"track": t})),
            Self::SampleClear => ("mix.sampler_clear", json!({"track": t})),
            Self::SampleEdit { op } => ("mix.sampler_edit", json!({"track": t, "op": op})),
            Self::Command { id, params } => {
                let mut p = params.clone();
                if let Some(o) = p.as_object_mut() {
                    o.entry("track").or_insert(json!(t));
                }
                (id, p)
            }
        }
    }

    /// A parameter change (the commonest op).
    pub fn param(param: &str, value: f32) -> Self {
        Self::Param { param: param.to_string(), value }
    }

    /// An op of the instrument's command set (see [`Self::Command`]).
    pub fn cmd(id: &'static str, params: Value) -> Self {
        Self::Command { id, params }
    }
}

/// Where a file dragged onto an instrument window goes (see [`InstrumentHost::drop_target`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// Lift's window: the file becomes the sample.
    Sample,
    /// Cicada's wave display: the file is imported as a wavetable.
    Wavetable,
    /// Pantry's window: the files are imported as its samples, by their names.
    Multisample,
    /// A Juke sample cell: the files load there along its row (pad, layer, robin, from 0).
    KitCell { pad: usize, layer: usize, robin: usize },
    /// Juke: drum takes for a pad (`Some`), or (`None`, the window) a whole kit.
    KitImport { pad: Option<usize> },
}

/// The window's own switches in a synth panel's top bar: Detach (or Dock), Pin, Follow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowSwitches {
    pub detached: bool,
    pub pinned: bool,
    pub following: bool,
}

/// What an instrument window needs from its host (see the module docs).
pub trait InstrumentHost {
    /// Carries out `op` on the instrument of `track`: a complete edit, or (`merge`) one step of
    /// the open gesture named so. The result is the app command's reply (what was loaded, the pad
    /// it went to, ...); an error is shown to the user by the window.
    fn op(&mut self, track: TrackId, op: InstOp, merge: Option<&str>) -> Result<Value, String>;
    /// Ends every open gesture (the next change is a new undo step / a plug-in host ends its
    /// edits). Called when a drag lets go (some windows call it themselves too), so it must do
    /// nothing when no gesture is open.
    fn end_gesture(&mut self);
    /// A message for the user (the app's status line).
    fn status(&mut self, msg: String);
    /// The instrument of `track` as the host has it now (it may have changed since the window
    /// was handed its snapshot this frame).
    fn instrument(&self, track: TrackId) -> Option<Insert>;
    /// The audio of sample `id` (Lift's sample, Pantry's zones, Juke's layers), if loaded.
    fn source(&self, id: SourceId) -> Option<Arc<SourceAudio>>;
    /// The name sample `id` is shown by (its file's name), if the host knows it.
    fn source_name(&self, id: SourceId) -> Option<String>;
    /// Whether the session has an edit selection to load from (From Selection); never in a
    /// plug-in host.
    fn has_selection(&self) -> bool {
        false
    }
    /// The live modulation values the synth of `track` publishes (its analysis), read now:
    /// `None` while the audio is off.
    fn live_read(&self, _track: TrackId) -> Option<LiveRead> {
        None
    }
    /// Whether the user asked for less motion (the patch arcs stay still).
    fn reduce_motion(&self) -> bool {
        false
    }
    /// The folder user presets live under (one subfolder per plug-in), or `None`.
    fn preset_root(&self) -> Option<PathBuf>;
    /// Whether [`Self::pick_open`] can show a dialog (the buttons that need one are drawn off
    /// otherwise).
    fn can_pick_open(&self) -> bool {
        false
    }
    /// An open-file dialog for `purpose` filtered to `exts`; `None` when cancelled or none.
    fn pick_open(&mut self, _purpose: &str, _exts: &[&str]) -> Option<String> {
        None
    }
    /// A save-file dialog for `purpose`, starting at `name`, filtered to `exts`.
    fn pick_save(&mut self, _purpose: &str, _name: &str, _exts: &[&str]) -> Option<String> {
        None
    }
    /// A folder dialog for `purpose`.
    fn pick_folder(&mut self, _purpose: &str) -> Option<String> {
        None
    }
    /// Remembers `r` as a place files dropped on the window go to `target` of `track` (the host
    /// takes the drop; the window outlines the place while files are dragged over it).
    fn drop_target(&mut self, _r: egui::Rect, _track: TrackId, _target: DropTarget) {}
    /// The window's own switches, when the host has floating windows (the app); `None` (a
    /// plug-in) hides them.
    fn window_switches(&self, _track: TrackId) -> Option<WindowSwitches> {
        None
    }
    /// Flips switch `which` (0 Detach / Dock, 1 Pin, 2 Follow) of the window of `track`.
    fn toggle_window_switch(&mut self, _track: TrackId, _which: usize) {}
    /// Opens Cicada's Import Wavetable window on `path` (the app), or imports the file the user
    /// picks or dropped straight away (a plug-in).
    fn import_wavetable(&mut self, track: TrackId, path: Option<String>);
    /// Whether there is a Library to keep Pantry instruments in (the desktop app's).
    fn library(&self) -> bool {
        false
    }
    /// Pantry's Save… (`save`) or Load… for the instrument of `track`: the app's dialogs; a
    /// plug-in host loads what the user picks (an SFZ, audio files) and has nothing to save to.
    fn pantry_dialog(&mut self, track: TrackId, save: bool);
    /// A live MIDI message on the Musical Typing port (Pantry's shelves: hear a block); a plug-in
    /// host plays it on its instrument.
    fn typing(&mut self, _msg: [u8; 3]) {}
    /// What Juke's Kits and Presets menus offer (the app's built-in kits and downloads; nothing
    /// in a plug-in).
    fn juke_kits(&mut self) -> crate::juke_window::KitsView {
        crate::juke_window::KitsView::default()
    }
    /// The instrument's packed meter readouts (Juke's pads and buses), when it reports any.
    fn instrument_levels(&self, _track: TrackId) -> Option<[f32; 8]> {
        None
    }
    /// The track's output meter: (level, hold, clip) per channel.
    fn out_meter(&self, _track: TrackId) -> ([f32; 2], [f32; 2], bool) {
        ([0.0; 2], [0.0; 2], false)
    }
    /// The notes sounding on the track now (lit on Juke's honeycomb).
    fn sounding(&self, _track: TrackId) -> Vec<u8> {
        Vec::new()
    }
    /// Whether the transport plays.
    fn playing(&self) -> bool {
        false
    }
    /// Auditions `note` on the instrument (`velocity` 0: let go of it).
    fn audition(&mut self, _track: TrackId, note: u8, velocity: u8) {
        let msg = if velocity > 0 { [0x90, note & 0x7F, velocity.min(127)] } else { [0x80, note & 0x7F, 0] };
        self.typing(msg);
    }
    /// Whether the host is a whole FreeDAWm session (an edit selection to load from, tracks to
    /// record onto, patterns on the timeline). A plug-in host is not: those controls are drawn
    /// off.
    fn session(&self) -> bool {
        false
    }
}

/// Remembers `r` as a place files dropped on the window go to `target` of `track`
/// ([`InstrumentHost::drop_target`]), and outlines it while files are dragged over it.
pub fn outline_drop(app: &mut dyn InstrumentHost, ctx: &egui::Context, r: egui::Rect, track: TrackId, target: DropTarget) {
    app.drop_target(r, track, target);
    let over = ctx.input(|i| !i.raw.hovered_files.is_empty() && i.pointer.latest_pos().is_some_and(|p| r.contains(p)));
    if over {
        let layer = match target {
            DropTarget::Wavetable => egui::Id::new(("wavetable_drop", track.0)),
            _ => egui::Id::new(("sample_drop", track.0)),
        };
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, layer)).rect_stroke(
            r,
            2.0,
            egui::Stroke::new(2.0, crate::theme::Tokens::current().accent),
            egui::StrokeKind::Inside,
        );
    }
}
