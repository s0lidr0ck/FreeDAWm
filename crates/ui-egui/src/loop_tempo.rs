//! The loop tempo bar: after an audio import that recorded a tempo on its clips and did not
//! stretch them (a short file's detected tempo, or a file's own tempo with Imported Loops Follow
//! Tempo and Key off), a small bar along the bottom of the edit window offers what to do with it:
//! "Loop: 92.0 BPM (detected)" with Follow session tempo, Set session to 92.0, ½, ×2 and Dismiss.
//! Several files imported at once share one bar; when their tempos differ it says "Loops: mixed
//! tempos" and offers only Follow (each clip from its own tempo) and Dismiss.
//!
//! Each button is one command, so one undo step: Follow is `clip.conform_to_tempo` with the pitch
//! kept, Set session is `event.tempo` at the session start, ½ and ×2 are `clip.tempo_scale` (they
//! correct the tempo recorded on the clips, which is what the bar shows and Follow uses). The bar
//! reads the clips' recorded tempo from the session every frame, so an undo shows in it too.
//!
//! The bar goes on Dismiss, after Follow or Set session, when its clips are gone (deleted, or the
//! import undone), when a later import replaces it and when another session opens. Its buttons
//! never take keyboard focus (they are click-only), so the edit window's keys keep working.
//!
//! The same choices are in an audio clip's right-click menu, under Tempo ([`clip_menu`]).

use crate::SoundApp;
use crate::theme::{Tokens, regular};
use egui::{Sense, Ui};
use serde_json::{Value, json};
use soundcraft_engine::io::recorded_tempo;
use soundcraft_model::{ClipId, Session};

/// The bar's height in the edit window.
pub const HEIGHT: f32 = 28.0;

/// Tempos closer than this (BPM) count as the same: a loop at the session tempo needs no bar,
/// and loops this close are not "mixed".
const SAME_BPM: f64 = 0.05;

/// The bar between frames.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopBar {
    /// The imported clips it is about.
    pub clips: Vec<ClipId>,
    /// Every one of them said its tempo itself (else at least one was detected).
    pub from_file: bool,
    /// Imports in the same frame (several files dropped at once) join this bar; a later frame's
    /// import replaces it. Cleared at the start of each frame ([`tick`]).
    merging: bool,
}

/// What the bar shows now: its clips that still exist with a recorded tempo, and that tempo.
pub fn live(app: &SoundApp) -> Vec<(ClipId, f64)> {
    let Some(bar) = &app.loop_bar else { return Vec::new() };
    let s = app.engine.session();
    bar.clips.iter().filter(|c| s.find_clip(**c).is_some()).filter_map(|c| recorded_tempo(s, *c).map(|b| (*c, b))).collect()
}

/// The one tempo of `tempos`, or none when they differ (or there are none).
pub fn single(tempos: &[(ClipId, f64)]) -> Option<f64> {
    let first = tempos.first()?.1;
    tempos.iter().all(|(_, b)| (b - first).abs() < SAME_BPM).then_some(first)
}

/// The session tempo where clip `c` starts.
fn session_tempo_at(s: &Session, c: ClipId) -> Option<f64> {
    let start = s.find_clip(c)?.1.start;
    Some(s.tempo.tempo_at_tick(s.tempo.samples_to_ticks(start, s.sample_rate)))
}

/// After `file.import_audio`: offers the bar for the imported clips whose tempo was recorded and
/// not applied. Not for a file that was stretched, one that says no tempo and had none found, one
/// over [`soundcraft_engine::io::DETECT_MAX_SECS`] (a song, not a loop), or one already at the
/// session tempo.
pub fn offer(app: &mut SoundApp, result: &Value) {
    let Some(entries) = result.get("imported").and_then(Value::as_array) else { return };
    let mut bar = match app.loop_bar.take() {
        Some(b) if b.merging => b,
        _ => LoopBar { clips: Vec::new(), from_file: true, merging: true },
    };
    let s = app.engine.session();
    let longest = soundcraft_engine::io::DETECT_MAX_SECS * f64::from(s.sample_rate.hz());
    for v in entries {
        let Some(cid) = v.get("clip").and_then(Value::as_u64).map(ClipId) else { continue };
        let said = &v["loop"];
        if said.get("stretch").is_some() {
            continue;
        }
        let (bpm, file) = match (said.get("bpm").and_then(Value::as_f64), said.get("detected_bpm").and_then(Value::as_f64)) {
            (Some(b), _) => (b, true),
            (None, Some(b)) => (b, false),
            _ => continue,
        };
        if v.get("frames").and_then(Value::as_f64).is_none_or(|f| f > longest) {
            continue;
        }
        if session_tempo_at(s, cid).is_none_or(|now| (bpm - now).abs() < SAME_BPM) {
            continue;
        }
        bar.clips.push(cid);
        bar.from_file &= file;
    }
    app.loop_bar = (!bar.clips.is_empty()).then_some(bar);
}

/// Each frame, before anything runs: imports from now on replace the bar rather than join it, and
/// a bar whose clips are all gone goes.
pub fn tick(app: &mut SoundApp) {
    if app.loop_bar.is_some() && live(app).is_empty() {
        app.loop_bar = None;
    }
    if let Some(b) = &mut app.loop_bar {
        b.merging = false;
    }
}

/// The bar's words: "Loop: 92.0 BPM (detected)", "Loops (3): 92.0 BPM (from file)" or "Loops:
/// mixed tempos".
pub fn headline(app: &SoundApp) -> Option<String> {
    let tempos = live(app);
    let bar = app.loop_bar.as_ref()?;
    if tempos.is_empty() {
        return None;
    }
    let how = if bar.from_file { "from file" } else { "detected" };
    Some(match (single(&tempos), tempos.len()) {
        (Some(b), 1) => format!("Loop: {b:.1} BPM ({how})"),
        (Some(b), n) => format!("Loops ({n}): {b:.1} BPM ({how})"),
        (None, _) => "Loops: mixed tempos".to_string(),
    })
}

/// Whether setting the session tempo would touch more than these loops: the session has other
/// clips, or a tempo map with more than one tempo.
fn set_would_surprise(s: &Session, own: &[ClipId]) -> bool {
    s.tempo.tempos().len() > 1 || s.tracks.iter().any(|t| t.clips().iter().any(|c| !own.contains(&c.id)))
}

/// The Set session button's tooltip for tempo `bpm`.
pub fn set_tip(s: &Session, own: &[ClipId], bpm: f64) -> String {
    if set_would_surprise(s, own) {
        format!(
            "Changes the session tempo from bar 1 to {bpm:.1} BPM (later tempo changes stay). Audio clips already in the session are not stretched unless they follow tempo"
        )
    } else {
        format!("Sets the session tempo from bar 1 to {bpm:.1} BPM, so the loop plays at its own speed")
    }
}

/// One of the bar's buttons: click-only, so it never takes keyboard focus.
fn button(ui: &mut Ui, label: &str, tip: &str) -> bool {
    ui.add(egui::Button::new(label).sense(Sense::CLICK)).on_hover_text(tip).clicked()
}

/// The bar, as a strip along the bottom of the edit window, while there is one.
pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    let Some(text) = headline(app) else { return };
    let t = Tokens::current();
    let tempos = live(app);
    let ids: Vec<u64> = tempos.iter().map(|(c, _)| c.0).collect();
    let one = single(&tempos);
    egui::Panel::bottom("loop_tempo_bar")
        .exact_size(HEIGHT)
        .frame(egui::Frame::NONE.fill(t.panel_bg2).inner_margin(egui::Margin::symmetric(10, 3)))
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(egui::RichText::new(&text).font(regular(12.0)).color(t.text));
                ui.add_space(8.0);
                let mut close = false;
                let follow_tip = if one.is_some() {
                    "Stretch the loop to the session tempo, pitch kept"
                } else {
                    "Stretch each loop from its own tempo to the session tempo, pitch kept"
                };
                if button(ui, "Follow session tempo", follow_tip) {
                    run(app, "clip.conform_to_tempo", json!({"clips": ids, "keep_pitch": true}));
                    close = true;
                }
                if let Some(bpm) = one {
                    let own: Vec<ClipId> = tempos.iter().map(|(c, _)| *c).collect();
                    let tip = set_tip(app.engine.session(), &own, bpm);
                    if button(ui, &format!("Set session to {bpm:.1}"), &tip) {
                        run(app, "event.tempo", json!({"bpm": bpm, "at": 0}));
                        close = true;
                    }
                    if button(ui, "½", &format!("Read an octave off: the loop is really at {:.1} BPM (nothing is stretched)", bpm * 0.5)) {
                        run(app, "clip.tempo_scale", json!({"clips": ids, "factor": 0.5}));
                    }
                    if button(ui, "×2", &format!("Read an octave off: the loop is really at {:.1} BPM (nothing is stretched)", bpm * 2.0)) {
                        run(app, "clip.tempo_scale", json!({"clips": ids, "factor": 2.0}));
                    }
                }
                if button(ui, "Dismiss", "Leave the loop as it is") {
                    close = true;
                }
                if close {
                    app.loop_bar = None;
                }
            });
        });
}

/// Runs one of the bar's or the menu's commands; a refusal shows in the status line.
fn run(app: &mut SoundApp, id: &str, p: Value) {
    if let Err(e) = app.run(id, p) {
        app.ui.status = e;
    }
}

/// The audio clip menu's Tempo submenu: the bar's choices for clip `c` (and the selected clips
/// when `c` is among them), shown with the clip's recorded tempo. Greyed, with the reason, when
/// the clip has none.
pub(crate) fn clip_menu(app: &mut SoundApp, ui: &mut Ui, c: ClipId) {
    let s = app.engine.session();
    if !s.find_clip(c).is_some_and(|(_, x)| x.is_audio()) {
        return;
    }
    let Some(bpm) = recorded_tempo(s, c) else {
        let why = "No tempo is recorded on this clip. Detect Tempo… (just above) finds its beats and sets the session tempo from them; Conform to Tempo then records that tempo on the clip";
        ui.add_enabled(false, egui::Button::new("Tempo")).on_disabled_hover_text(why);
        return;
    };
    let sel = &s.edit.selected_clips;
    let clips: Vec<u64> = if sel.contains(&c) { sel.iter().map(|x| x.0).collect() } else { vec![c.0] };
    let own: Vec<ClipId> = clips.iter().map(|x| ClipId(*x)).collect();
    let tip = set_tip(s, &own, bpm);
    ui.menu_button(format!("Tempo ({bpm:.1} BPM)"), |ui| {
        if ui.button("Follow Session Tempo").on_hover_text("Stretch the clip from its recorded tempo to the session tempo, pitch kept").clicked() {
            run(app, "clip.conform_to_tempo", json!({"clips": clips, "keep_pitch": true}));
            ui.close();
        }
        if ui.button(format!("Set Session to Clip Tempo ({bpm:.1})")).on_hover_text(tip).clicked() {
            run(app, "event.tempo", json!({"bpm": bpm, "at": 0}));
            ui.close();
        }
        if ui
            .button(format!("Halve Clip Tempo ({:.1})", bpm * 0.5))
            .on_hover_text("The recorded tempo was read twice too fast: nothing is stretched")
            .clicked()
        {
            run(app, "clip.tempo_scale", json!({"clips": clips, "factor": 0.5}));
            ui.close();
        }
        if ui
            .button(format!("Double Clip Tempo ({:.1})", bpm * 2.0))
            .on_hover_text("The recorded tempo was read twice too slow: nothing is stretched")
            .clicked()
        {
            run(app, "clip.tempo_scale", json!({"clips": clips, "factor": 2.0}));
            ui.close();
        }
    });
}

#[cfg(test)]
mod tests;
