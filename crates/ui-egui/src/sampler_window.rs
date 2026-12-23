//! The Sampler in its instrument window, all on one page: the sample (Load Sample, From
//! Selection, Clear, the detected root note), the waveform with its start, end and loop markers
//! (which drag), the Pitch, Filter, Amp Envelope, LFO and Output knob panels, and a keyboard
//! with the key range and root note; and audio files dropped onto the window or onto an
//! instrument track. Every control goes through `mix.instrument_param` or a sampler command, so
//! it undoes and scripts like any edit.

use crate::SoundApp;
use crate::theme::Tokens;
use egui::{Rect, Stroke, StrokeKind, Ui};
use serde_json::json;
use soundcraft_model::{Insert, TrackId};

pub use soundcraft_editors::sampler_window::*;

/// Remembers `r` as a place where a dropped audio file loads into track `t`'s sampler, and
/// outlines it while files are dragged over it.
pub fn drop_target(app: &mut SoundApp, ctx: &egui::Context, r: Rect, t: TrackId) {
    app.sample_drop_targets.push((r, t));
    let over = ctx.input(|i| !i.raw.hovered_files.is_empty() && i.pointer.latest_pos().is_some_and(|p| r.contains(p)));
    if over {
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new(("sample_drop", t.0)))).rect_stroke(
            r,
            2.0,
            Stroke::new(2.0, Tokens::current().accent),
            StrokeKind::Inside,
        );
    }
}

impl SoundApp {
    /// Takes this frame's dropped files: audio dropped on an instrument track or a Sampler window
    /// loads into that track's sampler (the sampler becomes its instrument); on a Juke sample cell,
    /// several files fill its row from there (one per round-robin). Everything else is returned
    /// for the shell to open or import.
    pub fn take_dropped_files(&mut self, ctx: &egui::Context) -> Vec<egui::DroppedFileHandle> {
        let (files, pos) = ctx.input(|i| (i.raw.dropped_files.clone(), i.pointer.latest_pos()));
        if files.is_empty() {
            return files;
        }
        // On a Wavetable Synth's wave display or its import window: Import Wavetable opens.
        if crate::wavetable_import::drop_track(self, pos).is_some() {
            return crate::wavetable_import::take_drop(self, files, pos);
        }
        // Drum takes on a Juke pad card, or elsewhere in a Juke window (a cell there loads
        // into itself instead); files with full paths only.
        if let Some(p) = pos
            && files.iter().all(|f| f.path().is_absolute())
        {
            let pad = self.kit_import_targets.iter().rev().find(|(r, _, pad)| pad.is_some() && r.contains(p)).map(|(_, t, pad)| (*t, *pad));
            let cell = self.kit_drop_targets.iter().any(|(r, _, _)| r.contains(p));
            let window = || self.kit_import_targets.iter().rev().find(|(r, _, pad)| pad.is_none() && r.contains(p)).map(|(_, t, _)| (*t, None));
            if let Some((track, pad)) = pad.or_else(|| if cell { None } else { window() }) {
                return self.import_takes(track, pad, files);
            }
        }
        let Some((track, kit)) = self.drop_track(pos) else { return files };
        let pantry = self.engine.session().track(track).and_then(|t| t.instrument.as_ref()).is_some_and(|i| i.plugin == crate::pantry::PANTRY);
        if kit.is_none() && pantry {
            return self.import_to_pantry(track, files);
        }
        let mut rest = Vec::new();
        let mut claimed = 0;
        // A Juke cell takes several files along its row (round-robins); the sampler takes one.
        let room = match kit {
            Some((_, _, robin)) => soundcraft_dsp::plugins::juke::ROBINS.saturating_sub(robin).max(1),
            None => 1,
        };
        for f in files {
            if claimed >= room || !is_audio_name(&f.path().to_string_lossy()) {
                rest.push(f);
                continue;
            }
            let kit = kit.map(|(pad, layer, robin)| (pad, layer, robin + claimed));
            claimed += 1;
            let path = f.path().to_string_lossy().into_owned();
            let r = match kit {
                Some((pad, layer, robin)) => {
                    self.run("mix.kit_sample_load", json!({"track": track.0, "pad": pad + 1, "layer": layer + 1, "robin": robin + 1, "path": path}))
                }
                None => self.run("mix.sampler_load", json!({"track": track.0, "path": path})),
            };
            self.sample_loaded(track, kit, &path, r);
        }
        rest
    }

    /// Imports dropped drum takes into `pad` of `track`'s Juke (`mix.kit_pad_import`), or with
    /// no pad builds its kit from them (`mix.kit_import`: a dropped folder, or the files to pads
    /// by name). Returns the files it did not take.
    fn import_takes(&mut self, track: TrackId, pad: Option<usize>, files: Vec<egui::DroppedFileHandle>) -> Vec<egui::DroppedFileHandle> {
        let mut paths = Vec::new();
        let mut folders = Vec::new();
        let mut rest = Vec::new();
        for f in files {
            let path = f.path().to_string_lossy().into_owned();
            if is_audio_name(&path) {
                paths.push(path);
            } else if pad.is_none() && f.path().extension().is_none() {
                folders.push(path);
            } else {
                rest.push(f);
            }
        }
        if let Some(pad) = pad {
            if !paths.is_empty() {
                // The picker opens on the hits found, the best sixteen ticked.
                crate::hit_picker::open(self, track, pad, json!({"paths": paths}));
            }
            return rest;
        }
        // A folder names the kit; loose files go along with the first folder's.
        let mut first = true;
        for dir in folders {
            let mut params = json!({"track": track.0, "folder": dir});
            if first && !paths.is_empty() {
                params["paths"] = json!(std::mem::take(&mut paths));
            }
            first = false;
            let r = self.run("mix.kit_import", params);
            self.ui.status = crate::juke_window::kit_import_status(r);
        }
        if !paths.is_empty() {
            let r = self.run("mix.kit_import", json!({"track": track.0, "paths": paths}));
            self.ui.status = crate::juke_window::kit_import_status(r);
        }
        rest
    }

    /// Imports dropped samples into `track`'s Pantry by their names (`mix.multisample_import`):
    /// audio files, and folders of them. Returns the files it did not take.
    fn import_to_pantry(&mut self, track: TrackId, files: Vec<egui::DroppedFileHandle>) -> Vec<egui::DroppedFileHandle> {
        let (mut paths, mut folders, mut rest) = (Vec::new(), Vec::new(), Vec::new());
        for f in files {
            let path = f.path().to_string_lossy().into_owned();
            if !f.path().is_absolute() {
                rest.push(f);
            } else if is_audio_name(&path) {
                paths.push(path);
            } else if f.path().is_dir() {
                folders.push(path);
            } else {
                rest.push(f);
            }
        }
        let mut imports: Vec<serde_json::Value> = folders.into_iter().map(|d| json!({"track": track.0, "folder": d})).collect();
        if !paths.is_empty() {
            imports.push(json!({"track": track.0, "paths": paths}));
        }
        for params in imports {
            // The status line is set where every run of the command sets it.
            if let Err(e) = self.run("mix.multisample_import", params) {
                self.ui.status = e;
            }
        }
        rest
    }

    /// The track a drop at `pos` loads into. Without a position (some platforms report none
    /// during a drag), a single open Sampler window takes it.
    fn drop_track(&self, pos: Option<egui::Pos2>) -> Option<(TrackId, Option<(usize, usize, usize)>)> {
        if let Some(p) = pos {
            if let Some((_, t, slot)) = self.kit_drop_targets.iter().rev().find(|(r, _, _)| r.contains(p)) {
                return Some((*t, Some(*slot)));
            }
            return self.sample_drop_targets.iter().rev().find(|(r, _)| r.contains(p)).map(|(_, t)| (*t, None));
        }
        let s = self.engine.session();
        let mut open = self.ui.plugin_windows.iter().filter(|(t, slot)| {
            *slot == soundcraft_mix::SlotKey::Instrument && s.track(*t).and_then(|x| x.instrument.as_ref()).is_some_and(|i| i.plugin == SAMPLER)
        });
        match (open.next(), open.next()) {
            (Some((t, _)), None) => Some((*t, None)),
            _ => None,
        }
    }

    fn sample_loaded(&mut self, track: TrackId, kit: Option<(usize, usize, usize)>, what: &str, r: Result<serde_json::Value, String>) {
        match r {
            Ok(v) if kit.is_some() => {
                let name = v.get("name").and_then(|n| n.as_str()).unwrap_or(what);
                let pad = v.get("pad").and_then(serde_json::Value::as_u64).unwrap_or(1);
                self.ui.status = format!("{name} loaded onto pad {pad}");
            }
            Ok(v) => {
                if !self.ui.plugin_windows.contains(&(track, soundcraft_mix::SlotKey::Instrument)) {
                    self.ui.plugin_windows.push((track, soundcraft_mix::SlotKey::Instrument));
                }
                let name = v.get("name").and_then(|n| n.as_str()).unwrap_or(what);
                self.ui.status = format!("{name} loaded into the sampler");
            }
            Err(e) => self.ui.status = format!("{what}: {e}"),
        }
    }
}

/// Width the Sampler's window opens at: Lift's editor.
pub const EDITOR_WIDTH: f32 = crate::lift::W;

/// Lift - Sampler's editor (see [`crate::lift`]).
pub fn editor(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, ins: &Insert) {
    crate::lift::editor(app, ui, tid, ins);
}
