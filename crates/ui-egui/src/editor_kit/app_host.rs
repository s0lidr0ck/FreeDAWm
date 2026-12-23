//! FreeDAWm's [`EditorHost`]: every change an editor makes is a command on the session
//! (`mix.module_params` and friends), a gesture is a merged undo step, the preset folder and dirty
//! flags are the app's.

use crate::SoundApp;
use crate::editor_kit::presets::DirtyRef;
use crate::editor_kit::{EditorHost, Host};
use serde_json::{Map, Value, json};
use soundcraft_model::Insert;
use std::collections::BTreeMap;
use std::path::PathBuf;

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

    fn set_bypass(&mut self, host: &Host, on: bool) {
        self.kit_run("mix.module_bypass", with(host, &[("value", json!(on))]));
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

    fn load_reference(&mut self, host: &Host, slot: usize, path: Option<&str>) -> Result<(), String> {
        self.run("mix.module_reference", with(host, &[("slot", json!(slot)), ("file", json!(path))])).map(|_| ())
    }

    fn command(&mut self, host: &Host, id: &str, params: Value, merge: Option<&str>) -> Result<Value, String> {
        match merge {
            Some(g) => self.engine.execute_merged(id, &params, &host.key(g)).map_err(|e| e.to_string()),
            None => self.run(id, params),
        }
    }

    fn can_pick_open(&self) -> bool {
        self.services.pick_open.is_some()
    }

    fn link_menu(&mut self, ui: &mut egui::Ui, host: &Host) {
        crate::link_picker::link_menu(self, ui, host.track, host.ins, true);
    }

    fn ceiling_learns(&mut self) -> Option<&mut soundcraft_editors::cleanq_ceiling::Learns> {
        Some(&mut self.ui.cq_learn)
    }

    fn has_undo(&self) -> bool {
        true
    }

    fn can_close(&self) -> bool {
        true
    }

    fn close_editor(&mut self, host: &Host) {
        self.ui.drawers.remove(&host.track);
    }

    fn links(&self) -> bool {
        true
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

    fn app_any(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
