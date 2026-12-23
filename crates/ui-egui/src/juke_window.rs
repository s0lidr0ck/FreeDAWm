//! Juke — Drum Machine in its instrument window (look approved 2026-11-06, `docs/juke.md` §5).
//! The window draws in `soundcraft_editors::juke_window` (a plug-in opens it too); here the app
//! gives it the session's meters, kits and notes, and does what it asks for.
//!
//! Every edit goes through a command (`mix.instrument_param`, `mix.kit_*`), so it undoes and
//! scripts like any other.

pub use soundcraft_editors::juke_window::*;

use crate::SoundApp;
use crate::theme::{bold, regular};
use egui::{Align2, Rect, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::juke::PADS;
use soundcraft_model::{ClipId, Insert, TrackId};

/// Draws the Juke window's contents for track `tid`.
pub fn draw(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, ins: &Insert, frozen: bool) {
    let ctx = ui.ctx().clone();
    let mut view = load_view(&ctx, tid);
    if let Some((t, pad)) = app.ui.juke_pad_select
        && t == tid
    {
        view.pad = pad;
        app.ui.juke_pad_select = None;
    }
    view.pad = view.pad.min(PADS - 1);
    let kits = kits_view(app);
    let levels = app.meter_snapshot.tracks.get(&tid).map(|m| m.instrument);
    let sounding = sounding(app, tid);
    let frame = Frame {
        tab: app.ui.juke_tabs.get(&tid).copied().unwrap_or_default(),
        steps_clip: steps_clip(app, tid),
        kits: &kits,
        has_selection: !app.engine.session().edit.selection.is_empty(),
        levels: levels.as_ref(),
        out_meter: app.meters.get(&tid).map(|m| (m.level, m.hold, m.clip)).unwrap_or_default(),
        sounding: &sounding,
        playing: app.is_playing(),
        picker: app.ui.hit_picker.as_ref().is_some_and(|p| p.track == tid),
    };
    let picker = app.ui.hit_picker.clone().filter(|p| p.track == tid);
    let steps = frame.steps_clip;
    let mut asks = Vec::new();
    let out = body(ui, tid, ins, frozen, &view, &frame, &mut |ui, r, out| match &picker {
        Some(pk) => crate::hit_picker::draw(ui, r, pk, app.ui.hit_playing, &mut asks),
        None => steps_view(app, ui, r, tid, steps, out),
    });
    apply(app, tid, &mut view, out);
    crate::hit_picker::apply(app, asks);
    store_view(&ctx, tid, view);
}

/// The built-in kits, characters, presets and styles, as the menus list them (made once).
fn library() -> std::sync::Arc<Library> {
    static LIB: std::sync::OnceLock<std::sync::Arc<Library>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| {
        use soundcraft_engine::{juke_kits, juke_presets, juke_styles};
        std::sync::Arc::new(Library {
            kits: juke_kits::KITS.iter().map(|k| (k.name.to_string(), k.rendered)).collect(),
            starters: juke_kits::STARTER_KITS,
            characters: juke_kits::CHARACTERS.iter().map(|c| (c.name.to_string(), c.about.to_string())).collect(),
            presets: juke_presets::builtin()
                .iter()
                .map(|q| PresetRow { name: q.name.clone(), category: q.category.clone(), about: q.about.clone(), needs: q.needs() })
                .collect(),
            styles: juke_styles::STYLES
                .iter()
                .map(|s| StyleRow {
                    family: s.family.to_string(),
                    name: s.name.to_string(),
                    kit: s.kit.to_string(),
                    grooves: s.grooves.iter().map(|g| g.name.to_string()).collect(),
                })
                .collect(),
        })
    })
    .clone()
}

/// The notes sounding on track `tid` now: its clips' at the playhead while playing, and Musical
/// Typing's where live MIDI reaches the track (armed or monitoring).
fn sounding(app: &SoundApp, tid: TrackId) -> Vec<u8> {
    let mut v = Vec::new();
    let s = app.engine.session();
    if app.is_playing()
        && let Some(tr) = s.track(tid)
    {
        let pos = app.position();
        let sr = s.sample_rate;
        let at = s.tempo.samples_to_ticks(pos, sr);
        for c in tr.clips().iter().filter(|c| c.range().contains(pos) && !c.muted) {
            if let soundcraft_model::ClipContent::Midi { sequence } = &c.content {
                let rel = at - s.tempo.samples_to_ticks(c.start, sr);
                v.extend(sequence.notes.iter().filter(|n| n.start <= rel && rel < n.start.saturating_add(n.length.max(1))).map(|n| n.pitch));
            }
        }
    }
    if s.track(tid).is_some_and(|t| soundcraft_mix::hears_live_midi(t, true)) {
        v.extend(crate::musical_typing::sounding(app));
    }
    v
}

fn kits_view(app: &mut SoundApp) -> KitsView {
    use crate::juke_kits_ui::ListState;
    app.juke_kits.step();
    let installed: Vec<_> = app.juke_kits.installed();
    let have: Vec<&str> = installed.iter().map(|(id, _, _)| id.as_str()).collect();
    let available = match &app.juke_kits.list {
        ListState::NotLoaded => Err(String::new()),
        ListState::Loading(_) => Err("Checking for kits…".into()),
        ListState::Failed(e) => Err(format!("Kits list: {e}")),
        ListState::Ready(m) => Ok(m
            .kits
            .iter()
            .filter(|k| !have.contains(&k.id.as_str()))
            .map(|k| KitListing { id: k.id.clone(), name: k.name.clone(), license: k.license.clone(), credit: k.credit.clone(), size: k.size })
            .collect()),
    };
    let active = app.juke_kits.active.as_ref().map(|a| {
        let (done, total) = a.progress.get();
        (a.id.clone(), done, total)
    });
    let ids = installed.iter().map(|(id, _, _)| id.clone()).collect();
    KitsView {
        installed: installed.into_iter().map(|(_, name, path)| (name, path)).collect(),
        ids,
        kits_dir: app.juke_kits.dir(),
        presets_dirs: app.juke_kits.presets_dirs(),
        available,
        active,
        note: app.juke_kits.note.clone(),
        library: library(),
        read_presets: Some(crate::juke_kits_ui::read_presets_in),
    }
}

fn apply(app: &mut SoundApp, tid: TrackId, view: &mut View, mut out: Out) {
    app.kit_drop_targets.extend(out.drops.iter().map(|(r, slot)| (*r, tid, *slot)));
    // The window first, so a pad (registered after it) is found before it.
    app.kit_import_targets.extend(out.imports.iter().map(|(r, pad)| (*r, tid, *pad)));
    if let Some(pad) = out.from_selection {
        crate::hit_picker::open(app, tid, pad, json!({"selection": true}));
    }
    if let Some(pad) = out.import_pad
        && let Some(pick) = &app.services.pick_open
        && let Some(path) = pick("mix.kit_pad_import", crate::sampler_window::AUDIO_EXTS)
    {
        crate::hit_picker::open(app, tid, pad, json!({"paths": [path]}));
    }
    if out.import_folder
        && let Some(pick) = &app.services.pick_folder
        && let Some(dir) = pick("mix.kit_import")
    {
        let r = app.run("mix.kit_import", json!({"track": tid.0, "folder": dir}));
        app.ui.status = kit_import_status(r);
    }
    for (id, v) in out.params {
        if let Err(e) = app.engine.execute_merged(
            "mix.instrument_param",
            &json!({"track": tid.0, "param": id, "value": v}),
            &format!("instrument_param:{}:{}", tid.0, id),
        ) {
            app.ui.status = e.to_string();
        }
    }
    for (id, p) in out.cmds {
        match app.run(id, p) {
            Ok(v) if id == "pattern.new" && out.new_pattern => {
                if let Some(c) = v["clip"].as_u64() {
                    app.ui.juke_clips.insert(tid, ClipId(c));
                }
            }
            Ok(v) if id == "mix.kit_note_variant" => {
                if let Some(n) = v["variant"].as_u64() {
                    view.variant = Some((n as usize).saturating_sub(1));
                    view.pad = (v["pad"].as_u64().unwrap_or(1) as usize).saturating_sub(1).min(PADS - 1);
                    app.ui.juke_tabs.insert(tid, Tab::Pad);
                }
                let note = v["note"].as_u64().map(|n| soundcraft_midi::note_name(n.min(127) as u8)).unwrap_or_default();
                app.ui.status = format!("{note} plays pad {} with its own settings: set them in the Pad view", v["pad"]);
            }
            Ok(v) if id == "mix.kit_pad_copy" => {
                // The pasted pad shows, ready for its own tune and sends.
                if let Some(pd) = v["pad"].as_u64() {
                    view.pad = (pd as usize).saturating_sub(1).min(PADS - 1);
                }
                let note = v["note"].as_u64().map(|n| soundcraft_midi::note_name(n.min(127) as u8)).unwrap_or_default();
                app.ui.status =
                    format!("{} on {note}: change its tune, sends and the rest in the Pad view", v["name"].as_str().unwrap_or("The copy"));
            }
            Ok(_) => {}
            Err(e) => app.ui.status = e,
        }
    }
    if let Some(c) = out.copy {
        view.copied = Some(c);
        app.ui.status = "Copied: right-click another key and Paste. On a free key it plays the same samples with that key's own settings".into();
    }
    if let Some(p) = out.select {
        view.pad = p.min(PADS - 1);
        view.variant = None;
    }
    if let Some(v) = out.show_variant {
        view.variant = v;
        if v.is_some() {
            out.tab = Some(Tab::Pad);
        }
    }
    if let Some(m) = out.open_fx {
        crate::juke_fx::open(app, tid, m);
    }
    if out.open_steps {
        show_steps(app, tid, out.steps_clip);
    } else if let Some(c) = out.steps_clip {
        app.ui.juke_clips.insert(tid, c);
    }
    if let Some(c) = out.duplicate_pattern {
        duplicate_pattern(app, tid, c);
    }
    if out.fetch_kits {
        app.juke_kits.load_list();
    }
    if let Some(id) = &out.download_kit {
        let entry = match &app.juke_kits.list {
            crate::juke_kits_ui::ListState::Ready(m) => m.kits.iter().find(|k| &k.id == id).cloned(),
            _ => None,
        };
        if let Some(k) = entry {
            app.juke_kits.download(&k);
        }
    }
    if out.cancel_kit {
        app.juke_kits.cancel();
    }
    if out.save_preset {
        save_preset(app, tid);
    }
    if out.export_kit
        && let Some(pick) = &app.services.pick_folder
        && let Some(dir) = pick("mix.kit_save")
    {
        let name = app
            .engine
            .session()
            .track(tid)
            .and_then(|t| t.instrument.as_ref())
            .and_then(|i| i.kit.as_ref())
            .map_or_else(|| "My Kit".to_string(), |k| k.name.clone());
        let path = std::path::Path::new(&dir).join(saved_kit_id(&name).trim_start_matches("my_"));
        match app.run("mix.kit_save", json!({"track": tid.0, "path": path.to_string_lossy()})) {
            Ok(_) => app.ui.status = format!("Exported {name} to {}", path.display()),
            Err(e) => app.ui.status = e,
        }
    }
    if let Some(t) = out.tab {
        app.ui.juke_tabs.insert(tid, t);
    }
    if let Some((pad, layer, robin)) = out.load
        && let Some(pick) = &app.services.pick_open
        && let Some(path) = pick("mix.kit_sample_load", crate::sampler_window::AUDIO_EXTS)
    {
        let r = app.run("mix.kit_sample_load", json!({"track": tid.0, "pad": pad + 1, "layer": layer + 1, "robin": robin + 1, "path": path}));
        match r {
            Ok(v) => app.ui.status = format!("{} loaded into pad {}", v.get("name").and_then(Value::as_str).unwrap_or("Sample"), pad + 1),
            Err(e) => app.ui.status = e,
        }
    }
    if let Some(press) = out.audition {
        if let Some((_, note)) = view.held.take() {
            play_pad(app, tid, note, 0);
        }
        if let Some((pad, note)) = press {
            play_pad(app, tid, note, 110);
            view.held = Some((pad, note));
        }
    }
}

/// Whether pad presses on track `tid` are recorded: it is armed and its MIDI input hears the
/// Musical Typing port (that port or all inputs, on Omni or channel 1).
pub fn records_pads(s: &soundcraft_model::Session, tid: TrackId) -> bool {
    s.track(tid).is_some_and(|t| {
        t.mixer.record_arm
            && matches!(&t.mixer.input, soundcraft_model::Route::Midi(m)
                if m.device.as_deref().is_none_or(|d| d == soundcraft_playback::midi_in::TYPING_NAME) && m.channel <= 1)
    })
}

/// A pad pressed (`velocity` > 0) or let go (0). On a track that records pads
/// ([`records_pads`]) it goes in through the Musical Typing port, so it is heard as live input
/// (input transform and MIDI effects included) and a take keeps it; otherwise it is auditioned
/// straight on the instrument, as before.
fn play_pad(app: &SoundApp, tid: TrackId, note: u8, velocity: u8) {
    if records_pads(app.engine.session(), tid)
        && let Some(h) = &app.midi_hub
    {
        let msg = if velocity > 0 { [0x90, note & 0x7F, velocity.min(127)] } else { [0x80, note & 0x7F, 0] };
        h.typing().send(&msg);
    } else if let Some(p) = &app.player {
        p.audition(tid, note, velocity);
    }
}

/// Saves track `tid`'s kit as a preset in the presets folder, where the Presets menu lists it.
fn save_preset(app: &mut SoundApp, tid: TrackId) {
    let name = app
        .engine
        .session()
        .track(tid)
        .and_then(|t| t.instrument.as_ref())
        .and_then(|i| i.kit.as_ref())
        .map_or_else(|| "My Kit".to_string(), |k| k.name.clone());
    let id = saved_kit_id(&name);
    let id = if id == "my" { "my_kit".to_string() } else { id };
    let file = app.juke_kits.presets_dir().join(format!("{id}.json"));
    let kits = app.juke_kits.dir();
    match app.run("mix.kit_preset_save", json!({"track": tid.0, "path": file.to_string_lossy(), "name": name, "kits_dir": kits.to_string_lossy()})) {
        Ok(_) => app.ui.status = format!("Saved the preset {name} (Presets › My Presets)"),
        Err(e) => app.ui.status = e,
    }
}

/// Copies pattern clip `cid` right after itself (`edit.duplicate` on its range) and shows the copy
/// in the Steps view.
fn duplicate_pattern(app: &mut SoundApp, tid: TrackId, cid: ClipId) {
    let Some(range) = app.engine.session().find_clip(cid).map(|(_, c)| c.range()) else { return };
    if app.run("edit.duplicate", json!({"tracks": [tid.0], "start": range.start, "end": range.end})).is_err() {
        return;
    }
    let copy = app
        .engine
        .session()
        .track(tid)
        .and_then(|t| t.clips().iter().find(|c| c.pattern.is_some() && c.start == range.end && c.id != cid).map(|c| c.id));
    if let Some(c) = copy {
        app.ui.juke_clips.insert(tid, c);
    }
}

/// The pattern clip track `tid`'s Steps view edits: the one last shown while it is still there,
/// else the one at the insertion point, else the first.
pub fn steps_clip(app: &SoundApp, tid: TrackId) -> Option<ClipId> {
    let t = app.engine.session().track(tid)?;
    let patterns = || t.clips().iter().filter(|c| c.pattern.is_some());
    if let Some(c) = app.ui.juke_clips.get(&tid)
        && patterns().any(|p| p.id == *c)
    {
        return Some(*c);
    }
    let at = app.engine.session().edit.selection.start;
    patterns().find(|c| c.range().contains(at)).or_else(|| patterns().next()).map(|c| c.id)
}

/// Opens track `tid`'s Juke window on its Steps view, editing `clip` (else the track's pattern clip,
/// one made at the insertion point if it has none).
pub fn show_steps(app: &mut SoundApp, tid: TrackId, clip: Option<ClipId>) {
    let clip = clip
        .or_else(|| steps_clip(app, tid))
        .or_else(|| app.run("pattern.new", json!({"track": tid.0, "bars": 2})).ok().and_then(|v| v["clip"].as_u64()).map(ClipId));
    if let Some(c) = clip {
        app.ui.juke_clips.insert(tid, c);
    }
    app.ui.juke_tabs.insert(tid, Tab::Steps);
    let key = soundcraft_mix::SlotKey::Instrument;
    if !app.ui.plugin_windows.contains(&(tid, key)) {
        app.ui.plugin_windows.push((tid, key));
    }
}

/// The Steps view: the track's pattern clips as tabs (and a new one), then the chosen clip's
/// step grid.
fn steps_view(app: &mut SoundApp, ui: &mut Ui, r: Rect, tid: TrackId, current: Option<ClipId>, out: &mut Out) {
    let s = app.engine.session();
    let sr = s.sample_rate;
    let mut clips: Vec<(ClipId, String, i64, i64, i64)> = s
        .track(tid)
        .map(|t| {
            t.clips()
                .iter()
                .filter(|c| c.pattern.is_some())
                .map(|c| {
                    let a = s.tempo.bar_beat_at(c.start, sr).bar;
                    let t0 = s.tempo.samples_to_ticks(c.start, sr);
                    let t1 = s.tempo.samples_to_ticks(c.range().end, sr).saturating_sub(1).max(t0);
                    let end = s.tempo.bar_beat_at_tick(t1).bar;
                    (c.id, c.name.clone(), a, end, c.range().end)
                })
                .collect()
        })
        .unwrap_or_default();
    clips.sort_by_key(|c| c.2);
    let tabs = Rect::from_min_size(r.min, vec2(r.width(), 26.0));
    let p = ui.painter().clone();
    let mut x = tabs.min.x;
    for (id, name, a, b, _) in &clips {
        let label = if a == b { format!("{name} · {a}") } else { format!("{name} · {a}–{b}") };
        let w = (p.layout_no_wrap(label.clone(), bold(11.0), LABEL).size().x + 20.0).clamp(60.0, 200.0);
        if x + w > tabs.max.x - 300.0 {
            break;
        }
        let tr = Rect::from_min_size(pos2(x, tabs.min.y), vec2(w, tabs.height()));
        let on = current == Some(*id);
        if chip(ui, tr, egui::Id::new(("juke-steps-clip", tid.0, id.0)), &label, on, AMBER)
            .on_hover_text(format!("Edit {name} (bars {a}–{b})"))
            .clicked()
            && !on
        {
            out.steps_clip = Some(*id);
        }
        x += w + 4.0;
    }
    let new_r = Rect::from_min_size(pos2(x, tabs.min.y), vec2(84.0, tabs.height()));
    if chip(ui, new_r, egui::Id::new(("juke-steps-new", tid.0)), "+ Pattern", false, AMBER)
        .on_hover_text("A new two-bar pattern after the track's last one")
        .clicked()
    {
        let mut p = json!({"track": tid.0, "bars": 2});
        if let Some(end) = clips.iter().map(|c| c.4).max() {
            p["start"] = json!(end);
        }
        out.cmds.push(("pattern.new", p));
        out.new_pattern = true;
    }
    let Some(cid) = current else {
        text(
            &p,
            r.center(),
            Align2::CENTER_CENTER,
            "No pattern on this track yet: + Pattern makes one, or pick a groove from Grooves.",
            regular(13.0),
            LABEL,
        );
        return;
    };
    // Duplicate: a copy of this pattern right after it, to go on from (the hats come in, a fill).
    let dup_r = Rect::from_min_size(pos2(new_r.max.x + 4.0, tabs.min.y), vec2(76.0, tabs.height()));
    if chip(ui, dup_r, egui::Id::new(("juke-steps-dup", tid.0)), "Duplicate", false, AMBER)
        .on_hover_text("A copy of this pattern right after it, with the same steps: change the copy for the next part of the song")
        .clicked()
    {
        out.duplicate_pattern = Some(cid);
    }
    let Some(clip) = app.engine.session().find_clip(cid).map(|(_, c)| c.clone()) else { return };
    let meter = s_meter(app, &clip);
    if let Some((_, _, a, b, _)) = clips.iter().find(|c| c.0 == cid) {
        let bars = if a == b { format!("bar {a}") } else { format!("bars {a}–{b}") };
        text(&p, pos2(tabs.max.x - 4.0, tabs.center().y), Align2::RIGHT_CENTER, format!("Pattern · {bars} · {meter}"), regular(11.0), LABEL);
    }
    let grid = Rect::from_min_max(pos2(r.min.x, tabs.max.y + 6.0), r.max);
    crate::step_grid::show(app, ui, grid, tid, cid, &clip);
}

/// The clip's time signature where it starts (`4/4`).
fn s_meter(app: &SoundApp, clip: &soundcraft_model::Clip) -> String {
    let s = app.engine.session();
    let t = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    let m = s.tempo.meter_at_tick(t);
    format!("{}/{}", m.numerator, m.denominator)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pads_are_recorded_on_an_armed_track_that_hears_musical_typing() {
        use soundcraft_model::{ChannelFormat, MidiIn, Route, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Kit"));
        let input = |device: Option<&str>, channel: u8| Route::Midi(MidiIn { device: device.map(str::to_string), channel, ..MidiIn::default() });
        s.track_mut(t).unwrap().mixer.input = input(None, 0);
        assert!(!records_pads(&s, t), "not armed: auditioned");
        s.track_mut(t).unwrap().mixer.record_arm = true;
        assert!(records_pads(&s, t), "armed, all inputs");
        s.track_mut(t).unwrap().mixer.input = input(Some(soundcraft_playback::midi_in::TYPING_NAME), 1);
        assert!(records_pads(&s, t), "armed, Musical Typing on channel 1");
        s.track_mut(t).unwrap().mixer.input = input(Some("Keys"), 0);
        assert!(!records_pads(&s, t), "armed on another port: the pads would not reach it");
        s.track_mut(t).unwrap().mixer.input = input(None, 10);
        assert!(!records_pads(&s, t), "on channel 10 it would not hear channel 1");
    }

    #[test]
    fn every_param_the_window_names_exists() {
        for name in [
            "note",
            "source",
            "voice",
            "tone",
            "snappy",
            "blend",
            "tune",
            "fine",
            "attack",
            "hold",
            "decay",
            "velocity",
            "pitch_amount",
            "pitch_decay",
            "filter",
            "cutoff",
            "resonance",
            "filter_env",
            "filter_decay",
            "drive",
            "level",
            "pan",
            "send_a",
            "send_b",
            "choke",
            "mode",
            "reverse",
            "mute",
            "solo",
            "stack1",
            "stack1_ms",
            "stack2",
            "stack2_ms",
            "trim",
        ] {
            for pad in 0..PADS {
                assert!(info(&pad_param(pad, name)).is_some(), "{}", pad_param(pad, name));
            }
        }
        for id in ["level", "humanize", "return_a", "return_b"] {
            assert!(info(id).is_some(), "{id}");
        }
    }

    #[test]
    fn the_default_kit_maps_its_notes_to_pads() {
        let ins = soundcraft_engine::cmd::juke::juke_insert();
        assert_eq!(pad_for_note(&ins, 36), Some(0));
        assert_eq!(pad_for_note(&ins, 38), Some(2));
        assert_eq!(pad_for_note(&ins, 100), None);
        assert!((HONEY_LOW..=HONEY_HIGH).contains(&pad_note(&ins, 15)));
        assert_eq!(soundcraft_midi::note_name(HONEY_LOW), "C1");
        assert_eq!(soundcraft_midi::note_name(HONEY_HIGH), "B5");
    }

    #[test]
    fn pad_names_drop_the_pad() {
        assert_eq!(short_name("Pad 12 Send A"), "Send A");
        assert_eq!(short_name("Pad 1 Tune"), "Tune");
        assert_eq!(short_name("Humanize"), "Humanize");
    }

    #[test]
    fn honeycomb_rows_alternate() {
        let blacks = (HONEY_LOW..=HONEY_HIGH).filter(|n| is_black(*n)).count();
        assert_eq!(blacks, 25);
    }
}
