//! [`EditorHost`]: everything a VST-faithful editor asks of whoever hosts it, so the same editor
//! draws inside FreeDAWm (the app's adapter in `soundcraft-ui-egui`: commands, merged undo, the
//! Mix window's UI state) or inside a plug-in wrapper (a VST3 / CLAP host: begin / perform / end edit, its own
//! preset folder, no session).
//!
//! The editor reads the module through [`Host`] (a snapshot for this frame: parameters, the
//! derived-parameter memory, preset name, stored state, meters) and changes it only through this
//! trait. Each method that touches the module takes that [`Host`]; a plug-in host ignores its
//! `track` (it has one module).
//!
//! Parameter gestures: [`EditorHost::set_params`] is a complete edit (a click, a pick: begin,
//! perform, end), [`EditorHost::set_params_merged`] one step of an open gesture (a drag, a wheel
//! burst: the first call for a parameter begins it), and [`EditorHost::end_gesture`] ends every
//! open one. [`ParamGestures`] turns those calls into a plug-in host's begin / perform / end.

use super::Host;
use super::presets::DirtyRef;
use serde_json::{Map, Value};
use soundcraft_model::Insert;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// What a VST-faithful editor needs from its host (see the module docs).
pub trait EditorHost {
    // ---- parameters and module state
    /// A complete change of `list` (one undo step in the app; begin / perform / end per parameter
    /// in a plug-in host).
    fn set_params(&mut self, host: &Host, list: &[(&str, f32)]);
    /// `list` as part of the open `gesture` (a drag or a wheel burst): one undo step until
    /// [`Self::end_gesture`]. The first change of a parameter in a gesture begins its edit.
    fn set_params_merged(&mut self, host: &Host, list: &[(&str, f32)], gesture: &str);
    /// Ends every open gesture: the next change is a new undo step (plug-in host: end edit).
    fn end_gesture(&mut self);
    /// Recalls a preset: `params` and the preset `name`, merged into `gesture`.
    fn recall_preset(&mut self, host: &Host, name: &str, params: &Map<String, Value>, gesture: &str);
    /// Names the module's preset without changing a parameter (a user preset just saved, or
    /// "Init" after the loaded one was deleted).
    fn name_preset(&mut self, host: &Host, name: &str);
    /// Restores a whole-rig snapshot as one change, with the derived-parameter memory first (so
    /// no derived parameter fires: DistEngine's per-circuit knob bank).
    fn restore_with_memory(&mut self, host: &Host, params: &Map<String, Value>, memory: &BTreeMap<String, f32>);
    /// The editor changed the module's stored state (undoable), merged into `gesture` if any.
    fn set_state(&mut self, host: &Host, bytes: &[u8], gesture: Option<&str>);
    /// `uiState.setProperty`: `entries` merged into the module's JSON `uiState`, outside undo.
    fn set_ui_state(&mut self, host: &Host, entries: &[(&str, Value)]);
    /// A one-shot module action (`mix.module_action`: a learn, a reset).
    fn action(&mut self, host: &Host, name: &str);
    /// Takes the module out of the signal or puts it back (the module's own bypass, not a
    /// parameter: Plumb's header). A plug-in host maps it to its bypass parameter; the default
    /// does nothing.
    fn set_bypass(&mut self, _host: &Host, _on: bool) {}
    /// Loads an impulse response file for amp `amp` (AmpEngine's cabinet).
    fn load_impulse(&mut self, host: &Host, amp: usize, path: &str);
    /// Loads (`Some(path)`) or clears (`None`) reference track `slot` (LevelUp's Reference tab:
    /// `mix.module_reference` in the app). The default: references need the app.
    fn load_reference(&mut self, _host: &Host, _slot: usize, _path: Option<&str>) -> Result<(), String> {
        Err("Reference tracks load inside FreeDAWm".into())
    }
    /// Runs one of the DAW's own commands (`id` with `params`, as the editor built them; merged
    /// into `merge`'s undo step if given): CopyQ's targets and its measuring, sending a match on
    /// to a new CleanQ. The default: such commands need the app.
    fn command(&mut self, _host: &Host, id: &str, _params: Value, _merge: Option<&str>) -> Result<Value, String> {
        Err(format!("{} works inside FreeDAWm", command_name(id)))
    }
    /// Whether [`Self::pick_open`] can show a dialog (the button that needs one is drawn off
    /// otherwise).
    fn can_pick_open(&self) -> bool {
        false
    }
    /// The link group menu of a module that links across tracks (the app's link picker), drawn
    /// in `ui`; nothing by default (see [`Self::links`]).
    fn link_menu(&mut self, _ui: &mut egui::Ui, _host: &Host) {}
    /// The CleanQ Learns the host keeps (the app keeps one per open drawer, fed whichever tab
    /// shows); `None`: the editor keeps its own.
    fn ceiling_learns(&mut self) -> Option<&mut crate::cleanq_ceiling::Learns> {
        None
    }
    /// Whether the host has a session-wide undo the editor's Undo / Redo can drive (the app's
    /// `edit.undo`); a plug-in host's undo is its own, and the buttons are not drawn.
    fn has_undo(&self) -> bool {
        false
    }
    /// Whether the editor sits in something it can fold away (the app's drawer).
    fn can_close(&self) -> bool {
        false
    }
    /// Folds the editor away (the app closes the track's drawer).
    fn close_editor(&mut self, _host: &Host) {}
    /// The module as the host has it now (it may have changed since `host.ins` was taken this
    /// frame).
    fn live_module(&self, host: &Host) -> Option<Insert>;

    // ---- presets
    /// The folder user presets live under (one subfolder per plug-in), or `None`: factory
    /// presets only.
    fn preset_root(&self) -> Option<PathBuf>;
    /// The preset name's dirty reference for this module, if one is kept.
    fn dirty_ref(&mut self, host: &Host) -> Option<&mut DirtyRef>;
    /// Keeps `r` as this module's dirty reference.
    fn put_dirty_ref(&mut self, host: &Host, r: DirtyRef);

    // ---- the host around the editor
    /// A message for the user (the app's status line).
    fn status(&mut self, msg: String);
    /// An open-file dialog for `purpose`, filtered to `exts`; `None` when cancelled or there is
    /// none.
    fn pick_open(&mut self, purpose: &str, exts: &[&str]) -> Option<String>;
    /// A scripted request for one of the editor's tabs or panels ("Presets", "Lane B"), taken once.
    fn take_script_tab(&mut self, host: &Host) -> Option<String>;
    /// Whether the host is a whole session whose modules link across tracks (Shale's Kit Link,
    /// CopyQ's and LevelUp's links): FreeDAWm. A plug-in host is not (the default); there the
    /// editors show their link controls inactive and the module unlinked.
    fn links(&self) -> bool {
        false
    }
    /// How many channels the plug-in processes (CompEngine shows its surround controls above 2).
    fn channels(&self, host: &Host) -> usize;
    /// The host tempo in BPM (DelayEngine's synced times).
    fn tempo_bpm(&self) -> f32;
    // ---- transitional
    /// The DAW itself (`SoundApp`), for an editor not yet drawn against this trait alone; a
    /// plug-in host returns `None` (the default), and such an editor draws nothing there.
    fn app_any(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }
}

/// One begin / perform / end event as a plug-in host wants it.
#[derive(Clone, Debug, PartialEq)]
pub enum GestureEvent {
    Begin(String),
    Perform(String, f32),
    End(String),
}

/// Turns [`EditorHost`]'s parameter calls into begin / perform / end events (what a VST3
/// `IComponentHandler` or a CLAP `param_gesture_begin/end` wants). A plug-in host feeds each call
/// here and forwards [`Self::drain`]'s events.
#[derive(Clone, Debug, Default)]
pub struct ParamGestures {
    open: Vec<String>,
    events: Vec<GestureEvent>,
}

impl ParamGestures {
    /// A complete edit of each parameter in `list`. A parameter in an open gesture is performed
    /// in it.
    pub fn set(&mut self, list: &[(&str, f32)]) {
        for (id, v) in list {
            if self.open.iter().any(|o| o == id) {
                self.events.push(GestureEvent::Perform((*id).to_string(), *v));
            } else {
                self.events.push(GestureEvent::Begin((*id).to_string()));
                self.events.push(GestureEvent::Perform((*id).to_string(), *v));
                self.events.push(GestureEvent::End((*id).to_string()));
            }
        }
    }

    /// One step of an open gesture: begins each parameter not yet in it.
    pub fn merged(&mut self, list: &[(&str, f32)]) {
        for (id, v) in list {
            if !self.open.iter().any(|o| o == id) {
                self.open.push((*id).to_string());
                self.events.push(GestureEvent::Begin((*id).to_string()));
            }
            self.events.push(GestureEvent::Perform((*id).to_string(), *v));
        }
    }

    /// Ends every open gesture.
    pub fn end(&mut self) {
        for id in self.open.drain(..) {
            self.events.push(GestureEvent::End(id));
        }
    }

    /// Whether a gesture is open.
    pub fn is_open(&self) -> bool {
        !self.open.is_empty()
    }

    /// The events since the last drain.
    pub fn drain(&mut self) -> Vec<GestureEvent> {
        std::mem::take(&mut self.events)
    }
}

/// What a DAW command is called for the user ("Measuring" for `mix.copyq_measure`).
fn command_name(id: &str) -> &str {
    match id {
        "mix.copyq_measure" => "Measuring a profile",
        "mix.module_copyq" => "Matching to a profile",
        "mix.module_add" => "Adding a module",
        "mix.module_guides" => "Editing the guides",
        "mix.module_ceiling" => "Editing the ceiling",
        "mix.module_state" => "Saving the editor's state",
        "edit.undo" | "edit.redo" => "Undo",
        _ => "This",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gestures_begin_once_and_end_together() {
        let mut g = ParamGestures::default();
        g.set(&[("a", 1.0)]);
        g.merged(&[("b", 0.1)]);
        g.merged(&[("b", 0.2), ("c", 3.0)]);
        g.set(&[("b", 0.3)]);
        g.end();
        use GestureEvent::*;
        let s = |x: &str| x.to_string();
        assert_eq!(
            g.drain(),
            vec![
                Begin(s("a")),
                Perform(s("a"), 1.0),
                End(s("a")),
                Begin(s("b")),
                Perform(s("b"), 0.1),
                Perform(s("b"), 0.2),
                Begin(s("c")),
                Perform(s("c"), 3.0),
                Perform(s("b"), 0.3),
                End(s("b")),
                End(s("c")),
            ]
        );
        assert!(!g.is_open());
    }
}
