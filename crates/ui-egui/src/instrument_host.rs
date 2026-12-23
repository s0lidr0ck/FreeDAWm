//! The app as the instrument windows' host ([`InstrumentHost`]): their operations run as the
//! session's commands (so they undo and script like any edit), their samples and meters come from
//! the session and the player, their dialogs and drop targets are the app's own.

use crate::SoundApp;
use soundcraft_dsp::plugins::synth_mod::LiveRead;

use soundcraft_model::{Insert, SourceAudio, SourceId, TrackId};
use std::path::PathBuf;
use std::sync::Arc;

pub use soundcraft_editors::instrument_host::*;

impl InstrumentHost for SoundApp {
    fn op(&mut self, track: TrackId, op: InstOp, merge: Option<&str>) -> Result<serde_json::Value, String> {
        let (id, p) = op.command(track);
        match merge {
            None => self.run(id, p),
            Some(key) => self.engine.execute_merged(id, &p, key).map_err(|e| e.to_string()),
        }
    }

    fn end_gesture(&mut self) {
        self.engine.end_merge();
    }

    fn status(&mut self, msg: String) {
        self.ui.status = msg;
    }

    fn instrument(&self, track: TrackId) -> Option<Insert> {
        self.engine.session().track(track).and_then(|t| t.instrument.clone())
    }

    fn source(&self, id: SourceId) -> Option<Arc<SourceAudio>> {
        self.engine.session().pool.get(id).cloned()
    }

    fn source_name(&self, id: SourceId) -> Option<String> {
        self.engine.session().source(id).map(|s| s.name.clone())
    }

    fn has_selection(&self) -> bool {
        !self.engine.session().edit.selection.is_empty()
    }

    /// The live modulation values from the instrument's analysis handle on the track's meter
    /// (an offscreen render or a test feeds `preview_meters` instead of a player).
    fn live_read(&self, track: TrackId) -> Option<LiveRead> {
        let m = self.preview_meters.as_ref().and_then(|p| p.tracks.get(&track)).or_else(|| self.meter_snapshot.tracks.get(&track))?;
        let (_, a) = m.analysis.iter().find(|(id, _)| *id == soundcraft_mix::INSTRUMENT_ANALYSIS)?;
        soundcraft_editors::synth_face::live_of(&a.live)
    }

    fn reduce_motion(&self) -> bool {
        self.extra.reduce_motion
    }

    fn preset_root(&self) -> Option<PathBuf> {
        self.preset_dir.clone()
    }

    fn can_pick_open(&self) -> bool {
        self.services.pick_open.is_some()
    }

    fn pick_open(&mut self, purpose: &str, exts: &[&str]) -> Option<String> {
        self.services.pick_open.as_ref().and_then(|pick| pick(purpose, exts))
    }

    fn drop_target(&mut self, r: egui::Rect, track: TrackId, target: DropTarget) {
        match target {
            DropTarget::Sample => self.sample_drop_targets.push((r, track)),
            DropTarget::Wavetable => self.wavetable_drop_targets.push((r, track)),
            DropTarget::KitCell { pad, layer, robin } => self.kit_drop_targets.push((r, track, (pad, layer, robin))),
            DropTarget::KitImport { pad } => self.kit_import_targets.push((r, track, pad)),
            DropTarget::Multisample => self.sample_drop_targets.push((r, track)),
        }
    }

    fn window_switches(&self, track: TrackId) -> Option<WindowSwitches> {
        let key = (track, soundcraft_mix::SlotKey::Instrument);
        Some(WindowSwitches {
            detached: self.ui.detached_plugins.contains(&key),
            pinned: self.ui.pinned_plugins.contains(&key),
            following: self.ui.following_plugins.contains(&key),
        })
    }

    fn toggle_window_switch(&mut self, track: TrackId, which: usize) {
        let key = (track, soundcraft_mix::SlotKey::Instrument);
        let list = match which {
            0 => &mut self.ui.detached_plugins,
            1 => &mut self.ui.pinned_plugins,
            2 => &mut self.ui.following_plugins,
            _ => return,
        };
        if list.contains(&key) {
            list.retain(|k| *k != key);
        } else {
            list.push(key);
        }
    }

    fn import_wavetable(&mut self, track: TrackId, path: Option<String>) {
        crate::wavetable_import::open(self, track, path);
    }

    fn library(&self) -> bool {
        self.dialogs.dirs.pantry.is_some()
    }

    fn pantry_dialog(&mut self, track: TrackId, save: bool) {
        self.dialogs.open = Some(if save {
            let name = self.engine.session().track(track).map_or_else(|| "Pantry".to_string(), |t| t.name.clone());
            crate::dialogs::Dialog::SavePantry { track, name }
        } else {
            crate::dialogs::Dialog::LoadPantry { track, path: String::new(), saved: crate::user_files::pantry(&self.dialogs.dirs) }
        });
    }

    fn typing(&mut self, msg: [u8; 3]) {
        if let Some(h) = &self.midi_hub {
            h.typing().send(&msg);
        }
    }

    fn session(&self) -> bool {
        true
    }
}
