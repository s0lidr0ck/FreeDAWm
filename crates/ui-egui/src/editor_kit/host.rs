//! [`EditorHost`]: everything a VST-faithful editor asks of whoever hosts it, so the same editor
//! draws inside FreeDAWm (the [`SoundApp`] adapter below: commands, merged undo, the Mix window's
//! UI state) or inside a plug-in wrapper (a VST3 / CLAP host: begin / perform / end edit, its own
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
use crate::SoundApp;
use serde_json::{Map, Value, json};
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
    /// Loads an impulse response file for amp `amp` (AmpEngine's cabinet).
    fn load_impulse(&mut self, host: &Host, amp: usize, path: &str);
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
    /// How many channels the plug-in processes (CompEngine shows its surround controls above 2).
    fn channels(&self, host: &Host) -> usize;
    /// The host tempo in BPM (DelayEngine's synced times).
    fn tempo_bpm(&self) -> f32;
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

// ---------------------------------------------------------------------------- the app's adapter

fn module_json(host: &Host) -> Value {
    json!({"track": host.track.0, "module": host.ins.id.0})
}

fn with(host: &Host, entries: &[(&str, Value)]) -> Value {
    let mut p = module_json(host);
    if let Some(o) = p.as_object_mut() {
        for (k, v) in entries {
            o.insert((*k).to_string(), v.clone());
        }
    }
    p
}

fn params_map(list: &[(&str, f32)]) -> Value {
    Value::Object(list.iter().map(|(k, v)| ((*k).to_string(), json!(v))).collect())
}

impl SoundApp {
    fn kit_report(&mut self, r: Result<(), String>) {
        if let Err(e) = r {
            self.ui.status = e;
        }
    }

    fn kit_merged(&mut self, id: &str, p: &Value, host: &Host, gesture: &str) {
        let r = self.engine.execute_merged(id, p, &host.key(gesture)).map(|_| ()).map_err(|e| e.to_string());
        self.kit_report(r);
    }

    fn kit_run(&mut self, id: &str, p: Value) {
        let r = self.run(id, p).map(|_| ());
        self.kit_report(r);
    }
}

/// FreeDAWm: every change is a command on the session (`mix.module_params` and friends), a
/// gesture is a merged undo step, the preset folder and dirty flags are the app's.
impl EditorHost for SoundApp {
    fn set_params(&mut self, host: &Host, list: &[(&str, f32)]) {
        if list.is_empty() {
            return;
        }
        self.kit_run("mix.module_params", with(host, &[("params", params_map(list))]));
    }

    fn set_params_merged(&mut self, host: &Host, list: &[(&str, f32)], gesture: &str) {
        if list.is_empty() {
            return;
        }
        self.kit_merged("mix.module_params", &with(host, &[("params", params_map(list))]), host, gesture);
    }

    fn end_gesture(&mut self) {
        self.engine.end_merge();
    }

    fn recall_preset(&mut self, host: &Host, name: &str, params: &Map<String, Value>, gesture: &str) {
        let p = with(host, &[("params", Value::Object(params.clone())), ("preset", json!(name))]);
        self.kit_merged("mix.module_params", &p, host, gesture);
    }

    fn name_preset(&mut self, host: &Host, name: &str) {
        // As before: a rename that fails changes nothing the user needs to hear about.
        let _ = self.run("mix.module_params", with(host, &[("params", json!({})), ("preset", json!(name))]));
    }

    fn restore_with_memory(&mut self, host: &Host, params: &Map<String, Value>, memory: &BTreeMap<String, f32>) {
        let p = with(host, &[("params", Value::Object(params.clone())), ("memory", json!(memory))]);
        self.kit_run("mix.module_params", p);
    }

    fn set_state(&mut self, host: &Host, bytes: &[u8], gesture: Option<&str>) {
        let p = with(host, &[("state", json!(soundcraft_model::b64::encode(bytes)))]);
        match gesture {
            Some(g) => self.kit_merged("mix.module_state_edit", &p, host, g),
            None => self.kit_run("mix.module_state_edit", p),
        }
    }

    fn set_ui_state(&mut self, host: &Host, entries: &[(&str, Value)]) {
        let live = self.engine.session().track(host.track).and_then(|t| t.module(host.ins.id)).map(super::ui_state);
        let mut m = live.unwrap_or_else(|| super::ui_state(host.ins));
        for (k, v) in entries {
            m.insert((*k).to_string(), v.clone());
        }
        let bytes = Value::Object(m).to_string();
        self.kit_run("mix.module_state", with(host, &[("state", json!(soundcraft_model::b64::encode(bytes.as_bytes())))]));
    }

    fn action(&mut self, host: &Host, name: &str) {
        self.kit_run("mix.module_action", with(host, &[("action", json!(name))]));
    }

    fn load_impulse(&mut self, host: &Host, amp: usize, path: &str) {
        self.kit_run("mix.module_ir", with(host, &[("amp", json!(amp)), ("ir", json!({"path": path}))]));
    }

    fn live_module(&self, host: &Host) -> Option<Insert> {
        self.engine.session().track(host.track).and_then(|t| t.module(host.ins.id)).cloned()
    }

    fn preset_root(&self) -> Option<PathBuf> {
        self.preset_dir.clone()
    }

    fn dirty_ref(&mut self, host: &Host) -> Option<&mut DirtyRef> {
        self.ui.preset_dirty.get_mut(&(host.track, host.ins.id))
    }

    fn put_dirty_ref(&mut self, host: &Host, r: DirtyRef) {
        self.ui.preset_dirty.insert((host.track, host.ins.id), r);
    }

    fn status(&mut self, msg: String) {
        self.ui.status = msg;
    }

    fn pick_open(&mut self, purpose: &str, exts: &[&str]) -> Option<String> {
        self.services.pick_open.as_ref().and_then(|open| open(purpose, exts))
    }

    fn take_script_tab(&mut self, host: &Host) -> Option<String> {
        self.ui.drawer_tab.take_if(|(t, m, _)| *t == host.track && *m == host.ins.id).map(|(_, _, tab)| tab)
    }

    fn channels(&self, host: &Host) -> usize {
        host.session.track(host.track).map_or(2, |t| t.channels())
    }

    fn tempo_bpm(&self) -> f32 {
        self.engine.session().tempo.tempo_at_tick(0) as f32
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
