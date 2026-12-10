//! The Edit window: toolbar, rulers, track headers and playlists.

use crate::dialogs::Dialog;
use crate::spot::Spot;
use crate::theme::{Tokens, bold, clip_colors, regular, rgb};
use crate::widgets::{groove, level_pos, meter_pos, raised_key, shade};
use crate::{Gesture, SoundApp, toolbar};
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::edit as ops;
use soundcraft_model::{
    AutoParam, CURVE_EPSILON, Clip, ClipContent, ClipId, EditMode, Session, Tool, Track, TrackHeight, TrackId, TrackKind, curve_shape,
};
use soundcraft_time::{GridValue, NoteValue, Range, Samples, TimeFormat, format_position};
use std::collections::HashSet;
use std::sync::Arc;

#[path = "comp_layers.rs"]
pub mod comp_layers;
use comp_layers::shows_layers;

pub const HEADER_W: f32 = 136.0;
pub const COLUMN_W: f32 = 112.0;
/// Insert, send and instrument columns: Pro Tools' narrow stacks of slots.
const PLUGIN_COLUMN_W: f32 = 75.0;
/// The track colour strip at the left of each track header.
const STRIP_W: f32 = 14.0;
/// The row under the rulers that holds the column titles, when any column is shown.
const COLUMN_TITLES_H: f32 = 16.0;

/// An optional Edit-window column: view id, menu label, title and width.
type Column = (&'static str, &'static str, &'static str, f32);

const COLUMNS: [Column; 7] = [
    ("instruments", "Instruments", "INSTRUMENT", PLUGIN_COLUMN_W),
    ("inserts_ae", "Inserts A-E", "INSERTS", PLUGIN_COLUMN_W),
    ("inserts_fj", "Inserts F-J", "INSERTS (MORE)", PLUGIN_COLUMN_W),
    ("sends_ae", "Sends A-E", "SENDS A-E", PLUGIN_COLUMN_W),
    ("sends_fj", "Sends F-J", "SENDS F-J", PLUGIN_COLUMN_W),
    ("io", "I/O", "I/O", 94.0),
    ("comments", "Comments", "COMMENTS", COLUMN_W),
];

/// Optional Edit-window columns (View › Edit Window Views) that are switched on, left to right.
pub fn edit_columns(s: &Session) -> Vec<Column> {
    let all = s.edit.flag("edit_view.all");
    COLUMNS.into_iter().filter(|c| all || s.edit.flag(&format!("edit_view.{}", c.0))).collect()
}

pub fn header_width(cols: &[Column]) -> f32 {
    HEADER_W + cols.iter().map(|c| c.3).sum::<f32>()
}
pub const RULER_H: f32 = 17.0;

/// Geometry of the last frame, for hit testing and agents (`ui.inspect`).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct EditLayout {
    pub timeline: [f32; 4],
    pub rows: Vec<(u64, [f32; 4])>,
    pub scroll_y: f32,
    pub content_h: f32,
    /// While Zoom Toggle is on: the vertical scroll to go back to.
    zoom_back: Option<f32>,
    /// Follow-hold: the view was moved by something other than the playhead
    /// follow (a manual pan, scrollbar, universe jump, or programmatic
    /// scroll) during playback, so timeline auto-scroll stays paused until
    /// the playhead is scrolled back into view (or the transport
    /// stops/starts, or a scrolling mode is re-selected). Lets the timeline
    /// be inspected anywhere while playing.
    pub follow_hold: bool,
    /// Session `zoom.scroll` seen by the last overlay frame, for telling our
    /// own follow jumps apart from outside view moves.
    pub last_scroll: Samples,
    /// Follow target issued by the last overlay frame (`None` when none).
    pub last_follow_to: Option<Samples>,
    #[serde(skip)]
    pub scroll_carry: f64,
    /// The current swipe's movement per axis until either passes 6 points; it scrolls only along the larger.
    #[serde(skip)]
    swipe: egui::Vec2,
}

impl EditLayout {
    pub fn scroll_by(&mut self, dy: f32, view_h: f32) {
        self.scroll_y = (self.scroll_y + dy).clamp(0.0, (self.content_h - view_h + 40.0).max(0.0));
    }
}

pub fn rect([x0, y0, x1, y1]: [f32; 4]) -> Rect {
    Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
}

fn lane_rect(track: &Track, row: Rect, tl: Rect) -> Rect {
    Rect::from_min_max(pos2(tl.min.x, row.min.y), pos2(tl.max.x, row.min.y + track.height.points()))
}

pub fn x_of(s: &Session, tl: Rect, at: Samples) -> f32 {
    tl.min.x + ((at - s.edit.zoom.scroll) as f64 / s.edit.zoom.samples_per_px.max(0.01)) as f32
}

pub fn sample_at(s: &Session, tl: Rect, x: f32) -> Samples {
    s.edit.zoom.scroll + soundcraft_time::to_samples(f64::from(x - tl.min.x) * s.edit.zoom.samples_per_px)
}

pub const LANE_H: f32 = 46.0;

/// The height of each automation lane shown under a track.
pub const AUTO_LANE_H: f32 = 44.0;

/// The track's own part (main lane and playlist lanes), above its automation lanes.
pub fn track_main_height(t: &Track) -> f32 {
    let alt = if shows_layers(t) {
        comp_layers::layers_height(t)
    } else if t.view == "playlists" {
        t.playlists.len().saturating_sub(1) as f32 * LANE_H
    } else {
        0.0
    };
    t.height.points() + alt
}

pub fn track_height(t: &Track) -> f32 {
    track_main_height(t) + crate::auto_lanes::shown_lanes(t).len() as f32 * AUTO_LANE_H
}

/// Each automation lane under a track: its parameter, its header (under the track header and
/// columns) and its timeline rectangle.
pub fn auto_lane_rects(track: &Track, row: Rect, tl: Rect) -> Vec<(AutoParam, Rect, Rect)> {
    let mut y = row.min.y + track_main_height(track);
    crate::auto_lanes::shown_lanes(track)
        .into_iter()
        .map(|p| {
            let head = Rect::from_min_max(pos2(row.min.x, y), pos2(tl.min.x, y + AUTO_LANE_H));
            let lane = Rect::from_min_max(pos2(tl.min.x, y), pos2(tl.max.x, y + AUTO_LANE_H));
            y += AUTO_LANE_H;
            (p, head, lane)
        })
        .collect()
}

/// Where `p` is drawn on the row of `track`: its automation lane, else the main lane.
fn lane_rect_for(track: &Track, p: &AutoParam, row: Rect, tl: Rect) -> Rect {
    auto_lane_rects(track, row, tl).into_iter().find(|(q, _, _)| q == p).map_or_else(|| lane_rect(track, row, tl), |(_, _, lane)| lane)
}

pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    comp_layers::refresh_matching(app.engine.session());
    drive_drag(app, ui.ctx());
    egui::Panel::top("edit_toolbar").exact_size(toolbar::HEIGHT).frame(egui::Frame::NONE.fill(t.toolbar_bg)).show(ui, |ui| toolbar::show(app, ui));
    egui::Panel::bottom("edit_status").exact_size(22.0).frame(egui::Frame::NONE.fill(t.toolbar_bg)).show(ui, |ui| status_bar(app, ui));
    egui::Panel::bottom("lower_dock_tabs").exact_size(22.0).frame(egui::Frame::NONE.fill(t.panel_bg2)).show(ui, |ui| dock_tabs(app, ui));
    crate::loop_tempo::show(app, ui);
    if app.ui.show_universe {
        egui::Panel::top("universe").exact_size(64.0).frame(egui::Frame::NONE.fill(Tokens::current().universe_bg)).show(ui, |ui| universe(app, ui));
    }
    crate::docking::show(app, ui, crate::MainWindow::Edit);
}

/// Universe: the whole session in miniature; the box is the visible area (drag or click to move).
fn universe(app: &mut SoundApp, ui: &mut Ui) {
    let r = ui.max_rect().shrink2(vec2(8.0, 4.0));
    let s = app.engine.session();
    let total = (s.content_end() + s.sample_rate.samples(10.0)).max(1) as f32;
    let tracks: Vec<&Track> = s.tracks.iter().filter(|t| !t.hidden).collect();
    let n = tracks.len().max(1) as f32;
    let rh = (r.height() / n).max(1.0);
    for (i, t) in tracks.iter().enumerate() {
        let y = r.min.y + i as f32 * rh;
        for c in t.clips() {
            let x0 = r.min.x + c.start as f32 / total * r.width();
            let x1 = r.min.x + c.end() as f32 / total * r.width();
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(x0, y + 0.5), pos2(x1.max(x0 + 1.0), y + rh - 0.5)),
                0.0,
                rgb(c.color.unwrap_or(t.color)),
            );
        }
    }
    let vis0 = s.edit.zoom.scroll as f32 / total;
    let tlw = app.edit_layout.timeline[2] - app.edit_layout.timeline[0];
    let vis1 = vis0 + (f64::from(tlw.max(100.0)) * s.edit.zoom.samples_per_px) as f32 / total;
    let vr = Rect::from_min_max(pos2(r.min.x + vis0 * r.width(), r.min.y - 2.0), pos2(r.min.x + vis1.min(1.0) * r.width(), r.max.y + 2.0));
    ui.painter().rect_stroke(vr, 2.0, Stroke::new(1.5, Tokens::current().universe_view), StrokeKind::Outside);
    if app.is_playing() {
        let x = r.min.x + app.position() as f32 / total * r.width();
        ui.painter().line_segment([pos2(x, r.min.y), pos2(x, r.max.y)], Stroke::new(1.0, Tokens::current().playhead));
    }
    let resp = ui.interact(r, ui.id().with("universe"), Sense::click_and_drag());
    if let Some(p) = resp.interact_pointer_pos()
        && (resp.clicked() || resp.dragged())
    {
        let half = (vis1 - vis0) * 0.5;
        let k = ((p.x - r.min.x) / r.width() - half).clamp(0.0, 1.0);
        let _ = app.engine.execute("view.scroll", &json!({"to": (k * total) as i64}));
    }
}

fn dock_tabs(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let r = ui.max_rect();
    let mut x = r.min.x + 10.0;
    for (label, on, id) in [
        ("VOCAL EDITOR", app.ui.show_vocal_editor, "window.vocal_editor"),
        ("MIDI EDITOR", app.ui.show_midi_editor, "window.midi_editor"),
        ("TANGLE", app.ui.show_spectrum, "window.spectrum"),
        ("MEMORY LOCATIONS", app.ui.show_memory_locations, "window.memory_locations"),
        ("UNDO HISTORY", app.ui.show_undo_history, "window.undo_history"),
        ("NOTES", app.ui.show_notes, "window.notes"),
        ("LYRICS", app.ui.show_lyrics, "window.lyrics"),
    ] {
        let g = ui.painter().layout_no_wrap(label.to_string(), bold(10.5), if on { Color32::WHITE } else { t.text_dim });
        let tr = Rect::from_min_size(pos2(x, r.min.y + 2.0), vec2(g.size().x + 16.0, r.height() - 4.0));
        if on {
            ui.painter().rect_filled(tr, 3.0, t.accent_dark);
        }
        ui.painter().galley(pos2(tr.min.x + 8.0, tr.center().y - g.size().y * 0.5), g, Color32::WHITE);
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(("soundcraft-dock-tab", label)), tr));
        if ui.interact(tr, ui.id().with(("dock", label)), Sense::click()).clicked() {
            let _ = app.run(id, json!({}));
        }
        x = tr.max.x + 6.0;
    }
    // The plugin browser's toggle, at the right end of the strip.
    let on = app.ui.show_plugin_browser;
    let g = ui.painter().layout_no_wrap("PLUGIN BROWSER".to_string(), bold(10.5), if on { Color32::WHITE } else { t.text_dim });
    let tr = Rect::from_min_size(pos2(r.max.x - 10.0 - g.size().x - 16.0, r.min.y + 2.0), vec2(g.size().x + 16.0, r.height() - 4.0));
    if on {
        ui.painter().rect_filled(tr, 3.0, t.accent_dark);
    }
    ui.painter().galley(pos2(tr.min.x + 8.0, tr.center().y - g.size().y * 0.5), g, Color32::WHITE);
    let resp = ui.interact(tr, ui.id().with(("dock", "PLUGIN BROWSER")), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, "Plugin Browser (Alt+B)"));
    if resp.on_hover_text("Show or hide the plugin browser (Alt+B)").clicked() {
        let _ = app.run("window.plugin_browser", json!({}));
    }
}

fn status_bar(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let r = ui.max_rect();
    let s = app.engine.session();
    let mut left = format!(
        "{} · {} Hz · {} · {} tracks · {}",
        s.name,
        s.sample_rate.hz(),
        match s.bit_depth {
            soundcraft_model::BitDepthSetting::Int16 => "16-bit",
            soundcraft_model::BitDepthSetting::Int24 => "24-bit",
            soundcraft_model::BitDepthSetting::Float32 => "32-bit float",
        },
        s.tracks.len(),
        match app.vocal_worker.busy().or_else(|| app.gild_worker.busy()) {
            Some(v) if app.ui.status.is_empty() => v,
            Some(v) => format!("{} · {v}", app.ui.status),
            None => app.ui.status.clone(),
        }
    );
    soundcraft_model::truncate_chars(&mut left, 4 * soundcraft_model::MAX_NAME_CHARS);
    ui.painter().text(pos2(r.min.x + 10.0, r.center().y), Align2::LEFT_CENTER, left, regular(11.0), t.text_dim);
    let undo = app.engine.undo_label().map_or(String::new(), |l| format!("Undo {l}"));
    let right = ui.painter().text(
        pos2(r.max.x - 10.0, r.center().y),
        Align2::RIGHT_CENTER,
        if app.frame_ms < 50.0 { format!("{undo}   {:.1} ms/frame", app.frame_ms) } else { undo },
        regular(11.0),
        t.text_dim,
    );
    // Underruns since the last reset, never silent; a click resets the count. The device's
    // (the buffer too small) and the disk's (audio played from disk not read in time) apart.
    let underruns = app.player.as_ref().map_or(0, soundcraft_playback::Player::underruns);
    let late = soundcraft_model::disk::underruns_since_reset();
    let mut at = pos2(right.min.x - 16.0, r.center().y);
    for (n, label, key, tip) in [
        (underruns, "Underruns", "underruns", "Audio dropouts: the buffer is too small for the session. Click to reset the count."),
        (
            late,
            "Disk too slow",
            "disk_underruns",
            "Blocks of audio played from disk that were not read in time (each played as a short silence). Click to reset the count.",
        ),
    ] {
        if n == 0 {
            continue;
        }
        let shown = format!("{label}: {n}");
        let text = ui.painter().text(at, Align2::RIGHT_CENTER, &shown, regular(11.0), t.meter_red);
        let resp = ui.interact(text.expand(2.0), ui.id().with(key), Sense::click()).on_hover_text(tip);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &shown));
        if resp.clicked() {
            let _ = app.run("ui.reset_underruns", serde_json::json!({}));
        }
        at.x = text.min.x - 16.0;
    }
}

pub(crate) fn main_area(app: &mut SoundApp, ui: &mut Ui) {
    let session = app.engine.session();
    let mut ruler_height_total = session.edit.rulers.iter().map(|ruler| ruler_height(ruler)).sum::<f32>();
    if session.edit.flag("view.ruler.tempo_editor") && session.edit.rulers.iter().any(|ruler| ruler == "tempo") {
        ruler_height_total += ruler_height("tempo_editor");
    }
    let minimum = vec2(header_width(&edit_columns(session)) + 64.0, ruler_height_total + 100.0);
    crate::docking::minimum_body(ui, minimum, |ui| main_area_content(app, ui));
}

fn main_area_content(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let full = ui.max_rect();
    let rulers: Vec<String> = app.engine.session().edit.rulers.clone();
    let mut rulers = rulers;
    if app.engine.session().edit.flag("view.ruler.tempo_editor")
        && let Some(i) = rulers.iter().position(|r| r == "tempo")
    {
        rulers.insert(i + 1, "tempo_editor".into());
    }
    let cols = edit_columns(app.engine.session());
    let titles_h = if cols.is_empty() { 0.0 } else { COLUMN_TITLES_H };
    let rulers_h = rulers.iter().map(|r| ruler_height(r)).sum::<f32>() + 6.0 + titles_h;
    let hscroll_h = 14.0;
    let hw = header_width(&cols);
    let header = Rect::from_min_max(full.min, pos2(full.min.x + hw, full.max.y - hscroll_h));
    let tl = Rect::from_min_max(pos2(full.min.x + hw, full.min.y + rulers_h), pos2(full.max.x - 12.0, full.max.y - hscroll_h));
    let rulers_rect = Rect::from_min_max(pos2(full.min.x, full.min.y), pos2(full.max.x, full.min.y + rulers_h));
    app.edit_layout.timeline = [tl.min.x, tl.min.y, tl.max.x, tl.max.y];
    follow_zoom_toggle(app);
    ui.painter().rect_filled(full, 0.0, t.window_bg);
    // Lists that scroll on their own (a long inserts list) last frame: the wheel is theirs there.
    let inner = ui.data_mut(|d| d.remove_temp::<Vec<Rect>>(egui::Id::new(INNER_SCROLLS))).unwrap_or_default();
    scroll_and_zoom(app, ui, full, tl, &inner);
    draw_rulers(app, ui, rulers_rect, tl, &rulers);
    views_button(app, ui, rulers_rect);
    column_titles(ui, rulers_rect, &cols);
    // A track selected in the Mix window scrolls into view here.
    if let Some(id) = app.window_sync.reveal_edit.take() {
        // A pinned track is always in view; the others scroll in the room under the pinned.
        let (pinned, scrolled) = pinned_split(app.engine.session(), tl.height() * 0.5);
        let pinned_h: f32 = pinned.iter().map(|(_, h)| h + 1.0).sum();
        let mut top = 0.0;
        for (t, h) in scrolled {
            if t == id {
                app.edit_layout.scroll_y =
                    crate::window_sync::scroll_to_show(top, top + h, app.edit_layout.scroll_y, (tl.height() - pinned_h).max(1.0)).max(0.0);
                break;
            }
            top += h + 1.0;
        }
    }
    // Tracks. Pinned ones (Track › Pin) stay at the top in their order while the others scroll
    // under them; at most half the track area is pinned (the rest of the pinned ones scroll).
    let (pinned, scrolled) = pinned_split(app.engine.session(), tl.height() * 0.5);
    let pinned_h: f32 = pinned.iter().map(|(_, h)| h + 1.0).sum();
    let mut y = tl.min.y - app.edit_layout.scroll_y + pinned_h;
    app.edit_layout.rows.clear();
    let mut fixed_y = tl.min.y;
    for (id, h) in &pinned {
        app.edit_layout.rows.push((id.0, [full.min.x, fixed_y, tl.max.x, fixed_y + h]));
        fixed_y += h + 1.0;
    }
    let mut content_h = pinned_h;
    for (id, h) in &scrolled {
        app.edit_layout.rows.push((id.0, [full.min.x, y, tl.max.x, y + h]));
        y += h + 1.0;
        content_h += h + 1.0;
    }
    app.edit_layout.content_h = content_h;
    let pin_clip = Rect::from_min_max(pos2(full.min.x, tl.min.y), pos2(full.max.x, (tl.min.y + pinned_h).min(tl.max.y)));
    let clip_rect = Rect::from_min_max(pos2(full.min.x, pin_clip.max.y), pos2(full.max.x, tl.max.y));
    for (i, (id, r)) in app.edit_layout.rows.clone().into_iter().enumerate() {
        let row = rect(r);
        let clip = if i < pinned.len() { pin_clip } else { clip_rect };
        if row.max.y >= clip.min.y && row.min.y <= clip.max.y {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(row));
            child.set_clip_rect(clip);
            track_row(app, &mut child, TrackId(id), row, tl, &cols);
            crate::browser::drop::target(app, &child, row, crate::browser::drop::DropTarget::Track(TrackId(id)));
        }
    }
    if pinned_h > 0.0 {
        // The pinned tracks' edge: the others scroll under it.
        ui.painter().hline(full.min.x..=tl.max.x, pin_clip.max.y - 0.5, Stroke::new(2.0, t.accent.gamma_multiply(0.6)));
    }
    // Below the tracks a click clears the selection and a double-click opens New Tracks.
    let empty = Rect::from_min_max(pos2(full.min.x, y.max(tl.min.y)), tl.max);
    crate::browser::drop::target(app, ui, empty, crate::browser::drop::DropTarget::NewTrack);
    if empty.height() > 4.0 {
        let resp = ui.interact(empty, ui.id().with("empty"), Sense::click());
        if resp.double_clicked() {
            let _ = app.dialogs.open_for_command(&app.engine, "track.new");
        } else if resp.clicked() {
            let _ = app.run("edit.select_none", json!({}));
        }
    }
    overlay(app, ui, tl, Rect::from_min_max(pos2(tl.min.x, rulers_rect.min.y), tl.max));
    let _ = header;
    // Horizontal scrollbar.
    let sb = Rect::from_min_max(pos2(tl.min.x, full.max.y - hscroll_h), pos2(tl.max.x, full.max.y));
    hscrollbar(app, ui, sb, tl);
    // Vertical scrollbar gutter.
    let vs = Rect::from_min_max(pos2(tl.max.x, tl.min.y), pos2(full.max.x, tl.max.y));
    ui.painter().rect_filled(vs, 0.0, t.panel_bg);
    if content_h > tl.height() {
        let frac = tl.height() / content_h;
        let off = app.edit_layout.scroll_y / content_h;
        let thumb = Rect::from_min_size(pos2(vs.min.x + 2.0, vs.min.y + vs.height() * off), vec2(vs.width() - 4.0, (vs.height() * frac).max(20.0)));
        ui.painter().rect_filled(thumb, 3.0, t.button_hi);
        let resp = ui.interact(vs, ui.id().with("vscroll"), Sense::drag());
        if resp.dragged() {
            app.edit_layout.scroll_by(resp.drag_delta().y / frac, tl.height());
        }
    }
}

/// The Edit window's tracks with their heights, split into those that stay at the top (pinned,
/// in session order, while they fit in `room`) and those that scroll.
pub(crate) fn pinned_split(s: &Session, room: f32) -> (Vec<(TrackId, f32)>, Vec<(TrackId, f32)>) {
    let mut pinned = Vec::new();
    let mut scrolled = Vec::new();
    let mut used = 0.0;
    for t in s.tracks.iter().filter(|x| in_edit_window(s, x)) {
        let h = track_height(t);
        if t.pinned && used + h + 1.0 <= room {
            used += h + 1.0;
            pinned.push((t.id, h));
        } else {
            scrolled.push((t.id, h));
        }
    }
    (pinned, scrolled)
}

fn in_edit_window(s: &Session, t: &Track) -> bool {
    ops::shown(s, t)
}

/// Pro Tools' rule for track height: Alt reaches every shown track, Alt+Shift the selected ones too.
pub(crate) fn height_targets(s: &Session, m: egui::Modifiers, own: &[TrackId]) -> Vec<u64> {
    let extra = |t: &Track| if m.shift { s.edit.selected_tracks.contains(&t.id) } else { in_edit_window(s, t) };
    s.tracks.iter().filter(|t| own.contains(&t.id) || (m.alt && extra(t))).map(|t| t.id.0).collect()
}

/// Pro Tools' track-name click: Shift adds the tracks up to the nearest selected one, Cmd/Ctrl adds or removes one.
pub(crate) fn click_track(app: &mut SoundApp, id: TrackId, mods: egui::Modifiers, shown: impl Fn(&Session, &Track) -> bool) {
    let s = app.engine.session();
    let order: Vec<TrackId> = s.tracks.iter().filter(|t| shown(s, t)).map(|t| t.id).collect();
    let tracks = crate::window_sync::click_selection(&order, &s.edit.selected_tracks, id, mods);
    let ids: Vec<u64> = tracks.iter().map(|t| t.0).collect();
    let _ = app.run("edit.select", json!({"tracks": ids}));
}

/// Where lists that scroll by themselves were drawn (egui temp data, a `Vec<Rect>`).
const INNER_SCROLLS: &str = "edit-inner-scrolls";

fn scroll_and_zoom(app: &mut SoundApp, ui: &Ui, area: Rect, tl: Rect, inner: &[Rect]) {
    let (delta, zoom, pointer, scrolling) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos(), i.is_scrolling()));
    let mut swipe = if scrolling { app.edit_layout.swipe } else { egui::Vec2::ZERO };
    if swipe.max_elem() < 6.0 {
        swipe += delta.abs();
    }
    app.edit_layout.swipe = swipe;
    let Some(p) = pointer.filter(|_| tl.is_positive() && ui.rect_contains_pointer(area)) else { return };
    if zoom != 1.0 {
        let _ = app.engine.execute("view.zoom_by", &json!({"factor": zoom, "x": p.x.clamp(tl.min.x, tl.max.x) - tl.min.x}));
    }
    let horizontal = swipe.x > swipe.y;
    if horizontal && delta.x != 0.0 {
        pan(app, -f64::from(delta.x));
    }
    if !horizontal && delta.y != 0.0 && !inner.iter().any(|r| r.contains(p)) {
        app.edit_layout.scroll_by(-delta.y, tl.height());
    }
}

fn pan(app: &mut SoundApp, px: f64) {
    let z = app.engine.session().edit.zoom;
    let want = (z.scroll as f64 + app.edit_layout.scroll_carry + px * z.samples_per_px).clamp(0.0, soundcraft_engine::cmd::MAX_POSITION as f64);
    if want.is_nan() {
        return;
    }
    let to = soundcraft_time::to_samples(want);
    app.edit_layout.scroll_carry = want - to as f64;
    if to != z.scroll {
        let _ = app.engine.execute("view.scroll", &json!({"to": to}));
    }
}

fn hscrollbar(app: &mut SoundApp, ui: &mut Ui, sb: Rect, tl: Rect) {
    let t = Tokens::current();
    ui.painter().rect_filled(sb, 0.0, t.panel_bg);
    let s = app.engine.session();
    let vis = f64::from(tl.width()) * s.edit.zoom.samples_per_px;
    let total = (s.content_end().saturating_add(s.sample_rate.samples(30.0)).max(1) as f64).max(s.edit.zoom.scroll as f64 + vis);
    let frac = (vis / total).clamp(0.02, 1.0) as f32;
    let off = (s.edit.zoom.scroll as f64 / total).clamp(0.0, 1.0) as f32;
    let thumb = Rect::from_min_size(pos2(sb.min.x + sb.width() * off, sb.min.y + 3.0), vec2((sb.width() * frac).max(24.0), sb.height() - 6.0));
    ui.painter().rect_filled(thumb, 3.0, t.button_hi);
    let resp = ui.interact(sb, ui.id().with("hscroll"), Sense::drag());
    if resp.dragged() {
        let dx = resp.drag_delta().x / sb.width();
        let by_px = f64::from(dx) * total / s.edit.zoom.samples_per_px;
        pan(app, by_px);
    }
}

/// Zoom Toggle sized to the track area on screen.
pub fn zoom_toggle(app: &mut SoundApp) {
    let [x0, y0, x1, y1] = app.edit_layout.timeline;
    let _ = app.run("view.zoom_toggle", json!({"width_px": x1 - x0, "height_px": y1 - y0}));
}

/// Zoom Toggle scrolls the first track it fitted to the top, and back when it turns off.
fn follow_zoom_toggle(app: &mut SoundApp) {
    let l = &mut app.edit_layout;
    match (&app.engine.session().edit.zoom_toggle, l.zoom_back) {
        (Some(z), None) => {
            l.zoom_back = Some(l.scroll_y);
            let content_top = l.rows.first().map_or(0.0, |(_, r)| r[1]);
            if let Some((_, r)) = l.rows.iter().find(|(id, _)| z.heights.iter().any(|(t, _)| t.0 == *id)) {
                l.scroll_y = r[1] - content_top;
            }
        }
        (None, Some(y)) => (l.scroll_y, l.zoom_back) = (y, None),
        _ => {}
    }
}

// ---- rulers ----------------------------------------------------------------------------------

fn ruler_label(id: &str) -> &'static str {
    match id {
        "bars_beats" => "Bars|Beats",
        "min_secs" => "Min:Secs",
        "timecode" => "Timecode",
        "feet_frames" => "Feet+Frames",
        "samples" => "Samples",
        "tempo" => "Tempo",
        "meter" => "Meter",
        "markers" => "Markers",
        "key" => "Key",
        "sections" => "Sections",
        // The Band's chord lane (the old Chord Symbols ruler, marker lane 2, is gone).
        "band_chords" => "Chords",
        "band" => "Band",
        "lyrics" => "Lyrics",
        "timecode2" => "Timecode 2",
        "markers2" => "Markers 2",
        "markers3" => "Markers 3",
        "markers4" => "Markers 4",
        "markers5" => "Markers 5",
        "tempo_editor" => "",
        _ => "",
    }
}

pub fn ruler_height(id: &str) -> f32 {
    match id {
        "tempo_editor" => 56.0,
        "sections" | "band_chords" => crate::band::lanes::LANE_H,
        "band" => crate::band::ruler::RULER_H,
        "lyrics" => 24.0,
        _ => RULER_H,
    }
}

/// The tempo editor: a graph of tempo over time. Click adds a change, Alt-click removes the nearest.
fn tempo_editor(app: &mut SoundApp, ui: &mut Ui, painter: &egui::Painter, s: &Session, tl: Rect, row: Rect) {
    let sr = s.sample_rate;
    painter.rect_filled(row, 0.0, Color32::from_rgb(24, 40, 32));
    let (lo, hi) = s.tempo.tempos().iter().fold((f64::MAX, f64::MIN), |(a, b), e| (a.min(e.bpm), b.max(e.bpm)));
    let (lo, hi) = ((lo - 20.0).max(20.0), (hi + 20.0).min(400.0));
    let y_of = |bpm: f64| row.max.y - 4.0 - ((bpm - lo) / (hi - lo).max(1.0)) as f32 * (row.height() - 8.0);
    let mut pts = Vec::new();
    let evs = s.tempo.tempos();
    for (k, e) in evs.iter().enumerate() {
        let x = x_of(s, tl, s.tempo.tick_to_samples(e.tick, sr)).max(tl.min.x);
        let x_next = evs.get(k + 1).map_or(tl.max.x, |n| x_of(s, tl, s.tempo.tick_to_samples(n.tick, sr)));
        pts.push(pos2(x, y_of(e.bpm)));
        pts.push(pos2(x_next.min(tl.max.x), y_of(e.bpm)));
        painter.circle_filled(pos2(x, y_of(e.bpm)), 3.0, Color32::from_rgb(140, 230, 160));
    }
    painter.add(Shape::line(pts, Stroke::new(1.5, Color32::from_rgb(140, 230, 160))));
    painter.text(pos2(tl.min.x + 4.0, row.min.y + 8.0), Align2::LEFT_CENTER, format!("{hi:.0}"), regular(9.0), Color32::from_rgb(120, 160, 130));
    painter.text(pos2(tl.min.x + 4.0, row.max.y - 8.0), Align2::LEFT_CENTER, format!("{lo:.0}"), regular(9.0), Color32::from_rgb(120, 160, 130));
    let resp = ui.interact(row, ui.id().with("tempo_editor"), Sense::click());
    if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let at = snap(s, sample_at(s, tl, p.x).max(0));
        if ui.input(|i| i.modifiers.alt) {
            let near = evs
                .iter()
                .filter(|e| e.tick > 0)
                .min_by_key(|e| ((x_of(s, tl, s.tempo.tick_to_samples(e.tick, sr)) - p.x).abs() * 10.0) as i64)
                .map(|e| s.tempo.tick_to_samples(e.tick, sr));
            if let Some(n) = near {
                let _ = app.run("event.tempo_remove", json!({"at": n}));
            }
        } else {
            let bpm = lo + f64::from((row.max.y - 4.0 - p.y) / (row.height() - 8.0)) * (hi - lo);
            let _ = app.run("event.tempo", json!({"bpm": (bpm * 10.0).round() / 10.0, "at": at}));
        }
    }
}

fn draw_rulers(app: &mut SoundApp, ui: &mut Ui, area: Rect, tl: Rect, rulers: &[String]) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    ui.painter().rect_filled(area, 0.0, t.ruler_bg);
    let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
    let sr = s.sample_rate;
    let mut y0 = area.min.y + 3.0;
    // The loop shows on the main counter's ruler (else the first timebase ruler).
    let loop_ruler = rulers
        .iter()
        .find(|r| TimeFormat::from_id(r) == Some(s.edit.main_counter))
        .or_else(|| rulers.iter().find(|r| TimeFormat::from_id(r).is_some()))
        .cloned();
    // A press anywhere drops the picked marker or chord; a click on one picks it again below. A
    // Shift-press keeps it: a Shift-click on a chord grows the run from it (a Shift-press that
    // moves the edit selection makes the pick stale anyway, `ruler_items::prune`).
    if ui.input(|i| i.pointer.primary_pressed() && !i.modifiers.shift) {
        crate::ruler_items::unpick(app);
    }
    for (i, id) in rulers.iter().enumerate() {
        let h = ruler_height(id);
        let row = Rect::from_min_max(pos2(tl.min.x, y0), pos2(tl.max.x, y0 + h));
        let lab = Rect::from_min_max(pos2(area.min.x, y0), pos2(area.min.x + HEADER_W, y0 + h));
        y0 += h;
        let painter = ui.painter().with_clip_rect(row);
        ui.interact(lab, ui.id().with(("ruler_label", id.as_str())), Sense::click()).context_menu(|ui| {
            crate::ruler_items::label_menu_head(app, ui, id, ruler_label(id));
            crate::menus::ruler_context_menu(app, ui, id);
        });
        if id == "band" {
            // The Band ruler's name cell holds the band's controls (the whole width left of the timeline).
            crate::band::ruler::name_cell(app, ui, Rect::from_min_max(lab.min, pos2(tl.min.x - 1.0, lab.max.y)));
        } else {
            ui.painter().text(pos2(lab.max.x - 12.0, lab.center().y), Align2::RIGHT_CENTER, ruler_label(id), bold(11.0), t.ruler_text);
        }
        let fmt = TimeFormat::from_id(id);
        match id.as_str() {
            "tempo" => crate::tempo_markers::tempo_ruler(app, ui, &painter, &s, tl, row),
            "meter" => {
                painter.rect_filled(row.shrink2(vec2(0.0, 1.0)), 0.0, t.meter_ruler);
                ui.interact(row, ui.id().with("meter_ruler"), Sense::click()).context_menu(|ui| crate::menus::ruler_context_menu(app, ui, "meter"));
                for ev in s.tempo.meters() {
                    let x = x_of(&s, tl, s.tempo.tick_to_samples(ev.tick, sr));
                    painter.text(
                        pos2(x + 6.0, row.center().y),
                        Align2::LEFT_CENTER,
                        format!("{}/{}", ev.numerator, ev.denominator),
                        bold(11.0),
                        Color32::from_rgb(230, 236, 240),
                    );
                }
            }
            "tempo_editor" => {
                tempo_editor(app, ui, &painter, &s, tl, row);
            }
            "sections" => crate::band::lanes::sections_ruler(app, ui, &painter, &s, tl, row),
            "band_chords" => crate::band::lanes::chords_ruler(app, ui, &painter, &s, tl, row),
            "band" => crate::band::ruler::lanes(app, ui, &painter, &s, tl, row),
            "lyrics" => crate::lyric_ruler::lyrics_ruler(app, ui, &painter, &s, tl, row),
            "key" => crate::key_ruler::key_ruler(app, ui, &painter, &s, tl, row),
            "timecode2" => {
                // A second timecode ruler at 25 fps when the session runs at another rate (or 30 otherwise).
                let alt = if s.frame_rate == soundcraft_time::FrameRate::Fps25 {
                    soundcraft_time::FrameRate::Fps30
                } else {
                    soundcraft_time::FrameRate::Fps25
                };
                timebase_ruler(ui, &painter, &s, tl, row, view, TimeFormat::Timecode, alt, i + 1 == rulers.len());
                ui.interact(row, ui.id().with("timecode2_ruler"), Sense::click()).context_menu(|ui| crate::menus::ruler_context_menu(app, ui, id));
            }
            "markers" | "markers2" | "markers3" | "markers4" | "markers5" => {
                let lane: u8 = match id.as_str() {
                    "markers2" => 2,
                    "markers3" => 3,
                    "markers4" => 4,
                    "markers5" => 5,
                    _ => 1,
                };
                painter.rect_filled(row, 0.0, t.marker_ruler);
                let picked = match app.ui.ruler_item {
                    Some(crate::ruler_items::RulerItem::Marker(m)) => Some(m),
                    _ => None,
                };
                // Each marker's flag and name, for hits (the name is part of the marker).
                let mut spots: Vec<(soundcraft_model::MarkerId, Rect)> = Vec::new();
                for m in s.markers.iter().filter(|m| crate::ruler_items::on_lane(m, lane)) {
                    let x = x_of(&s, tl, m.start);
                    let col = m.color.map_or(Color32::from_rgb(232, 200, 64), rgb);
                    if m.kind == soundcraft_model::MarkerKind::Selection {
                        let x1 = x_of(&s, tl, m.end);
                        painter.rect_filled(Rect::from_min_max(pos2(x, row.min.y + 3.0), pos2(x1, row.max.y - 3.0)), 2.0, col.gamma_multiply(0.5));
                    }
                    painter.add(Shape::convex_polygon(
                        vec![
                            pos2(x - 5.0, row.min.y + 2.0),
                            pos2(x + 5.0, row.min.y + 2.0),
                            pos2(x + 5.0, row.max.y - 6.0),
                            pos2(x, row.max.y - 2.0),
                            pos2(x - 5.0, row.max.y - 6.0),
                        ],
                        col,
                        Stroke::NONE,
                    ));
                    let galley = painter.layout_no_wrap(m.name.clone(), bold(11.0), t.marker_text);
                    let spot = Rect::from_min_max(pos2(x - 6.0, row.min.y + 1.0), pos2(x + 12.0 + galley.size().x, row.max.y - 1.0));
                    if picked == Some(m.id) {
                        painter.rect_stroke(spot, 2.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
                    }
                    painter.galley(pos2(x + 8.0, row.center().y - galley.size().y / 2.0), galley, t.marker_text);
                    spots.push((m.id, spot));
                }
                let hit_at = |x: f32| spots.iter().rev().find(|(_, r)| x >= r.min.x && x <= r.max.x).map(|(m, _)| *m);
                // Click on the marker ruler: recall a marker (and pick it, for Delete); double-click
                // renames it, or adds one. Right-click: the marker's menu, then the ruler's.
                let resp = ui.interact(row, ui.id().with(("marker_ruler", lane)), Sense::click_and_drag());
                marker_drag(app, ui, &painter, &s, tl, row, lane, &resp, &hit_at);
                let menu_key = ui.id().with(("marker_menu", lane));
                if resp.secondary_clicked() {
                    let target = resp.interact_pointer_pos().and_then(|p| hit_at(p.x));
                    if let Some(m) = target {
                        crate::ruler_items::pick(app, crate::ruler_items::RulerItem::Marker(m));
                    }
                    ui.ctx().data_mut(|d| d.insert_temp(menu_key, target));
                }
                let target = ui.ctx().data(|d| d.get_temp::<Option<soundcraft_model::MarkerId>>(menu_key)).flatten();
                resp.context_menu(|ui| {
                    let label = ruler_label(id);
                    match target {
                        Some(m) => crate::ruler_items::marker_menu(app, ui, lane, label, m),
                        None => crate::ruler_items::marker_clear_items(app, ui, lane, label),
                    }
                    ui.separator();
                    crate::menus::ruler_context_menu(app, ui, id);
                });
                if let Some(p) = resp.interact_pointer_pos() {
                    let hit = hit_at(p.x).and_then(|mid| s.markers.iter().find(|m| m.id == mid));
                    if resp.double_clicked() {
                        match hit {
                            Some(m) => app.dialogs.open_rename_marker(m.id, &m.name),
                            None => {
                                let _ = app.run("markers.add", json!({"at": sample_at(&s, tl, p.x).max(0), "ruler": lane}));
                            }
                        }
                    } else if resp.clicked()
                        && let Some(m) = hit
                    {
                        let _ = app.run("markers.recall", json!({"number": m.number}));
                        // After the recall, which may move the selection.
                        crate::ruler_items::pick(app, crate::ruler_items::RulerItem::Marker(m.id));
                    }
                }
                // Open notes pinned to a time (Window › Transport & Session › Notes) flag it on the first Markers ruler.
                if lane == 1 {
                    crate::notes_panel::ruler_flags(app, ui, &painter, tl, row, |at| x_of(&s, tl, at));
                }
            }
            _ => {
                if let Some(f) = fmt {
                    timebase_ruler(ui, &painter, &s, tl, row, view, f, s.frame_rate, i + 1 == rulers.len());
                    // Clicking a timebase ruler locates (the loop strip's clicks and end drags first).
                    let resp = ui.interact(row, ui.id().with(("ruler", id.as_str())), Sense::click_and_drag());
                    let (over_strip, handled) =
                        if loop_ruler.as_deref() == Some(id.as_str()) { loop_strip(app, ui, &painter, &s, tl, row, &resp) } else { (false, false) };
                    let menu_key = ui.id().with(("loop_menu", id.as_str()));
                    if resp.secondary_clicked() {
                        ui.ctx().data_mut(|d| d.insert_temp(menu_key, over_strip));
                    }
                    let on_strip = ui.ctx().data(|d| d.get_temp::<bool>(menu_key)).unwrap_or(false);
                    resp.context_menu(|ui| {
                        if on_strip {
                            if ui.button("Clear Loop").clicked() {
                                let _ = app.run("loop.clear", json!({}));
                                ui.close();
                            }
                            ui.separator();
                        }
                        crate::menus::ruler_context_menu(app, ui, id);
                    });
                    // Skip ranges: a red band along the ruler's lower half.
                    for k in &s.edit.skips {
                        let (x0, x1) = (x_of(&s, tl, k.start).max(row.min.x), x_of(&s, tl, k.end).min(row.max.x));
                        if x1 > x0 {
                            let band = Rect::from_min_max(pos2(x0, row.center().y), pos2(x1, row.max.y));
                            painter.rect_filled(band, 0.0, Color32::from_rgba_unmultiplied(0xd0, 0x40, 0x40, 0x50));
                        }
                    }
                    let dynamic = s.edit.flag(soundcraft_engine::cmd::transport::DYNAMIC);
                    if dynamic && let Some(x) = soundcraft_engine::cmd::transport::play_start(&s).map(|at| x_of(&s, tl, at)) {
                        // The play start marker: a small green triangle on the ruler's lower edge.
                        let y = row.max.y;
                        let green = Color32::from_rgb(0x4c, 0xc3, 0x5a);
                        painter.add(Shape::convex_polygon(vec![pos2(x - 5.0, y), pos2(x + 5.0, y), pos2(x, y - 7.0)], green, Stroke::NONE));
                    }
                    if !handled
                        && dynamic
                        && s.edit.tool != Tool::Scrubber
                        && (resp.clicked() || resp.dragged())
                        && let Some(p) = resp.interact_pointer_pos()
                    {
                        // Dynamic Transport: a click moves the play start marker, a drag sets the
                        // loop range; the edit selection stays as it is.
                        let at = snap(&s, sample_at(&s, tl, p.x).max(0));
                        let origin = ui.input(|i| i.pointer.press_origin()).map(|o| snap(&s, sample_at(&s, tl, o.x).max(0)));
                        match origin.filter(|o| resp.dragged() && *o != at) {
                            Some(o) => {
                                let _ = app.run("loop.set", json!({"start": o.min(at), "end": o.max(at)}));
                            }
                            None => {
                                let _ = app.run("transport.set_play_start", json!({"at": at}));
                            }
                        }
                    } else if !handled
                        && (resp.clicked() || resp.dragged())
                        && let Some(p) = resp.interact_pointer_pos()
                    {
                        // An insertion point there, then the locate: `transport.locate` alone keeps a
                        // selection that contains `at`, and a stopped playhead is that selection's
                        // start, so a click inside one would not move it (as the Vocal Editor's ruler).
                        let at = sample_at(&s, tl, p.x).max(0);
                        let from = app.engine.transport.position;
                        let _ = app.run("edit.select", json!({"start": at}));
                        let _ = app.run("transport.locate", json!({"at": at}));
                        // With the Scrubber, a drag along the ruler scrubs every audible track.
                        if resp.dragged()
                            && s.edit.tool == Tool::Scrubber
                            && !app.engine.transport.playing
                            && let Some(player) = &app.player
                        {
                            let seconds = f64::from(ui.input(|i| i.stable_dt)).clamp(1.0 / 120.0, 0.1) * 1.25;
                            if let Some((audio, rate)) = crate::scrub::chunk(&s, &crate::scrub::audible_tracks(&s), from, at, seconds) {
                                player.preview(audio, rate);
                            }
                        }
                    }
                }
            }
        }
        if id == "min_secs" || id == "bars_beats" || id == "timecode" || id == "samples" || id == "feet_frames" {
            // Main timebase marker (blue tick like a selected ruler).
            if Some(s.edit.main_counter) == fmt {
                ui.painter().rect_filled(Rect::from_min_size(pos2(lab.min.x + 6.0, lab.center().y - 3.0), vec2(6.0, 6.0)), 1.0, t.accent);
            }
        }
    }
    ui.painter().line_segment([pos2(area.min.x, area.max.y - 1.0), pos2(area.max.x, area.max.y - 1.0)], Stroke::new(1.0, t.border));
}

/// Dragging a marker on its ruler: it follows the pointer (snapped in Grid mode, Cmd/Ctrl flips
/// that) and moves once, at the release, in one undo step; Esc cancels.
#[allow(clippy::too_many_arguments)]
fn marker_drag(
    app: &mut SoundApp,
    ui: &Ui,
    painter: &egui::Painter,
    s: &Session,
    tl: Rect,
    row: Rect,
    lane: u8,
    resp: &egui::Response,
    hit_at: &dyn Fn(f32) -> Option<soundcraft_model::MarkerId>,
) {
    // (marker, its time at the press, the press's time, where it goes now)
    type Drag = Option<(soundcraft_model::MarkerId, Samples, Samples, Samples)>;
    let key = ui.id().with(("marker_drag", lane));
    let mut drag: Drag = ui.ctx().data(|d| d.get_temp::<Drag>(key)).flatten();
    if resp.drag_started()
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some(m) = hit_at(origin.x).and_then(|id| s.markers.iter().find(|m| m.id == id))
    {
        drag = Some((m.id, m.start, sample_at(s, tl, origin.x), m.start));
    }
    if let Some((id, start, grab, to)) = &mut drag {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            drag = None;
        } else if resp.dragged()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let raw = start.saturating_add(sample_at(s, tl, p.x).saturating_sub(*grab)).max(0);
            *to = drag_snap(s, raw, ui.input(|i| i.modifiers.command)).max(0);
            let x = x_of(s, tl, *to);
            let t = Tokens::current();
            painter.line_segment([pos2(x, row.min.y), pos2(x, row.max.y)], Stroke::new(2.0, t.accent));
            painter.text(pos2(x + 4.0, row.min.y), Align2::LEFT_TOP, s.format_position(*to, s.edit.main_counter), regular(10.0), t.accent);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if resp.drag_stopped() {
            if *to != *start {
                let _ = app.run("markers.edit", json!({"id": id.0, "at": *to}));
            }
            drag = None;
        }
    }
    if !resp.dragged() && !resp.drag_stopped() {
        drag = None;
    }
    ui.ctx().data_mut(|d| d.insert_temp(key, drag));
}

/// The loop strip's colour (the markers' yellow).
pub const LOOP_COLOR: Color32 = Color32::from_rgb(0xe3, 0xb3, 0x41);
/// Half the grab zone at each end of the dimmed loop strip, in points.
const LOOP_GRAB: f32 = 6.0;

/// A drag of one end of the loop strip: which end, and the loop to go back to on Esc.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopDrag {
    pub end: bool,
    pub original: Range,
}

/// The sticky loop on the main ruler row (spec 2026-10-28-sticky-loop, rules 4 and 5). While
/// the selection is the loop: a 3 px strip along the row's top edge. Otherwise the loop draws
/// dimmed (strip, dashed edges, faint fill); clicking it selects its range, dragging an end moves
/// that end (Esc cancels). Returns (pointer over the strip, the click or drag was the loop's).
fn loop_strip(app: &mut SoundApp, ui: &mut Ui, painter: &egui::Painter, s: &Session, tl: Rect, row: Rect, resp: &egui::Response) -> (bool, bool) {
    let Some(lp) = s.edit.loop_range.filter(|r| !r.is_empty()) else {
        app.ui.loop_drag = None;
        return (false, false);
    };
    let (x0, x1) = (x_of(s, tl, lp.start), x_of(s, tl, lp.end));
    let strip = Rect::from_min_max(pos2(x0, row.min.y), pos2(x1, row.min.y + 3.0));
    if s.edit.selection == lp && app.ui.loop_drag.is_none() {
        painter.rect_filled(strip, 0.0, LOOP_COLOR);
        return (false, false);
    }
    painter.rect_filled(Rect::from_min_max(pos2(x0, row.min.y), pos2(x1, row.max.y)), 0.0, LOOP_COLOR.gamma_multiply(0.07));
    painter.rect_filled(strip, 0.0, LOOP_COLOR.gamma_multiply(0.55));
    let edge = Stroke::new(1.0, LOOP_COLOR.gamma_multiply(0.55));
    for x in [x0, x1] {
        painter.extend(Shape::dashed_line(&[pos2(x, row.min.y), pos2(x, row.max.y)], edge, 3.0, 2.0));
    }
    let p = resp.interact_pointer_pos().or_else(|| resp.hover_pos());
    let (near_start, near_end, over) = p.map_or((false, false, false), |p| {
        ((p.x - x0).abs() <= LOOP_GRAB, (p.x - x1).abs() <= LOOP_GRAB, p.x >= x0 - LOOP_GRAB && p.x <= x1 + LOOP_GRAB)
    });
    if (near_start || near_end || app.ui.loop_drag.is_some()) && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if let Some(drag) = app.ui.loop_drag {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            let _ = app.run("loop.set", json!({"start": drag.original.start, "end": drag.original.end}));
            app.ui.loop_drag = None;
        } else if resp.drag_stopped() {
            app.ui.loop_drag = None;
        } else if resp.dragged()
            && let Some(p) = p
        {
            let at = snap(s, sample_at(s, tl, p.x).max(0));
            let want = if drag.end { Range { start: lp.start, end: at } } else { Range { start: at, end: lp.end } };
            if !want.is_empty() && want != lp {
                let _ = app.run("loop.set", json!({"start": want.start, "end": want.end}));
            }
        }
        return (over, true);
    }
    // A drag is noticed a few points after the press: judge the grab by where the press was.
    let origin = ui.input(|i| i.pointer.press_origin()).or(p);
    let (grab_start, grab_end) = origin.map_or((false, false), |o| ((o.x - x0).abs() <= LOOP_GRAB, (o.x - x1).abs() <= LOOP_GRAB));
    if resp.drag_started() && (grab_start || grab_end) {
        app.ui.loop_drag = Some(LoopDrag { end: grab_end && !grab_start, original: lp });
        return (over, true);
    }
    if resp.clicked() && over {
        let _ = app.run("loop.select", json!({}));
        return (over, true);
    }
    (over, false)
}

/// A timebase ruler row in format `f` (the shared drawing: [`crate::timeline_link::draw`]).
#[allow(clippy::too_many_arguments)]
fn timebase_ruler(
    _ui: &Ui,
    painter: &egui::Painter,
    s: &Session,
    tl: Rect,
    row: Rect,
    view: Range,
    f: TimeFormat,
    rate: soundcraft_time::FrameRate,
    bottom: bool,
) {
    let x = |at: Samples| x_of(s, tl, at);
    let drawn = crate::timeline_link::draw(painter, s, row, view, s.edit.zoom.samples_per_px, &x, f, rate, bottom);
    if crate::vocal_editor::hooks_on() && rate == s.frame_rate {
        _ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(format!("soundcraft-ruler-edit-{f:?}")), drawn));
    }
}

/// Captions over the header columns, boxed in their own row under the rulers.
fn column_titles(ui: &Ui, rulers: Rect, cols: &[Column]) {
    if cols.is_empty() {
        return;
    }
    let t = Tokens::current();
    let line = Stroke::new(1.0, t.border);
    let mut x = rulers.min.x + HEADER_W;
    let end = rulers.min.x + header_width(cols);
    let row = Rect::from_min_max(pos2(x, rulers.max.y - COLUMN_TITLES_H - 3.0), pos2(end, rulers.max.y));
    ui.painter().rect_filled(row, 0.0, t.panel_bg2);
    ui.painter().hline(rulers.min.x..=end, row.min.y + 0.5, line);
    ui.painter().hline(rulers.min.x..=end, row.max.y - 0.5, line);
    ui.painter().vline(end - 0.5, row.y_range(), line);
    for &(_, _, title, w) in cols {
        ui.painter().vline(x + 0.5, row.y_range(), line);
        ui.painter().text(pos2(x + w / 2.0, row.center().y), Align2::CENTER_CENTER, title, bold(10.0), t.section_label);
        x += w;
    }
}

/// The Edit window view selector: which columns sit beside the track headers.
fn views_button(app: &mut SoundApp, ui: &mut Ui, rulers: Rect) {
    let r = Rect::from_min_size(rulers.min + vec2(6.0, 5.0), vec2(50.0, 18.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
    let resp = crate::widgets::selector_box(&mut child, r.width(), r.height(), "Views", Tokens::current().text);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, child.is_enabled(), "Views"));
    let resp = resp.on_hover_text("Columns beside the track headers: inserts, sends, I/O…");
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let shown = edit_columns(app.engine.session());
        for (id, label, _, _) in COLUMNS {
            if ui.add(egui::Button::new(label).selected(shown.iter().any(|c| c.0 == id))).clicked() {
                let _ = app.run(&format!("view.edit_{id}"), json!({}));
            }
        }
        ui.separator();
        if ui.button("All").clicked() {
            let _ = app.run("view.edit_all", json!({}));
        }
        if ui.button("Minimal").clicked() {
            let _ = app.run("view.edit_minimal", json!({}));
        }
    });
}

// ---- track rows ------------------------------------------------------------------------------

fn track_row(app: &mut SoundApp, ui: &mut Ui, id: TrackId, row: Rect, tl: Rect, cols: &[Column]) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let Some(track) = s.track(id) else { return };
    let selected = s.edit.selected_tracks.contains(&id);
    // The track's own part; its automation lanes go below it.
    let full_row = row;
    let row = Rect::from_min_max(row.min, pos2(row.max.x, row.min.y + track_main_height(track)));
    let head = Rect::from_min_max(row.min, pos2(row.min.x + HEADER_W, row.max.y));
    let (head_bg, lane_bg) = crate::theme::track_backgrounds(track.color, selected, app.ui.track_tint);
    let main_h = track.height.points();
    // With the layers open, the header and its columns belong to the comp lane alone.
    let head_h = if shows_layers(track) { main_h } else { row.height() };
    let mut x = head.max.x;
    for &(col, _, _, w) in cols {
        header_column(app, ui, track, col, Rect::from_min_size(pos2(x, row.min.y), vec2(w, head_h)), head_bg);
        x += w;
    }
    let lane = lane_rect(track, row, tl);
    ui.painter().rect_filled(head, 0.0, head_bg);
    ui.painter().rect_filled(Rect::from_min_size(head.min, vec2(STRIP_W, head.height())), 0.0, rgb(track.color));
    ui.painter().line_segment([pos2(head.min.x, row.max.y + 0.5), pos2(tl.max.x, row.max.y + 0.5)], Stroke::new(1.0, t.border));
    ui.painter().hline(head.min.x + STRIP_W..=head.max.x, head.min.y + 0.5, Stroke::new(1.0, t.edge_light));
    track_header(app, ui, track, Rect::from_min_size(head.min, vec2(head.width(), head_h)), selected, head_bg);
    // Lane.
    ui.painter().vline(tl.min.x - 0.5, row.y_range(), Stroke::new(1.0, t.border));
    let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
    painter.rect_filled(lane, 0.0, lane_bg);
    let s = app.engine.session_arc();
    // Shown grid lines go over the clips; otherwise the bar lines stay behind them.
    if !s.edit.grid_lines {
        grid_lines(&painter, &s, tl, lane);
    }
    let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
    let auto_view = AutoParam::parse(&track.view);
    // Lower layers first (Options › Overlap › Layer), so the clip heard is the one on top.
    let mut shown: Vec<&Clip> = track.clips().iter().filter(|c| c.range().overlaps(&view)).collect();
    shown.sort_by_key(|c| c.layer);
    // A clip being moved or trimmed is drawn where it goes by `overlay`; its place here dims.
    let left = left_behind(ui.ctx(), &s, app.engine.revision, app.gesture.as_ref());
    let mut faded = painter.clone();
    faded.multiply_opacity(LEFT_BEHIND_OPACITY);
    let look = if auto_view.is_some() { ClipLook::Dim } else { ClipLook::Plain };
    for clip in shown {
        draw_clip(app, if left.contains(&clip.id) { &faded } else { &painter }, &s, track, clip, tl, lane, look);
    }
    // A closed folder's lane shows its members' clips as blocks: a selection on it edits them all.
    if track.is_folder() && !track.folder_open {
        let fill = clip_colors(track.color, false).0.gamma_multiply(0.85);
        for r in folder_blocks(&s, track.id, view) {
            let (x0, x1) = (x_of(&s, tl, r.start), x_of(&s, tl, r.end).max(x_of(&s, tl, r.start) + 1.0));
            let b = Rect::from_min_max(pos2(x0, lane.min.y + 3.0), pos2(x1, lane.max.y - 3.0));
            painter.rect(b, CornerRadius::same(2), fill, Stroke::new(1.0, Color32::from_rgb(10, 10, 10)), StrokeKind::Inside);
        }
    }
    // The pitch view: the lines over the clips, the TUNED badges over the lines; a double-click
    // on a line opens the editor and is not also the lane's.
    let mut pitch_claimed = false;
    if track.view == "pitch" {
        for clip in track.clips().iter().filter(|c| c.range().overlaps(&view)) {
            pitch_claimed |= crate::vocal_track::draw_pitch_lane(app, ui, &painter, track, clip, lane, tl);
        }
        if auto_view.is_none() {
            for clip in track.clips().iter().filter(|c| c.range().overlaps(&view)) {
                if let Some((b, text)) = crate::vocal_track::tuned_badge(ui.ctx(), &s, tl, lane, clip) {
                    crate::vocal_track::paint_badge(&painter, b, text);
                }
            }
        }
    }
    draw_live_take(app, &painter, &s, track, tl, lane);
    crate::live_midi::draw(app, &painter, &s, track, tl, lane);
    crate::net_ui::draw_sketch(app, &painter, &s, track, tl, lane);
    crate::video_track::draw_lane(app, &painter, &s, track, tl, lane);
    if s.edit.grid_lines {
        grid_lines(&painter, &s, tl, lane);
    }
    let selected_points = |p: &AutoParam| -> Vec<Samples> {
        app.auto_sel.as_ref().filter(|a| a.track == track.id && &a.param == p).map(|a| a.points.clone()).unwrap_or_default()
    };
    if let Some(p) = &auto_view {
        draw_automation(&painter, &s, track, p, tl, lane, &selected_points(p));
    }
    if let Some(Gesture::RubberBand { track: t, origin, to, .. }) = &app.gesture
        && *t == track.id
    {
        let band = Rect::from_two_pos(*origin, *to).intersect(lane);
        painter.rect(band, 0.0, t_accent_fill(), Stroke::new(1.0, Tokens::current().accent), StrokeKind::Inside);
    }
    if let Some(Gesture::ClipBand { origin, to, .. }) = &app.gesture {
        let band = Rect::from_two_pos(*origin, *to).intersect(lane);
        if band.height() > 0.0 && band.width() > 0.0 {
            painter.rect(band, 0.0, t_accent_fill(), Stroke::new(1.0, Tokens::current().accent), StrokeKind::Inside);
        }
    }
    // The words strip is drawn over the lane after its interaction (it takes its own clicks).
    if track.kind == TrackKind::Master || track.kind == TrackKind::Aux || track.kind == TrackKind::Vca {
        let p = auto_view.clone().unwrap_or(AutoParam::Volume);
        draw_automation(&painter, &s, track, &p, tl, lane, &selected_points(&p));
    }
    // Selection highlight on this track.
    let sel = s.edit.selection;
    if selected && !sel.is_empty() {
        let x0 = x_of(&s, tl, sel.start).max(lane.min.x);
        let x1 = x_of(&s, tl, sel.end).min(lane.max.x);
        if x1 > x0 {
            painter.rect_filled(Rect::from_min_max(pos2(x0, lane.min.y), pos2(x1, lane.max.y)), 0.0, t.selection);
        }
    }
    lane_interaction(app, ui, track, lane, tl, pitch_claimed, None);
    crate::word_lane::track_strip(app, ui, track, tl, lane);
    if track.is_folder() && !track.folder_open {
        folder_block_interaction(app, ui, track, lane, tl);
    }
    if shows_layers(track) {
        comp_layers::layer_lanes(app, ui, track, row, main_h, tl, lane_bg);
    } else if track.view == "playlists" {
        playlist_lanes(app, ui, track, row, main_h, tl);
    }
    for (p, lhead, llane) in auto_lane_rects(track, full_row, tl) {
        automation_lane(app, ui, track, &p, lhead, llane, tl, selected, lane_bg);
    }
}

/// One automation lane under a track: its header (name and picker, + and - keys) and its
/// breakpoints, edited as on the main lane.
#[allow(clippy::too_many_arguments)]
fn automation_lane(
    app: &mut SoundApp,
    ui: &mut Ui,
    track: &Track,
    p: &AutoParam,
    head: Rect,
    lane: Rect,
    tl: Rect,
    selected: bool,
    lane_bg: Color32,
) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let painter = ui.painter().with_clip_rect(head.union(lane).intersect(ui.clip_rect()));
    painter.rect_filled(head, 0.0, t.panel_bg);
    painter.rect_filled(Rect::from_min_size(head.min, vec2(STRIP_W, head.height())), 0.0, shade(rgb(track.color), -0.25));
    painter.rect_filled(lane, 0.0, shade(lane_bg, -0.12));
    painter.hline(head.min.x + STRIP_W..=lane.max.x, head.min.y + 0.5, Stroke::new(1.0, t.border));
    painter.vline(tl.min.x - 0.5, head.y_range(), Stroke::new(1.0, t.border));
    let lp = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
    grid_lines(&lp, &s, tl, lane);
    let sel = s.edit.selection;
    if selected && !sel.is_empty() {
        let x0 = x_of(&s, tl, sel.start).max(lane.min.x);
        let x1 = x_of(&s, tl, sel.end).min(lane.max.x);
        if x1 > x0 {
            lp.rect_filled(Rect::from_min_max(pos2(x0, lane.min.y), pos2(x1, lane.max.y)), 0.0, t.selection);
        }
    }
    let points = app.auto_sel.as_ref().filter(|a| a.track == track.id && &a.param == p).map(|a| a.points.clone()).unwrap_or_default();
    draw_automation(&lp, &s, track, p, tl, lane, &points);
    if let Some(Gesture::RubberBand { track: rt, param, origin, to }) = &app.gesture
        && *rt == track.id
        && param == p
    {
        let band = Rect::from_two_pos(*origin, *to).intersect(lane);
        lp.rect(band, 0.0, t_accent_fill(), Stroke::new(1.0, t.accent), StrokeKind::Inside);
    }
    // Header: the lane's name (a picker that changes it), + (another lane below) and - (hide).
    let x = head.min.x + STRIP_W + 4.0;
    let name_r = Rect::from_min_size(pos2(x, head.min.y + 4.0), vec2(HEADER_W - STRIP_W - 44.0, 17.0));
    let name = param_label(track, p);
    let nresp = header_selector(ui, name_r, ui.id().with(("lane-name", track.id.0, p.id())), &name, t.text, true);
    nresp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, true, format!("{} lane {name}", track.name)));
    egui::Popup::menu(&nresp.on_hover_text("The parameter this lane shows")).show(|ui| {
        ui.label(egui::RichText::new("Show in this lane").weak());
        if let Some(new) = crate::auto_lanes::picker(ui, &s, track, &|q| q == p)
            && &new != p
        {
            let _ = app.run("track.auto_lane", json!({"track": track.id.0, "param": new.id(), "show": true, "after": p.id()}));
            let _ = app.run("track.auto_lane", json!({"track": track.id.0, "param": p.id(), "show": false}));
        }
    });
    let key = |dx: f32| Rect::from_min_size(pos2(name_r.max.x + dx, name_r.min.y), vec2(14.0, 17.0));
    let plus = ui.interact(key(3.0), ui.id().with(("lane-add", track.id.0, p.id())), Sense::click());
    raised_key(ui.painter(), key(3.0), t.slot_face, plus.hovered());
    ui.painter().text(key(3.0).center(), Align2::CENTER_CENTER, "+", bold(12.0), t.text);
    plus.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{} add lane below {name}", track.name)));
    egui::Popup::menu(&plus.on_hover_text("Show another automation lane")).show(|ui| crate::auto_lanes::add_lane_menu(app, ui, track, Some(p)));
    let minus = ui.interact(key(19.0), ui.id().with(("lane-hide", track.id.0, p.id())), Sense::click());
    raised_key(ui.painter(), key(19.0), t.slot_face, minus.hovered());
    ui.painter().text(key(19.0).center(), Align2::CENTER_CENTER, "\u{2212}", bold(12.0), t.text);
    minus.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{} hide lane {name}", track.name)));
    if minus.on_hover_text("Hide this lane").clicked() {
        let _ = app.run("track.auto_lane", json!({"track": track.id.0, "param": p.id(), "show": false}));
    }
    // The value at the playhead, under the name.
    let at = app.engine.transport.position;
    let v = track.lane(p).filter(|l| !l.points.is_empty()).map_or_else(|| static_value(track, p), |l| l.value_at(at, 0.0));
    ui.painter().text(pos2(x + 2.0, head.min.y + 31.0), Align2::LEFT_CENTER, auto_value_text(p, v), regular(10.0), t.text_dim);
    lane_interaction(app, ui, track, lane, tl, false, Some(p));
}

/// A parameter's static value, as the mix plays it without automation.
fn static_value(track: &Track, p: &AutoParam) -> f32 {
    match p {
        AutoParam::Volume => track.mixer.volume_db,
        AutoParam::Pan(i) => track.mixer.pan.get(usize::from(*i)).copied().unwrap_or(0.0),
        AutoParam::Mute => f32::from(u8::from(track.mixer.mute)),
        AutoParam::SendLevel(i) => track.mixer.sends.get(usize::from(*i)).and_then(Option::as_ref).map_or(-144.0, |s| s.level_db),
        AutoParam::SendPan(i) => track.mixer.sends.get(usize::from(*i)).and_then(Option::as_ref).map_or(0.0, |s| s.pan),
        AutoParam::SendMute(i) => track.mixer.sends.get(usize::from(*i)).and_then(Option::as_ref).map_or(0.0, |s| f32::from(u8::from(s.mute))),
        AutoParam::Trim => 0.0,
        AutoParam::Width => track.mixer.width,
        AutoParam::Balance => track.mixer.balance,
        AutoParam::Surround(i) => track.mixer.surround.unwrap_or_default().axis(*i),
        AutoParam::Plugin { module, param } if param == soundcraft_model::MIX_PARAM => track.module_or_instrument(*module).map_or(1.0, |i| i.mix),
        AutoParam::Plugin { module, param } => track.module_or_instrument(*module).and_then(|i| i.params.get(param).copied()).unwrap_or(0.0),
    }
}

/// Alternate playlists as lanes under the main one; clicking a clip promotes it (comping).
fn playlist_lanes(app: &mut SoundApp, ui: &mut Ui, track: &Track, row: Rect, main_h: f32, tl: Rect) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let mut y = row.min.y + main_h;
    for (i, pl) in track.playlists.iter().enumerate() {
        if i == track.active_playlist {
            continue;
        }
        let lane = Rect::from_min_max(pos2(tl.min.x, y), pos2(tl.max.x, y + LANE_H));
        let head = Rect::from_min_max(pos2(row.min.x + 12.0, y), pos2(tl.min.x, y + LANE_H));
        ui.painter().rect_filled(lane, 0.0, t.playlist_lane);
        ui.painter().text(pos2(head.min.x + 4.0, head.center().y), Align2::LEFT_CENTER, &pl.name, regular(10.5), t.text_dim);
        let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
        for c in &pl.clips {
            draw_clip(app, &painter, &s, track, c, tl, lane, ClipLook::Plain);
        }
        let resp = ui.interact(lane, ui.id().with(("pl_lane", track.id.0, i)), Sense::click());
        if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let at = sample_at(&s, tl, p.x);
            let sel = s.edit.selection;
            let range = if !sel.is_empty() && sel.contains(at) {
                Some((sel.start, sel.end))
            } else {
                pl.clips.iter().find(|c| c.range().contains(at)).map(|c| (c.start, c.end()))
            };
            if let Some((a, b)) = range {
                let _ = app.run("track.playlist_promote", json!({"track": track.id.0, "playlist": i, "start": a, "end": b}));
            }
        }
        resp.on_hover_text("Click a take (or the selection) to promote it to the main playlist");
        y += LANE_H;
    }
}

fn track_header(app: &mut SoundApp, ui: &mut Ui, track: &Track, head: Rect, selected: bool, head_bg: Color32) {
    let t = Tokens::current();
    let id = track.id;
    // Drag the bottom edge to resize (snaps to the height presets).
    let edge = Rect::from_min_max(pos2(head.min.x, head.max.y - 4.0), pos2(head.max.x, head.max.y + 2.0));
    let eresp = ui.interact(edge, ui.id().with(("hedge", id.0)), Sense::drag());
    if eresp.hovered() || eresp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if eresp.drag_started() {
        ui.data_mut(|d| d.insert_temp(eresp.id, track.height));
    }
    if eresp.dragged()
        && let Some(p) = ui.ctx().pointer_latest_pos()
        && let Some(origin) = ui.input(|i| i.pointer.press_origin()).filter(|o| o.y != p.y)
    {
        let start = ui.data(|d| d.get_temp::<TrackHeight>(eresp.id)).unwrap_or(track.height);
        let want = start.points() + p.y - origin.y;
        let m = ui.input(|i| i.modifiers);
        let best = if m.command {
            TrackHeight::from_points(want)
        } else {
            TrackHeight::ALL.into_iter().min_by_key(|h| ((h.points() - want).abs() * 10.0) as i64).unwrap_or(start)
        };
        let s = app.engine.session();
        let tracks = height_targets(s, m, &[id]);
        if tracks.iter().any(|t| s.track(TrackId(*t)).is_some_and(|tr| tr.height != best)) {
            let _ = app.engine.execute_merged("track.height", &json!({"tracks": tracks, "height": best.points()}), &format!("track_height:{}", id.0));
            ui.ctx().request_repaint();
        }
    }
    let h = head.height();
    // Click on header background selects the track.
    let bg = ui.interact(head, ui.id().with(("hdr", id.0)), Sense::click());
    if bg.clicked() {
        click_track(app, id, ui.input(|i| i.modifiers), in_edit_window);
    }
    bg.context_menu(|ui| track_context_menu(app, ui, id, crate::MainWindow::Edit));
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(head.min.x + x, head.min.y + y), vec2(w, h));
    let strip = rgb(track.color);
    let ink = shade(strip, -0.8);
    // The strip's round button opens a folder, or any other track's options.
    let round = at(2.0, 2.0, 10.0, 10.0);
    let rresp = ui.interact(round, ui.id().with(("options", id.0)), Sense::click());
    ui.painter().circle_filled(round.center(), 5.0, shade(strip, if rresp.hovered() { 0.6 } else { 0.45 }));
    arrow(ui.painter(), round.center(), !track.is_folder() || track.folder_open, ink);
    if track.is_folder() {
        if rresp.on_hover_text(if track.folder_open { "Close folder" } else { "Open folder" }).clicked() {
            let _ = app.run("track.folder_toggle", json!({"track": id.0}));
        }
    } else {
        egui::Popup::menu(&rresp.on_hover_text("Track options")).show(|ui| track_context_menu(app, ui, id, crate::MainWindow::Edit));
    }
    if h >= 40.0 && track.kind != TrackKind::Folder {
        // Show/hide automation lanes (the track's lanes with automation, volume when none has
        // any); right-click picks one lane to show.
        let ar = at(3.0, h - 12.0, 9.0, 9.0);
        let aresp = ui.interact(ar, ui.id().with(("auto_lane", id.0)), Sense::click());
        aresp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{} automation lanes", track.name)));
        let showing = !crate::auto_lanes::shown_lanes(track).is_empty();
        ui.painter().rect_filled(ar, 1.5, shade(strip, if aresp.hovered() || showing { 0.6 } else { 0.45 }));
        let (a, b) = (ar.min + vec2(2.5, 2.5), ar.max - vec2(2.5, 2.5));
        ui.painter().line_segment([a, b], Stroke::new(1.0, ink));
        ui.painter().circle_filled(a, 1.3, ink);
        ui.painter().circle_filled(b, 1.3, ink);
        let aresp = aresp.on_hover_text(if showing {
            "Hide the automation lanes (right-click: show a lane)"
        } else {
            "Show automation lanes: those with automation, or volume (right-click: pick one)"
        });
        if aresp.clicked() {
            let _ = app.run("track.auto_lanes", json!({"track": id.0, "show": if showing { "none" } else { "data" }}));
        }
        aresp.context_menu(|ui| crate::auto_lanes::add_lane_menu(app, ui, track, None));
    }
    // Name, highlighted when the track is selected, and the playlist menu beside it.
    let indent = crate::window_sync::folder_depth(app.engine.session(), track) as f32 * 10.0;
    // Comping tracks: the ▾/▸ that opens the take layers, before the name.
    let indent = indent + comp_layers::disclosure(app, ui, track, at(15.0 + indent, 1.5, 10.0, 15.0), shade(t.text, -0.2));
    let name_r = at(16.0 + indent, 1.5, 97.0 - indent, 15.0);
    if selected {
        ui.painter().rect_filled(name_r, 2.0, t.name_field_sel);
    }
    let shown_name = if app.engine.session().edit.flag("edit_view.track_number") {
        let n = app.engine.session().track_index(id).map_or(0, |i| i + 1);
        format!("{n}  {}", track.name)
    } else {
        track.name.clone()
    };
    let name_color = if selected { t.text_dark } else { t.text.lerp_to_gamma(t.text_dim, 0.4) };
    // A track playing a band musician: "♪ 2 · Benny" at the end of the name plate; a click opens
    // that musician's settings.
    let name_r = match crate::band::musician_of(track) {
        Some(k) => {
            let player = app.engine.session().band.slots.get(usize::from(k)).map(|m| crate::band::slot_player(m).to_string()).unwrap_or_default();
            crate::band::ruler::header_badge(app, ui, track, name_r, k, &player)
        }
        None => name_r,
    };
    // Frozen: a snowflake at the end of the name plate.
    let name_r = if track.frozen_audio().is_some() {
        let flake = Rect::from_min_max(pos2(name_r.max.x - 13.0, name_r.min.y), name_r.max);
        let r = ui.interact(flake, ui.id().with(("frozen", id.0)), Sense::hover());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("{} frozen", track.name)));
        crate::widgets::snowflake(ui.painter(), flake.center(), 5.0, crate::widgets::ice());
        r.on_hover_text("Frozen: the track plays its frozen audio and its modules are off. Unfreeze the track to edit it.");
        Rect::from_min_max(name_r.min, pos2(flake.min.x, name_r.max.y))
    } else {
        name_r
    };
    ui.painter().with_clip_rect(name_r).text(pos2(name_r.min.x + 1.5, name_r.center().y), Align2::LEFT_CENTER, &shown_name, bold(12.5), name_color);
    let nresp = ui.interact(name_r, ui.id().with(("name", id.0)), Sense::click_and_drag());
    nresp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{} name", track.name)));
    if nresp.double_clicked() {
        app.dialogs.open_rename_track(id, &track.name);
    } else if nresp.clicked() {
        click_track(app, id, ui.input(|i| i.modifiers), in_edit_window);
    }
    nresp.context_menu(|ui| track_context_menu(app, ui, id, crate::MainWindow::Edit));
    // Drag the name plate to reorder tracks.
    if nresp.dragged()
        && let Some(p) = ui.ctx().pointer_latest_pos()
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let line_y = app
            .edit_layout
            .rows
            .iter()
            .map(|(_, r)| r[1])
            .chain(app.edit_layout.rows.last().map(|(_, r)| r[3]))
            .min_by_key(|y| ((y - p.y).abs() * 10.0) as i64)
            .unwrap_or(p.y);
        ui.ctx()
            .layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("reorder")))
            .line_segment([pos2(head.min.x, line_y), pos2(head.max.x + 600.0, line_y)], Stroke::new(3.0, Tokens::current().accent));
    }
    if nresp.drag_stopped()
        && let Some(p) = ui.ctx().pointer_latest_pos()
    {
        let rows = app.edit_layout.rows.clone();
        let target_row = rows.iter().position(|(_, r)| p.y < (r[1] + r[3]) * 0.5).unwrap_or(rows.len());
        // Convert the visible-row index to a session index.
        let s = app.engine.session();
        let to = rows.get(target_row).and_then(|(tid, _)| s.track_index(TrackId(*tid))).unwrap_or(s.tracks.len());
        let from = s.track_index(id).unwrap_or(0);
        // A folder moves with its members (parity bug 15); dropped inside itself, nothing moves.
        let count = soundcraft_engine::edit::folder_block(s, id);
        let inside = to > from && to < from + count;
        let to = if to > from { to.saturating_sub(count) } else { to };
        if to != from && !inside {
            let _ = app.run("track.move", json!({"track": id.0, "to": to, "count": count}));
        }
    }
    let pl_r = at(114.0, 1.0, 11.0, 14.5);
    let presp = ui.interact(pl_r, ui.id().with(("pl", id.0)), Sense::click());
    ui.painter().rect_filled(pl_r, 1.5, shade(head_bg, if presp.hovered() { -0.2 } else { -0.35 }));
    arrow(ui.painter(), pos2(pl_r.center().x, pl_r.min.y + 5.75), true, t.text);
    egui::Popup::menu(&presp.on_hover_text("Playlists")).show(|ui| {
        if ui.button("New...").clicked() {
            let _ = app.run("track.playlist_new", json!({"track": id.0}));
        }
        if ui.button("Duplicate...").clicked() {
            let _ = app.run("track.playlist_duplicate", json!({"track": id.0}));
        }
        if ui.button("Delete Unused...").clicked() {
            let _ = app.run("track.playlist_delete_unused", json!({"track": id.0}));
        }
        ui.separator();
        for (i, p) in track.playlists.iter().enumerate() {
            if ui.selectable_label(i == track.active_playlist, &p.name).clicked() {
                let _ = app.run("track.playlist_select", json!({"track": id.0, "index": i}));
            }
        }
    });
    let m = &track.mixer;
    if h >= 37.0 {
        let (records, mixes) = (track.kind.has_playlist(), track.kind != TrackKind::Master);
        // The solo another track implies (playing on its path, or muted by it): the engine's rule
        // (solo follows the signal path), worked out once per session revision for every header.
        let scope = app.solo_scope();
        let look = crate::widgets::solo_state(app.engine.session(), &scope, id);
        let (solo_label, mute_label) = look.labels(&track.name);
        let (solo_tip, mute_tip) = (look.solo_tip(), look.mute_tip().to_string());
        let keys = [
            (HeaderKey::Rec, m.record_arm, false, "mix.record_arm", records, None),
            (HeaderKey::Input, m.input_monitor == soundcraft_model::InputMonitor::On, false, "mix.input_monitor", records, None),
            (
                HeaderKey::Solo,
                m.solo,
                matches!(look, crate::widgets::SoloLook::Implied(_)),
                "mix.solo",
                mixes,
                Some((solo_label.as_str(), solo_tip.as_str())),
            ),
            (
                HeaderKey::Mute,
                m.mute,
                look == crate::widgets::SoloLook::MutedBySolo,
                "mix.mute",
                mixes,
                Some((mute_label.as_str(), mute_tip.as_str())),
            ),
        ];
        for (i, (key, lit, implied, cmd, shown, names)) in keys.into_iter().enumerate() {
            let monitor = (key == HeaderKey::Input).then_some(m.input_monitor);
            let r = at(23.0 + i as f32 * 26.0, 20.0, 16.0, 16.0);
            if shown && key == HeaderKey::Rec && track.frozen_audio().is_some() {
                // A frozen track is not recorded on: its R key is greyed until it is unfrozen.
                let mut off = ui.new_child(egui::UiBuilder::new().id_salt(("rec-frozen", id.0)).max_rect(r));
                off.disable();
                let _ = header_toggle(&off, r, id, key, lit, implied, monitor, names).on_disabled_hover_text("Unfreeze the track to record on it");
                continue;
            }
            if !shown {
                continue;
            }
            let resp = header_toggle(ui, r, id, key, lit, implied, monitor, names);
            let mac = ui.ctx().os().is_mac();
            let resp = if key == HeaderKey::Solo {
                if m.solo_safe {
                    crate::widgets::paint_solo_safe(ui.painter(), r);
                }
                let resp = resp.on_hover_text(crate::scope::solo_hint(mac));
                resp.context_menu(|ui| crate::scope::solo_menu(app, ui, id));
                resp
            } else if key == HeaderKey::Rec {
                if m.record_safe {
                    crate::widgets::paint_record_safe(ui.painter(), r);
                }
                resp.context_menu(|ui| crate::scope::rec_menu(app, ui, id));
                resp
            } else {
                resp
            };
            let held = key == HeaderKey::Solo && crate::scope::momentary_solo(app, ui, crate::MainWindow::Edit, id, &resp, ui.input(|i| i.modifiers));
            if resp.clicked() && !held {
                // Alt: every track; Alt+Shift: the selected ones; on S, Ctrl solos exclusively.
                let mods = ui.input(|i| i.modifiers);
                match key {
                    HeaderKey::Solo => crate::scope::solo(app, crate::MainWindow::Edit, id, mods, mac),
                    HeaderKey::Input => crate::scope::input_monitor(app, crate::MainWindow::Edit, id, mods),
                    _ => crate::scope::toggle(app, crate::MainWindow::Edit, id, cmd, mods),
                }
            }
        }
    }
    if h >= 58.0 {
        let vresp = header_selector(ui, at(17.0, 39.0, 105.0, 17.0), ui.id().with(("view", id.0)), &view_label(track, &track.view), t.text, true);
        egui::Popup::menu(&vresp).show(|ui| view_menu(app, ui, track));
    }
    // A tuned vocal track: "Tuned, <n> notes edited" under the view selector (the rows below move down).
    let edited = crate::vocal_track::edited_notes(track);
    let dy = if edited > 0 && h >= crate::vocal_track::TUNED_LINE_MIN_H { 18.0 } else { 0.0 };
    crate::vocal_editor::hook(ui.ctx(), &format!("tuned-line-{}", id.0), dy > 0.0);
    if dy > 0.0 {
        let tip = format!("Tuned \u{b7} {edited} note{} edited", if edited == 1 { "" } else { "s" });
        ui.painter().text(
            pos2(head.min.x + 17.0, head.min.y + 65.5),
            Align2::LEFT_CENTER,
            tip,
            regular(10.0),
            crate::vocal_track::tuned_text_colour(),
        );
    }
    if h >= 76.0 + dy {
        if crate::chain_view::offers_freeze(track) {
            // The Mix strip's key, look and tooltip: Live / Partly / Whole, naming the freeze point.
            let r = at(17.0, 57.0 + dy, 13.0, 17.0);
            let mut key = ui.new_child(egui::UiBuilder::new().id_salt(("freeze", id.0)).max_rect(r));
            crate::mix_window::strip_freeze_key(app, &mut key, track, r.size());
        }
        if !matches!(track.kind, TrackKind::Master | TrackKind::Vca | TrackKind::Folder) {
            let (voice, color) = if track.inactive { ("off", t.text_dim) } else { ("dyn", t.text) };
            let resp = header_selector(ui, at(31.0, 57.0 + dy, 31.0, 17.0), ui.id().with(("voice", id.0)), voice, color, false);
            egui::Popup::menu(&resp.on_hover_text("Voice: dyn plays the track, off makes it inactive")).show(|ui| {
                for (label, inactive) in [("dyn", false), ("off", true)] {
                    if ui.selectable_label(track.inactive == inactive, label).clicked() {
                        let _ = app.run("track.make_inactive", json!({"tracks": [id.0], "inactive": inactive}));
                    }
                }
            });
        }
        let mode = m.automation_mode;
        let col = match mode {
            soundcraft_model::AutomationMode::Read => t.auto_read,
            soundcraft_model::AutomationMode::Write => t.auto_write,
            soundcraft_model::AutomationMode::Touch | soundcraft_model::AutomationMode::TouchLatch => t.auto_touch,
            soundcraft_model::AutomationMode::Latch => t.auto_latch,
            _ => t.text_dim,
        };
        let aresp = header_selector(ui, at(63.0, 57.0 + dy, 59.0, 17.0), ui.id().with(("auto_mode", id.0)), mode.label(), col, true);
        egui::Popup::menu(&aresp).show(|ui| {
            for m in soundcraft_model::AutomationMode::ALL {
                if ui.selectable_label(m == mode, m.label()).clicked() {
                    let _ = app.run("mix.automation_mode", json!({"track": id.0, "mode": m.label()}));
                }
            }
        });
    }
    if h >= 94.0 + dy {
        if track.kind.has_playlist() {
            let r = at(17.0, 75.0 + dy, 13.0, 17.0);
            let resp = ui.interact(r, ui.id().with(("timebase", id.0)), Sense::click());
            raised_key(ui.painter(), r, t.slot_face, resp.hovered());
            let c = r.center();
            if track.ticks_timebase {
                let green = Color32::from_rgb(86, 172, 103);
                ui.painter().add(Shape::convex_polygon(
                    vec![c + vec2(-3.0, 3.25), c + vec2(3.0, 3.25), c + vec2(1.0, -3.25), c + vec2(-1.0, -3.25)],
                    green,
                    Stroke::NONE,
                ));
                ui.painter().line_segment([c + vec2(0.0, 2.0), c + vec2(2.0, -3.0)], Stroke::new(1.0, t.text));
            } else {
                ui.painter().circle_filled(c, 3.25, Color32::from_rgb(100, 184, 249));
                ui.painter().line_segment([c, c + vec2(0.0, -3.25)], Stroke::new(1.0, t.slot_face[1]));
                ui.painter().line_segment([c, c + vec2(3.25, 0.0)], Stroke::new(1.0, t.slot_face[1]));
            }
            let tip = if track.ticks_timebase { "Timebase: ticks" } else { "Timebase: samples" };
            egui::Popup::menu(&resp.on_hover_text(tip)).show(|ui| {
                for (label, ticks) in [("Samples", false), ("Ticks", true)] {
                    if ui.selectable_label(track.ticks_timebase == ticks, label).clicked() {
                        let _ = app.run("track.timebase", json!({"tracks": [id.0], "ticks": ticks}));
                    }
                }
            });
        }
        let field = at(30.0, 75.0 + dy, 92.0, 17.0);
        if matches!(track.kind, TrackKind::Audio | TrackKind::Instrument) {
            let resp = ui.interact(field, ui.id().with(("field", id.0)), Sense::click());
            ui.painter().rect_filled(field, 2.0, shade(head_bg, if resp.hovered() { -0.02 } else { -0.1 }));
            if track.kind == TrackKind::Instrument {
                let name =
                    track.instrument.as_ref().and_then(|i| crate::mix_window::plugin_info(&i.plugin)).map_or("no instrument", |p| p.short_name);
                ui.painter().with_clip_rect(field).text(pos2(field.min.x + 5.0, field.center().y), Align2::LEFT_CENTER, name, bold(10.0), t.text);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Instrument"));
                crate::mix_window::instrument_click(app, &resp, id);
            } else {
                let c = pos2(field.min.x + 7.0, field.center().y);
                ui.painter().line_segment([c + vec2(0.0, -3.5), c + vec2(0.0, 1.0)], Stroke::new(1.0, t.text));
                ui.painter().add(Shape::convex_polygon(vec![c + vec2(0.0, 0.5), c + vec2(3.0, 3.5), c + vec2(-3.0, 3.5)], t.text, Stroke::NONE));
                if let Some(alg) = &track.elastic {
                    ui.painter().with_clip_rect(field).text(pos2(field.min.x + 14.0, field.center().y), Align2::LEFT_CENTER, alg, bold(10.0), t.text);
                }
                egui::Popup::menu(&resp.on_hover_text("Elastic Audio")).show(|ui| {
                    for alg in ["none", "polyphonic", "rhythmic", "monophonic", "varispeed", "x-form"] {
                        let current = track.elastic.as_deref().unwrap_or("none") == alg;
                        if ui.selectable_label(current, alg).clicked() {
                            let _ = app.run("track.elastic", json!({"tracks": [id.0], "algorithm": alg}));
                        }
                    }
                });
            }
        }
    }
    let md = app.meters.get(&id).copied().unwrap_or_default();
    let md = crate::net_ui::with_remote_level(app, track, md);
    header_meter(ui, Rect::from_min_max(pos2(head.max.x - 8.0, head.min.y + 1.0), pos2(head.max.x, head.max.y - 1.5)), &md, track.channels() >= 2);
    if track.kind.is_midi() {
        midi_meter(ui, Rect::from_min_max(pos2(head.max.x - 12.0, head.min.y + 1.0), pos2(head.max.x - 9.0, head.max.y - 1.5)), md.midi);
    }
}

/// An instrument or MIDI track's MIDI activity beside its level meter: a bar as high as the
/// velocity of the notes its instrument is given (clips, live input, routed tracks).
fn midi_meter(ui: &Ui, r: Rect, velocity: f32) {
    let t = Tokens::current();
    let p = ui.painter();
    p.rect_filled(r, 0.0, Color32::BLACK);
    let inner = r.shrink(0.5);
    let col = t.accent;
    p.rect_filled(inner, 0.0, col.gamma_multiply(0.15));
    if velocity > 0.01 {
        p.rect_filled(inner.with_min_y(inner.max.y - inner.height() * velocity.clamp(0.0, 1.0)), 0.0, col);
    }
}

/// A small menu arrow, pointing down, or right for a closed folder.
pub(crate) fn arrow(p: &egui::Painter, c: Pos2, down: bool, color: Color32) {
    let pts = if down {
        vec![c + vec2(-2.5, -1.75), c + vec2(2.5, -1.75), c + vec2(0.0, 1.75)]
    } else {
        vec![c + vec2(-1.75, -2.5), c + vec2(1.75, 0.0), c + vec2(-1.75, 2.5)]
    };
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// A header selector (track view, automation mode…): the value centred, and for menus an arrow
/// in the top-right corner.
fn header_selector(ui: &Ui, r: Rect, id: egui::Id, text: &str, color: Color32, menu: bool) -> egui::Response {
    let resp = ui.interact(r, id, Sense::click());
    raised_key(ui.painter(), r, Tokens::current().slot_face, resp.hovered());
    let tr = if menu { r.with_max_x(r.max.x - 7.0) } else { r };
    ui.painter().with_clip_rect(tr.shrink(1.0)).text(tr.center(), Align2::CENTER_CENTER, text, bold(10.0), color);
    if menu {
        arrow(ui.painter(), pos2(r.max.x - 5.5, r.min.y + 5.75), true, Tokens::current().text);
    }
    resp
}

#[derive(Clone, Copy, PartialEq)]
enum HeaderKey {
    Rec,
    Input,
    Solo,
    Mute,
}

/// Record, input, solo or mute: `lit` gives the key its colour, `implied` a dark shade of it (a
/// mute that another track's solo implies) or, on the solo key, the outlined, half-lit implied
/// solo. Record keys stay dark red when off, as in Pro Tools. `names` overrides the accessible
/// name and the tooltip.
/// One header key. `monitor` is the input-monitoring state, for the I key: Off (direct
/// monitoring) is outlined in the record colour with its letter struck, so it never reads as Auto.
fn header_toggle(
    ui: &Ui,
    r: Rect,
    track: TrackId,
    key: HeaderKey,
    lit: bool,
    implied: bool,
    monitor: Option<soundcraft_model::InputMonitor>,
    names: Option<(&str, &str)>,
) -> egui::Response {
    let t = Tokens::current();
    let (label, color) = match key {
        HeaderKey::Rec => ("Record enable", t.rec),
        HeaderKey::Input => ("Input monitoring", t.input),
        HeaderKey::Solo => ("Solo", t.solo),
        HeaderKey::Mute => ("Mute", t.mute),
    };
    let tip = monitor.map_or(label, crate::mix_window::input_monitor_tip);
    let (name, tip) = names.unwrap_or((tip, tip));
    let off = monitor == Some(soundcraft_model::InputMonitor::Off);
    let resp = ui.interact(r, ui.id().with((label, track.0)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), lit, name));
    let rec = key == HeaderKey::Rec;
    if implied && !lit && key == HeaderKey::Solo {
        let [top, bottom] = t.slot_face;
        raised_key(ui.painter(), r, [shade(top, 0.08), shade(bottom, -0.12)], resp.hovered());
        crate::widgets::paint_implied_solo(ui.painter(), r, color, 11.0);
        return resp.on_hover_text(tip);
    }
    let (tint, k) = if lit {
        (color, 0.85)
    } else if implied {
        (shade(color, -0.35), 0.55)
    } else if rec {
        (shade(color, -0.5), 0.35)
    } else {
        (color, 0.0)
    };
    let [top, bottom] = t.slot_face.map(|f| f.lerp_to_gamma(tint, k));
    raised_key(ui.painter(), r, [shade(top, 0.08), shade(bottom, -0.12)], resp.hovered());
    let ink = if lit {
        t.text_dark
    } else if implied {
        t.text.lerp_to_gamma(color, 0.3)
    } else if off {
        t.text.lerp_to_gamma(t.rec, 0.55)
    } else {
        t.text
    };
    if rec {
        ui.painter().circle_filled(r.center(), 4.0, if lit { Color32::WHITE } else { t.text.lerp_to_gamma(color, 0.3) });
    } else {
        ui.painter().text(r.center(), Align2::CENTER_CENTER, label.get(..1).unwrap_or_default(), bold(11.0), ink);
    }
    if off {
        ui.painter().rect_stroke(r.shrink(0.5), 3.0, Stroke::new(1.5, t.rec), egui::StrokeKind::Inside);
        let (c, d) = (r.center(), vec2(3.5, 3.5));
        ui.painter().line_segment([c - d, c + d], Stroke::new(1.5, t.rec));
    }
    resp.on_hover_text(tip)
}

/// The header's level meter: black-rimmed bars, dim where unlit, with a clip light on top.
fn header_meter(ui: &Ui, r: Rect, md: &crate::MeterDisplay, stereo: bool) {
    let t = Tokens::current();
    let p = ui.painter();
    p.rect_filled(r, 0.0, Color32::BLACK);
    let inner = r.shrink(1.0);
    let clip = inner.with_max_y(inner.min.y + 4.0);
    p.rect_filled(clip, 0.0, if md.clip { t.meter_red } else { t.meter_red.gamma_multiply(0.18) });
    let body = inner.with_min_y(clip.max.y + 1.0);
    let n = if stereo { 2 } else { 1 };
    let w = (body.width() - (n - 1) as f32) / n as f32;
    let (amber, red) = (meter_pos(-12.0), meter_pos(-3.0));
    for ch in 0..n {
        let bar = Rect::from_min_size(pos2(body.min.x + ch as f32 * (w + 1.0), body.min.y), vec2(w, body.height()));
        let y = |f: f32| bar.max.y - bar.height() * f;
        let lv = level_pos(md.level[ch]);
        for (lo, hi, col) in [(0.0, amber, t.meter_green), (amber, red, t.meter_yellow), (red, 1.0, t.meter_red)] {
            p.rect_filled(Rect::from_x_y_ranges(bar.x_range(), y(hi)..=y(lo)), 0.0, col.gamma_multiply(0.18));
            if lv > lo {
                p.rect_filled(Rect::from_x_y_ranges(bar.x_range(), y(lv.min(hi))..=y(lo)), 0.0, col);
            }
        }
        let hv = level_pos(md.hold[ch]);
        if hv > 0.01 {
            p.hline(bar.x_range(), y(hv), Stroke::new(1.0, if hv > red { t.meter_red } else { t.meter_yellow }));
        }
    }
}

/// A header column's own Ui, so its slots' ids can't collide with the track header's.
fn column_ui(ui: &mut Ui, col: &str, r: Rect) -> Ui {
    ui.new_child(egui::UiBuilder::new().id_salt(("edit_column", col)).max_rect(r))
}

/// One optional Edit-window column for a track (I/O, inserts, sends, comments).
fn header_column(app: &mut SoundApp, ui: &mut Ui, track: &Track, col: &str, r: Rect, head_bg: Color32) {
    match col {
        "io" => io_column(app, ui, track, r),
        "comments" => {
            ui.painter().rect_filled(r, 0.0, head_bg);
            ui.painter().vline(r.min.x, r.y_range(), Stroke::new(1.0, Tokens::current().border));
            let mut c = track.comments.clone();
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink(3.0)));
            if child.add(egui::TextEdit::multiline(&mut c).desired_width(r.width() - 6.0).font(regular(10.0))).changed() {
                let _ =
                    app.engine.execute_merged("track.comments", &json!({"track": track.id.0, "comments": c}), &format!("comments:{}", track.id.0));
            }
        }
        _ => plugin_column(app, ui, track, col, r),
    }
}

/// The I/O column as Pro Tools draws it: input and output selectors, then volume and pan.
fn io_column(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect) {
    let t = Tokens::current();
    let id = track.id;
    ui.painter().rect_filled(r, 0.0, t.slot_well);
    let ui = column_ui(ui, "io", r);
    let row = |y: f32, h: f32| (r.height() >= y + h + 1.0).then_some(Rect::from_min_size(r.min + vec2(7.0, y), vec2(r.width() - 14.0, h)));
    if let Some(input) = row(4.0, 15.0) {
        let (tip, dim) = crate::mix_window::input_tooltip(app, track);
        let color = if dim { t.text_dim } else { t.text };
        let resp = header_selector(&ui, input, ui.id().with(("in", id.0)), &crate::mix_window::input_name(app, track), color, true);
        let tip = if track.mixer.input.module_sources().is_empty() && !dim { "Input".to_string() } else { tip };
        crate::mix_window::route_popup(app, &resp.on_hover_text(tip), id, true);
    }
    if let Some(out) = row(21.0, 17.0) {
        let (sel, fader) = (out.with_max_x(out.max.x - 11.0), out.with_min_x(out.max.x - 11.0));
        let resp = ui.interact(sel, ui.id().with(("out", id.0)), Sense::click());
        let fresp = ui.interact(fader, ui.id().with(("out_fader", id.0)), Sense::click());
        raised_key(ui.painter(), out, t.slot_face, resp.hovered() || fresp.hovered());
        groove(ui.painter(), fader.min.x - 0.5, out.min.y + 1.0..=out.max.y - 1.0, t.slot_face[0]);
        let name = crate::mix_window::route_name(app, &track.mixer.output);
        ui.painter().with_clip_rect(sel.shrink(1.0)).text(sel.center(), Align2::CENTER_CENTER, name, bold(10.0), t.text);
        let c = fader.center() + vec2(0.5, 0.0);
        ui.painter().vline(c.x, c.y - 5.0..=c.y + 5.0, Stroke::new(1.0, t.text));
        ui.painter().rect_filled(Rect::from_center_size(c + vec2(0.0, -1.5), vec2(5.0, 2.5)), 0.5, t.text);
        crate::mix_window::route_popup(app, &resp.on_hover_text("Output"), id, false);
        if fresp.on_hover_text("Show in the Mix window").clicked() {
            let _ = app.run("edit.select", json!({"tracks": [id.0]}));
            let _ = app.run("window.mix", json!({}));
        }
    }
    if let Some(vr) = row(45.0, 30.0).map(|vr| vr.shrink2(vec2(1.0, 0.0))) {
        ui.painter().rect_filled(vr, 2.0, Color32::from_gray(15));
        ui.painter().rect_filled(vr.shrink(1.5), 1.5, Color32::BLACK);
        let m = &track.mixer;
        let pan = m.pan.first().map_or("-".into(), |p| crate::widgets::pan_text(*p));
        // The readout is black in both themes, so it takes the dark palette's green.
        let ink = Tokens::DARK.counter_text;
        for (y, label, value) in [(7.5, "vol", crate::widgets::db_text(m.volume_db)), (22.0, "pan", pan)] {
            ui.painter().text(pos2(vr.min.x + 7.0, vr.min.y + y), Align2::LEFT_CENTER, label, bold(10.0), ink);
            ui.painter().text(pos2(vr.max.x - 6.5, vr.min.y + y), Align2::RIGHT_CENTER, value, bold(10.0), ink);
        }
        ui.painter().hline(vr.min.x + 7.0..=vr.max.x - 6.0, vr.min.y + 14.5, Stroke::new(1.0, Color32::from_gray(35)));
    }
}

/// Inserts, sends or the instrument, laid out as Pro Tools does: 15-point cells every 18 points
/// on a neutral well, or on tracks too short for three of them, a row of squares.
fn plugin_column(app: &mut SoundApp, ui: &mut Ui, track: &Track, col: &str, r: Rect) {
    let t = Tokens::current();
    ui.painter().rect_filled(r, 0.0, t.slot_well);
    let rows = if r.height() < 16.0 { 0 } else { ((r.height() - 16.0) / 18.0) as usize + 1 };
    let cell = |row: usize| Rect::from_min_size(pos2(r.min.x + 4.0, r.min.y + 1.0 + row as f32 * 18.0), vec2(r.width() - 8.0, 15.0));
    let square = |i: usize, row: usize| Rect::from_min_size(cell(row).min + vec2(i as f32 * 14.0, 0.0), vec2(10.0, 15.0));
    let mut ui = column_ui(ui, col, r);
    if col == "instruments" {
        if rows > 0 && track.kind == TrackKind::Instrument {
            crate::mix_window::instrument_slot(app, &mut ui, track, cell(0));
        }
        return;
    }
    if col.starts_with("inserts") {
        insert_list(app, &mut ui, track, col, r);
        return;
    }
    let off = if col.ends_with("ae") { 0 } else { 5 };
    let slot = crate::mix_window::send_slot;
    let n = match rows {
        0 => 0,
        1 | 2 => 5,
        _ => rows.min(5),
    };
    for i in 0..n {
        slot(app, &mut ui, track, off + i, if rows < 3 { square(i, 0) } else { cell(i) });
    }
    if rows == 2 {
        for i in 0..5 {
            ui.painter().rect_filled(square(i, 1), 1.5, t.slot_empty);
        }
    }
}

/// Pitch of the inserts list's rows, and a row's height.
const LIST_PITCH: f32 = 16.0;
const LIST_ROW: f32 = 14.0;

/// The inserts column: every module of the chain by name, top to bottom, then an "add" row.
/// With both inserts columns shown, the second continues where the first runs out of room; the
/// last one shown scrolls when the chain is longer still.
fn insert_list(app: &mut SoundApp, ui: &mut Ui, track: &Track, col: &str, r: Rect) {
    let s = app.engine.session();
    let shown = |c: &str| s.edit.flag("edit_view.all") || s.edit.flag(&format!("edit_view.{c}"));
    let (first, second) = (shown("inserts_ae"), shown("inserts_fj"));
    let fits = (((r.height() - 2.0) / LIST_PITCH).floor().max(0.0)) as usize;
    let full = track.mixer.inserts.len() >= soundcraft_model::MAX_MODULES;
    let rows = track.mixer.inserts.len() + usize::from(!full);
    let (start, scrolls) = match col {
        "inserts_ae" => (0, !second),
        _ => (if first { fits } else { 0 }, true),
    };
    let end = if scrolls { rows } else { rows.min(start + fits) };
    if start >= end || fits == 0 {
        return;
    }
    let area = Rect::from_min_max(pos2(r.min.x + 4.0, r.min.y + 1.0), pos2(r.max.x - 4.0, r.max.y));
    let mut list = ui.new_child(egui::UiBuilder::new().id_salt(("insert-list", col, track.id.0)).max_rect(area));
    list.spacing_mut().item_spacing = vec2(0.0, 0.0);
    // A frozen track's frozen modules (all of them, or down to the freeze point) are read-only
    // until it is unfrozen; so are the empty rows when the whole chain is frozen.
    let frozen = crate::chain_view::Frozen::of(track);
    let mut rows_ui = |ui: &mut Ui| {
        for i in start..end {
            let (row, _) = ui.allocate_exact_size(vec2(area.width(), LIST_PITCH), Sense::hover());
            let cell = Rect::from_min_size(row.min, vec2(row.width(), LIST_ROW));
            ui.scope(|ui| {
                if frozen.is_some_and(|f| f.holds(i)) {
                    ui.disable();
                }
                crate::mix_window::insert_slot(app, ui, track, i, cell, true);
            });
        }
    };
    if (end - start) as f32 * LIST_PITCH > area.height() + 0.5 {
        let shown = area.intersect(ui.clip_rect());
        ui.data_mut(|d| d.get_temp_mut_or_default::<Vec<Rect>>(egui::Id::new(INNER_SCROLLS)).push(shown));
        egui::ScrollArea::vertical()
            .id_salt(("insert-list-scroll", col, track.id.0))
            .max_height(area.height())
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .show(&mut list, |ui| rows_ui(ui));
    } else {
        rows_ui(&mut list);
    }
}

pub fn view_label(track: &Track, v: &str) -> String {
    if v == "pitch" {
        return "waveform + pitch".into();
    }
    match AutoParam::parse(v) {
        Some(p) => param_label(track, &p),
        None => v.to_string(),
    }
}

/// The lane name, with a module's id replaced by its plugin and parameter names.
fn param_label(track: &Track, p: &AutoParam) -> String {
    if let AutoParam::Plugin { module, param } = p
        && let Some(ins) = track.module_or_instrument(*module)
        && let Some(info) = crate::mix_window::plugin_info(&ins.plugin)
    {
        // A multi-mono unlinked channel's own lane names its channel.
        if let Some((n, own)) = soundcraft_model::split_channel_param(param) {
            let name = info.param(own).map_or(own, |pi| pi.name);
            return format!("{} {name} (channel {})", info.name, n + 1);
        }
        let name = info.param(param).map_or(param.as_str(), |pi| pi.name);
        return format!("{} {name}", info.name);
    }
    p.label()
}

/// The parameters of a module the lane picker lists: what the drawer offers
/// ([`crate::module_drawer::param_offered`]: not a FireStation engine's own bypass or a switch the
/// model does not use) less a link role parameter ([`crate::module_drawer::link_role_param`]: it
/// is never automated), plus any the track already has a lane for
/// or shows, so an existing lane stays listed and editable.
pub fn lane_params(
    track: &Track,
    ins: &soundcraft_model::Insert,
    info: &'static soundcraft_dsp::PluginInfo,
) -> Vec<&'static soundcraft_dsp::ParamInfo> {
    let view = AutoParam::parse(&track.view);
    let this = |p: &AutoParam, id: &str| matches!(p, AutoParam::Plugin { module, param } if *module == ins.id && param == id);
    info.params
        .iter()
        .filter(|p| {
            (crate::module_drawer::param_offered(ins, p) && !crate::module_drawer::link_role_param(info, p.id))
                || track.automation.iter().any(|l| this(&l.param, p.id))
                || view.as_ref().is_some_and(|v| this(v, p.id))
                || track.auto_lanes.iter().filter_map(|v| AutoParam::parse(v)).any(|v| this(&v, p.id))
        })
        .collect()
}

/// What a drag on a closed folder's block does.
#[derive(Debug, Clone, Copy, PartialEq)]
enum BlockDrag {
    Move,
    TrimStart,
    TrimEnd,
}

/// A closed folder's blocks under the Grabber, the Trim tool and the Smart Tool (its lower half,
/// and at an edge): a click selects the block's clips (so Nudge moves them), a drag moves them
/// (`edit.move_block`), and a drag from an edge trims them (`edit.trim_block`). Over the rest
/// of the lane the ordinary lane gestures apply.
fn folder_block_interaction(app: &mut SoundApp, ui: &mut Ui, track: &Track, lane: Rect, tl: Rect) {
    let s = app.engine.session_arc();
    let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
    let tool = s.edit.tool;
    if !matches!(tool, Tool::Grabber | Tool::Trim | Tool::Smart) {
        return;
    }
    let key = ui.id().with(("folder-block", track.id.0));
    // The block held, what the drag does, where it was pressed and where the pointer last was.
    let held: Option<(Range, BlockDrag, f32, f32)> = ui.ctx().data(|d| d.get_temp(key));
    let hover = ui.ctx().pointer_hover_pos();
    for (i, b) in folder_blocks(&s, track.id, view).into_iter().enumerate() {
        let (x0, x1) = (x_of(&s, tl, b.start), x_of(&s, tl, b.end).max(x_of(&s, tl, b.start) + 1.0));
        let rect = Rect::from_min_max(pos2(x0, lane.min.y), pos2(x1, lane.max.y)).intersect(lane);
        if rect.width() <= 0.0 {
            continue;
        }
        let mode_at = |p: Pos2| {
            // The same trim zone as a clip's.
            let edge = edge_under(p.x, x0, x1);
            match tool {
                Tool::Trim => Some(if (p.x - x0) < (x1 - p.x) { BlockDrag::TrimStart } else { BlockDrag::TrimEnd }),
                _ if edge == Some(true) => Some(BlockDrag::TrimStart),
                _ if edge == Some(false) => Some(BlockDrag::TrimEnd),
                Tool::Smart if p.y < lane.center().y => None,
                _ => Some(BlockDrag::Move),
            }
        };
        let mine = held.filter(|(r, ..)| *r == b);
        let area = rect.expand2(vec2(6.0, 0.0)).intersect(lane);
        let wants = hover.filter(|p| area.contains(*p)).and_then(mode_at);
        // Pressed here and not yet a drag: the pointer may leave the area before it becomes one.
        let pressed = ui.ctx().input(|i| i.pointer.any_down() && i.pointer.press_origin().is_some_and(|o| area.contains(o)));
        if mine.is_none() && wants.is_none() && !pressed {
            continue;
        }
        let resp = ui.interact(area, key.with(i), Sense::click_and_drag());
        if let Some(m) = wants.or(mine.map(|x| x.1)) {
            ui.ctx().set_cursor_icon(if m == BlockDrag::Move { egui::CursorIcon::Grab } else { egui::CursorIcon::ResizeHorizontal });
        }
        // What the drag does is decided where it was pressed (it starts a few points later).
        let press = ui.ctx().input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
        let started = if resp.drag_started()
            && let Some(o) = press
            && let Some(m) = mode_at(o)
        {
            let x = resp.interact_pointer_pos().map_or(o.x, |p| p.x);
            ui.ctx().data_mut(|d| d.insert_temp(key, (b, m, o.x, x)));
            Some((b, m, o.x, x))
        } else {
            None
        };
        // The pointer is followed while the button is down (the release frame may no longer say
        // where it was pressed).
        let mine = match (mine.or(started), resp.interact_pointer_pos()) {
            (Some((r, m, o, _)), Some(p)) => {
                ui.ctx().data_mut(|d| d.insert_temp(key, (r, m, o, p.x)));
                Some((r, m, o, p.x))
            }
            (m, _) => m,
        };
        let total = mine.map_or(0.0, |(_, _, o, x)| x - o);
        let by = soundcraft_time::to_samples(f64::from(total) * s.edit.zoom.samples_per_px);
        if let Some((_, m, ..)) = mine
            && resp.dragged()
        {
            // Where the block will land.
            let (a, z) = match m {
                BlockDrag::Move => (b.start + by, b.end + by),
                BlockDrag::TrimStart => (b.start + by, b.end),
                BlockDrag::TrimEnd => (b.start, b.end + by),
            };
            let ghost = Rect::from_min_max(pos2(x_of(&s, tl, a), lane.min.y + 2.0), pos2(x_of(&s, tl, z), lane.max.y - 2.0));
            ui.painter().with_clip_rect(lane).rect_stroke(ghost, 2.0, Stroke::new(1.5, Tokens::current().accent), StrokeKind::Inside);
        }
        if resp.drag_stopped() {
            ui.ctx().data_mut(|d| d.remove::<(Range, BlockDrag, f32, f32)>(key));
            if let Some((_, m, ..)) = mine
                && by != 0
            {
                let r = match m {
                    BlockDrag::Move => app.run("edit.move_block", json!({"folder": track.id.0, "start": b.start, "end": b.end, "by": by})),
                    BlockDrag::TrimStart | BlockDrag::TrimEnd => app.run(
                        "edit.trim_block",
                        json!({"folder": track.id.0, "start": b.start, "end": b.end, "edge": if m == BlockDrag::TrimStart { "start" } else { "end" }, "to": if m == BlockDrag::TrimStart { b.start + by } else { b.end + by }}),
                    ),
                };
                if let Err(e) = r {
                    app.ui.status = e;
                }
            }
        } else if resp.clicked() {
            // Grabbing the block selects its clips: Nudge then moves them.
            let ids: Vec<u64> = soundcraft_engine::cmd::folder_block::block_clips(&s, track.id, b).iter().map(|c| c.id.0).collect();
            if let Err(e) = app.run("edit.select", json!({"clips": ids, "tracks": [track.id.0], "start": b.start, "end": b.end})) {
                app.ui.status = e;
            }
        }
    }
}

/// A closed folder's blocks over `view`: where any member track (nested ones too) has a clip,
/// overlapping clips joined into one block.
pub fn folder_blocks(s: &Session, folder: TrackId, view: Range) -> Vec<Range> {
    let mut spans: Vec<Range> = soundcraft_engine::cmd::folder_members(s, folder)
        .into_iter()
        .filter_map(|m| s.track(m))
        .flat_map(|t| t.clips().iter().map(Clip::range))
        .filter(|r| r.overlaps(&view) && !r.is_empty())
        .collect();
    spans.sort_by_key(|r| r.start);
    let mut out: Vec<Range> = Vec::new();
    for r in spans {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// The plain views the track view menu offers (before the plugin parameters).
pub fn view_options(track: &Track) -> Vec<&'static str> {
    let mut opts: Vec<&str> = Vec::new();
    if track.kind.is_midi() {
        opts.extend(["notes", "regions", "blocks"]);
    } else if track.kind == TrackKind::Audio {
        opts.extend(["waveform", "pitch", "spectral", "blocks", "clip_gain", "warp", "playlists"]);
    } else if track.kind.has_playlist() {
        opts.extend(["waveform", "blocks", "clip_gain", "playlists"]);
    }
    opts.extend(["volume", "pan", "mute"]);
    opts
}

fn view_menu(app: &mut SoundApp, ui: &mut Ui, track: &Track) {
    let id = track.id.0;
    for o in view_options(track).into_iter().filter(|o| AutoParam::parse(o).is_none()) {
        if ui.selectable_label(track.view == o, view_label(track, o)).clicked() {
            let _ = app.run("track.view", json!({"track": id, "view": o}));
        }
    }
    ui.separator();
    // The automation it can show instead: the same list as the lane picker.
    let s = app.engine.session_arc();
    let main = AutoParam::parse(&track.view);
    if let Some(p) = crate::auto_lanes::picker(ui, &s, track, &|p| main.as_ref() == Some(p)) {
        let _ = app.run("track.view", json!({"track": id, "view": p.id()}));
    }
}

/// Save Track Preset… and the Load Track Preset submenu (the user's presets, newest first, then
/// Browse…), in a track's context menu (track name in the Edit window, channel name in the Mix
/// window). Loading applies to `selection`, saving reads the track `id`.
pub(crate) fn track_preset_items(app: &mut SoundApp, ui: &mut Ui, id: TrackId, selection: &[u64]) {
    if ui.button("Save Track Preset…").clicked() {
        if app.dialogs.dirs.track_presets.is_some() {
            let name = app.engine.session().track(id).map(|t| t.name.clone()).unwrap_or_default();
            app.dialogs.open = Some(crate::dialogs::Dialog::SaveTrackPreset { track: id, name, chain: false });
        } else {
            // No presets folder: a path, for the clicked track.
            let _ = app.run("edit.select", json!({"tracks": [id.0]}));
            let _ = app.dialogs.open_for_command(&app.engine, "track.save_preset");
        }
        ui.close();
    }
    ui.menu_button("Load Track Preset…", |ui| {
        // Read the folder when the submenu opens, then reuse the list while it stays open.
        let key = egui::Id::new("track_preset_items.list");
        let pass = ui.ctx().cumulative_pass_nr();
        let cached = ui.ctx().data(|d| d.get_temp::<(u64, Vec<crate::user_files::UserFile>)>(key));
        let presets = match cached {
            Some((last, list)) if last.saturating_add(1) >= pass => list,
            _ => crate::user_files::track_presets(&app.dialogs.dirs),
        };
        ui.ctx().data_mut(|d| d.insert_temp(key, (pass, presets.clone())));
        if presets.is_empty() {
            ui.add_enabled(false, egui::Button::new("No saved presets"));
        }
        for p in presets.iter().take(30) {
            if ui.button(p.name.as_str()).clicked() {
                let r = app.run("track.load_preset", json!({"path": p.path.to_string_lossy(), "tracks": selection}));
                app.ui.status = match r {
                    Ok(_) => format!("Loaded track preset {}", p.name),
                    Err(e) => e,
                };
                ui.close();
            }
        }
        ui.separator();
        if ui.button("Browse…").clicked() {
            app.dialogs.open = Some(crate::dialogs::Dialog::load_track_preset(&app.dialogs.dirs, selection.to_vec()));
            ui.close();
        }
    });
}

/// The track menu's Freeze submenu: "Up to <module>" for each module in chain order (freezes
/// this track down to and including it), then "Whole chain" and, while frozen, "Unfreeze" (both
/// for the selection the menu acts on, track by track: one that can't take the action is skipped
/// and named in the status line, the rest are frozen or thawed). The current freeze point is
/// checked. Greyed, saying why, on a track that can't be frozen.
/// Track › Strip: the track's delay, and a stereo track's width and balance (`mix.track_delay`,
/// `mix.width`, `mix.balance`), for the clicked track and the rest of the selection. A drag is
/// one undo step.
fn strip_shape_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, selection: &[u64]) {
    let Some(m) = app.engine.session().track(id).map(|t| t.mixer.clone()) else { return };
    let sr = app.engine.session().sample_rate.as_f64();
    ui.menu_button("Strip", |ui| {
        let mut ms = f64::from(m.delay) * 1000.0 / sr;
        let max_ms = f64::from(soundcraft_model::MAX_TRACK_DELAY) * 1000.0 / sr;
        let resp = ui.add(egui::Slider::new(&mut ms, 0.0..=max_ms.min(250.0)).text("Delay (ms)").max_decimals(2)).on_hover_text(
            "Delays the track before its inserts; delay compensation leaves it in. Type a value for longer delays (up to a second at 192 kHz)",
        );
        if resp.changed() {
            let _ = app.engine.execute_merged("mix.track_delay", &json!({"tracks": selection, "ms": ms}), &format!("track_delay:{}", id.0));
        }
        if resp.drag_stopped() || resp.lost_focus() {
            app.engine.end_merge();
        }
        if m.pan.len() == 2 {
            ui.horizontal(|ui| {
                ui.label("Pans");
                for (link, label, tip) in [
                    (soundcraft_model::PanLink::Off, "Independent", "Each pan moves alone"),
                    (soundcraft_model::PanLink::Link, "Linked", "Moving one pan moves the other by as much"),
                    (soundcraft_model::PanLink::Mirror, "Mirrored", "Moving one pan moves the other by as much the other way"),
                ] {
                    if ui.selectable_label(m.pan_link == link, label).on_hover_text(tip).clicked() {
                        let _ = app.run("mix.pan_link", json!({"tracks": selection, "link": link.id()}));
                    }
                }
            });
            let mut w = m.width;
            let resp =
                ui.add(egui::Slider::new(&mut w, -1.0..=1.0).text("Width")).on_hover_text("1: as it comes · 0: mono · -1: left and right swapped");
            if resp.changed() {
                let _ = app.engine.execute_merged("mix.width", &json!({"tracks": selection, "width": w}), &format!("width:{}", id.0));
            }
            if resp.drag_stopped() || resp.lost_focus() {
                app.engine.end_merge();
            }
            let mut b = m.balance;
            let resp =
                ui.add(egui::Slider::new(&mut b, -1.0..=1.0).text("Balance")).on_hover_text("After the pans: turns down the side it leans away from");
            if resp.changed() {
                let _ = app.engine.execute_merged("mix.balance", &json!({"tracks": selection, "balance": b}), &format!("balance:{}", id.0));
            }
            if resp.drag_stopped() || resp.lost_focus() {
                app.engine.end_merge();
            }
        }
    });
}

/// Track › Copy Settings to Selected: this track's inserts, sends or more onto the other selected
/// tracks (`mix.copy_strip`), one undo step.
fn copy_strip_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, selection: &[u64]) {
    let others: Vec<u64> = selection.iter().copied().filter(|t| *t != id.0).collect();
    ui.add_enabled_ui(!others.is_empty(), |ui| {
        ui.menu_button("Copy Settings to Selected", |ui| {
            for (label, sections) in [
                ("Inserts and Sends", &["inserts", "sends"][..]),
                ("Inserts", &["inserts"][..]),
                ("Sends", &["sends"][..]),
                ("Fader, Pan and Mutes", &["faders", "pan", "mutes"][..]),
                ("Everything but Routing", &["faders", "pan", "mutes", "sends", "inserts", "delay"][..]),
            ] {
                if ui.button(label).clicked() {
                    if let Err(e) = app.run("mix.copy_strip", json!({"from": id.0, "tracks": others, "sections": sections})) {
                        app.ui.status = e;
                    }
                    ui.close();
                }
            }
        });
    })
    .response
    .on_disabled_hover_text("Select the tracks to copy onto as well");
}

fn freeze_submenu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, selection: &[u64]) {
    let Some(track) = app.engine.session().track(id).cloned() else { return };
    let why = soundcraft_engine::cmd::cannot_freeze(&track);
    let fz = track.frozen_audio().copied();
    let run = |app: &mut SoundApp, ui: &Ui, cmd: &str, p: serde_json::Value| {
        if let Err(e) = app.run(cmd, p) {
            app.ui.status = e;
        }
        ui.close();
    };
    // "Whole chain" and "Unfreeze" on the selection, track by track.
    let run_each = |app: &mut SoundApp, ui: &Ui, cmd: &str, mut p: serde_json::Value, verb: &str| {
        let (tracks, skipped) = freeze_targets(app.engine.session(), selection, cmd == "track.unfreeze");
        let mut status = String::new();
        if !tracks.is_empty() {
            p["tracks"] = json!(tracks);
            status = match app.run(cmd, p) {
                // A freeze renders first (`crate::render`): the status line says so meanwhile.
                Ok(v) if v.get("rendering").is_some() => crate::render::RENDERING.into(),
                Ok(_) => format!("{verb} {} track{}", tracks.len(), if tracks.len() == 1 { "" } else { "s" }),
                Err(e) => e,
            };
        }
        if !skipped.is_empty() {
            if status.is_empty() {
                status = format!("{verb} nothing");
            }
            status.push_str(", skipped ");
            status.push_str(&skipped.join("; "));
        }
        if !status.is_empty() {
            app.ui.status = status;
        }
        ui.close();
    };
    let menu = ui.add_enabled_ui(why.is_none(), |ui| {
        ui.menu_button("Freeze", |ui| {
            for ins in &track.mixer.inserts {
                let here = fz.is_some_and(|f| f.upto == Some(ins.id));
                let label = crate::menus::tick_label(ui, &format!("Up to {}", crate::chain_view::tile_name(ins)), here, fz.is_some());
                if ui.button(label).clicked() && !here {
                    run(app, ui, "track.freeze", json!({"tracks": [id.0], "upto": ins.id.0}));
                }
            }
            if !track.mixer.inserts.is_empty() {
                ui.separator();
            }
            let whole = fz.is_some_and(|f| f.upto.is_none());
            if ui.button(crate::menus::tick_label(ui, "Whole chain", whole, fz.is_some())).clicked() && !whole {
                run_each(app, ui, "track.freeze", json!({"freeze": true}), "Froze");
            }
            if fz.is_some() && ui.button(crate::menus::tick_label(ui, "Unfreeze", false, true)).clicked() {
                run_each(app, ui, "track.unfreeze", json!({}), "Unfroze");
            }
        })
    });
    if let Some(why) = why {
        menu.inner.response.on_disabled_hover_text(why);
    }
}

/// The tracks of `selection` that "Whole chain" (or, with `thaw`, "Unfreeze") acts on, and why
/// each of the others is skipped ("`<track>`: <reason>"). A track already frozen whole is left
/// out of a whole-chain freeze silently (nothing to do); one frozen up to a module moves to the
/// whole chain.
fn freeze_targets(s: &Session, selection: &[u64], thaw: bool) -> (Vec<u64>, Vec<String>) {
    let (mut tracks, mut skipped) = (Vec::new(), Vec::new());
    for &t in selection {
        let Some(tr) = s.track(TrackId(t)) else { continue };
        if thaw {
            if tr.frozen_audio().is_some() {
                tracks.push(t);
            } else {
                skipped.push(format!("`{}`: it is not frozen", tr.name));
            }
        } else if let Some(why) = soundcraft_engine::cmd::cannot_freeze_now(tr) {
            skipped.push(format!("`{}`: {why}", tr.name));
        } else if tr.frozen_audio().is_none_or(|f| f.upto.is_some()) {
            tracks.push(t);
        }
    }
    (tracks, skipped)
}

/// While Strip Silence's dialog is open: the parts of the selection on this track it would
/// remove, shaded.
fn draw_strip_preview(app: &SoundApp, ui: &Ui, id: TrackId, tl: Rect, lane: Rect) {
    let Some(p) = crate::dialogs::strip_preview_shown(app, ui.ctx()) else { return };
    let Some((_, keep)) = p.keep.iter().find(|(t, _)| *t == id) else { return };
    let s = app.engine.session();
    let painter = ui.painter().with_clip_rect(lane.intersect(tl));
    let shade = Color32::from_rgba_unmultiplied(0, 0, 0, 140);
    let mut from = p.range.0;
    for &(a, b) in keep.iter().chain(std::iter::once(&(p.range.1, p.range.1))) {
        if a > from {
            let r = Rect::from_x_y_ranges(x_of(s, tl, from)..=x_of(s, tl, a), lane.y_range());
            painter.rect_filled(r, 0.0, shade);
        }
        from = from.max(b);
    }
}

/// The markers placed on track `id`'s lane: a line down the lane and the name at its top.
fn draw_track_markers(app: &SoundApp, ui: &Ui, id: TrackId, tl: Rect, lane: Rect) {
    let s = app.engine.session();
    let painter = ui.painter().with_clip_rect(lane.intersect(tl));
    for m in s.markers.iter().filter(|m| m.track == Some(id)) {
        let x = x_of(s, tl, m.start);
        if x < tl.min.x - 1.0 || x > tl.max.x + 1.0 {
            continue;
        }
        let col = m.color.map_or(Color32::from_rgb(250, 200, 60), |[r, g, b]| Color32::from_rgb(r, g, b));
        painter.line_segment([pos2(x, lane.min.y), pos2(x, lane.max.y)], Stroke::new(1.5, col));
        painter.text(pos2(x + 3.0, lane.min.y + 2.0), Align2::LEFT_TOP, &m.name, regular(10.0), col);
        painter.rect_filled(Rect::from_min_size(pos2(x - 3.0, lane.min.y), vec2(6.0, 6.0)), 1.0, col);
    }
}

/// The track menu's Active/Inactive item for a track that is `inactive` now.
pub fn inactive_label(inactive: bool) -> &'static str {
    if inactive { "Make Active" } else { "Make Inactive" }
}

/// A track's menu (header, name, a Mix strip's name): its commands act on the selection of
/// `window` when it holds the track, else on the track alone.
pub(crate) fn track_context_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, window: crate::MainWindow) {
    let tid = id.0;
    let items: [(&str, &str); 10] = [
        ("Rename...", "ui.rename_track"),
        ("Duplicate...", "track.duplicate"),
        ("Make Inactive", "track.make_inactive"),
        ("Hide", "track.hide"),
        ("Lock Track", "track.lock"),
        ("Delete", "track.delete"),
        ("Split into Mono", "track.split_into_mono"),
        ("Commit...", "track.commit"),
        ("Move to New Folder...", "track.move_to_new_folder"),
        ("Group...", "track.group"),
    ];
    let selection: Vec<u64> = {
        let selected = crate::window_sync::selection_of(app, window);
        if selected.contains(&id) { selected.iter().map(|track| track.0).collect() } else { vec![tid] }
    };
    // A track playing a band musician: that musician's settings panel.
    if let Some(k) = app.engine.session().track(id).and_then(crate::band::musician_of) {
        let tip = "The musician this track plays: player, Energy, feel and instrument plug-in";
        if ui.button("Musician Settings...").on_hover_text(tip).clicked() {
            if let Err(e) = app.run("window.musician", json!({"value": true, "musician": k + 1})) {
                app.ui.status = e;
            }
            ui.close();
        }
        ui.separator();
    }
    let inactive = app.engine.session().track(id).is_some_and(|t| t.inactive);
    let locked = app.engine.session().track(id).is_some_and(|t| t.edit_locked);
    for (label, cmd) in items {
        // Make Inactive reads Make Active on an inactive track, and sets that state on the selection.
        let label = match cmd {
            "track.make_inactive" => inactive_label(inactive),
            "track.lock" if locked => "Unlock Track",
            _ => label,
        };
        if ui.button(label).clicked() {
            if cmd == "track.make_inactive" {
                let _ = app.run(cmd, json!({"tracks": selection, "inactive": !inactive}));
            } else if cmd == "track.lock" {
                let _ = app.run(cmd, json!({"tracks": selection, "value": !locked}));
            } else if cmd == "ui.rename_track" {
                let name = app.engine.session().track(id).map(|t| t.name.clone()).unwrap_or_default();
                app.dialogs.open_rename_track(id, &name);
            } else {
                let _ = app.run(cmd, json!({"tracks": selection}));
            }
        }
        if cmd == "track.commit" {
            // Commit Selection: only the edit selection's range, the source track muting it.
            let sel = app.engine.session().edit.selection;
            if !sel.is_empty() && ui.button("Commit Selection").clicked() {
                let _ = app.run(cmd, json!({"tracks": selection, "start": sel.start, "end": sel.end}));
            }
            freeze_submenu(app, ui, id, &selection);
        }
        if cmd == "track.move_to_new_folder"
            && ui.button("Move to New Basic Folder").on_hover_text("A folder that only organises: no bus, the tracks keep their outputs").clicked()
        {
            let _ = app.run(cmd, json!({"tracks": selection, "routing": false}));
        }
    }
    ml_menu(app, ui, json!({"track": tid}));
    // Lyrics from Transcribe Lyrics: clear them (one undo step).
    if app.engine.session().track(id).is_some_and(soundcraft_model::track_has_lyrics) && ui.button("Clear Lyrics").clicked() {
        let _ = app.run("lyrics.clear", json!({"track": tid}));
    }
    let folders: Vec<(u64, String)> = app
        .engine
        .session()
        .tracks
        .iter()
        .filter(|track| track.is_folder() && !selection.contains(&track.id.0))
        .map(|track| (track.id.0, track.name.clone()))
        .collect();
    if !folders.is_empty() {
        ui.menu_button("Move to Folder", |ui| {
            for (folder, name) in &folders {
                if ui.button(name).clicked() {
                    let _ = app.run("track.move_to_folder", json!({"tracks": selection, "folder": folder}));
                }
            }
        });
    }
    // A VCA master to follow (Pro Tools' VCA assignment), or none.
    let vcas: Vec<(u64, String)> = app
        .engine
        .session()
        .tracks
        .iter()
        .filter(|track| track.kind == soundcraft_model::TrackKind::Vca && !selection.contains(&track.id.0))
        .map(|track| (track.id.0, track.name.clone()))
        .collect();
    if !vcas.is_empty() {
        let current = app.engine.session().track(id).and_then(|t| t.mixer.vca);
        ui.menu_button("VCA", |ui| {
            if ui.add(egui::Button::selectable(current.is_none(), "None")).clicked() {
                let _ = app.run("track.vca", json!({"tracks": selection, "vca": null}));
            }
            for (vca, name) in &vcas {
                if ui.add(egui::Button::selectable(current == Some(*vca), name)).clicked() {
                    let _ = app.run("track.vca", json!({"tracks": selection, "vca": vca}));
                }
            }
        });
    }
    strip_shape_menu(app, ui, id, &selection);
    copy_strip_menu(app, ui, id, &selection);
    if app.engine.session().track(id).is_some_and(|track| track.folder.is_some()) && ui.button("Remove from Folder").clicked() {
        let _ = app.run("track.remove_from_folder", json!({"tracks": selection}));
    }
    if let Some(track) = app.engine.session().track(id).filter(|t| comp_layers::can_comp(t)).cloned() {
        ui.separator();
        comp_layers::track_items(app, ui, &track);
    }
    ui.separator();
    track_preset_items(app, ui, id, &selection);
    ui.separator();
    ui.menu_button("Track Height", |ui| {
        for h in TrackHeight::ALL {
            if ui.button(h.label()).clicked() {
                let own: Vec<TrackId> = selection.iter().map(|&t| TrackId(t)).collect();
                let tracks = height_targets(app.engine.session(), ui.input(|i| i.modifiers), &own);
                let _ = app.run("track.height", json!({"tracks": tracks, "height": h.label()}));
            }
        }
    });
    ui.menu_button("Track Color", |ui| {
        let marked: Vec<[u8; 3]> = app.engine.session().track(id).map(|t| vec![t.color]).unwrap_or_default();
        if let Some(i) = crate::palette_window::palette_grid(ui, &marked, 14.0, false) {
            let _ = app.run("track.color", json!({"tracks": selection, "color": i}));
        }
        if ui.button("Color Palette...").clicked() {
            app.ui.show_color_palette = true;
            ui.close();
        }
    });
}

fn grid_lines(painter: &egui::Painter, s: &Session, tl: Rect, lane: Rect) {
    let t = Tokens::current();
    let view = Range::new(sample_at(s, tl, tl.min.x).max(0), sample_at(s, tl, tl.max.x));
    // Bar lines always; grid lines when enabled and dense enough.
    let bar = GridValue::Note { value: NoteValue::Bar, dotted: false, triplet: false };
    let bar_px = bar.step_samples(view.start, &s.grid_ctx()) as f64 / s.edit.zoom.samples_per_px;
    if bar_px > 6.0 {
        let col = grid_veil(t.bar_line, t.playlist_bg);
        for at in bar.lines(view.start, view.end, &s.grid_ctx(), 600) {
            let x = x_of(s, tl, at);
            painter.line_segment([pos2(x, lane.min.y), pos2(x, lane.max.y)], Stroke::new(1.0, col));
        }
    }
    if s.edit.grid_lines {
        let step_px = s.edit.grid.step_samples(view.start, &s.grid_ctx()) as f64 / s.edit.zoom.samples_per_px;
        if step_px > 7.0 {
            let col = grid_veil(t.grid_line, t.playlist_bg);
            for at in s.edit.grid.lines(view.start, view.end, &s.grid_ctx(), 2000) {
                let x = x_of(s, tl, at);
                painter.line_segment([pos2(x, lane.min.y), pos2(x, lane.max.y)], Stroke::new(1.0, col));
            }
        }
    }
}

pub(crate) fn clip_name_height(s: &Session, lane: Rect) -> f32 {
    if lane.height() >= 40.0 && s.edit.flag("view.clip.name") { 13.0 } else { 0.0 }
}

fn fade_curve_points(fade: soundcraft_model::Fade, fade_in: bool, a: f32, b: f32, body: Rect, pixels_per_point: f32) -> Vec<Pos2> {
    let scale = if pixels_per_point.is_finite() { pixels_per_point.clamp(0.5, 4.0) } else { 1.0 };
    let extent = (b - a).abs().max(body.height().abs()) * scale;
    let extent = if extent.is_finite() { extent.clamp(64.0, 4096.0) } else { 64.0 };
    // Physical-pixel sampling avoids visible corners, even for steep bends.
    // Keep an exact midpoint and cap allocations for extreme zoom/clip sizes.
    let segments = (extent.ceil() as usize).div_ceil(2) * 2;
    (0..=segments)
        .map(|i| {
            let k = i as f32 / segments as f32;
            pos2(a + (b - a) * k, body.max.y - body.height() * fade.gain(if fade_in { k } else { 1.0 - k }))
        })
        .collect()
}

fn fade_control_position(fade: soundcraft_model::Fade, a: f32, b: f32, body: Rect) -> Pos2 {
    let padding = body.height().clamp(0.0, 8.0) * 0.5;
    let y = body.max.y - body.height() * fade.gain(0.5);
    // Keep the whole handle inside the body when a bend approaches an edge.
    pos2((a + b) * 0.5, y.max(body.min.y + padding).min(body.max.y - padding))
}

fn clip_preview_fades(clip: &Clip, gesture: Option<&Gesture>) -> (soundcraft_model::Fade, soundcraft_model::Fade) {
    let (mut fade_in, mut fade_out) = (clip.fade_in, clip.fade_out);
    match gesture {
        Some(Gesture::Fade { clip: id, fade_in: side, to, .. }) if *id == clip.id => {
            if let Some(fade) = fade_drag_preview(clip, *side, *to) {
                if *side {
                    fade_in = fade;
                } else {
                    fade_out = fade;
                }
            }
        }
        Some(Gesture::FadeCurve { clip: id, fade_in: side, curvature, .. }) if *id == clip.id => {
            if *side {
                fade_in.curvature = *curvature;
            } else {
                fade_out.curvature = *curvature;
            }
        }
        _ => {}
    }
    (fade_in, fade_out)
}

/// The take `track` is recording, drawn in red as it grows, as in Pro Tools.
fn draw_live_take(app: &SoundApp, painter: &egui::Painter, s: &Session, track: &Track, tl: Rect, lane: Rect) {
    let Some(rec) = &app.recorder else { return };
    let Some(take) = rec.live_take(track.id) else { return };
    let block_len = soundcraft_playback::record::LIVE_BLOCK as f64 * s.sample_rate.as_f64() / f64::from(rec.sample_rate.max(1));
    let len = soundcraft_time::to_samples(take.first().map_or(0, Vec::len) as f64 * block_len);
    let sel = s.edit.selection;
    // As the take will be placed: from its plan (its exact start and record offset), once made.
    let (start, pass, latency) = match &app.take_plan {
        Some(p) => {
            let (start, latency) = p.placement();
            (start, p.pass, latency)
        }
        None if s.edit.loop_record && !sel.is_empty() => (sel.start, Some(sel.len()), 0),
        None => (app.record_start, None, 0),
    };
    // A take armed during the recording starts where it was armed.
    let late = app.take_plan.as_ref().and_then(|p| p.takes.iter().rev().find(|t| t.track == track.id)).and_then(|t| t.late).unwrap_or(0);
    let Some((origin, span)) = soundcraft_engine::io::live_span(start.saturating_add(late), pass, app.punch, len, latency) else { return };
    let r = Rect::from_min_max(pos2(x_of(s, tl, span.start), lane.min.y + 1.0), pos2(x_of(s, tl, span.end), lane.max.y - 1.0));
    let t = Tokens::current();
    let (body, _, wave) = clip_colors([t.rec.r(), t.rec.g(), t.rec.b()], false);
    painter.rect(r, CornerRadius::same(2), body, Stroke::new(1.0, Color32::from_rgb(10, 10, 10)), StrokeKind::Inside);
    if track.view != "blocks" {
        crate::waveform::draw_live(&painter.with_clip_rect(r.intersect(lane)), s, tl, origin as f64, block_len, &take, r, wave);
    }
}

/// The translucent white or black that turns `bg` into `line`, so grid lines also show over clips.
fn grid_veil(line: Color32, bg: Color32) -> Color32 {
    let level = |c: Color32| (f32::from(c.r()) + f32::from(c.g()) + f32::from(c.b())) / 3.0;
    let (l, b) = (level(line), level(bg));
    if l > b {
        Color32::from_white_alpha(((l - b) / (255.0 - b) * 255.0).round() as u8)
    } else {
        Color32::from_black_alpha(((b - l) / b.max(1.0) * 255.0).round() as u8)
    }
}

/// How a clip is drawn: as itself, dimmed under an automation lane, or as the live preview of a
/// drag or trim (no handles, badges or tooltips; a spectral track's preview is a waveform, so a
/// moving clip never asks for new analysis).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipLook {
    Plain,
    Dim,
    Preview,
}

fn draw_clip(app: &SoundApp, painter: &egui::Painter, s: &Session, track: &Track, clip: &Clip, tl: Rect, lane: Rect, look: ClipLook) {
    let dim = look == ClipLook::Dim;
    // Handles, badges and hover tips belong to the clip where it is, not to a preview of it.
    let quiet = look != ClipLook::Plain;
    let x0 = x_of(s, tl, clip.start);
    let x1 = x_of(s, tl, clip.end()).max(x0 + 1.0);
    let r = Rect::from_min_max(pos2(x0, lane.min.y + 1.0), pos2(x1, lane.max.y - 1.0));
    let selected = s.edit.selected_clips.contains(&clip.id)
        || (s.edit.selected_tracks.contains(&track.id)
            && !s.edit.selection.is_empty()
            && s.edit.selection.start <= clip.start
            && s.edit.selection.end >= clip.end());
    // A comp segment is coloured and named by the take it came from.
    let take = if clip.from_layer.is_some() && track.playlist().is_some_and(|p| p.clip(clip.id).is_some()) {
        comp_layers::segment_take(track, clip)
    } else {
        None
    };
    let color = clip.color.or(take.map(|t| t.0)).unwrap_or(track.color);
    let (mut body, bar, mut wave) = clip_colors(color, selected);
    if clip.muted || dim {
        body = body.gamma_multiply(0.45);
        wave = Color32::from_rgb(70, 70, 70);
    }
    let body = if s.edit.flag("view.clip.transparency") { body.gamma_multiply(0.55) } else { body };
    if crate::vocal_track::line_shown(s, track, clip) {
        wave = wave.gamma_multiply(0.35);
    }
    painter.rect(r, CornerRadius::same(2), body, Stroke::new(1.0, Color32::from_rgb(10, 10, 10)), StrokeKind::Inside);
    let name_h = clip_name_height(s, lane);
    if name_h > 0.0 {
        let nb = Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + name_h));
        painter.rect_filled(nb, CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 }, if clip.muted { Color32::from_rgb(70, 70, 70) } else { bar });
        let name_clip = nb.intersect(lane);
        painter.with_clip_rect(name_clip).text(
            pos2(nb.min.x.max(lane.min.x) + 4.0, nb.center().y),
            Align2::LEFT_CENTER,
            take.map_or(clip.name.as_str(), |t| t.1),
            bold(10.5),
            if clip.muted { Color32::from_rgb(12, 12, 12) } else { crate::theme::clip_name_ink(bar) },
        );
    }
    let body_r = Rect::from_min_max(pos2(r.min.x, r.min.y + name_h), r.max);
    let vis = body_r.intersect(lane);
    // The waveform and fade curve share the same temporary envelope every frame.
    let (fade_in, fade_out) = clip_preview_fades(clip, app.gesture.as_ref().filter(|_| !quiet));
    match &clip.content {
        _ if track.view == "blocks" => {}
        ClipContent::Audio { source, .. } => {
            if let Some(audio) = s.pool.get(*source) {
                if vis.width() > 0.0 && vis.height() > 2.0 {
                    // Drawn with the fades being dragged, so the waveform follows them before release.
                    let preview;
                    let shown = if (fade_in, fade_out) == (clip.fade_in, clip.fade_out) {
                        clip
                    } else {
                        preview = Clip { fade_in, fade_out, ..clip.clone() };
                        &preview
                    };
                    if track.view == "spectral" && look != ClipLook::Preview {
                        let pass = painter.ctx().cumulative_pass_nr();
                        crate::spectral::draw(&painter.with_clip_rect(vis), s, tl, shown, audio, pass, body_r);
                        if crate::spectral::pending() {
                            painter.ctx().request_repaint();
                        }
                    } else {
                        crate::waveform::draw(&painter.with_clip_rect(vis), s, tl, shown, audio, track.channels(), body_r, wave);
                        let n = track.channels().min(audio.peaks.len()).max(1);
                        for k in 1..n {
                            let y = body_r.min.y + body_r.height() / n as f32 * k as f32;
                            painter.line_segment([pos2(vis.min.x, y), pos2(vis.max.x, y)], Stroke::new(1.0, body.gamma_multiply(0.7)));
                        }
                    }
                }
            } else if s.live_stretch.contains_key(source) {
                // Heard through the real-time stretcher while its render is made.
                painter.text(body_r.center(), Align2::CENTER_CENTER, "stretching…", regular(10.0), body.gamma_multiply(1.6));
            } else {
                painter.text(body_r.center(), Align2::CENTER_CENTER, "media offline", regular(10.0), Color32::from_rgb(220, 120, 120));
            }
        }
        ClipContent::Video { .. } => {} // thumbnails: video_track::draw_lane
        ClipContent::Midi { sequence } => {
            let p = painter.with_clip_rect(vis);
            let picked =
                |i: usize| app.midi.clip == Some(clip.id) && app.midi.selected.contains(&i) && crate::track_notes::edits_notes(track, s.edit.tool);
            for (i, r) in crate::track_notes::note_rects(s, clip, tl, body_r) {
                if r.max.x < vis.min.x || r.min.x > vis.max.x {
                    continue;
                }
                let Some(n) = sequence.notes.get(i) else { continue };
                let vcol = if crate::theme::is_light() {
                    Color32::from_rgb(20, 20 + n.velocity, 40)
                } else {
                    wave.gamma_multiply(0.5 + f32::from(n.velocity) / 254.0)
                };
                p.rect_filled(r, 1.0, if selected { Color32::from_rgb(16, 16, 16) } else { vcol });
                if picked(i) {
                    p.rect_stroke(r, 1.0, Stroke::new(1.0, Color32::from_rgb(250, 250, 250)), StrokeKind::Outside);
                }
            }
        }
    }
    let prev = crossfade_partner(track, clip);
    if !quiet
        && s.edit.flag("waveform.overlapped_crossfades")
        && track.view != "blocks"
        && let Some(prev) = prev
        && let ClipContent::Audio { source, .. } = &prev.content
        && let Some(audio) = s.pool.get(*source)
    {
        let xf = Rect::from_min_max(pos2(x0, body_r.min.y), pos2(x_of(s, tl, prev.end()).min(x1), body_r.max.y)).intersect(vis);
        let tail = if prev.muted || dim {
            Color32::from_rgb(70, 70, 70)
        } else {
            clip_colors(prev.color.unwrap_or(track.color), false).2.gamma_multiply(0.6)
        };
        crate::waveform::draw(&painter.with_clip_rect(xf), s, tl, prev, audio, track.channels(), body_r, tail);
    }
    // Clip gain line.
    let gain_dragged = matches!(app.gesture, Some(Gesture::ClipGain { clip: id, .. }) if id == clip.id);
    let show_gain =
        gain_dragged || (s.edit.flag("view.clip.gain_line") && (!clip.gain_env.is_empty() || clip.gain_db.abs() > 0.01 || track.view == "clip_gain"));
    if show_gain && body_r.height() > 12.0 {
        let gy = |db: f32| gain_y(db, body_r.min.y, body_r.max.y);
        let col = Color32::from_rgba_unmultiplied(255, 255, 255, 170);
        if clip.gain_env.is_empty() {
            painter.line_segment([pos2(x0, gy(clip.gain_db)), pos2(x1, gy(clip.gain_db))], Stroke::new(1.0, col));
        } else {
            let mut pts = vec![pos2(x0, gy(clip.gain_db + clip.gain_env.first().map_or(0.0, |p| p.1)))];
            for (o, db) in &clip.gain_env {
                let p = pos2(x_of(s, tl, clip.start + o), gy(clip.gain_db + db));
                pts.push(p);
                painter.circle_filled(p, 2.5, col);
            }
            pts.push(pos2(x1, gy(clip.gain_db + clip.gain_env.last().map_or(0.0, |p| p.1))));
            painter.add(Shape::line(pts, Stroke::new(1.0, col)));
        }
    }
    // Warp markers, on a track showing Warp (and the one being dragged where it will go).
    if track.view == "warp" && body_r.height() > 8.0 {
        let dragged = match app.gesture {
            Some(Gesture::WarpMarker { clip: c, index, to }) if c == clip.id => Some((index, to)),
            _ => None,
        };
        let col = Color32::from_rgb(255, 196, 64);
        for (i, at) in warp_positions(s, clip).into_iter().enumerate() {
            let at = dragged.filter(|d| d.0 == i).map_or(at, |d| d.1);
            let x = x_of(s, tl, at);
            if x < x0 - 1.0 || x > x1 + 1.0 || !vis.x_range().contains(x) {
                continue;
            }
            painter.line_segment([pos2(x, body_r.min.y), pos2(x, body_r.max.y)], Stroke::new(1.0, col));
            let y = body_r.min.y;
            painter.add(Shape::convex_polygon(vec![pos2(x - 4.0, y), pos2(x + 4.0, y), pos2(x, y + 6.0)], col, Stroke::NONE));
        }
    }
    if !quiet && let (Some(b), Some(text)) = (clean_badge(s, tl, lane, clip), clean_badge_text(s, clip)) {
        let on = clip.clean_alt().is_some_and(|k| !k.bypass);
        let fill = if s.clean_missing(clip) {
            Color32::from_rgba_unmultiplied(200, 120, 20, 230)
        } else if on {
            Color32::from_rgba_unmultiplied(40, 150, 120, 220)
        } else {
            Color32::from_rgba_unmultiplied(60, 60, 64, 220)
        };
        painter.rect(b, 2.0, fill, Stroke::new(1.0, Color32::from_rgb(12, 12, 12)), StrokeKind::Inside);
        painter.text(b.center(), Align2::CENTER_CENTER, text, bold(8.5), Color32::from_rgb(240, 240, 240));
    }
    // The pitch view paints the badge over its line instead (`track_row`).
    if !quiet
        && track.view != "pitch"
        && let Some((b, text)) = crate::vocal_track::tuned_badge(painter.ctx(), s, tl, lane, clip)
    {
        crate::vocal_track::paint_badge(painter, b, text);
    }
    if !quiet && let Some(icon) = clip_gain_icon(s, tl, lane, clip) {
        let col = Color32::from_rgba_unmultiplied(255, 255, 255, 200);
        painter.line_segment([pos2(icon.center().x, icon.min.y), pos2(icon.center().x, icon.max.y)], Stroke::new(1.0, col));
        painter.rect_filled(Rect::from_center_size(pos2(icon.center().x, icon.center().y + 2.0), vec2(icon.width(), 3.0)), 1.0, col);
        painter.text(pos2(icon.max.x + 3.0, icon.center().y), Align2::LEFT_CENTER, format!("{:+.1} dB", clip.gain_db), regular(9.5), col);
    }
    if !quiet && let Some(hr) = clip_gain_handle(s, tl, lane, track, clip) {
        let text_col = Color32::from_rgb(12, 12, 12);
        painter.rect(hr, 1.0, body, Stroke::new(1.0, text_col), StrokeKind::Inside);
        painter.line_segment([pos2(hr.min.x + 2.0, hr.center().y), pos2(hr.max.x - 2.0, hr.center().y)], Stroke::new(1.5, text_col));
    }
    let fade_col = Color32::from_rgba_unmultiplied(255, 255, 255, 90);
    for (side, fade) in [(true, fade_in), (false, fade_out)] {
        if fade.len <= 0 {
            continue;
        }
        let (a, b) =
            if side { (x0, x_of(s, tl, clip.start.saturating_add(fade.len))) } else { (x_of(s, tl, clip.end().saturating_sub(fade.len)), x1) };
        let pts = fade_curve_points(fade, side, a, b, body_r, painter.ctx().pixels_per_point());
        painter.with_clip_rect(vis).add(Shape::line(pts, Stroke::new(1.2, fade_col)));
        let midpoint = fade_control_position(fade, a, b, body_r);
        let active = matches!(app.gesture, Some(Gesture::FadeCurve { clip: id, fade_in, .. }) if id == clip.id && fade_in == side);
        let hovered = painter.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|p| near_fade_midpoint(p, midpoint));
        if !quiet && s.edit.tool == Tool::Smart && AutoParam::parse(&track.view).is_none() && b - a >= 32.0 && vis.contains(midpoint) {
            let col = Color32::from_rgba_unmultiplied(255, 255, 255, if active || hovered { 230 } else { 200 });
            painter.with_clip_rect(vis).circle(midpoint, 3.5, body, Stroke::new(1.0, col));
        }
    }
    // The fade-out of the clip this one crossfades with, drawn over the overlap.
    if let Some(c) = prev.filter(|c| !quiet && c.fade_out.len > 0) {
        let (a, b) = (x_of(s, tl, c.end().saturating_sub(c.fade_out.len)), x_of(s, tl, c.end()));
        let pts = fade_curve_points(c.fade_out, false, a, b, body_r, painter.ctx().pixels_per_point());
        painter.with_clip_rect(vis).add(Shape::line(pts, Stroke::new(1.2, fade_col)));
    }
    // Optional clip overlays (View › Clip).
    let ov = Color32::from_rgb(16, 16, 16);
    if s.edit.flag("view.clip.rating") && clip.rating > 0 && name_h > 0.0 {
        painter.text(pos2(r.max.x - 18.0, r.min.y + 7.0), Align2::RIGHT_CENTER, "★".repeat(usize::from(clip.rating.min(5))), regular(9.0), ov);
    }
    // Clip Notes: a mark in the name bar, and the notes beside the pointer while it rests there.
    if !quiet && !clip.notes.is_empty() && name_h > 0.0 {
        let mark = Rect::from_center_size(pos2(r.max.x - 8.0, r.min.y + 7.0), vec2(12.0, 12.0));
        painter.text(mark.center(), Align2::CENTER_CENTER, "✎", regular(10.0), ov);
        let ctx = painter.ctx();
        if ctx.pointer_hover_pos().is_some_and(|p| mark.contains(p) && painter.clip_rect().contains(p)) {
            let id = egui::Id::new(("clip_notes_tip", clip.id.0));
            egui::Tooltip::always_open(ctx.clone(), painter.layer_id(), id, mark).show(|ui| {
                ui.set_max_width(320.0);
                ui.label(clip.notes.as_str());
            });
        }
    }
    if s.edit.flag("view.clip.sync_point") && clip.sync_point > 0 {
        let x = x_of(s, tl, clip.start + clip.sync_point);
        painter.add(Shape::convex_polygon(
            vec![pos2(x - 4.0, r.max.y - 1.0), pos2(x + 4.0, r.max.y - 1.0), pos2(x, r.max.y - 7.0)],
            Color32::WHITE,
            Stroke::NONE,
        ));
        painter.line_segment([pos2(x, r.min.y + name_h), pos2(x, r.max.y)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 90)));
    }
    let time_text = if s.edit.flag("view.clip.time.current") {
        Some(s.format_position(clip.start, s.edit.main_counter))
    } else if s.edit.flag("view.clip.time.original") || s.edit.flag("view.clip.time.user") {
        clip.source().and_then(|src| s.source(src)).map(|src| {
            format_position(
                i64::try_from(src.time_reference).unwrap_or(0).saturating_add(clip.source_offset()).saturating_sub(s.timecode_start),
                TimeFormat::Timecode,
                s.sample_rate,
                &s.tempo,
                s.frame_rate,
                0,
                0,
            )
        })
    } else {
        None
    };
    if let Some(tt) = time_text
        && r.height() > 30.0
    {
        painter.with_clip_rect(r.intersect(lane)).text(pos2(r.min.x.max(lane.min.x) + 4.0, r.max.y - 7.0), Align2::LEFT_CENTER, tt, regular(9.0), ov);
    }
    if s.edit.flag("view.clip.effects_status") && !clip.effects.is_empty() {
        painter.text(pos2(r.max.x - 6.0, r.max.y - 7.0), Align2::RIGHT_CENTER, "FX", bold(9.0), Color32::from_rgb(250, 230, 120));
    }
    if !quiet && s.edit.flag("view.clip.overlap_shadows") {
        // Shade where a later clip covers this one (crossfades and layered edits).
        for o in track.clips() {
            if o.id != clip.id && o.start > clip.start && o.start < clip.end() {
                let x0 = x_of(s, tl, o.start);
                let x1 = x_of(s, tl, clip.end().min(o.end()));
                painter.rect_filled(Rect::from_min_max(pos2(x0, r.min.y), pos2(x1, r.max.y)), 0.0, Color32::from_black_alpha(70));
            }
        }
    }
    if clip.edit_locked || clip.time_locked {
        painter.text(pos2(r.max.x - 10.0, r.min.y + 7.0), Align2::CENTER_CENTER, "🔒", regular(9.0), Color32::WHITE);
    }
    // A shared MIDI clip: its copies change with it.
    if clip.shared.is_some() {
        painter.text(pos2(r.max.x - 22.0, r.min.y + 7.0), Align2::CENTER_CENTER, "=", bold(10.0), Color32::WHITE);
    }
    let _ = app;
}

/// The earlier clip of a crossfade pair: the one before `clip` in its playlist, overlapping its start.
fn crossfade_partner<'a>(track: &'a Track, clip: &Clip) -> Option<&'a Clip> {
    let (p, i) = track.playlists.iter().find_map(|p| {
        let i = p.clips.partition_point(|c| c.start < clip.start);
        p.clips.get(i).is_some_and(|c| c.id == clip.id).then_some((p, i))
    })?;
    p.clips.get(i.checked_sub(1)?).filter(|c| c.end() > clip.start)
}

/// `selected`: the times of the lane's selected breakpoints (drawn filled with the accent).
fn draw_automation(painter: &egui::Painter, s: &Session, track: &Track, p: &AutoParam, tl: Rect, lane: Rect, selected: &[Samples]) {
    let t = Tokens::current();
    let range = lane_range(track, p);
    let def = match p {
        AutoParam::Volume => track.mixer.volume_db,
        AutoParam::Pan(i) => track.mixer.pan.get(usize::from(*i)).copied().unwrap_or(0.0),
        _ => 0.0,
    };
    let yv = |v: f32| auto_y(lane, range, v);
    let lanes = track.lane(p);
    let pts: Vec<(f32, f32)> = match lanes {
        Some(l) if !l.points.is_empty() => {
            let mut v: Vec<(f32, f32)> = Vec::new();
            v.push((lane.min.x, yv(l.value_at(sample_at(s, tl, lane.min.x), def))));
            for (i, pt) in l.points.iter().enumerate() {
                let x = x_of(s, tl, pt.at);
                if x > lane.min.x && x < lane.max.x {
                    v.push((x, yv(pt.value)));
                }
                // A bowed segment is sampled every few pixels across its visible part.
                if pt.curve.abs() > CURVE_EPSILON
                    && let Some(next) = l.points.get(i + 1)
                    && next.at > pt.at
                {
                    let x1 = x_of(s, tl, next.at);
                    let (a, b) = (x.max(lane.min.x), x1.min(lane.max.x));
                    let mut sx = (a / 3.0).ceil() * 3.0;
                    while sx < b {
                        if sx > x {
                            let tt = (sx - x) / (x1 - x).max(1e-3);
                            v.push((sx, yv(pt.value + (next.value - pt.value) * curve_shape(pt.curve, tt))));
                        }
                        sx += 3.0;
                    }
                }
            }
            v.push((lane.max.x, yv(l.value_at(sample_at(s, tl, lane.max.x), def))));
            v
        }
        _ => vec![(lane.min.x, yv(def)), (lane.max.x, yv(def))],
    };
    let line: Vec<Pos2> = pts.iter().map(|(x, y)| pos2(*x, *y)).collect();
    painter.add(Shape::line(line, Stroke::new(1.5, t.automation_line)));
    // Automation inside clips: over each clip with a lane for `p`, the lane as it plays there.
    for c in clip_automation_lines(s, track, p, tl, lane) {
        painter.rect_filled(Rect::from_x_y_ranges(c.x0..=c.x1, lane.y_range()), 0.0, t.accent.gamma_multiply(0.08));
        painter.add(Shape::line(c.line, Stroke::new(2.0, t.accent)));
        for pt in c.points {
            painter.circle(pt, 3.0, Color32::from_rgb(40, 40, 40), Stroke::new(1.5, t.accent));
        }
    }
    // Segment midpoint handles: drag up or down to bend, double-click to straighten.
    let hover = painter.ctx().input(|i| i.pointer.hover_pos());
    for (mid, _) in segment_handles(s, tl, lane, track, p) {
        if lane.contains(mid) {
            let near = hover.is_some_and(|h| h.distance(mid) <= 6.0);
            let (r, col) = if near { (3.5, Color32::WHITE) } else { (2.0, t.automation_line.gamma_multiply(0.8)) };
            painter.circle(mid, r, Color32::from_rgb(40, 40, 40), Stroke::new(1.0, col));
        }
    }
    if let Some(l) = lanes {
        for pt in &l.points {
            let x = x_of(s, tl, pt.at);
            if x > lane.min.x - 4.0 && x < lane.max.x + 4.0 {
                if selected.contains(&pt.at) {
                    painter.circle(pos2(x, yv(pt.value)), 4.0, t.accent, Stroke::new(1.5, Color32::WHITE));
                } else {
                    painter.circle(pos2(x, yv(pt.value)), 3.0, Color32::from_rgb(40, 40, 40), Stroke::new(1.5, t.automation_line));
                }
            }
        }
    }
    painter.text(pos2(lane.min.x + 6.0, lane.min.y + 9.0), Align2::LEFT_CENTER, param_label(track, p), regular(10.0), t.text_dim);
}

/// One clip's automation for a lane, as drawn over the clip: its span on screen, the lane as it
/// plays there (the clip's points; a dB lane adds to the track's: `Track::played`) and the
/// clip's own points on that line.
struct ClipAutoLine {
    x0: f32,
    x1: f32,
    line: Vec<Pos2>,
    points: Vec<Pos2>,
}

/// The clips of `track` with automation of their own for `p` that show in `lane` (muted clips
/// play none, so show none).
fn clip_automation_lines(s: &Session, track: &Track, p: &AutoParam, tl: Rect, lane: Rect) -> Vec<ClipAutoLine> {
    let Some(played) = track.played.iter().find(|l| &l.param == p) else { return Vec::new() };
    let range = lane_range(track, p);
    let def = p.range().2;
    let yv = |at: Samples| auto_y(lane, range, played.value_at(at, def));
    let mut out = Vec::new();
    for c in track.clips().iter().filter(|c| !c.muted) {
        let Some(cl) = c.automation.iter().find(|l| &l.param == p && !l.points.is_empty()) else { continue };
        let (x0, x1) = (x_of(s, tl, c.start).max(lane.min.x), x_of(s, tl, c.end()).min(lane.max.x));
        if x1 <= x0 {
            continue;
        }
        let mut line = Vec::new();
        let mut x = x0;
        while x < x1 {
            line.push(pos2(x, yv(sample_at(s, tl, x))));
            x += 3.0;
        }
        line.push(pos2(x1, yv(sample_at(s, tl, x1).min(c.end().saturating_sub(1)))));
        let points = cl
            .points
            .iter()
            .map(|pt| c.start.saturating_add(pt.at))
            .filter(|at| *at >= c.start && *at < c.end())
            .map(|at| pos2(x_of(s, tl, at), yv(at)))
            .filter(|q| q.x >= lane.min.x - 4.0 && q.x <= lane.max.x + 4.0)
            .collect();
        out.push(ClipAutoLine { x0, x1, line, points });
    }
    out
}

/// The clip's own automation point under `pos` (within 6 points) in a lane showing `p`: the clip
/// and the point's time from the clip's start. Found where [`clip_automation_lines`] draws it.
fn clip_point_at(s: &Session, tl: Rect, lane: Rect, track: &Track, p: &AutoParam, pos: Pos2) -> Option<(ClipId, Samples)> {
    let played = track.played.iter().find(|l| &l.param == p)?;
    let (range, def) = (lane_range(track, p), p.range().2);
    track
        .clips()
        .iter()
        .filter(|c| !c.muted)
        .flat_map(|c| c.automation.iter().filter(|l| &l.param == p).flat_map(move |l| l.points.iter().map(move |q| (c, q.at))))
        .filter(|(c, off)| (0..c.length).contains(off))
        .map(|(c, off)| {
            let at = c.start.saturating_add(off);
            (c.id, off, pos2(x_of(s, tl, at), auto_y(lane, range, played.value_at(at, def))).distance(pos))
        })
        .filter(|(_, _, d)| *d <= 6.0)
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(c, off, _)| (c, off))
}

/// The clip at `at` with a lane of its own for `p`: a point added there by mouse goes on it.
fn clip_lane_at<'a>(track: &'a Track, p: &AutoParam, at: Samples) -> Option<&'a Clip> {
    track
        .clips()
        .iter()
        .rev()
        .filter(|c| !c.muted && c.start <= at && at < c.end())
        .find(|c| c.automation.iter().any(|l| &l.param == p && !l.points.is_empty()))
}

/// What a clip point stores for the value `v` the pointer shows at `at`: on a dB lane the clip's
/// points add to the track's lane, so the point is the difference.
fn clip_point_value(track: &Track, p: &AutoParam, at: Samples, v: f32) -> f32 {
    if soundcraft_model::clip_automation::adds(p) {
        let def = p.range().2;
        v - track.lane(p).map_or(def, |l| l.value_at(at, def))
    } else {
        v
    }
}

/// Adds a point where the pointer is on a lane showing `param`: on the clip's own lane when the
/// clip there has one for it, otherwise on the track's.
fn add_lane_point(app: &mut SoundApp, track: &Track, param: &AutoParam, at: Samples, value: f32) {
    let pid = automation_id(param);
    let _ = match clip_lane_at(track, param, at) {
        Some(c) => app.run(
            "clip.automation_point",
            json!({"clip": c.id.0, "param": pid, "at": at - c.start, "value": clip_point_value(track, param, at, value)}),
        ),
        None => app.run("automation.set_point", json!({"track": track.id.0, "param": pid, "at": at, "value": value})),
    };
}

fn t_accent_fill() -> Color32 {
    Tokens::current().accent.gamma_multiply(0.25)
}

/// The breakpoints of a lane inside a screen rectangle.
fn points_in_band(s: &Session, tl: Rect, lane: Rect, track: &Track, p: &AutoParam, band: Rect) -> Vec<Samples> {
    let range = lane_range(track, p);
    track
        .lane(p)
        .map(|l| l.points.iter().filter(|pt| band.contains(pos2(x_of(s, tl, pt.at), auto_y(lane, range, pt.value)))).map(|pt| pt.at).collect())
        .unwrap_or_default()
}

/// The values an automation lane spans, bottom to top.
pub(crate) fn lane_range(track: &Track, p: &AutoParam) -> (f32, f32) {
    if matches!(p, AutoParam::Volume | AutoParam::SendLevel(_)) {
        (-60.0, 12.0)
    } else if *p == AutoParam::Trim {
        (-24.0, 24.0)
    } else if matches!(p, AutoParam::Plugin { .. }) {
        plugin_range(track, p)
    } else {
        let (lo, hi, _) = p.range();
        (lo, hi)
    }
}

fn auto_y(lane: Rect, (lo, hi): (f32, f32), v: f32) -> f32 {
    let k = ((v.clamp(lo, hi) - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0);
    lane.max.y - 4.0 - k * (lane.height() - 8.0)
}

fn auto_value(lane: Rect, (lo, hi): (f32, f32), y: f32) -> f32 {
    let k = ((lane.max.y - 4.0 - y) / (lane.height() - 8.0)).clamp(0.0, 1.0);
    lo + (hi - lo) * k
}

/// The automation a track's lane draws: its view's, or volume on the tracks that always show it.
fn shown_automation(track: &Track) -> Option<AutoParam> {
    AutoParam::parse(&track.view).or_else(|| matches!(track.kind, TrackKind::Master | TrackKind::Aux | TrackKind::Vca).then_some(AutoParam::Volume))
}

/// Each segment's midpoint handle (on the curve, halfway in time) and the segment's first point,
/// for segments at least 24 px wide.
fn segment_handles(s: &Session, tl: Rect, lane: Rect, track: &Track, p: &AutoParam) -> Vec<(Pos2, Samples)> {
    let range = lane_range(track, p);
    let Some(l) = track.lane(p) else { return Vec::new() };
    l.points
        .windows(2)
        .filter_map(|w| {
            let (a, b) = (w.first()?, w.get(1)?);
            let (x0, x1) = (x_of(s, tl, a.at), x_of(s, tl, b.at));
            if x1 - x0 < 24.0 || x1 < lane.min.x || x0 > lane.max.x {
                return None;
            }
            let v = a.value + (b.value - a.value) * curve_shape(a.curve, 0.5);
            Some((pos2((x0 + x1) * 0.5, auto_y(lane, range, v)), a.at))
        })
        .collect()
}

/// The segment whose midpoint handle is under `pos`: its first point's time and whether it rises.
fn segment_handle_at(s: &Session, tl: Rect, lane: Rect, track: &Track, p: &AutoParam, pos: Pos2) -> Option<(Samples, bool)> {
    let (_, at) = segment_handles(s, tl, lane, track, p)
        .into_iter()
        .filter(|(m, _)| m.distance(pos) <= 6.0)
        .min_by(|a, b| a.0.distance(pos).total_cmp(&b.0.distance(pos)))?;
    let l = track.lane(p)?;
    let i = l.points.iter().position(|x| x.at == at)?;
    let rising = l.points.get(i + 1).is_some_and(|b| b.value >= l.points.get(i).map_or(0.0, |a| a.value));
    Some((at, rising))
}

/// The curve a midpoint drag sets: a lane's half height bows it fully; upward always bows the
/// curve upward.
fn curve_drag_value(start: f32, rising: bool, origin_y: f32, y: f32, lane_h: f32) -> f32 {
    let up = (origin_y - y) / (lane_h * 0.5).max(1.0);
    (if rising { start - up } else { start + up }).clamp(-1.0, 1.0)
}

/// The drawn breakpoint nearest `pos`, within grabbing distance.
fn breakpoint_at(s: &Session, tl: Rect, lane: Rect, track: &Track, p: &AutoParam, pos: Pos2) -> Option<Samples> {
    let range = lane_range(track, p);
    let dist = |at: Samples, v: f32| pos2(x_of(s, tl, at), auto_y(lane, range, v)).distance(pos);
    track
        .lane(p)?
        .points
        .iter()
        .map(|pt| (pt.at, dist(pt.at, pt.value)))
        .filter(|(_, d)| *d <= 6.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(at, _)| at)
}

fn plugin_range(track: &Track, p: &AutoParam) -> (f32, f32) {
    if let AutoParam::Plugin { module, param } = p
        && let Some(ins) = track.module_or_instrument(*module)
        && let Some(info) = crate::mix_window::plugin_info(&ins.plugin)
        && let Some(pi) = info.param(soundcraft_model::split_channel_param(param).map_or(param.as_str(), |(_, own)| own))
    {
        return (pi.min, pi.max);
    }
    (0.0, 1.0)
}

// ---- interaction -----------------------------------------------------------------------------

/// `at` on the grid when the edit mode or Snap to Grid asks for it.
pub fn snap(s: &Session, at: Samples) -> Samples {
    let on = s.edit.edit_mode.is_grid() || s.edit.flag(ops::SNAP_TO_GRID);
    let gridded = if on { s.edit.grid.snap(at, &s.grid_ctx()) } else { at };
    ops::snap_point(s, at, gridded, magnet_reach(s), None, &[])
}

/// [`snap`] for an edit point on `track`: also to the zero crossing of its audio when asked.
/// The join nearest `x` (within 8 points) where one clip on `track` ends as another starts or
/// overlaps it: the sample the Smart Tool's crossfade centres on.
fn crossfade_join_near(s: &Session, tl: Rect, track: &Track, x: f32) -> Option<Samples> {
    let clips = track.clips();
    clips
        .iter()
        .filter(|c| c.is_audio())
        .filter_map(|c| {
            let d = clips.iter().find(|d| d.id != c.id && d.is_audio() && d.start <= c.end() && d.start > c.start && d.end() > c.end())?;
            Some(c.end().saturating_add(d.start) / 2)
        })
        .map(|edge| (edge, (x_of(s, tl, edge) - x).abs()))
        .filter(|(_, dx)| *dx < 8.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(edge, _)| edge)
}

/// Separation grab (Pro Tools' Separation Grabber): a Grabber drag that starts inside a range
/// selection on one of its tracks, over a clip the range cuts into, separates the clips at the
/// range's edges (the move on release joins this undo step) and returns the pieces inside it, selected, for the drag to
/// move. `None` (nothing done) for any other drag.
fn separation_grab(app: &mut SoundApp, s: &Session, track: TrackId, hit: Option<&Clip>, at: Samples) -> Option<Vec<ClipId>> {
    let r = s.edit.selection;
    let c = hit?;
    let cuts = r.start > c.start || r.end < c.end();
    if r.is_empty() || !s.edit.selected_tracks.contains(&track) || !r.contains(at) || !cuts || !c.range().overlaps(&r) {
        return None;
    }
    app.run("edit.separate", json!({})).ok()?;
    let s = app.engine.session();
    let ids: Vec<ClipId> = s
        .tracks
        .iter()
        .filter(|t| s.edit.selected_tracks.contains(&t.id))
        .flat_map(|t| t.clips().iter().filter(|c| c.start >= r.start && c.end() <= r.end).map(|c| c.id))
        .collect();
    let list: Vec<u64> = ids.iter().map(|id| id.0).collect();
    app.run("edit.select", json!({"clips": list, "exact": true})).ok()?;
    app.join_next_edit = true;
    (!ids.is_empty()).then_some(ids)
}

/// A click of the Scissors (separate the clip there, on the track and the tracks an active edit
/// group spreads the point to) or the Mute tool (mute or unmute the clip, its clip group and the
/// clips an edit group brings along).
fn scissors_or_mute(app: &mut SoundApp, s: &Session, tool: Tool, track: TrackId, c: &Clip, at: Samples) {
    if tool == Tool::Scissors {
        if at > c.start && at < c.end() && app.run("edit.select", json!({"tracks": [track.0], "start": at, "end": at})).is_ok() {
            let _ = app.run("edit.separate", json!({"at": at}));
        }
    } else {
        let ids: Vec<u64> = ops::with_edit_groups(s, &ops::group_members(s, c.id)).iter().map(|id| id.0).collect();
        let _ = app.run("edit.mute_clips", json!({"clips": ids}));
    }
}

pub fn snap_on(s: &Session, at: Samples, track: TrackId) -> Samples {
    let on = s.edit.edit_mode.is_grid() || s.edit.flag(ops::SNAP_TO_GRID);
    let gridded = if on { s.edit.grid.snap(at, &s.grid_ctx()) } else { at };
    ops::snap_point(s, at, gridded, magnet_reach(s), Some(track), &[])
}

/// How near (8 pixels at the current zoom) a clip edge or marker pulls an edit point.
fn magnet_reach(s: &Session) -> Samples {
    let spp = s.edit.zoom.samples_per_px;
    if spp.is_finite() { (spp.max(0.0) * 8.0).min(1e12) as Samples } else { 0 }
}

/// The clips a box drawn over the timeline touches: on each visible row it crosses, those whose
/// span on screen overlaps it.
fn clips_in_band(s: &Session, tl: Rect, rows: &[(u64, [f32; 4])], band: Rect) -> Vec<ClipId> {
    let mut out = Vec::new();
    for (id, row) in rows {
        let Some(t) = s.track(TrackId(*id)) else { continue };
        let lane = lane_rect(t, rect(*row), tl);
        if band.max.y < lane.min.y || band.min.y > lane.max.y {
            continue;
        }
        for c in t.clips() {
            let (x0, x1) = (x_of(s, tl, c.start), x_of(s, tl, c.end()));
            if x1 >= band.min.x && x0 <= band.max.x {
                out.push(c.id);
            }
        }
    }
    out
}

/// The top and bottom of the clip body in `lane`, where the clip-gain line is drawn.
fn gain_span(s: &Session, lane: Rect) -> (f32, f32) {
    (lane.min.y + 1.0 + clip_name_height(s, lane), lane.max.y - 1.0)
}

/// The height of `db` on the clip-gain line (−36 to +36 dB over the body).
pub fn gain_y(db: f32, top: f32, bottom: f32) -> f32 {
    bottom - 3.0 - ((db.clamp(-36.0, 36.0) + 36.0) / 72.0) * (bottom - top - 6.0)
}

/// The level at height `y` on the clip-gain line: the inverse of [`gain_y`].
fn gain_db_at(y: f32, top: f32, bottom: f32) -> f32 {
    let h = (bottom - top - 6.0).max(1.0);
    (((bottom - 3.0 - y) / h) * 72.0 - 36.0).clamp(-36.0, 36.0)
}

/// What a press at `p` on `clip` hits of its gain line: a breakpoint (its offset) within 6
/// pixels, or the line within 5, with the offset and level (over the clip gain) under the press.
fn gain_line_hit(s: &Session, tl: Rect, lane: Rect, clip: &Clip, p: Pos2) -> Option<(Option<Samples>, Samples, f32)> {
    let (top, bottom) = gain_span(s, lane);
    if bottom - top <= 12.0 {
        return None;
    }
    let point = clip
        .gain_env
        .iter()
        .map(|(o, db)| (*o, pos2(x_of(s, tl, clip.start.saturating_add(*o)), gain_y(clip.gain_db + db, top, bottom))))
        .map(|(o, q)| (o, (q - p).length()))
        .filter(|(_, d)| *d <= 6.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(o, _)| o);
    let at = sample_at(s, tl, p.x).saturating_sub(clip.start).clamp(0, clip.length.max(0));
    let db = soundcraft_engine::cmd::env_db(&clip.gain_env, at);
    if point.is_none() && (gain_y(clip.gain_db + db, top, bottom) - p.y).abs() > 5.0 {
        return None;
    }
    Some((point, point.unwrap_or(at), db))
}

/// The timeline positions of `clip`'s warp markers (none for a clip without any).
fn warp_positions(s: &Session, clip: &Clip) -> Vec<Samples> {
    if clip.warp.is_empty() {
        return Vec::new();
    }
    soundcraft_engine::cmd::warp::warp_state(s, clip.id).map(|st| st.positions(clip)).unwrap_or_default()
}

/// The warp marker of `clip` within 5 pixels of `x`, by index.
fn warp_marker_at(s: &Session, tl: Rect, clip: &Clip, x: f32) -> Option<usize> {
    warp_positions(s, clip)
        .into_iter()
        .enumerate()
        .map(|(i, at)| (i, (x_of(s, tl, at) - x).abs()))
        .filter(|(_, d)| *d <= 5.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

fn clip_at(track: &Track, at: Samples) -> Option<&Clip> {
    // The top layer wins where clips overlap; among equals, the later one.
    track.clips().iter().filter(|c| c.range().contains(at)).max_by_key(|c| c.layer)
}

/// The unity-gain end of each existing fade, at the top of the clip body.
fn fade_handle_at(s: &Session, tl: Rect, lane: Rect, clip: &Clip, p: Pos2) -> Option<bool> {
    if clip.length <= 0 || clip.end() <= clip.start {
        return None;
    }
    let y = lane.min.y + 1.0 + clip_name_height(s, lane);
    [(true, clip.fade_in), (false, clip.fade_out)]
        .into_iter()
        .filter(|(_, fade)| fade.len > 0)
        .filter_map(|(fade_in, fade)| {
            let len = fade.len.min(clip.length);
            let at = if fade_in { clip.start.saturating_add(len).min(clip.end()) } else { clip.end().saturating_sub(len).max(clip.start) };
            let head = pos2(x_of(s, tl, at), y);
            let delta = p - head;
            (lane.contains(head) && delta.x.abs() <= 8.0 && delta.y.abs() <= 8.0).then_some((fade_in, delta.length_sq()))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(fade_in, _)| fade_in)
}

fn near_fade_midpoint(p: Pos2, midpoint: Pos2) -> bool {
    let delta = p - midpoint;
    delta.x.abs() <= 8.0 && delta.y.abs() <= 8.0
}

fn fade_midpoint(s: &Session, tl: Rect, lane: Rect, clip: &Clip, fade_in: bool) -> Option<Pos2> {
    let fade = if fade_in { clip.fade_in } else { clip.fade_out };
    if fade.len <= 0 || clip.length <= 0 {
        return None;
    }
    let len = fade.len.min(clip.length);
    let (a, b) = if fade_in { (clip.start, clip.start.saturating_add(len)) } else { (clip.end().saturating_sub(len), clip.end()) };
    let (a, b) = (x_of(s, tl, a), x_of(s, tl, b));
    if b - a < 32.0 {
        return None;
    }
    let body = Rect::from_min_max(pos2(a, lane.min.y + 1.0 + clip_name_height(s, lane)), pos2(b, lane.max.y - 1.0));
    let p = fade_control_position(fade, a, b, body);
    lane.contains(p).then_some(p)
}

fn fade_curve_handle_at(s: &Session, tl: Rect, lane: Rect, clip: &Clip, p: Pos2) -> Option<bool> {
    [true, false].into_iter().find(|side| fade_midpoint(s, tl, lane, clip, *side).is_some_and(|midpoint| near_fade_midpoint(p, midpoint)))
}

pub const CLIP_FADER_TRAVEL: f32 = 200.0;

/// Bottom-left of an audio clip's visible part, when Clip Gain Info is on or the clip has gain and it fits.
/// Clean Vocal's Original/Cleaned badge at the top right of a cleaned clip's body (a click flips it).
pub fn clean_badge(s: &Session, tl: Rect, lane: Rect, clip: &Clip) -> Option<Rect> {
    clip.clean_alt()?;
    let x0 = x_of(s, tl, clip.start).max(lane.min.x);
    let x1 = x_of(s, tl, clip.end()).min(lane.max.x);
    let y = lane.min.y + 1.0 + clip_name_height(s, lane) + 2.0;
    (x1 - x0 >= 80.0 && lane.height() >= 30.0).then(|| Rect::from_min_size(pos2(x1 - 70.0, y), vec2(66.0, 13.0)))
}

/// The badge's text: the cleaned share, or ORIGINAL when bypassed.
pub fn clean_badge_text(s: &Session, clip: &Clip) -> Option<String> {
    let k = clip.clean_alt()?;
    Some(if s.clean_missing(clip) {
        "CLEAN missing".to_string()
    } else if k.bypass {
        "ORIGINAL".to_string()
    } else {
        format!("CLEAN {:.0}%", k.amount() * 100.0)
    })
}

/// The clip gain handle of a selected audio clip in the waveform and waveform + pitch views (Studio
/// One style): a 10 px square at the top centre of the clip's visible body; dragging it up or down
/// changes the clip's gain like the clip fader does.
pub fn clip_gain_handle(s: &Session, tl: Rect, lane: Rect, track: &Track, clip: &Clip) -> Option<Rect> {
    if !matches!(track.view.as_str(), "waveform" | "pitch") || !clip.is_audio() || !s.edit.selected_clips.contains(&clip.id) {
        return None;
    }
    let x0 = x_of(s, tl, clip.start).max(lane.min.x);
    let x1 = x_of(s, tl, clip.end()).min(lane.max.x);
    let top = lane.min.y + 1.0 + clip_name_height(s, lane);
    (x1 - x0 >= 24.0 && lane.height() >= 30.0).then(|| Rect::from_center_size(pos2((x0 + x1) * 0.5, top + 7.0), vec2(10.0, 10.0)))
}

pub fn clip_gain_icon(s: &Session, tl: Rect, lane: Rect, clip: &Clip) -> Option<Rect> {
    let x0 = x_of(s, tl, clip.start).max(lane.min.x);
    let x1 = x_of(s, tl, clip.end()).min(lane.max.x);
    let shown = matches!(clip.content, ClipContent::Audio { .. }) && (s.edit.flag("view.clip.gain_info") || clip.gain_db.abs() > 0.01);
    (shown && x1 - x0 >= 48.0 && lane.height() >= 30.0).then(|| Rect::from_min_size(pos2(x0 + 4.0, lane.max.y - 16.0), vec2(9.0, 13.0)))
}

fn clip_gain_popup(ctx: &egui::Context, fader_bottom: Pos2, pos: f32) {
    let t = Tokens::current();
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("clip_gain_fader")));
    let track = Rect::from_min_max(pos2(fader_bottom.x - 2.0, fader_bottom.y - CLIP_FADER_TRAVEL), pos2(fader_bottom.x + 2.0, fader_bottom.y));
    let panel = Rect::from_min_max(pos2(track.min.x - 22.0, track.min.y - 26.0), pos2(track.max.x + 22.0, track.max.y + 8.0));
    p.rect(panel, 3.0, Color32::from_rgb(38, 38, 40), Stroke::new(1.0, Color32::from_rgb(10, 10, 10)), StrokeKind::Inside);
    p.rect_filled(track, 2.0, t.fader_track);
    let zero = track.max.y - CLIP_FADER_TRAVEL * crate::widgets::clip_gain_to_pos(0.0);
    p.line_segment([pos2(track.min.x - 8.0, zero), pos2(track.min.x - 2.0, zero)], Stroke::new(1.0, Color32::from_rgb(150, 150, 150)));
    let cap = Rect::from_center_size(pos2(track.center().x, track.max.y - CLIP_FADER_TRAVEL * pos), vec2(22.0, 9.0));
    p.rect(cap, 2.0, Color32::from_rgb(210, 210, 210), Stroke::new(1.0, Color32::from_rgb(20, 20, 20)), StrokeKind::Inside);
    let db = crate::widgets::clip_gain_from_pos(pos);
    p.text(pos2(panel.center().x, panel.min.y + 12.0), Align2::CENTER_CENTER, format!("{db:+.1} dB"), regular(10.5), t.counter_text);
}

/// A breakpoint's value as the lane's parameter reads it: dB, L/R pan, mute on/off.
pub fn auto_value_text(param: &AutoParam, v: f32) -> String {
    match param {
        AutoParam::Volume | AutoParam::SendLevel(_) | AutoParam::Trim if v <= -144.0 + 1e-3 => "-inf dB".into(),
        AutoParam::Volume | AutoParam::SendLevel(_) | AutoParam::Trim => format!("{v:+.1} dB"),
        AutoParam::Width => format!("{:.0}%", v.clamp(-1.0, 1.0) * 100.0),
        AutoParam::Surround(_) => format!("{v:.2}"),
        AutoParam::Pan(_) | AutoParam::SendPan(_) | AutoParam::Balance => {
            let n = (v.clamp(-1.0, 1.0) * 100.0).round() as i32;
            match n {
                0 => "C".into(),
                n if n < 0 => format!("L{}", -n),
                n => format!("R{n}"),
            }
        }
        AutoParam::Mute | AutoParam::SendMute(_) => (if v >= 0.5 { "Muted" } else { "On" }).into(),
        AutoParam::Plugin { .. } => format!("{v:.2}"),
    }
}

/// Read a typed breakpoint value back: [`auto_value_text`]'s forms, or a plain number (dB; pan
/// -100..100, negative left, or with L/R; mute 1/0 or on/off). None when it doesn't read.
pub fn parse_auto_value(param: &AutoParam, text: &str) -> Option<f32> {
    let t = text.trim().to_ascii_lowercase();
    let num = |x: &str| x.trim().parse::<f32>().ok().filter(|v| v.is_finite());
    match param {
        AutoParam::Volume | AutoParam::SendLevel(_) | AutoParam::Trim => {
            let x = t.strip_suffix("db").unwrap_or(&t).trim();
            if matches!(x, "-inf" | "inf") { Some(-144.0) } else { num(x) }
        }
        AutoParam::Width => Some((num(t.strip_suffix('%').unwrap_or(&t))? / 100.0).clamp(-1.0, 1.0)),
        AutoParam::Pan(_) | AutoParam::SendPan(_) | AutoParam::Balance => {
            let v = if matches!(t.as_str(), "c" | "<c>" | "center" | "centre") {
                0.0
            } else if let Some(x) = t.strip_prefix('l').or_else(|| t.strip_suffix('l')) {
                -num(x)?
            } else if let Some(x) = t.strip_prefix('r').or_else(|| t.strip_suffix('r')) {
                num(x)?
            } else {
                num(&t)?
            };
            Some((v / 100.0).clamp(-1.0, 1.0))
        }
        AutoParam::Mute | AutoParam::SendMute(_) => match t.as_str() {
            "muted" | "mute" | "1" | "yes" => Some(1.0),
            "on" | "unmuted" | "off" | "0" | "no" => Some(0.0),
            _ => None,
        },
        AutoParam::Surround(_) => {
            let (lo, hi, _) = param.range();
            num(&t).map(|v| v.clamp(lo, hi))
        }
        AutoParam::Plugin { .. } => num(&t),
    }
}

/// "value · time" for the breakpoint at `at`, the time in the main counter's format.
fn point_readout(s: &Session, track: &Track, param: &AutoParam, at: Samples) -> Option<String> {
    let v = track.lane(param)?.points.iter().find(|p| p.at == at)?.value;
    Some(format!("{}  ·  {}", auto_value_text(param, v), s.format_position(at, s.edit.main_counter)))
}

/// A small readout panel just above and right of the pointer.
fn readout_popup(ctx: &egui::Context, at: Pos2, text: &str) {
    let t = Tokens::current();
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("point_readout")));
    let galley = p.layout_no_wrap(text.to_string(), regular(10.5), t.counter_text);
    let panel = Rect::from_min_size(at + vec2(14.0, -30.0), galley.size() + vec2(12.0, 8.0));
    p.rect(panel, 3.0, Color32::from_rgb(38, 38, 40), Stroke::new(1.0, Color32::from_rgb(10, 10, 10)), StrokeKind::Inside);
    p.galley(panel.min + vec2(6.0, 4.0), galley, t.counter_text);
}

/// `pitch_claimed`: the pitch view's line took this frame's double-click (it opened the editor).
/// The main lane's interaction, or with `sub` an automation lane's (no clips there: only its
/// breakpoints, the time selection and the tools that edit automation).
fn lane_interaction(app: &mut SoundApp, ui: &mut Ui, track: &Track, lane: Rect, tl: Rect, pitch_claimed: bool, sub: Option<&AutoParam>) {
    let id = match sub {
        Some(p) => ui.id().with(("auto-lane", track.id.0, p.id())),
        None => ui.id().with(("lane", track.id.0)),
    };
    // What this lane edits: the automation lane's parameter, or the main view's.
    let shown = sub.cloned().or_else(|| shown_automation(track));
    let clip_at = |_: &Track, at: Samples| if sub.is_some() { None } else { clip_at(track, at) };
    let resp = ui.interact(lane, id, Sense::click_and_drag());
    // The clip menu is attached before the early return below: once the menu is open the pointer
    // is over the popup, the lane has no hover position, and the rest of this function bails out.
    // The clip is remembered at the right-click so the menu keeps its target while it is used.
    let menu_clip_id = id.with("menu_clip");
    let menu_point_id = id.with("menu_point");
    if resp.secondary_clicked() {
        let s = app.engine.session();
        let clip = resp.interact_pointer_pos().and_then(|p| clip_at(track, sample_at(s, tl, p.x).max(0)).map(|c| c.id));
        // A right-clicked breakpoint gets the point menu instead of the clip's.
        let point = resp.interact_pointer_pos().and_then(|p| {
            let param = shown.clone()?;
            breakpoint_at(s, tl, lane, track, &param, p).map(|at| (param, at))
        });
        let at = resp.interact_pointer_pos().map(|p| sample_at(s, tl, p.x).max(0));
        ui.ctx().data_mut(|d| {
            d.insert_temp(menu_clip_id, clip);
            d.insert_temp(menu_point_id, point);
            d.insert_temp(id.with("menu_at"), at);
        });
    }
    let menu_at = ui.ctx().data(|d| d.get_temp::<Option<Samples>>(id.with("menu_at"))).flatten();
    // The clip may have been removed or moved since the right-click; only use it if it still exists.
    let menu_clip = ui.ctx().data(|d| d.get_temp::<Option<ClipId>>(menu_clip_id)).flatten().filter(|c| track.clips().iter().any(|x| x.id == *c));
    let menu_point = ui
        .ctx()
        .data(|d| d.get_temp::<Option<(AutoParam, Samples)>>(menu_point_id))
        .flatten()
        .filter(|(p, at)| track.lane(p).is_some_and(|l| l.points.iter().any(|x| x.at == *at)));
    resp.context_menu(|ui| match (&menu_point, sub) {
        (Some((param, at)), _) => point_context_menu(app, ui, track.id, param, *at),
        (None, Some(p)) => {
            if ui.button("Hide Lane").clicked() {
                let _ = app.run("track.auto_lane", json!({"track": track.id.0, "param": p.id(), "show": false}));
                ui.close();
            }
            ui.menu_button("Show Lane Below", |ui| crate::auto_lanes::add_lane_menu(app, ui, track, Some(p)));
        }
        (None, None) => {
            clip_context_menu(app, ui, menu_clip);
            // A marker on this track's lane, where the menu was opened.
            if let Some(at) = menu_at
                && ui.button("Add Track Marker Here").clicked()
            {
                let _ = app.run("markers.add", json!({"at": at, "track": track.id.0}));
                ui.close();
            }
        }
    });
    draw_track_markers(app, ui, track.id, tl, lane);
    draw_strip_preview(app, ui, track.id, tl, lane);
    if sub.is_some() {
        // Nothing is dropped on an automation lane.
    } else {
        // Audio files dropped from the Clip List. (Checked first: egui's take clears any payload,
        // and a plugin card dropped here is the browser's.)
        if egui::DragAndDrop::has_payload_of_type::<crate::DragSource>(ui.ctx())
            && let Some(src) = resp.dnd_release_payload::<crate::DragSource>()
            && let Some(p) = ui.ctx().pointer_latest_pos()
        {
            let s = app.engine.session();
            let at = drag_snap(s, sample_at(s, tl, p.x).max(0), ui.input(|i| i.modifiers.command));
            let spot = Spot::source(s, soundcraft_model::SourceId(src.0), track.id, at);
            spot_or_run(app, spot);
        }
        // A clip dropped from the Clip List: a copy there (`clip.copy_to` keeps to tracks of
        // its kind and the overlap mode).
        if egui::DragAndDrop::has_payload_of_type::<crate::DragClip>(ui.ctx())
            && let Some(c) = resp.dnd_release_payload::<crate::DragClip>()
            && let Some(p) = ui.ctx().pointer_latest_pos()
        {
            let s = app.engine.session();
            let at = drag_snap(s, sample_at(s, tl, p.x).max(0), ui.input(|i| i.modifiers.command));
            if let Err(e) = app.run("clip.copy_to", json!({"clips": [c.0], "track": track.id.0, "at": at})) {
                app.ui.status = e;
            }
        }
        if egui::DragAndDrop::has_payload_of_type::<crate::DragCaptured>(ui.ctx())
            && let Some(c) = resp.dnd_release_payload::<crate::DragCaptured>()
            && let Some(p) = ui.ctx().pointer_latest_pos()
        {
            let s = app.engine.session();
            let at = drag_snap(s, sample_at(s, tl, p.x).max(0), ui.input(|i| i.modifiers.command));
            if let Err(e) = app.run("clip.place_captured", json!({"clip": c.0, "track": track.id.0, "at": at})) {
                app.ui.status = e;
            }
        }
        if resp.dnd_hover_payload::<crate::DragSource>().is_some()
            || resp.dnd_hover_payload::<crate::DragClip>().is_some()
            || resp.dnd_hover_payload::<crate::DragCaptured>().is_some()
        {
            ui.painter().rect_stroke(lane, 0.0, Stroke::new(2.0, Tokens::current().accent), StrokeKind::Inside);
        }
        // Audio files dropped from outside onto an instrument track load its sampler.
        if track.kind == soundcraft_model::TrackKind::Instrument {
            crate::sampler_window::drop_target(app, ui.ctx(), lane, track.id);
        }
    }
    let s = app.engine.session_arc();
    let tool = s.edit.tool;
    let mods = ui.input(|i| i.modifiers);
    let Some(p) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) else { return };
    let at = sample_at(&s, tl, p.x).max(0);
    let origin = if resp.drag_started() { ui.input(|i| i.pointer.press_origin()).unwrap_or(p) } else { p };
    let at_origin = sample_at(&s, tl, origin.x).max(0);
    // On a MIDI track showing Notes, its notes are edited in place.
    if sub.is_none() && crate::track_notes::interact(app, ui, &resp, track, lane, tl) {
        return;
    }
    // Clean Vocal's badge on a cleaned clip: a click flips Original/Cleaned (undoable).
    if let Some(c) = clip_at(track, at).filter(|c| clean_badge(&s, tl, lane, c).is_some_and(|r| r.contains(p))) {
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            let _ = app.run("clip.clean_toggle", json!({"clip": c.id.0}));
            return;
        }
    }
    // The TUNED/ORIGINAL badge: a click flips Tuned/Original (undoable).
    if let Some(c) = clip_at(track, at).filter(|c| crate::vocal_track::tuned_badge(ui.ctx(), &s, tl, lane, c).is_some_and(|(r, _)| r.contains(p))) {
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            let _ = app.run(crate::vocal_ids::VOCAL_TOGGLE, json!({"clip": c.id.0}));
            return;
        }
    }
    let auto_view = sub.cloned().or_else(|| AutoParam::parse(&track.view));
    // A clip's own automation point (drawn over the track's line there) is grabbed first.
    let clip_point_hit = if matches!(tool, Tool::Smart | Tool::Grabber | Tool::Pencil) {
        shown.clone().and_then(|param| clip_point_at(&s, tl, lane, track, &param, origin).map(|(c, at)| (param, c, at)))
    } else {
        None
    };
    let point_hit = if clip_point_hit.is_none() && matches!(tool, Tool::Smart | Tool::Grabber | Tool::Pencil) {
        shown.clone().and_then(|param| breakpoint_at(&s, tl, lane, track, &param, origin).map(|at| (param, at)))
    } else {
        None
    };
    // A segment's midpoint handle, when no breakpoint is under the press.
    let segment_hit = if point_hit.is_none() && clip_point_hit.is_none() && matches!(tool, Tool::Smart | Tool::Grabber | Tool::Pencil) {
        shown.clone().and_then(|param| segment_handle_at(&s, tl, lane, track, &param, origin).map(|(at, rising)| (param, at, rising)))
    } else {
        None
    };
    let body_hit = clip_at(track, at_origin);
    // Check fade endpoints before clip bodies: a full-length fade can end exactly
    // at the next clip's start, where `clip_at` would otherwise choose that neighbour.
    let fade_handle = if tool == Tool::Smart && auto_view.is_none() {
        track
            .clips()
            .iter()
            .rev()
            .filter(|c| body_hit.is_none_or(|front| front.id == c.id || front.start == c.end()))
            .find_map(|c| fade_handle_at(&s, tl, lane, c, origin).map(|side| (c, side)))
    } else {
        None
    };
    let curve_handle = if tool == Tool::Smart && auto_view.is_none() && fade_handle.is_none() {
        body_hit.and_then(|c| fade_curve_handle_at(&s, tl, lane, c, origin).map(|side| (c, side)))
    } else {
        None
    };
    let hit = fade_handle.or(curve_handle).map(|(c, _)| c).or(body_hit).cloned();
    // On a track showing Clip Gain, the gain line and its breakpoints are grabbed.
    let gain_point = if matches!(tool, Tool::Smart | Tool::Grabber | Tool::Pencil) && auto_view.is_none() && track.view == "clip_gain" {
        body_hit
            .filter(|_| fade_handle.is_none() && curve_handle.is_none())
            .and_then(|c| gain_line_hit(&s, tl, lane, c, origin).map(|h| (c.clone(), h)))
    } else {
        None
    };
    // On a track showing Warp, the warp markers are grabbed (within 5 pixels).
    let warp_hit = if track.view == "warp" && auto_view.is_none() && matches!(tool, Tool::Smart | Tool::Grabber | Tool::Pencil | Tool::Trim) {
        body_hit.map(|c| (c.clone(), warp_marker_at(&s, tl, c, origin.x)))
    } else {
        None
    };
    let upper = origin.y < lane.center().y;
    let near_edge = |c: &Clip| edge_under(origin.x, x_of(&s, tl, c.start), x_of(&s, tl, c.end()));
    // Effective tool under the Smart tool; on a breakpoint every tool that edits one grabs it.
    let eff = match tool {
        _ if point_hit.is_some() || clip_point_hit.is_some() || gain_point.is_some() => Tool::Grabber,
        Tool::Smart => {
            if let Some(c) = &hit {
                if near_edge(c).is_some() {
                    Tool::Trim
                } else if upper {
                    Tool::Selector
                } else {
                    Tool::Grabber
                }
            } else {
                Tool::Selector
            }
        }
        other => other,
    };
    if resp.hovered() {
        let icon = match eff {
            Tool::Trim => egui::CursorIcon::ResizeHorizontal,
            Tool::Grabber => egui::CursorIcon::Grab,
            Tool::Selector => egui::CursorIcon::Text,
            Tool::Zoom => egui::CursorIcon::ZoomIn,
            Tool::Pencil => egui::CursorIcon::Crosshair,
            Tool::Scissors if hit.is_some() => egui::CursorIcon::VerticalText,
            Tool::Mute if hit.is_some() => egui::CursorIcon::PointingHand,
            _ => egui::CursorIcon::Default,
        };
        ui.ctx().set_cursor_icon(icon);
    }
    let fade_corner = if tool == Tool::Smart && point_hit.is_none() && clip_point_hit.is_none() {
        fade_handle.map(|(_, side)| side).or_else(|| {
            hit.as_ref().and_then(|c| {
                let xs = x_of(&s, tl, c.start);
                let xe = x_of(&s, tl, c.end());
                let top = origin.y < lane.min.y + lane.height() * 0.28;
                if !top {
                    None
                } else if (origin.x - xs) > 0.0 && (origin.x - xs) < 14.0 {
                    Some(true)
                } else if (xe - origin.x) > 0.0 && (xe - origin.x) < 14.0 {
                    Some(false)
                } else {
                    None
                }
            })
        })
    } else {
        None
    };
    if fade_corner.is_some() && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
    }
    // The Smart Tool's crossfade zone: the lower corners where two clips meet. A drag from it
    // draws a crossfade centred on the join, as wide as the drag.
    let xfade_at = |q: Pos2| {
        (tool == Tool::Smart && point_hit.is_none() && fade_corner.is_none() && auto_view.is_none() && q.y > lane.max.y - lane.height() * 0.28)
            .then(|| crossfade_join_near(&s, tl, track, q.x))
            .flatten()
    };
    if resp.hovered() && xfade_at(p).is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
    }
    if (curve_handle.is_some() || segment_hit.is_some()) && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let gain_icon_at = |q: Pos2| {
        let c = clip_at(track, sample_at(&s, tl, q.x).max(0)).filter(|_| auto_view.is_none())?;
        let on_icon = clip_gain_icon(&s, tl, lane, c).is_some_and(|r| r.contains(q));
        let on_handle = clip_gain_handle(&s, tl, lane, track, c).is_some_and(|r| r.contains(q));
        (on_icon || on_handle).then(|| c.clone())
    };
    if resp.hovered() && gain_icon_at(p).is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let selector_press = eff == Tool::Selector && fade_corner.is_none() && curve_handle.is_none() && gain_icon_at(origin).is_none();
    if selector_press && resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        place_insertion(app, ui, &s, track.id, at, mods.shift);
    }
    let gain_drag = if resp.drag_started() { gain_icon_at(origin) } else { None };
    let in_selection = |param: &AutoParam, at: Samples| {
        app.auto_sel.as_ref().is_some_and(|sel| sel.track == track.id && &sel.param == param && sel.points.contains(&at))
    };
    if resp.drag_started()
        && let Some((param, clip, at)) = &clip_point_hit
    {
        app.auto_sel = None;
        app.gesture = Some(Gesture::ClipPoint { track: track.id, clip: *clip, param: param.clone(), at: *at });
    } else if resp.drag_started()
        && let Some((param, at, rising)) = &segment_hit
    {
        let start = track.lane(param).and_then(|l| l.points.iter().find(|x| x.at == *at)).map_or(0.0, |x| x.curve);
        app.gesture = Some(Gesture::Curve { track: track.id, param: param.clone(), at: *at, origin_y: origin.y, start, rising: *rising });
    } else if resp.drag_started()
        && let Some((param, at)) = &point_hit
    {
        if in_selection(param, *at) {
            let points = app.auto_sel.as_ref().map(|sel| sel.points.clone()).unwrap_or_default();
            app.gesture = Some(Gesture::MovePoints { track: track.id, param: param.clone(), points, grab: (*at, origin), moved: (0, 0.0) });
        } else {
            app.auto_sel = None;
            app.gesture = Some(Gesture::Breakpoint { track: track.id, param: param.clone(), at: *at });
        }
    } else if resp.drag_started()
        && eff == Tool::Grabber
        && fade_corner.is_none()
        && let Some(param) = auto_view.clone()
    {
        // A Grabber (or Smart, lower half) drag on an automation lane rubber-bands its breakpoints.
        app.auto_sel = None;
        app.gesture = Some(Gesture::RubberBand { track: track.id, param, origin, to: origin });
    } else if resp.drag_started()
        && let Some((c, Some(index))) = &warp_hit
    {
        app.gesture = Some(Gesture::WarpMarker { clip: c.id, index: *index, to: at_origin });
    } else if resp.drag_started()
        && let Some((c, (existing, at, db))) = &gain_point
    {
        // Pressed on the line between breakpoints: a new one there, in the same undo step as its drag.
        if existing.is_none() {
            let mut env = c.gain_env.clone();
            env.push((*at, *db));
            let _ = app.engine.execute_merged("clip.gain_line", &json!({"clip": c.id.0, "points": env}), &format!("gain_line:{}", c.id.0));
        }
        app.gesture = Some(Gesture::GainPoint { clip: c.id, at: existing.unwrap_or(*at) });
    } else if let Some(c) = gain_drag {
        // `clip.gain` refuses to run with nothing selected.
        if s.edit.selected_tracks.is_empty() && s.edit.selected_clips.is_empty() {
            let _ = app.engine.execute("edit.select", &json!({"clips": [c.id.0]}));
        }
        let pos = crate::widgets::clip_gain_to_pos(c.gain_db);
        let screen = ui.ctx().content_rect();
        let y = (origin.y + CLIP_FADER_TRAVEL * pos).max(screen.min.y + CLIP_FADER_TRAVEL + 30.0).min(screen.max.y - 10.0);
        let fader_bottom = pos2(origin.x.max(screen.min.x + 26.0), y);
        let fine = mods.command || mods.ctrl || mods.shift;
        app.gesture = Some(Gesture::ClipGain { clip: c.id, track: track.id, pos, anchor: (origin.y, pos), fine, fader_bottom });
    } else if resp.drag_started()
        && let Some((c, fade_in)) = curve_handle
    {
        let fade = if fade_in { c.fade_in } else { c.fade_out };
        let anchor = (origin.y, fade.gain(0.5));
        let height = (lane.height() - 2.0 - clip_name_height(&s, lane)).max(1.0);
        app.gesture = Some(Gesture::FadeCurve { clip: c.id, fade_in, curvature: fade_curve_drag_value(fade, anchor, height, p.y), anchor, height });
        ui.ctx().request_repaint();
    } else if resp.drag_started()
        && let Some(edge) = xfade_at(origin)
    {
        app.gesture = Some(Gesture::Crossfade { track: track.id, edge, to: edge });
        ui.ctx().request_repaint();
    } else if resp.drag_started()
        && let (Some(fade_in), Some(c)) = (fade_corner, hit.as_ref())
    {
        app.gesture = fade_drag_range(c, fade_in, at).map(|range| Gesture::Fade {
            clip: c.id,
            track: track.id,
            fade_in,
            to: if fade_in { range.end } else { range.start },
        });
        ui.ctx().request_repaint();
    } else if resp.drag_started()
        && eff == Tool::Grabber
        && let Some(clips) = separation_grab(app, &s, track.id, hit.as_ref(), at_origin)
    {
        // Separation grab: the range's middle, cut free, moves.
        app.gesture = Some(Gesture::MoveClips {
            clips,
            grab_at: at_origin,
            delta: 0,
            from_track: track.id,
            to_track: track.id,
            copy: mods.ctrl,
            keep_time: mods.alt,
        });
    } else if resp.drag_started() {
        app.gesture = match eff {
            Tool::Selector | Tool::Smart => {
                Some(Gesture::Select { track: track.id, anchor: snap_on(&s, at_origin, track.id), tracks: vec![track.id] })
            }
            Tool::Grabber => hit
                .as_ref()
                .map(|c| {
                    // An unselected clip comes with the rest of its clip group.
                    let clips = if s.edit.selected_clips.contains(&c.id) { s.edit.selected_clips.clone() } else { ops::group_members(&s, c.id) };
                    Gesture::MoveClips {
                        clips,
                        grab_at: at_origin,
                        delta: 0,
                        from_track: track.id,
                        to_track: track.id,
                        copy: mods.ctrl,
                        keep_time: mods.alt,
                    }
                })
                .or_else(|| {
                    // From empty space (not an automation lane): a box that picks clips.
                    auto_view.is_none().then(|| Gesture::ClipBand {
                        origin,
                        to: origin,
                        keep: if mods.shift { s.edit.selected_clips.clone() } else { Vec::new() },
                    })
                }),
            Tool::Trim => hit.as_ref().map(|c| match near_edge(c) {
                Some(false) => Gesture::TrimEnd { clip: c.id, track: track.id, to: c.end(), stretch: mods.alt, looped: mods.shift && c.is_audio() },
                _ if at_origin - c.start < c.end() - at_origin => Gesture::TrimStart { clip: c.id, track: track.id, to: c.start, stretch: mods.alt },
                _ => Gesture::TrimEnd { clip: c.id, track: track.id, to: c.end(), stretch: mods.alt, looped: mods.shift && c.is_audio() },
            }),
            Tool::Scrubber => {
                // The track pressed, or every selected track when it is one of them.
                let tracks = if s.edit.selected_tracks.contains(&track.id) { s.edit.selected_tracks.clone() } else { vec![track.id] };
                Some(Gesture::Scrub { last: at_origin, tracks })
            }
            Tool::Pencil if auto_view.is_none() && track.kind.is_midi() => {
                hit.is_none().then_some(Gesture::MidiClip { track: track.id, from: at_origin, to: at_origin })
            }
            Tool::Pencil
                if auto_view.is_none()
                    && s.edit.zoom.samples_per_px <= crate::waveform::PENCIL_SAMPLES_PER_POINT
                    && hit.as_ref().is_some_and(|c| c.is_audio() && c.stretch == 1.0 && c.warp.is_empty() && c.loop_len == 0 && !c.reversed) =>
            {
                // At sample zoom the Pencil redraws the clip's samples (`clip.draw_samples` on release).
                hit.as_ref().map(|c| {
                    let top = lane.min.y + 1.0 + clip_name_height(&s, lane);
                    let body = Rect::from_min_max(pos2(lane.min.x, top), pos2(lane.max.x, (lane.max.y - 1.0).max(top)));
                    let channels = track.channels();
                    let (ch, v) = crate::waveform::pencil_value(&s, c, channels, body, at_origin, origin.y);
                    Gesture::DrawWave { clip: c.id, ch, channels, body: (body.min.y, body.max.y), points: vec![(at_origin, v)] }
                })
            }
            Tool::Pencil => {
                // The press is the series' first point (egui reports the drag once the pointer moved).
                let first = auto_view.as_ref().map(|param| (at_origin, auto_value(lane, lane_range(track, param), origin.y)));
                Some(Gesture::Pencil { track: track.id, param: auto_view.clone(), points: first.into_iter().collect(), line: mods.shift })
            }
            Tool::Zoom => Some(Gesture::ZoomBox { start: origin.x }),
            Tool::Scissors | Tool::Mute => None,
        };
    }
    if let Some(Gesture::ClipGain { clip, track: t, pos, anchor, fine, fader_bottom }) = &mut app.gesture
        && *t == track.id
        && resp.dragged()
    {
        // The fader follows the pointer from where it was pressed; ⌘ (or Shift) re-anchors for fine moves.
        if *fine != (mods.command || mods.ctrl || mods.shift) {
            *fine = !*fine;
            *anchor = (p.y, *pos);
        }
        let scale = if *fine { 0.1 } else { 1.0 };
        *pos = (anchor.1 + (anchor.0 - p.y) / CLIP_FADER_TRAVEL * scale).clamp(0.0, 1.0);
        let db = crate::widgets::clip_gain_from_pos(*pos);
        if s.find_clip(*clip).is_some_and(|(_, c)| (c.gain_db - db).abs() > 0.001) {
            let _ = app.engine.execute_merged("clip.gain", &json!({"clips": [clip.0], "db": db}), &format!("clip_gain:{}", clip.0));
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        clip_gain_popup(ui.ctx(), *fader_bottom, *pos);
    }
    if let Some(Gesture::GainPoint { clip, at: from }) = &mut app.gesture
        && resp.dragged()
        && let Some((_, c)) = s.find_clip(*clip)
    {
        // Between its neighbours, in the clip; the level from the height on the line's scale.
        let env = &c.gain_env;
        let i = env.iter().position(|x| x.0 == *from);
        let lo = i.and_then(|i| i.checked_sub(1)).and_then(|j| env.get(j)).map_or(0, |x| x.0.saturating_add(1));
        let hi = i.and_then(|i| env.get(i + 1)).map_or(c.length, |x| x.0.saturating_sub(1));
        let to = sample_at(&s, tl, p.x).saturating_sub(c.start).clamp(lo, hi.max(lo));
        let (top, bottom) = gain_span(&s, lane);
        let db = gain_db_at(p.y, top, bottom) - c.gain_db;
        let mut new: Vec<(Samples, f32)> = env.iter().copied().filter(|x| x.0 != *from).collect();
        new.push((to, db));
        if i.is_none_or(|i| env.get(i).is_some_and(|x| x.0 != to || (x.1 - db).abs() > 0.001)) {
            let _ = app.engine.execute_merged("clip.gain_line", &json!({"clip": clip.0, "points": new}), &format!("gain_line:{}", clip.0));
        }
        *from = to;
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
    if resp.clicked()
        && let Some((c, marker)) = &warp_hit
    {
        // A click adds a warp marker; Alt-click on one deletes it.
        let _ = match (marker, mods.alt) {
            (Some(i), true) => app.run("clip.warp_marker", json!({"clip": c.id.0, "op": "delete", "index": i})),
            (None, false) => app.run("clip.warp_marker", json!({"clip": c.id.0, "op": "add", "at": snap_on(&s, at, track.id)})),
            _ => Ok(json!(null)),
        };
        return;
    }
    if resp.clicked()
        && mods.alt
        && let Some((c, (Some(at), _, _))) = &gain_point
    {
        // Alt-click deletes a gain line breakpoint.
        let env: Vec<(Samples, f32)> = c.gain_env.iter().copied().filter(|x| x.0 != *at).collect();
        let _ = app.run("clip.gain_line", json!({"clip": c.id.0, "points": env}));
        return;
    }
    if (resp.clicked() || resp.double_clicked())
        && let Some((param, clip, at)) = &clip_point_hit
    {
        // Alt-click deletes a clip's own point, as a track's; a click on one does nothing else.
        if mods.alt && resp.clicked() {
            let _ = app.run("clip.automation_delete", json!({"clip": clip.0, "param": automation_id(param), "points": [at]}));
        }
        return;
    }
    if resp.clicked()
        && let Some((param, at)) = &point_hit
    {
        // Alt-click deletes a breakpoint, as in Pro Tools; a click selects it (Shift adds or removes).
        if mods.alt {
            let _ = app.run("automation.delete", json!({"track": track.id.0, "param": automation_id(param), "points": [at]}));
            if let Some(sel) = &mut app.auto_sel {
                sel.points.retain(|x| x != at);
            }
        } else {
            select_point(app, track.id, param, *at, mods.shift);
        }
    } else if resp.clicked() && curve_handle.is_none() && (segment_hit.is_none() || eff == Tool::Pencil) {
        // A click elsewhere drops the breakpoint selection.
        app.auto_sel = None;
        match eff {
            Tool::Grabber => {
                if let Some(c) = &hit {
                    let mut ids = if mods.shift { s.edit.selected_clips.iter().map(|x| x.0).collect::<Vec<_>>() } else { Vec::new() };
                    ids.push(c.id.0);
                    let _ = app.run("edit.select", json!({"clips": ids}));
                    if s.edit.edit_mode == EditMode::Spot {
                        app.dialogs.open = Spot::clips(&s, vec![c.id], None, 0).map(Dialog::Spot);
                    }
                }
            }
            Tool::Trim if s.edit.edit_mode == EditMode::Spot && hit.is_some() => {
                if let Some(c) = &hit {
                    let start = at - c.start < c.end() - at;
                    app.dialogs.open = Spot::trim(&s, c.id, start, if start { c.start } else { c.end() }).map(Dialog::Spot);
                }
            }
            Tool::Zoom => {
                let _ = app.run(if mods.alt { "view.zoom_out" } else { "view.zoom_in" }, json!({}));
            }
            Tool::Scissors | Tool::Mute => {
                if let Some(c) = &hit {
                    scissors_or_mute(app, &s, eff, track.id, c, snap_on(&s, at, track.id));
                }
            }
            Tool::Pencil => {
                // One click of the Pencil adds a point wherever the lane shows automation (on the
                // line's midpoint handle too); Smart and Grabber need a double-click.
                if let Some(param) = &shown {
                    let value = auto_value(lane, lane_range(track, param), p.y);
                    add_lane_point(app, track, param, at, value);
                } else if track.kind.is_midi() && hit.is_none() {
                    new_midi_clip(app, &s, track.id, at, at);
                }
            }
            _ if !selector_press => place_insertion(app, ui, &s, track.id, at, mods.shift),
            _ => {}
        }
    }
    if resp.double_clicked()
        && let Some((param, at)) = &point_hit
    {
        open_point_value(app, track, param, *at);
        return;
    }
    if resp.double_clicked()
        && tool != Tool::Pencil
        && let Some((param, at, _)) = &segment_hit
    {
        let _ = app.run("automation.set_curve", json!({"track": track.id.0, "param": automation_id(param), "at": at, "curve": 0.0}));
        return;
    }
    // A double-click on empty lane space in an automation view adds a breakpoint (Smart/Grabber),
    // as in Pro Tools; a single click there never does.
    if resp.double_clicked()
        && !pitch_claimed
        && point_hit.is_none()
        && segment_hit.is_none()
        && matches!(tool, Tool::Smart | Tool::Grabber)
        && let Some(param) = &auto_view
    {
        let value = auto_value(lane, lane_range(track, param), p.y);
        add_lane_point(app, track, param, at, value);
        return;
    }
    // A double-click selects the clip; on a MIDI clip it opens the MIDI Editor with any tool, on
    // a Juke pattern clip the Juke window's Steps view (where patterns are edited).
    if resp.double_clicked()
        && !pitch_claimed
        && curve_handle.is_none()
        && point_hit.is_none()
        && let Some(c) = &hit
    {
        let midi = matches!(c.content, ClipContent::Midi { .. });
        if eff != Tool::Pencil || midi {
            let _ = app.run("edit.select", json!({"clips": [c.id.0]}));
        }
        if midi && c.pattern.is_some() {
            crate::juke_window::show_steps(app, track.id, Some(c.id));
        } else if midi {
            app.ui.show_midi_editor = true;
        } else if c.ara.as_ref().is_some_and(|a| !a.bypass) {
            // A clip given to an ARA plug-in: its editor window.
            if let Err(e) = crate::ara_ui::open_editor(app, &json!({"clip": c.id.0})) {
                app.ui.status = e;
            }
        }
    }
}

/// The Set Value dialog for the breakpoint at `at`, filled with its value.
fn open_point_value(app: &mut SoundApp, track: &Track, param: &AutoParam, at: Samples) {
    let Some(v) = track.lane(param).and_then(|l| l.points.iter().find(|p| p.at == at)).map(|p| p.value) else { return };
    app.dialogs.open = Some(Dialog::PointValue { track: track.id, param: param.clone(), at, text: auto_value_text(param, v) });
}

/// Select the breakpoint at `at` on a lane; with `toggle` (Shift) it joins or leaves the selection.
fn select_point(app: &mut SoundApp, track: TrackId, param: &AutoParam, at: Samples, toggle: bool) {
    match &mut app.auto_sel {
        Some(sel) if toggle && sel.track == track && &sel.param == param => {
            if let Some(i) = sel.points.iter().position(|x| *x == at) {
                sel.points.remove(i);
            } else {
                sel.points.push(at);
            }
        }
        _ => app.auto_sel = Some(crate::AutoSelection { track, param: param.clone(), points: vec![at] }),
    }
}

/// The right-click menu of a breakpoint.
fn point_context_menu(app: &mut SoundApp, ui: &mut Ui, track: TrackId, param: &AutoParam, at: Samples) {
    let pid = automation_id(param);
    if ui.button("Set Value…").clicked() {
        let s = app.engine.session_arc();
        if let Some(t) = s.track(track) {
            open_point_value(app, t, param, at);
        }
        ui.close();
    }
    if ui.button("Delete Point").clicked() {
        let _ = app.run("automation.delete", json!({"track": track.0, "param": pid, "points": [at]}));
        if let Some(sel) = &mut app.auto_sel {
            sel.points.retain(|x| *x != at);
        }
        ui.close();
    }
    let selected = app.auto_sel.as_ref().filter(|a| a.track == track && &a.param == param).map(|a| a.points.clone()).unwrap_or_default();
    if ui.add_enabled(!selected.is_empty(), egui::Button::new("Delete Selected Points")).clicked() {
        let _ = app.run("automation.delete", json!({"track": track.0, "param": pid, "points": selected}));
        app.auto_sel = None;
        ui.close();
    }
}

fn place_insertion(app: &mut SoundApp, ui: &Ui, s: &Session, track: TrackId, at: Samples, extend: bool) {
    let at = snap_on(s, at, track);
    let sel = s.edit.selection;
    let params = if extend && s.edit.selected_tracks.contains(&track) {
        let r = if at < sel.start { Range::new(at, sel.end) } else { Range::new(sel.start, at) };
        json!({"start": r.start, "end": r.end})
    } else if extend && !s.edit.selected_tracks.is_empty() {
        let tracks: Vec<u64> = s.edit.selected_tracks.iter().chain([&track]).map(|t| t.0).collect();
        json!({"tracks": tracks, "start": sel.start.min(at), "end": sel.end.max(at)})
    } else {
        json!({"tracks": [track.0], "start": at})
    };
    let rev = app.engine.revision;
    let _ = app.run("edit.select", params);
    if app.engine.revision != rev {
        ui.ctx().request_discard("insertion point moved");
    }
}

/// The same bounded range drives the preview and the committed fade.
fn fade_drag_range(clip: &Clip, fade_in: bool, to: Samples) -> Option<Range> {
    let end = clip.end();
    if clip.length <= 0 || end <= clip.start {
        return None;
    }
    Some(if fade_in {
        Range::new(clip.start, to.clamp(clip.start.saturating_add(1), end))
    } else {
        Range::new(to.clamp(clip.start, end.saturating_sub(1)), end)
    })
}

fn fade_drag_preview(clip: &Clip, fade_in: bool, to: Samples) -> Option<soundcraft_model::Fade> {
    let range = fade_drag_range(clip, fade_in, to)?;
    let original = if fade_in { clip.fade_in } else { clip.fade_out };
    Some(soundcraft_model::Fade {
        len: range.end.saturating_sub(range.start),
        shape: if original.len > 0 { original.shape } else { soundcraft_model::FadeShape::EqualPower },
        curvature: if original.len > 0 { original.curvature } else { 0.0 },
    })
}

fn fade_curve_drag_value(fade: soundcraft_model::Fade, anchor: (f32, f32), height: f32, y: f32) -> f32 {
    fade.curvature_for_midpoint_gain(anchor.1 + (anchor.0 - y) / height.max(1.0))
}

/// Runs before anything is painted, against the last frame's layout.
/// How often a warp marker being dragged is moved for real (and heard), seconds.
const WARP_AUDITION_SECS: f64 = 0.08;

/// Where the undo history stood when a warp-marker drag first moved its marker (egui temp data).
const WARP_DRAG_BASE: &str = "warp_drag_base";

fn drive_drag(app: &mut SoundApp, ctx: &egui::Context) {
    app.point_readout = None;
    if app.gesture.is_none() || matches!(app.gesture, Some(Gesture::Fader { .. })) {
        return;
    }
    // Esc lets go of a clip move or trim: only its preview was drawn, so nothing changes.
    if matches!(app.gesture, Some(Gesture::MoveClips { .. } | Gesture::TrimStart { .. } | Gesture::TrimEnd { .. }))
        && ctx.input(|i| i.key_pressed(egui::Key::Escape))
    {
        if app.ui.status == "Copy" {
            app.ui.status.clear();
        }
        app.gesture = None;
        app.join_next_edit = false;
        ctx.request_repaint();
        return;
    }
    let (s, tl) = (app.engine.session_arc(), rect(app.edit_layout.timeline));
    let p = ctx.pointer_latest_pos();
    if !ctx.input(|i| i.pointer.any_down()) {
        // A warp-marker drag moved its marker to be heard: those steps go, quietly, and the
        // release makes the move as one step.
        if let Some(n) = ctx.data_mut(|d| d.remove_temp::<usize>(egui::Id::new(WARP_DRAG_BASE))) {
            while app.engine.undo_history().len() > n && app.engine.undo_label() == Some("Warp Marker") {
                app.engine.undo_discard();
            }
        }
        let s = app.engine.session_arc();
        finish_drag(app, &s, tl, p);
        return;
    }
    let Some(p) = p else { return };
    let at = sample_at(&s, tl, p.x).max(0);
    let inside = pos2(p.x.max(tl.min.x).min(tl.max.x), p.y.max(tl.min.y).min(tl.max.y));
    let rows = &app.edit_layout.rows;
    let gap = |r: &[f32; 4]| (r[1] - inside.y).max(inside.y - r[3]).max(0.0);
    let to_track = rows.iter().min_by(|a, b| gap(&a.1).total_cmp(&gap(&b.1))).map(|(i, _)| TrackId(*i));
    let mut invalid_fade = false;
    match &mut app.gesture {
        Some(Gesture::Select { track, tracks, .. }) => {
            let row_of = |t: TrackId| rows.iter().position(|(i, _)| *i == t.0);
            if let (Some(a), Some(b)) = (row_of(*track), to_track.and_then(row_of)) {
                *tracks = rows.get(a.min(b)..=a.max(b)).unwrap_or_default().iter().map(|(i, _)| TrackId(*i)).collect();
            }
        }
        Some(Gesture::MoveClips { clips, grab_at, delta, from_track, to_track: tt, copy, keep_time }) => {
            if let Some(t2) = to_track {
                *tt = t2;
            }
            let plan = drag_plan(ctx, &s, app.engine.revision, clips, (*from_track, *tt), *grab_at);
            // A copy's Ctrl is not the Grid/Slip flip.
            *delta = move_delta(&plan, &s, *from_track, at - *grab_at, ctx.input(|i| i.modifiers.command) && !*copy);
            if *copy {
                *keep_time = ctx.input(|i| i.modifiers.alt);
                if *keep_time {
                    *delta = 0;
                }
                app.ui.status = "Copy".into();
            }
        }
        Some(Gesture::TrimStart { clip, to, .. }) => *to = trim_snap(&s, *clip, true, at, ctx.input(|i| i.modifiers.command)),
        Some(Gesture::TrimEnd { clip, to, .. }) => *to = trim_snap(&s, *clip, false, at, ctx.input(|i| i.modifiers.command)),
        Some(Gesture::WarpMarker { clip, index, to }) => {
            let new = drag_snap(&s, at, ctx.input(|i| i.modifiers.command));
            // Heard while dragging: the marker moves as the pointer goes (at most every
            // WARP_AUDITION_SECS), the real-time stretcher playing it. The release takes these
            // steps back and makes the move once, so the drag is one undo step.
            let now = ctx.input(|i| i.time);
            let last = egui::Id::new("warp_audition_at");
            if new != *to {
                *to = new;
                if ctx.data(|d| d.get_temp::<f64>(last)).is_none_or(|t| now - t >= WARP_AUDITION_SECS) {
                    ctx.data_mut(|d| d.insert_temp(last, now));
                    let base = egui::Id::new(WARP_DRAG_BASE);
                    if ctx.data(|d| d.get_temp::<usize>(base)).is_none() {
                        let n = app.engine.undo_history().len();
                        ctx.data_mut(|d| d.insert_temp(base, n));
                    }
                    let _ = app.engine.execute("clip.warp_marker", &json!({"clip": clip.0, "op": "move", "index": *index, "to": new}));
                }
            }
        }
        Some(Gesture::MidiClip { to, .. }) => *to = at,
        Some(Gesture::Crossfade { to, .. }) => *to = at,
        Some(Gesture::Fade { clip, fade_in, to, .. }) => {
            if let Some(range) = s.find_clip(*clip).and_then(|(_, c)| fade_drag_range(c, *fade_in, at)) {
                *to = if *fade_in { range.end } else { range.start };
            } else {
                invalid_fade = true;
            }
        }
        Some(Gesture::FadeCurve { clip, fade_in, curvature, anchor, height }) => {
            if let Some((_, c)) = s.find_clip(*clip).filter(|(_, c)| c.length > 0) {
                let fade = if *fade_in { c.fade_in } else { c.fade_out };
                if fade.len > 0 {
                    *curvature = fade_curve_drag_value(fade, *anchor, *height, p.y);
                } else {
                    invalid_fade = true;
                }
            } else {
                invalid_fade = true;
            }
        }
        Some(Gesture::Scrub { last, tracks }) => {
            // What the pointer passed over since the last frame plays in about a frame's time.
            let seconds = f64::from(ctx.input(|i| i.stable_dt)).clamp(1.0 / 120.0, 0.1) * 1.25;
            if !app.engine.transport.playing
                && let Some(player) = &app.player
                && let Some((audio, rate)) = crate::scrub::chunk(&s, tracks, *last, at, seconds)
            {
                player.preview(audio, rate);
            }
            *last = at;
            let _ = app.engine.execute("transport.locate", &json!({"at": at}));
        }
        Some(Gesture::Breakpoint { track, param, at: from }) => {
            if let Some(t) = s.track(*track)
                && let Some((_, row)) = rows.iter().find(|(i, _)| *i == t.id.0)
                && let Some(points) = t.lane(param).map(|l| l.points.as_slice())
                && let Some(i) = points.iter().position(|pt| pt.at == *from)
            {
                let lane = lane_rect_for(t, param, rect(*row), tl);
                let after = i.checked_sub(1).and_then(|j| points.get(j)).map_or(0, |pt| pt.at.saturating_add(1));
                let before = points.get(i + 1).map_or(Samples::MAX, |pt| pt.at.saturating_sub(1));
                let to = snap(&s, at).clamp(after, before.max(after));
                let value = auto_value(lane, lane_range(t, param), p.y);
                if to != *from || points.get(i).is_some_and(|pt| (pt.value - value).abs() > 1e-6) {
                    let (key, pid) = (format!("breakpoint:{}", track.0), automation_id(param));
                    if to != *from {
                        let clear = json!({"track": track.0, "param": pid, "start": *from, "end": from.saturating_add(1)});
                        let _ = app.engine.execute_merged("automation.clear", &clear, &key);
                    }
                    let _ =
                        app.engine.execute_merged("automation.set_point", &json!({"track": track.0, "param": pid, "at": to, "value": value}), &key);
                    *from = to;
                }
            }
        }
        Some(Gesture::ClipPoint { track, clip, param, at: from }) => {
            // Between its neighbours and inside the clip; the value read as the line shows it.
            if let Some(t) = s.track(*track)
                && let Some((_, row)) = rows.iter().find(|(i, _)| *i == t.id.0)
                && let Some(c) = t.clips().iter().find(|c| c.id == *clip)
                && let Some(points) = c.automation.iter().find(|l| &l.param == param).map(|l| l.points.as_slice())
                && let Some(i) = points.iter().position(|pt| pt.at == *from)
            {
                let lane = lane_rect_for(t, param, rect(*row), tl);
                let last = c.length.saturating_sub(1).max(0);
                let lo = i.checked_sub(1).and_then(|j| points.get(j)).map_or(0, |pt| pt.at.saturating_add(1));
                let hi = points.get(i + 1).map_or(last, |pt| pt.at.saturating_sub(1)).min(last);
                let to = snap(&s, at).saturating_sub(c.start).clamp(lo, hi.max(lo));
                let value = clip_point_value(t, param, c.start.saturating_add(to), auto_value(lane, lane_range(t, param), p.y));
                if to != *from || points.get(i).is_some_and(|pt| (pt.value - value).abs() > 1e-6) {
                    let params = json!({"clip": clip.0, "param": automation_id(param), "from": *from, "at": to, "value": value});
                    if app.engine.execute_merged("clip.automation_point", &params, &format!("clip_point:{}", clip.0)).is_ok() {
                        *from = to;
                    }
                }
            }
        }
        Some(Gesture::MovePoints { track, param, points, grab, moved }) => {
            if let Some(t) = s.track(*track)
                && let Some((_, row)) = rows.iter().find(|(i, _)| *i == t.id.0)
            {
                let lane = lane_rect_for(t, param, rect(*row), tl);
                let mods = ctx.input(|i| i.modifiers);
                let range = lane_range(t, param);
                // The grabbed point follows the pointer (time snapped to the grid); Ctrl/Cmd
                // constrains to value only, Alt to time only.
                let want_t = if mods.command || mods.ctrl { 0 } else { snap(&s, grab.0.saturating_add(at - sample_at(&s, tl, grab.1.x))) - grab.0 };
                let want_v = if mods.alt { 0.0 } else { auto_value(lane, range, p.y) - auto_value(lane, range, grab.1.y) };
                let (dt, dv) = (want_t - moved.0, want_v - moved.1);
                if dt != 0 || dv.abs() > 1e-6 {
                    let params = json!({"track": track.0, "param": automation_id(param), "points": points.clone(), "dt": dt, "dv": dv});
                    if let Ok(r) = app.engine.execute_merged("automation.move", &params, &format!("move_points:{}", track.0))
                        && let Some(new) = r.get("points").and_then(|v| v.as_array())
                    {
                        *points = new.iter().filter_map(|v| v.as_i64()).collect();
                        *moved = (want_t, want_v);
                        app.auto_sel = Some(crate::AutoSelection { track: *track, param: param.clone(), points: points.clone() });
                    }
                }
            }
        }
        Some(Gesture::Curve { track, param, at: seg, origin_y, start, rising }) => {
            if let Some(t) = s.track(*track)
                && let Some((_, row)) = rows.iter().find(|(i, _)| *i == t.id.0)
            {
                let lane = lane_rect_for(t, param, rect(*row), tl);
                let curve = curve_drag_value(*start, *rising, *origin_y, p.y, lane.height());
                let cur = t.lane(param).and_then(|l| l.points.iter().find(|x| x.at == *seg)).map(|x| x.curve);
                if cur.is_some_and(|c| (c - curve).abs() > 1e-3) {
                    let params = json!({"track": track.0, "param": automation_id(param), "at": *seg, "curve": curve});
                    let _ = app.engine.execute_merged("automation.set_curve", &params, &format!("curve:{}", track.0));
                }
            }
        }
        Some(Gesture::ClipBand { origin, to, keep }) => {
            *to = p;
            let band = Rect::from_two_pos(*origin, p);
            let mut ids: Vec<u64> = keep.iter().map(|c| c.0).collect();
            ids.extend(clips_in_band(&s, tl, rows, band).into_iter().map(|c| c.0));
            ids.sort_unstable();
            ids.dedup();
            let mut now: Vec<u64> = s.edit.selected_clips.iter().map(|c| c.0).collect();
            now.sort_unstable();
            if ids != now {
                if ids.is_empty() {
                    let _ = app.engine.execute("edit.select_none", &json!({}));
                } else {
                    let _ = app.engine.execute("edit.select", &json!({"clips": ids}));
                }
            }
        }
        Some(Gesture::RubberBand { track, param, origin, to }) => {
            *to = p;
            if let Some(t) = s.track(*track)
                && let Some((_, row)) = rows.iter().find(|(i, _)| *i == t.id.0)
            {
                let lane = lane_rect_for(t, param, rect(*row), tl);
                let points = points_in_band(&s, tl, lane, t, param, Rect::from_two_pos(*origin, p));
                app.auto_sel = (!points.is_empty()).then(|| crate::AutoSelection { track: *track, param: param.clone(), points });
            }
        }
        Some(Gesture::DrawWave { clip, ch, channels, body, points }) => {
            if let Some((_, c)) = s.find_clip(*clip) {
                // Every point keeps to the band the stroke started in.
                let n = (*channels).max(1);
                let h = (body.1 - body.0) / n as f32;
                let band = Rect::from_min_max(pos2(tl.min.x, body.0 + h * *ch as f32), pos2(tl.max.x, body.0 + h * (*ch + 1) as f32));
                let y = p.y.clamp(band.min.y, band.max.y);
                let (_, v) = crate::waveform::pencil_value(&s, c, 1, band, at, y);
                if points.last().is_none_or(|(a, _)| *a != at) {
                    points.push((at, v));
                }
            }
        }
        Some(Gesture::Pencil { track, param: Some(param), points, line }) => {
            if let Some(t) = s.track(*track)
                && let Some((_, row)) = rows.iter().find(|(i, _)| *i == t.id.0)
            {
                let lane = lane_rect_for(t, param, rect(*row), tl);
                let param = param.clone();
                let value = auto_value(lane, lane_range(t, &param), p.y);
                // A shape (Pencil Shape) is drawn from the press and the pointer on release.
                let shaped = soundcraft_engine::cmd::current_pencil_shape(&s) != soundcraft_model::PencilShape::Free;
                if (*line || shaped) && !points.is_empty() {
                    // A straight line: the press and the pointer.
                    points.truncate(1);
                    points.push((at, value));
                } else if points.last().is_none_or(|(a, _)| (at - a).abs() as f64 > s.edit.zoom.samples_per_px * 3.0) {
                    points.push((at, value));
                }
            }
        }
        _ => {}
    }
    if invalid_fade {
        app.gesture = None;
    }
    // The dragged breakpoint's value and time, by the pointer.
    let dragged = match &app.gesture {
        Some(Gesture::Breakpoint { track, param, at }) => Some((*track, param.clone(), *at)),
        Some(Gesture::MovePoints { track, param, points, grab, moved }) => {
            let at = grab.0.saturating_add(moved.0).max(0);
            let at = points.iter().copied().min_by_key(|x| x.saturating_sub(at).saturating_abs()).unwrap_or(at);
            Some((*track, param.clone(), at))
        }
        _ => None,
    };
    if let Some((track, param, at)) = dragged {
        let s = app.engine.session_arc();
        if let Some(text) = s.track(track).and_then(|t| point_readout(&s, t, &param, at)) {
            readout_popup(ctx, p, &text);
            app.point_readout = Some(text);
        }
    }
    if let Some(Gesture::Select { track, anchor, tracks }) = &app.gesture {
        let (track, anchor, tracks) = (*track, *anchor, tracks.clone());
        // The suspend modifier lets the selection's end go free of the grid, clips and markers.
        let end = if ctx.input(|i| i.modifiers.command) { at } else { snap_on(&s, at, track) };
        let r = Range::new(anchor, end);
        if tracks != s.edit.selected_tracks || r != s.edit.selection {
            let ids: Vec<u64> = tracks.iter().map(|x| x.0).collect();
            let _ = app.run("edit.select", json!({"tracks": ids, "start": r.start, "end": r.end}));
        }
        // On an automation lane the selected range is the selected automation (Pro Tools).
        app.auto_sel = s.track(track).and_then(|t| {
            let param = AutoParam::parse(&t.view)?;
            let points = t.lane(&param)?.points_in(r.start, r.end);
            (!points.is_empty() && !r.is_empty()).then_some(crate::AutoSelection { track, param, points })
        });
    }
    let out = p - inside;
    if out != egui::Vec2::ZERO && matches!(app.gesture, Some(Gesture::Select { .. } | Gesture::MoveClips { .. } | Gesture::RubberBand { .. })) {
        let k = 12.0 * ctx.input(|i| i.stable_dt).min(0.1);
        if out.x != 0.0 {
            let _ = app.engine.execute("view.scroll", &json!({"by_px": out.x * k}));
        }
        app.edit_layout.scroll_by(out.y * k, tl.height());
        ctx.request_repaint();
    }
}

fn finish_drag(app: &mut SoundApp, s: &Session, tl: Rect, p: Option<Pos2>) {
    // A separation grab's move joins the undo step of the separate that began it.
    let join = std::mem::take(&mut app.join_next_edit);
    match app.gesture.take() {
        Some(Gesture::MoveClips { clips, delta, from_track, to_track, copy: false, .. }) if join && s.edit.edit_mode != EditMode::Spot => {
            let spot = Spot::clips(s, grabbed_first(s, &clips, from_track), (to_track != from_track).then_some(to_track), delta);
            if let Some((id, params)) = spot.and_then(|sp| sp.command(s))
                && let Err(e) = app.engine.execute_joined(&id, &params)
            {
                app.ui.status = e.to_string();
            }
        }
        Some(Gesture::MoveClips { clips, delta, from_track, to_track, copy: false, .. }) => drop_clips(app, clips, delta, from_track, to_track),
        Some(Gesture::MoveClips { clips, delta, to_track, copy: true, keep_time, .. }) => {
            if app.ui.status == "Copy" {
                app.ui.status.clear();
            }
            let ids: Vec<u64> = clips.iter().map(|c| c.0).collect();
            let first = clips.iter().filter_map(|c| s.find_clip(*c)).map(|(_, c)| c.start).min().unwrap_or(0);
            let mut params = json!({"clips": ids, "track": to_track.0});
            if !keep_time {
                params["at"] = json!(first.saturating_add(delta).max(0));
            }
            if join {
                if let Err(e) = app.engine.execute_joined("clip.copy_to", &params) {
                    app.ui.status = e.to_string();
                }
            } else {
                let _ = app.run("clip.copy_to", params);
            }
        }
        Some(Gesture::Crossfade { track, edge, to }) => {
            // Centred on the join, as wide as the drag either way; `edit.fades_create` keeps it
            // inside the audio both clips have (and says when it had to make it shorter).
            let to = p.map_or(to, |p| sample_at(s, tl, p.x).max(0));
            let half = to.saturating_sub(edge).saturating_abs();
            if half > 0 {
                let _ = app.run(
                    "edit.fades_create",
                    json!({"tracks": [track.0], "start": edge.saturating_sub(half).max(0), "end": edge.saturating_add(half)}),
                );
            }
        }
        Some(Gesture::Fade { clip, fade_in, to, .. }) => {
            let to = p.map_or(to, |p| sample_at(s, tl, p.x).max(0));
            if let Some(fade) = s.find_clip(clip).and_then(|(_, c)| fade_drag_preview(c, fade_in, to)) {
                let _ = app.run(
                    "edit.fades_create",
                    json!({"clip": clip.0, "side": if fade_in { "in" } else { "out" }, "length": fade.len, "shape": fade.shape.label(), "curvature": fade.curvature}),
                );
            }
        }
        Some(Gesture::FadeCurve { clip, fade_in, curvature, anchor, height }) => {
            if let Some((_, c)) = s.find_clip(clip).filter(|(_, c)| c.length > 0) {
                let fade = if fade_in { c.fade_in } else { c.fade_out };
                let curvature = p.map_or(curvature, |p| fade_curve_drag_value(fade, anchor, height, p.y));
                if fade.len > 0 && (fade.curvature - curvature).abs() > 1e-6 {
                    let _ = app.run(
                        "edit.fades_create",
                        json!({"clip": clip.0, "side": if fade_in { "in" } else { "out" }, "length": fade.len, "shape": fade.shape.label(), "curvature": curvature}),
                    );
                }
            }
        }
        // Alt at the press: a stretch trim, the material stretched to the new edge.
        Some(Gesture::TrimStart { clip, to, stretch: true, .. }) => stretch_clip(app, clip, to, true),
        // Shift at the press: the loop trim, the material repeating to the new end.
        Some(Gesture::TrimEnd { clip, to, looped: true, .. }) => {
            let unchanged = app.engine.session().find_clip(clip).is_some_and(|(_, c)| c.end() == to);
            if !unchanged && let Err(e) = app.run("clip.loop_in_place", json!({"clip": clip.0, "end": to})) {
                app.ui.status = e;
            }
        }
        Some(Gesture::TrimEnd { clip, to, stretch: true, .. }) => stretch_clip(app, clip, to, false),
        Some(Gesture::WarpMarker { clip, index, to }) => {
            // (The moves made to hear the drag were taken back by `drive_drag`: this is its one step.)
            let _ = app.run("clip.warp_marker", json!({"clip": clip.0, "op": "move", "index": index, "to": to}));
        }
        Some(Gesture::TrimStart { clip, to, .. }) => trim_clip(app, clip, to, true),
        Some(Gesture::TrimEnd { clip, to, .. }) => trim_clip(app, clip, to, false),
        Some(Gesture::MidiClip { track, from, to }) => new_midi_clip(app, s, track, from, to),
        Some(Gesture::DrawWave { clip, ch, points, .. }) => {
            // One "Draw Samples" step for the whole stroke.
            if let Some((from, values)) = crate::sample_editor::stroke_values(&points)
                && let Err(e) = app.run("clip.draw_samples", json!({"clip": clip.0, "at": from, "values": values, "channel": ch}))
            {
                app.ui.status = e;
            }
        }
        Some(Gesture::Pencil { track, param, points, line }) => {
            // One "Draw Automation" step that replaces what was under the drag (no sawtooth).
            if let Some(param) = param.filter(|_| s.track(track).is_some())
                && !points.is_empty()
            {
                let pid = automation_id(&param);
                let series: Vec<(Samples, f32)> = points;
                // Shift at the press draws a line whatever the shape.
                let shape = if line { soundcraft_model::PencilShape::Line } else { soundcraft_engine::cmd::current_pencil_shape(s) };
                let _ = app.run("automation.draw", json!({"track": track.0, "param": pid, "points": series, "shape": shape.id()}));
            }
        }
        Some(Gesture::ZoomBox { start }) => {
            let Some(p) = p else { return };
            let a = sample_at(s, tl, start.min(p.x));
            let b = sample_at(s, tl, start.max(p.x));
            if b > a {
                let spp = ((b - a) as f64 / f64::from(tl.width())).max(0.25);
                let _ = app.run("view.zoom_set", json!({"samples_per_px": spp}));
                let _ = app.run("view.scroll", json!({"to": a}));
            }
        }
        _ => {}
    }
}

fn automation_id(p: &AutoParam) -> String {
    p.id()
}

/// Grid snapping while dragging; holding Cmd/Ctrl swaps Grid and Slip.
/// Where a trim of `clip`'s start (or end) dragged to `at` puts the edge. In relative Grid mode
/// the edge moves by whole grid steps from where it was, keeping its offset from the grid;
/// otherwise as [`drag_snap`].
fn trim_snap(s: &Session, clip: ClipId, start: bool, at: Samples, flip: bool) -> Samples {
    let relative = s.edit.edit_mode.is_grid() && s.edit.flag(ops::RELATIVE_GRID) && !flip;
    match s.find_clip(clip).filter(|_| relative) {
        Some((_, c)) => {
            let (g, ctx) = (&s.edit.grid, s.grid_ctx());
            let edge = if start { c.start } else { c.end() };
            let line = g.line_at_or_before(edge, &ctx);
            edge.saturating_add(g.snap(line.saturating_add(at.saturating_sub(edge)), &ctx).saturating_sub(line))
        }
        None => drag_snap(s, at, flip),
    }
}

fn drag_snap(s: &Session, at: Samples, flip: bool) -> Samples {
    let gridded = if s.edit.edit_mode.is_grid() != flip { s.edit.grid.snap(at, &s.grid_ctx()) } else { at };
    // The suspend modifier lets go of clip edges and markers too.
    if flip { gridded } else { ops::snap_point(s, at, gridded, magnet_reach(s), None, &[]) }
}

/// What a clip drag works out once per target track rather than every frame: where the tracks go
/// (None when the clips can't land there), each destination's earliest clip and Shuffle slots,
/// the clips that move (id, track, start) and the clip Grid snaps.
struct DragPlan {
    dest: Option<Vec<(TrackId, TrackId)>>,
    groups: Vec<(TrackId, Samples, Vec<Samples>)>,
    moving: Vec<(ClipId, TrackId, Samples)>,
    grabbed: Option<Clip>,
}

/// The [`DragPlan`] for `clips` grabbed at `grab_at` on track `from` and dragged onto `to`, kept
/// until the document, the Edit mode or the target changes.
fn drag_plan(ctx: &egui::Context, s: &Session, revision: u64, clips: &[ClipId], (from, to): (TrackId, TrackId), grab_at: Samples) -> Arc<DragPlan> {
    type Key = (u64, EditMode, Vec<ClipId>, TrackId, TrackId, Samples);
    let id = egui::Id::new("clip_drag_plan");
    let key: Key = (revision, s.edit.edit_mode, clips.to_vec(), from, to, grab_at);
    if let Some((k, plan)) = ctx.data(|d| d.get_temp::<(Key, Arc<DragPlan>)>(id))
        && k == key
    {
        return plan;
    }
    let dest = if to == from { Some(Vec::new()) } else { ops::destinations(s, clips, from, to) };
    let groups = match &dest {
        Some(d) if s.edit.edit_mode == EditMode::Shuffle => {
            ops::shuffle_groups(s, clips, d).into_iter().map(|(t, first)| (t, first, ops::shuffle_slots(s, t, clips))).collect()
        }
        _ => Vec::new(),
    };
    let ids: HashSet<ClipId> = clips.iter().copied().collect();
    let movable = |c: &&Clip| ids.contains(&c.id) && !ops::locked(c);
    let moving = s.tracks.iter().flat_map(|t| t.clips().iter().filter(movable).map(|c| (c.id, t.id, c.start))).collect();
    let mine: Vec<&Clip> = s.track(from).map(|t| t.clips().iter().filter(movable).collect()).unwrap_or_default();
    let grabbed = mine.iter().rev().find(|c| c.range().contains(grab_at)).or_else(|| mine.iter().min_by_key(|c| c.start)).map(|c| (*c).clone());
    let plan = Arc::new(DragPlan { dest, groups, moving, grabbed });
    ctx.data_mut(|d| d.insert_temp(id, (key, Arc::clone(&plan))));
    plan
}

/// How far a Grabber drag by `raw` from track `from` takes the clips in the current Edit mode.
/// Shuffle lands the earliest clip bound for the target track on a slot there, as
/// `edit.move_clips` does; Grid snaps the grabbed clip.
fn move_delta(plan: &DragPlan, s: &Session, from: TrackId, raw: Samples, flip: bool) -> Samples {
    let mode = s.edit.edit_mode;
    if mode == EditMode::Shuffle {
        let to = plan.dest.as_ref().map_or(from, |d| ops::lands(d, from));
        plan.groups
            .iter()
            .find(|g| g.0 == to)
            .map_or(raw, |(_, first, slots)| ops::nearest_slot(slots, first.saturating_add(raw)).saturating_sub(*first))
    } else if mode.is_grid() != flip
        && let Some(c) = &plan.grabbed
    {
        ops::grid_delta(s, c, raw, mode == EditMode::GridRelative)
    } else {
        raw
    }
}

/// How far either side of a clip's edge a press trims it, in points.
const TRIM_ZONE: f32 = 10.0;

/// The trim zone of a clip `width` points wide on screen: [`TRIM_ZONE`], but never more than a
/// third of the clip, so a short clip keeps a middle that moves it.
fn trim_zone(width: f32) -> f32 {
    TRIM_ZONE.min(width.max(0.0) / 3.0)
}

/// Which edge of a clip drawn from `xs` to `xe` a press at `x` grabs: `Some(true)` its start,
/// `Some(false)` its end, `None` neither.
fn edge_under(x: f32, xs: f32, xe: f32) -> Option<bool> {
    let zone = trim_zone(xe - xs);
    if (x - xs).abs() < zone {
        Some(true)
    } else if (x - xe).abs() < zone {
        Some(false)
    } else {
        None
    }
}

/// One clip of a Grabber drag where it is drawn while it moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MovedClip {
    clip: ClipId,
    /// The track it is on now and the one it lands on.
    from: TrackId,
    to: TrackId,
    start: Samples,
}

/// Where a Grabber drag (`gesture`) draws its clips while it moves: the place each would land if
/// let go now, worked out as the drop does (Shuffle slots, the tracks the clips go to). Empty when
/// the clips cannot land on the track under the pointer. Drawing only: the session changes once,
/// on release.
fn move_preview(ctx: &egui::Context, s: &Session, revision: u64, gesture: Option<&Gesture>) -> Vec<MovedClip> {
    let Some(Gesture::MoveClips { clips, delta, from_track, to_track, grab_at, .. }) = gesture else { return Vec::new() };
    let plan = drag_plan(ctx, s, revision, clips, (*from_track, *to_track), *grab_at);
    let Some(dest) = &plan.dest else { return Vec::new() };
    plan.moving
        .iter()
        .map(|&(clip, from, start)| {
            let to = ops::lands(dest, from);
            let start = plan.groups.iter().find(|g| g.0 == to).map_or(start.saturating_add(*delta), |(_, first, slots)| {
                ops::nearest_slot(slots, first.saturating_add(*delta)).saturating_add(start.saturating_sub(*first))
            });
            MovedClip { clip, from, to, start }
        })
        .collect()
}

/// The clip a trim gesture is dragging, as it would be if let go now (its track too): the edge
/// where the pointer has it and the material that edge shows. A stretch trim stretches the
/// material; the loop trim repeats it. Drawing only, from the clip's existing overview.
fn trim_preview(s: &Session, gesture: Option<&Gesture>) -> Option<(TrackId, Clip)> {
    let (id, start, to, stretch, looped) = match gesture? {
        Gesture::TrimStart { clip, to, stretch, .. } => (*clip, true, *to, *stretch, false),
        Gesture::TrimEnd { clip, to, stretch, looped, .. } => (*clip, false, *to, *stretch, *looped),
        _ => return None,
    };
    let (track, c) = s.find_clip(id)?;
    Some((track, trimmed_clip(s, c, start, to, stretch, looped)))
}

/// How see-through a clip's live preview is while it is dragged or trimmed.
const PREVIEW_OPACITY: f32 = 0.8;
/// How faint a dragged or trimmed clip's own place is until the drop.
const LEFT_BEHIND_OPACITY: f32 = 0.35;

/// The clips whose place on the timeline is left behind by the gesture: a move (not a copy) or a
/// trim. They are dimmed there while their preview follows the pointer.
fn left_behind(ctx: &egui::Context, s: &Session, revision: u64, gesture: Option<&Gesture>) -> HashSet<ClipId> {
    match gesture {
        Some(Gesture::MoveClips { copy: false, .. }) => move_preview(ctx, s, revision, gesture).into_iter().map(|m| m.clip).collect(),
        Some(Gesture::TrimStart { clip, .. } | Gesture::TrimEnd { clip, .. }) => HashSet::from([*clip]),
        _ => HashSet::new(),
    }
}

/// [`trim_preview`]'s clip: `c` with its start (or end) moved to `to`.
fn trimmed_clip(s: &Session, c: &Clip, start: bool, to: Samples, stretch: bool, looped: bool) -> Clip {
    let mut n = c.clone();
    let (a, b) = if start { (to.min(c.end().saturating_sub(1)).max(0), c.end()) } else { (c.start, to.max(c.start.saturating_add(1))) };
    if stretch && (c.is_audio() || matches!(c.content, ClipContent::Midi { .. })) {
        let rel = (b - a) as f64 / c.length.max(1) as f64;
        if let ClipContent::Midi { sequence } = &mut n.content {
            for note in &mut sequence.notes {
                note.start = soundcraft_time::to_samples(note.start as f64 * rel);
                note.length = soundcraft_time::to_samples(note.length as f64 * rel).max(1);
            }
        } else {
            n.stretch = c.stretch_ratio() * rel;
        }
        let scale = |x: Samples| soundcraft_time::to_samples(x as f64 * rel);
        n.fade_in.len = scale(c.fade_in.len);
        n.fade_out.len = scale(c.fade_out.len);
        n.gain_env.iter_mut().for_each(|p| p.0 = scale(p.0));
        n.loop_len = scale(c.loop_len);
        n.loop_phase = scale(c.loop_phase);
        (n.start, n.length) = (a, b - a);
    } else if looped && c.is_audio() && !start {
        if n.loop_len <= 0 {
            (n.loop_len, n.loop_phase) = (c.length.max(1), 0);
        }
        n.length = b - a;
        n.clamp_fades();
    } else if start {
        n.trim_start_to(a);
        // The notes stay where they sound: re-anchored to the new start, as the engine does.
        let ticks = s.tempo.samples_to_ticks(a, s.sample_rate) - s.tempo.samples_to_ticks(c.start, s.sample_rate);
        if let ClipContent::Midi { sequence } = &mut n.content {
            sequence.notes.iter_mut().for_each(|note| note.start = note.start.saturating_sub(ticks));
        }
    } else {
        n.trim_end_to(b);
    }
    n
}

/// The dragged clips with one from the grabbed track first: `edit.move_clips` sends that track to
/// the target and the others along with it.
fn grabbed_first(s: &Session, clips: &[ClipId], from: TrackId) -> Vec<ClipId> {
    let mut v = clips.to_vec();
    v.sort_by_key(|c| s.find_clip(*c).is_none_or(|(t, _)| t != from));
    v
}

fn drop_clips(app: &mut SoundApp, clips: Vec<ClipId>, delta: Samples, from: TrackId, to: TrackId) {
    let s = app.engine.session();
    let spot = Spot::clips(s, grabbed_first(s, &clips, from), (to != from).then_some(to), delta);
    spot_or_run(app, spot);
}

fn stretch_clip(app: &mut SoundApp, clip: ClipId, to: Samples, start: bool) {
    let unchanged = app.engine.session().find_clip(clip).is_some_and(|(_, c)| if start { c.start == to } else { c.end() == to });
    if !unchanged {
        let edge = if start { "start" } else { "end" };
        if let Err(e) = app.run("clip.stretch_to", json!({"clip": clip.0, edge: to})) {
            app.ui.status = e;
        }
    }
}

fn trim_clip(app: &mut SoundApp, clip: ClipId, to: Samples, start: bool) {
    let spot = Spot::trim(app.engine.session(), clip, start, to);
    spot_or_run(app, spot);
}

/// Spot mode asks for exact positions first; the other modes make the edit straight away.
fn spot_or_run(app: &mut SoundApp, spot: Option<Spot>) {
    let Some(spot) = spot else { return };
    if app.engine.session().edit.edit_mode == EditMode::Spot {
        app.dialogs.open = Some(Dialog::Spot(spot));
    } else if let Some((id, params)) = spot.command(app.engine.session()) {
        let _ = app.run(&id, params);
    }
}

/// Whole bars from `from` to `to` (at least one), inside the gap between clips where `from` is.
fn midi_clip_span(s: &Session, track: TrackId, from: Samples, to: Samples) -> Option<Range> {
    let clips = s.track(track)?.clips();
    let bar = GridValue::Note { value: NoteValue::Bar, dotted: false, triplet: false };
    let start = bar.line_at_or_before(from.min(to), &s.grid_ctx());
    let last = from.max(to);
    let mut end = bar.line_at_or_before(last, &s.grid_ctx());
    if end < last || end <= start {
        end = bar.next_line(end, &s.grid_ctx());
    }
    let prev = clips.iter().map(Clip::end).filter(|&e| e <= from).max().unwrap_or(start);
    let next = clips.iter().map(|c| c.start).filter(|&b| b > from).min().unwrap_or(end);
    let r = Range::new(start.max(prev), end.min(next));
    (!r.is_empty()).then_some(r)
}

fn new_midi_clip(app: &mut SoundApp, s: &Session, track: TrackId, from: Samples, to: Samples) {
    if let Some(r) = midi_clip_span(s, track, from, to)
        && let Ok(v) = app.run("midi.new_clip", json!({"track": track.0, "start": r.start, "end": r.end}))
    {
        let _ = app.run("edit.select", json!({"clips": [v["clip"]]}));
    }
}

/// The ML jobs for a track or clip (`target` = `{"track": id}` or `{"clip": id}`): each opens
/// its dialog.
fn ml_menu(app: &mut SoundApp, ui: &mut Ui, target: serde_json::Value) {
    for (id, label, _) in crate::ml_ui::MENU_ITEMS.iter().filter(|m| m.0.starts_with("ui.ml.")) {
        if ui.button(*label).clicked() {
            let _ = app.run(id, target.clone());
            ui.close();
        }
    }
}

fn clip_context_menu(app: &mut SoundApp, ui: &mut Ui, clip: Option<ClipId>) {
    let Some(c) = clip else {
        if ui.button("Paste").clicked() {
            let _ = app.run("edit.paste", json!({}));
        }
        return;
    };
    let ids = json!([c.0]);
    for (label, cmd) in [
        ("Mute/Unmute", "edit.mute_clips"),
        ("Edit Lock/Unlock", "clip.edit_lock"),
        ("Time Lock/Unlock", "clip.time_lock"),
        ("Quantize to Grid", "clip.quantize_to_grid"),
        ("Render Clip Gain", "clip.gain_render"),
        ("Bring to Front", "clip.bring_to_front"),
        ("Send to Back", "clip.send_to_back"),
    ] {
        if ui.button(label).clicked() {
            let _ = app.run(cmd, json!({"clips": ids}));
        }
    }
    ui.separator();
    if ui.button("Rename...").clicked() {
        let name = app.engine.session().find_clip(c).map(|(_, x)| x.name.clone()).unwrap_or_default();
        app.dialogs.open_rename_clip(c, &name);
    }
    if ui.button("Notes...").clicked() {
        let text = app.engine.session().find_clip(c).map(|(_, x)| x.notes.clone()).unwrap_or_default();
        app.dialogs.open_clip_notes(c, &text);
    }
    if ui.button("Delete").clicked() {
        let _ = app.run("edit.select", json!({"clips": ids}));
        let _ = app.run("edit.clear", json!({}));
    }
    // The tracks of the same kind the clip can be copied onto.
    let targets: Vec<(TrackId, String)> = {
        let s = app.engine.session();
        s.find_clip(c)
            .and_then(|(own, _)| s.track(own))
            .map(|from| {
                s.tracks
                    .iter()
                    .filter(|t| t.id != from.id && t.kind.has_playlist() && (t.kind == from.kind || (t.kind.is_midi() && from.kind.is_midi())))
                    .map(|t| (t.id, t.name.clone()))
                    .collect()
            })
            .unwrap_or_default()
    };
    ui.add_enabled_ui(!targets.is_empty(), |ui| {
        ui.menu_button("Duplicate to Track", |ui| {
            for (id, name) in &targets {
                if ui.button(name).clicked() {
                    let _ = app.run("clip.copy_to", json!({"clips": [c.0], "track": id.0}));
                    ui.close();
                }
            }
        });
    });
    clean_menu(app, ui, c);
    crate::midi_fx_menu::clip_menu(app, ui, c);
    crate::field_menu::clip_menu(app, ui, c);
    if app.engine.session().find_clip(c).is_some_and(|(_, x)| x.is_audio()) {
        ui.separator();
        if ui.button("Tune Vocal…").on_hover_text("Open the Vocal Editor on this clip").clicked() {
            let _ = app.run("ui.vocal_editor", json!({"clip": c.0}));
            ui.close();
        }
        if ui.button("Detect Tempo…").on_hover_text("Find the beats and write the tempo map").clicked() {
            // The selected clips when this one is among them, else this clip.
            let sel = &app.engine.session().edit.selected_clips;
            let clips: Vec<u64> = if sel.contains(&c) { sel.iter().map(|x| x.0).collect() } else { vec![c.0] };
            if let Err(e) = crate::tempo_ui::open(app, &json!({"source": "clips", "clips": clips})) {
                app.ui.status = e;
            }
            ui.close();
        }
    }
    crate::loop_tempo::clip_menu(app, ui, c);
    crate::ara_ui::clip_menu(app, ui, c);
    ui.separator();
    ml_menu(app, ui, json!({"clip": c.0}));
}

/// Clean Vocal's controls on a cleaned clip: Original/Cleaned, the Amount (a drag is one undo
/// step) and Commit.
fn clean_menu(app: &mut SoundApp, ui: &mut Ui, c: ClipId) {
    let Some(k) = app.engine.session().find_clip(c).and_then(|(_, x)| x.clean_alt().copied()) else { return };
    ui.separator();
    ui.label(egui::RichText::new("Clean Vocal").small());
    let missing = app.engine.session().find_clip(c).is_some_and(|(_, x)| app.engine.session().clean_missing(x));
    if missing {
        ui.colored_label(Color32::from_rgb(220, 140, 40), "The cleaned audio is missing: the clip plays the original.");
        if ui.button("Re-run Clean Vocal…").clicked() {
            let _ = app.run("ui.ml.clean", json!({"clip": c.0}));
        }
        if ui.button("Remove Cleaned Version").clicked() {
            let _ = app.run("clip.clean_remove", json!({"clip": c.0}));
        }
        return;
    }
    let mut cleaned = !k.bypass;
    if ui.checkbox(&mut cleaned, "Cleaned (off: Original)").changed() {
        let _ = app.run("clip.clean_mix", json!({"clip": c.0, "bypass": !cleaned}));
    }
    let mut amount = k.amount() * 100.0;
    let r = ui.add_enabled(cleaned, egui::Slider::new(&mut amount, 0.0..=100.0).suffix(" %").text("Amount"));
    if r.changed() {
        let _ = app.engine.execute_merged("clip.clean_mix", &json!({"clip": c.0, "mix": amount}), &format!("clean_mix:{}", c.0));
    }
    if r.drag_stopped() || (r.changed() && !r.dragged()) {
        app.engine.end_merge();
    }
    if ui.button("Commit Clean Vocal").on_hover_text("Render this mix into one audio file and drop the other").clicked() {
        let _ = app.run("clip.clean_commit", json!({"clip": c.0}));
    }
    if ui.button("Remove Cleaned Version").on_hover_text("Drop the cleaned audio: the clip plays the original").clicked() {
        let _ = app.run("clip.clean_remove", json!({"clip": c.0}));
    }
}

/// Next follow state after observing one frame: `(hold, follow_to)`.
///
/// The view is ours to move only while nothing else moved it: when the
/// session scroll differs from both the last seen value and our own last
/// follow target, something else (a manual pan, scrollbar, universe jump,
/// or programmatic scroll) took over, so the follow pauses (`hold`) and no
/// jump is issued. Stopping clears the hold; in Page mode so does the
/// playhead showing again (Continuous and Centre always show it, so their
/// hold lasts until the transport stops or starts). While playing, the
/// target comes from [`crate::timeline_link::follow_target`]: Page turns at
/// 90 % to land at 10 %, Continuous holds the playhead a third in, Centre at
/// the middle; `none`/`after_playback` leave the view alone.
#[allow(clippy::too_many_arguments)]
fn follow_update(
    playing: bool,
    mode: crate::timeline_link::Follow,
    cur: Samples,
    span: Samples,
    last_scroll: Samples,
    last_follow_to: Option<Samples>,
    hold: bool,
    pos: Samples,
) -> (bool, Option<Samples>) {
    use crate::timeline_link::Follow;
    if !playing || !mode.follows() {
        return (false, None);
    }
    let visible = pos >= cur && pos <= cur.saturating_add(span);
    let taken = cur != last_scroll && Some(cur) != last_follow_to;
    let mut hold = hold || taken;
    if hold && visible && mode == Follow::Page && !taken {
        hold = false;
    }
    if hold {
        return (true, None);
    }
    (false, crate::timeline_link::follow_target(mode, cur, span, pos))
}

/// Selection overlay, insertion point and playhead across rulers and tracks.
/// While playing, auto-scroll keeps the playhead in view for the follow
/// modes (`page`/`continuous`/`center`) — but any outside view move (a manual
/// pan, scrollbar, universe jump, or programmatic scroll) pauses it, so the
/// timeline can be inspected anywhere during playback. Scrolling back to the
/// playhead, stopping/starting, or re-selecting a scrolling mode resumes the
/// follow. `none` and `after_playback` never scroll during playback.
fn overlay(app: &mut SoundApp, ui: &mut Ui, tl: Rect, area: Rect) {
    let t = Tokens::current();
    let mut scroll_to: Option<Samples> = None;
    let s = app.engine.session();
    let painter = ui.painter().with_clip_rect(area);
    if s.edit.flag("view.marker.ruler_lines") {
        for m in &s.markers {
            let x = x_of(s, tl, m.start);
            if x > tl.min.x && x < tl.max.x {
                painter.line_segment(
                    [pos2(x, tl.min.y), pos2(x, tl.max.y)],
                    Stroke::new(1.0, m.color.map_or(Color32::from_rgba_unmultiplied(232, 200, 64, 70), |c| rgb(c).gamma_multiply(0.4))),
                );
            }
        }
    }
    let sel = s.edit.selection;
    // Timeline selection markers on the main ruler.
    if !sel.is_empty() {
        for x in [x_of(s, tl, sel.start), x_of(s, tl, sel.end)] {
            painter.add(Shape::convex_polygon(
                vec![pos2(x - 5.0, area.min.y + 2.0), pos2(x + 5.0, area.min.y + 2.0), pos2(x, area.min.y + 9.0)],
                t.accent,
                Stroke::NONE,
            ));
        }
    } else if !app.is_playing() {
        let x = x_of(s, tl, sel.start);
        let now = ui.input(|i| i.time);
        let (id, key) = (ui.id().with("insertion_blink"), (sel.start, s.edit.selected_tracks.clone()));
        let since = ui.ctx().data_mut(|d| {
            let (last, since) = d.get_temp_mut_or_insert_with(id, || (key.clone(), now));
            if *last != key {
                *last = key;
                *since = now;
            }
            *since
        });
        let phase = (now - since) * 2.0;
        if (phase as i64) % 2 == 0 {
            for (id, r) in &app.edit_layout.rows {
                if s.edit.selected_tracks.contains(&TrackId(*id)) {
                    painter.line_segment([pos2(x, r[1].max(tl.min.y)), pos2(x, r[3])], Stroke::new(1.0, t.insertion));
                }
            }
        }
        ui.ctx().request_repaint_after_secs(((1.0 - phase.fract()) / 2.0) as f32);
    }
    if app.is_playing() {
        let x = x_of(s, tl, app.position());
        painter.line_segment([pos2(x, area.min.y), pos2(x, area.max.y)], Stroke::new(1.5, t.playhead));
        // Session reads first (owned copies), then the layout mutation: the
        // two borrow disjoint fields.
        let pos = app.position();
        let cur = s.edit.zoom.scroll;
        let mode = crate::timeline_link::Follow::of(s);
        let span = (f64::from(tl.width().max(1.0)) * s.edit.zoom.samples_per_px).clamp(1.0, 1e15) as Samples;
        let layout = &mut app.edit_layout;
        let (hold, follow_to) = follow_update(true, mode, cur, span, layout.last_scroll, layout.last_follow_to, layout.follow_hold, pos);
        layout.follow_hold = hold;
        layout.last_scroll = cur;
        layout.last_follow_to = follow_to;
        scroll_to = follow_to;
    }
    // A clip move or trim: the clips themselves where they would land, slightly see-through (their
    // places left behind are dimmed in `track_row`). Drawing only; the drop makes the one edit.
    let mut previews: Vec<(TrackId, Clip, TrackId)> = Vec::new();
    for m in move_preview(ui.ctx(), s, app.engine.revision, app.gesture.as_ref()) {
        if let Some(c) = s.track(m.from).and_then(|t| t.clips().iter().find(|c| c.id == m.clip)) {
            previews.push((m.from, Clip { start: m.start, ..c.clone() }, m.to));
        }
    }
    if let Some((t, c)) = trim_preview(s, app.gesture.as_ref()) {
        previews.push((t, c, t));
    }
    let mut ghost = painter.with_clip_rect(tl.intersect(area));
    ghost.multiply_opacity(PREVIEW_OPACITY);
    for (from, clip, to) in &previews {
        if let (Some(track), Some(dest), Some((_, r))) = (s.track(*from), s.track(*to), app.edit_layout.rows.iter().find(|(i, _)| *i == to.0)) {
            let lane = lane_rect(dest, Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3])), tl);
            draw_clip(app, &ghost.with_clip_rect(lane), s, track, clip, tl, lane, ClipLook::Preview);
        }
    }
    if let Some(Gesture::MidiClip { track, from, to }) = &app.gesture
        && let Some(r) = midi_clip_span(s, *track, *from, *to)
        && let Some((_, row)) = app.edit_layout.rows.iter().find(|(i, _)| *i == track.0)
    {
        let ghost = Rect::from_min_max(pos2(x_of(s, tl, r.start), row[1] + 1.0), pos2(x_of(s, tl, r.end), row[3] - 1.0));
        painter.rect_stroke(ghost, 2.0, Stroke::new(2.0, Color32::WHITE), StrokeKind::Inside);
    }
    if let Some(Gesture::Crossfade { track, edge, to }) = &app.gesture
        && let Some((_, r)) = app.edit_layout.rows.iter().find(|(id, _)| *id == track.0)
    {
        // The crossfade being drawn: its span shaded on the track.
        let half = to.saturating_sub(*edge).saturating_abs();
        let (x0, x1) = (x_of(s, tl, edge.saturating_sub(half)), x_of(s, tl, edge.saturating_add(half)));
        painter.rect_filled(Rect::from_min_max(pos2(x0, r[1]), pos2(x1.max(x0 + 1.0), r[3])), 0.0, Color32::from_white_alpha(40));
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
    }
    if let Some(at) = scroll_to {
        let _ = app.engine.execute("view.scroll", &json!({"to": at}));
    }
    if matches!(app.gesture, Some(Gesture::Fade { .. })) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
    } else if matches!(app.gesture, Some(Gesture::FadeCurve { .. })) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    use crate::timeline_link::Follow;
    const SPAN: Samples = 10_000;

    #[test]
    fn follow_jumps_to_offscreen_playhead_while_playing() {
        // Steady view, Page, the playhead left the screen: the page turns, the playhead 10 % in.
        assert_eq!(follow_update(true, Follow::Page, 1_000, SPAN, 1_000, None, false, 96_000), (false, Some(95_000)));
        // Past 90 % of the width already turns it.
        assert_eq!(follow_update(true, Follow::Page, 1_000, SPAN, 1_000, None, false, 10_500), (false, Some(9_500)));
    }

    /// A clip's own automation shows over the clip in the track's lane: the volume as it plays
    /// there (the clip's -6 dB on the track's 0 dB) with the clip's point on it.
    #[test]
    fn clip_automation_shows_over_its_clip() {
        let mut s = Session::default();
        let t = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let mut c = soundcraft_model::Clip::audio(id, "c", soundcraft_model::SourceId(1), 0, 48_000, 48_000);
        let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Volume);
        lane.set_point(1_000, -6.0);
        c.automation.push(lane);
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
        s.track_mut(t).unwrap().refresh_played();
        let tl = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 100.0));
        let lane_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 60.0));
        s.edit.zoom.scroll = 0;
        s.edit.zoom.samples_per_px = 192.0;
        let tr = s.track(t).unwrap().clone();
        let lines = clip_automation_lines(&s, &tr, &AutoParam::Volume, tl, lane_rect);
        assert_eq!(lines.len(), 1);
        let l = &lines[0];
        let (cx0, cx1) = (x_of(&s, tl, 48_000), x_of(&s, tl, 96_000).min(1000.0));
        assert!((l.x0 - cx0).abs() < 1e-3 && (l.x1 - cx1).abs() < 1e-3, "over the clip: {} {} vs {cx0} {cx1}", l.x0, l.x1);
        assert_eq!(l.points.len(), 1);
        let y = auto_y(lane_rect, lane_range(&tr, &AutoParam::Volume), -6.0);
        assert!((l.points[0].y - y).abs() < 0.5, "at -6 dB: {} vs {y}", l.points[0].y);
        // No lane of its own for pan: nothing shows.
        assert!(clip_automation_lines(&s, &tr, &AutoParam::Pan(0), tl, lane_rect).is_empty());
    }

    #[test]
    fn follow_leaves_onscreen_playhead_alone() {
        assert_eq!(follow_update(true, Follow::Page, 1_000, SPAN, 1_000, None, false, 6_000), (false, None));
    }

    #[test]
    fn continuous_and_centre_scroll_with_the_playhead() {
        // Continuous: the playhead a third in, every frame (no jump to the left edge).
        let (_, to) = follow_update(true, Follow::Continuous, 0, 9_000, 0, None, false, 6_000);
        assert_eq!(to, Some(3_000));
        let (_, to) = follow_update(true, Follow::Continuous, 3_000, 9_000, 0, Some(3_000), false, 6_100);
        assert_eq!(to, Some(3_100), "our own move is not a takeover: it keeps scrolling");
        // Centre: the playhead at the middle.
        assert_eq!(follow_update(true, Follow::Centre, 0, SPAN, 0, None, false, 8_000), (false, Some(3_000)));
        // A pan by hand holds them until the transport stops.
        assert_eq!(follow_update(true, Follow::Centre, 50_000, SPAN, 3_000, Some(3_000), false, 8_100), (true, None));
        assert_eq!(follow_update(true, Follow::Centre, 50_000, SPAN, 50_000, None, true, 52_000), (true, None), "visible, still held");
    }

    #[test]
    fn follow_never_scrolls_when_stopped_nor_in_free_modes() {
        assert_eq!(follow_update(false, Follow::Page, 1_000, SPAN, 1_000, None, false, 96_000), (false, None));
        // `none`/`after_playback` never follow, even with a steady view.
        assert_eq!(follow_update(true, Follow::Off, 1_000, SPAN, 1_000, None, false, 96_000), (false, None));
        assert_eq!(follow_update(true, Follow::Off, 9_000, SPAN, 1_000, None, false, 96_000), (false, None));
    }

    #[test]
    fn outside_view_move_pauses_the_follow() {
        // The view moved and it was not our own jump: pause, no jump.
        assert_eq!(follow_update(true, Follow::Page, 9_000, SPAN, 1_000, None, false, 96_000), (true, None));
        // A held view stays held while it sits still elsewhere.
        assert_eq!(follow_update(true, Follow::Page, 9_000, SPAN, 9_000, None, true, 96_000), (true, None));
    }

    #[test]
    fn own_follow_jump_is_not_mistaken_for_a_takeover() {
        // The scroll equals the target we issued last frame: keep following.
        assert_eq!(follow_update(true, Follow::Page, 95_000, SPAN, 1_000, Some(95_000), false, 107_000), (false, Some(106_000)));
    }

    #[test]
    fn hold_clears_when_playhead_returns_or_transport_stops() {
        assert_eq!(follow_update(true, Follow::Page, 9_000, SPAN, 9_000, None, true, 12_000), (false, None));
        assert_eq!(follow_update(false, Follow::Page, 9_000, SPAN, 9_000, None, true, 96_000), (false, None));
    }

    fn harness(n: usize) -> Harness<'static, SoundApp> {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": n})).unwrap();
        harness_with(engine)
    }

    fn harness_with(engine: soundcraft_engine::Engine) -> Harness<'static, SoundApp> {
        let app = SoundApp::new(engine, None, crate::Services::default());
        let builder = Harness::builder().with_size(vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0);
        let builder = if soundcraft_engine::brand::env_var_os("FADE_SHOTS").is_some() { builder.wgpu() } else { builder };
        let mut h = builder.build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.input_mut().max_texture_side = Some(8192);
        h.run_steps(4);
        h
    }

    /// On a track showing Clip Gain, a drag on the line makes a breakpoint and moves it (one undo
    /// step), a drag on a breakpoint moves it between its neighbours, and Alt-click deletes it.
    #[test]
    fn the_clip_gain_line_takes_new_points_drags_and_deletes_them() {
        let mut h = smart_demo();
        let (clip, lane) = clip_on_screen(&h, |a, b| b - a > 200.0 && a > timeline(&h).min.x);
        let track = h.state().engine.session().find_clip(clip.id).unwrap().0;
        h.state_mut().engine.execute("track.view", &json!({"track": track.0, "view": "clip_gain"})).unwrap();
        h.step();
        let s = h.state().engine.session().clone();
        let tl = timeline(&h);
        let (top, bottom) = gain_span(&s, lane);
        let x = x_of(&s, tl, clip.start) + 80.0;
        let on_line = pos2(x, gain_y(clip.gain_db, top, bottom));
        let undo_len = h.state().engine.undo_history().len();
        drag(&mut h, on_line, on_line + vec2(0.0, -20.0));
        let c = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert_eq!(c.gain_env.len(), 1, "{:?}", c.gain_env);
        assert!(c.gain_env[0].1 > 1.0, "dragged up: {:?}", c.gain_env);
        assert_eq!(h.state().engine.undo_history().len(), undo_len + 1, "made and moved in one step");
        // A second point to the right, then drag the first past it: it stops at its neighbour.
        let right = pos2(x + 100.0, gain_y(c.gain_db + c.gain_env[0].1, top, bottom));
        drag(&mut h, right, right + vec2(0.0, 12.0));
        let c = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert_eq!(c.gain_env.len(), 2, "{:?}", c.gain_env);
        let first = pos2(x_of(&s, tl, c.start + c.gain_env[0].0), gain_y(c.gain_db + c.gain_env[0].1, top, bottom));
        drag(&mut h, first, first + vec2(300.0, 0.0));
        let c = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert_eq!(c.gain_env.len(), 2);
        assert!(c.gain_env[0].0 < c.gain_env[1].0, "kept before its neighbour: {:?}", c.gain_env);
        // Alt-click deletes the second.
        let second = pos2(x_of(&s, tl, c.start + c.gain_env[1].0), gain_y(c.gain_db + c.gain_env[1].1, top, bottom));
        click_with(&mut h, second, egui::Modifiers::ALT);
        h.run_steps(2);
        assert_eq!(h.state().engine.session().find_clip(clip.id).unwrap().1.gain_env.len(), 1);
    }

    /// On a track showing Warp, a click on a clip adds a warp marker, a drag moves it (the clip
    /// re-renders once, on release) and Alt-click deletes it.
    #[test]
    fn warp_markers_are_added_dragged_and_deleted_on_the_clip() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |a, b| b - a > 300.0 && a > tl.min.x + 10.0 && b < tl.max.x - 10.0);
        let track = h.state().engine.session().find_clip(clip.id).unwrap().0;
        h.state_mut().engine.execute("track.view", &json!({"track": track.0, "view": "warp"})).unwrap();
        h.step();
        let s = h.state().engine.session().clone();
        let x = x_of(&s, tl, clip.start) + 150.0;
        let y = lane.center().y + lane.height() / 4.0;
        click_with(&mut h, pos2(x, y), egui::Modifiers::NONE);
        h.run_steps(2);
        let c = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert_eq!(c.warp.len(), 3, "first, the new one, last: {:?}", c.warp);
        assert_eq!(c.source(), clip.source(), "adding a marker renders nothing");
        let at = warp_positions(h.state().engine.session(), &c)[1];
        let undo_len = h.state().engine.undo_history().len();
        // Dragged: the marker moves (and is heard) before the release.
        let (from, to) = (pos2(x_of(&s, tl, at), y), pos2(x_of(&s, tl, at) + 40.0, y));
        h.hover_at(from);
        h.drag_at(from);
        h.step();
        for k in 1..=8 {
            h.hover_at(from + (to - from) * (k as f32 / 8.0));
            h.step();
        }
        let c = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert!(warp_positions(h.state().engine.session(), &c)[1] > at, "moved while dragging");
        h.drop_at(to);
        h.step();
        let c = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        let moved = warp_positions(h.state().engine.session(), &c)[1];
        assert!(moved > at, "{at} → {moved}");
        assert_ne!(c.source(), clip.source(), "the clip plays the warped render");
        assert_eq!((c.start, c.length), (clip.start, clip.length), "the clip keeps its place");
        let hist = h.state().engine.undo_history();
        assert_eq!(hist.len(), undo_len + 1, "one step: {:?}", &hist[undo_len..]);
        click_with(&mut h, pos2(x_of(&s, tl, moved), y), egui::Modifiers::ALT);
        h.run_steps(2);
        assert_eq!(h.state().engine.session().find_clip(clip.id).unwrap().1.warp.len(), 2);
    }

    /// Alt held as a trim starts makes it a stretch trim: the clip takes the new length by
    /// stretching its material rather than showing more or less of it.
    #[test]
    fn an_alt_trim_stretches_the_clip() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |a, b| b - a > 120.0 && a > tl.min.x + 10.0 && b < tl.max.x - 200.0);
        let s = h.state().engine.session().clone();
        // Mid-height: the clip ends where the next begins, and the lower corner of a join is the
        // Smart Tool's crossfade zone.
        let edge = pos2(x_of(&s, tl, clip.end()) - 2.0, lane.center().y);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
        drag(&mut h, edge, edge + vec2(80.0, 0.0));
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        h.step();
        let now = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert_eq!(now.start, clip.start);
        assert!(now.length > clip.length, "{} → {}", clip.length, now.length);
        assert!(now.source() != clip.source() || (now.stretch - 1.0).abs() > 1e-9, "the material is stretched, not uncovered");
    }

    /// A Grabber drag from empty space boxes clips across tracks; Shift adds to what was selected.
    #[test]
    fn a_grabber_box_from_empty_space_selects_the_clips_it_touches() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": 3})).unwrap();
        engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
        let s = engine.session_mut();
        let ids: Vec<TrackId> = s.tracks.iter().map(|t| t.id).collect();
        let mut made = Vec::new();
        for (i, t) in ids.iter().enumerate() {
            let id = s.new_clip_id();
            let start = 48_000 * (1 + i as i64);
            s.track_mut(*t).and_then(|t| t.playlist_mut()).unwrap().clips =
                vec![Clip::audio(id, "c", soundcraft_model::SourceId(1), 0, start, 24_000)];
            made.push((id, start));
        }
        let mut h = harness_with(engine);
        let s = h.state().engine.session().clone();
        let tl = timeline(&h);
        // From before the first clip on track 1, down to track 2, ending inside track 2's clip.
        let from = pos2(x_of(&s, tl, made[0].1) - 30.0, row(&h, 0).center().y);
        let to = pos2(x_of(&s, tl, made[1].1) + 5.0, row(&h, 1).center().y);
        drag(&mut h, from, to);
        let mut sel = h.state().engine.session().edit.selected_clips.clone();
        sel.sort();
        assert_eq!(sel, vec![made[0].0, made[1].0]);
        // Shift: the third track's clip is added.
        let from = pos2(x_of(&s, tl, made[2].1) - 30.0, row(&h, 2).center().y);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        drag(&mut h, from, from + vec2(60.0, 0.0));
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        assert_eq!(h.state().engine.session().edit.selected_clips.len(), 3);
    }

    #[test]
    fn a_file_time_stamp_at_the_end_of_the_range_draws() {
        let mut engine = soundcraft_engine::demo::demo_engine();
        let s = engine.session_mut();
        s.edit.flags.insert("view.clip.time.original".into());
        s.sources.iter_mut().for_each(|src| src.time_reference = i64::MAX as u64);
        harness_with(engine).run_steps(2);
    }

    fn smart_demo() -> Harness<'static, SoundApp> {
        let mut engine = soundcraft_engine::demo::demo_engine();
        engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
        engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
        harness_with(engine)
    }

    fn row(h: &Harness<SoundApp>, i: usize) -> Rect {
        rect(h.state().edit_layout.rows[i].1)
    }

    fn row_ids(h: &Harness<SoundApp>) -> Vec<TrackId> {
        h.state().edit_layout.rows.iter().map(|(i, _)| TrackId(*i)).collect()
    }

    fn timeline(h: &Harness<SoundApp>) -> Rect {
        rect(h.state().edit_layout.timeline)
    }

    fn lane_point(h: &Harness<SoundApp>, i: usize) -> Pos2 {
        pos2(timeline(h).min.x + 100.0, row(h, i).min.y + 10.0)
    }

    fn clip_on_screen(h: &Harness<SoundApp>, ok: impl Fn(f32, f32) -> bool) -> (Clip, Rect) {
        let (s, tl) = (h.state().engine.session(), timeline(h));
        h.state()
            .edit_layout
            .rows
            .iter()
            .filter_map(|(id, r)| s.track(TrackId(*id)).map(|t| (t, r)))
            .find_map(|(t, r)| {
                let c = t.clips().iter().find(|c| ok(x_of(s, tl, c.start), x_of(s, tl, c.end())))?;
                Some((c.clone(), lane_rect(t, rect(*r), tl)))
            })
            .expect("no such clip on screen")
    }

    fn start_drag(h: &mut Harness<SoundApp>, at: Pos2) {
        h.hover_at(at);
        h.drag_at(at);
        h.hover_at(at + vec2(20.0, 0.0));
        h.step();
    }

    fn drag(h: &mut Harness<SoundApp>, from: Pos2, to: Pos2) {
        h.hover_at(from);
        h.drag_at(from);
        for k in 1..=8 {
            h.hover_at(from + (to - from) * (k as f32 / 8.0));
        }
        h.drop_at(to);
        h.step();
    }

    fn quick_drag(h: &mut Harness<SoundApp>, at: Pos2, to: Pos2) {
        h.hover_at(at);
        h.drag_at(at);
        h.hover_at(at + (to - at) * 0.75);
        h.hover_at(to);
        h.drop_at(to);
        h.step();
    }

    fn click(h: &mut Harness<SoundApp>, at: Pos2) {
        h.hover_at(at);
        h.drag_at(at);
        h.drop_at(at);
        h.step();
    }

    fn click_with(h: &mut Harness<SoundApp>, at: Pos2, mods: egui::Modifiers) {
        h.event(egui::Event::ModifiersChanged(mods));
        click(h, at);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    }

    fn painted_rows(h: &Harness<SoundApp>, y_of: impl Fn(&Shape) -> Option<f32>) -> Vec<usize> {
        let rows = &h.state().edit_layout.rows;
        let mut out: Vec<usize> = h
            .output()
            .shapes
            .iter()
            .filter_map(|c| y_of(&c.shape))
            .filter_map(|y| rows.iter().position(|(_, r)| (r[1]..=r[3]).contains(&y)))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn highlighted_rows(h: &Harness<SoundApp>) -> Vec<usize> {
        painted_rows(h, |shape| match shape {
            Shape::Rect(r) if r.fill == Tokens::current().selection => Some(r.rect.center().y),
            _ => None,
        })
    }

    fn insertion_rows(h: &Harness<SoundApp>) -> Vec<usize> {
        painted_rows(h, |shape| match shape {
            Shape::LineSegment { points, stroke } if stroke.color == Tokens::current().insertion => Some((points[0].y + points[1].y) / 2.0),
            _ => None,
        })
    }

    #[test]
    fn drag_selection_spans_the_rows_from_anchor_to_pointer() {
        let mut h = harness(4);
        let ids = row_ids(&h);
        for (from, to) in [(3, 2), (0, 1), (2, 0), (1, 3)] {
            let (a, b) = (lane_point(&h, from), lane_point(&h, to) + vec2(80.0, 0.0));
            drag(&mut h, a, b);
            let want = ids.get(from.min(to)..=from.max(to)).unwrap();
            assert_eq!(h.state().engine.session().edit.selected_tracks, want, "drag from row {from} to row {to}");
        }
    }

    #[test]
    fn the_frame_a_drag_reaches_a_row_paints_it_selected() {
        let mut h = harness(4);
        let (a, b) = (lane_point(&h, 3), lane_point(&h, 2) + vec2(60.0, 0.0));
        start_drag(&mut h, a);
        h.hover_at(b);
        h.step();
        assert_eq!(highlighted_rows(&h), [2, 3]);
        h.drop_at(b);
        h.step();
    }

    #[test]
    fn a_drag_paints_each_frame_once() {
        let mut h = harness(4);
        let (a, b) = (lane_point(&h, 3), lane_point(&h, 0) + vec2(300.0, 0.0));
        start_drag(&mut h, a);
        for k in 1..=10 {
            h.hover_at(a + (b - a) * (k as f32 / 10.0));
            h.step();
            assert_eq!(h.output().platform_output.num_completed_passes, 1, "move {k}");
        }
        h.drop_at(b);
        h.step();
    }

    #[test]
    fn a_drag_frame_changes_the_document_once() {
        let mut h = harness(4);
        let (a, b) = (lane_point(&h, 3), lane_point(&h, 2) + vec2(60.0, 0.0));
        start_drag(&mut h, a);
        let rev = h.state().engine.revision;
        h.hover_at(b);
        h.step();
        assert_eq!(h.state().engine.revision, rev + 1);
        h.drop_at(b);
        h.step();
    }

    #[test]
    fn a_drag_selection_starts_where_the_button_went_down() {
        let mut h = harness(4);
        let a = lane_point(&h, 1);
        drag(&mut h, a, a + vec2(200.0, 0.0));
        let s = h.state().engine.session();
        assert_eq!(s.edit.selection.start, sample_at(s, timeline(&h), a.x));
    }

    #[test]
    fn pressing_in_a_lane_places_the_insertion_point_before_release() {
        let mut h = harness(4);
        let a = lane_point(&h, 2);
        h.hover_at(a);
        h.drag_at(a);
        h.step();
        let s = h.state().engine.session();
        assert_eq!(s.edit.selection, Range::point(sample_at(s, timeline(&h), a.x)));
        assert_eq!(s.edit.selected_tracks, row_ids(&h)[2..3]);
        h.drop_at(a);
        h.step();
    }

    #[test]
    fn a_moved_insertion_point_shows_at_once_even_mid_blink() {
        let mut h = harness(4);
        let (a, b) = (lane_point(&h, 0), lane_point(&h, 2) + vec2(150.0, 0.0));
        click(&mut h, a);
        for _ in 0..90 {
            if insertion_rows(&h).is_empty() {
                break;
            }
            h.step();
        }
        assert!(insertion_rows(&h).is_empty(), "the insertion point never blinked off");
        click(&mut h, b);
        assert!(!insertion_rows(&h).is_empty());
    }

    #[test]
    fn the_insertion_point_shows_only_on_selected_tracks() {
        let mut h = harness(4);
        let a = lane_point(&h, 2);
        click(&mut h, a);
        assert_eq!(insertion_rows(&h), [2]);
    }

    #[test]
    fn shift_click_adds_another_track_to_the_selection() {
        let mut h = harness(4);
        let ids = row_ids(&h);
        let (a, b, c) = (lane_point(&h, 0), lane_point(&h, 2) + vec2(100.0, 0.0), lane_point(&h, 3) + vec2(300.0, 0.0));
        drag(&mut h, a, a + vec2(200.0, 0.0));
        let sel = h.state().engine.session().edit.selection;
        click_with(&mut h, b, egui::Modifiers::SHIFT);
        assert_eq!(h.state().engine.session().edit.selected_tracks, [ids[0], ids[2]]);
        assert_eq!(h.state().engine.session().edit.selection, sel);
        click_with(&mut h, c, egui::Modifiers::SHIFT);
        let s = h.state().engine.session();
        assert_eq!(s.edit.selected_tracks, [ids[0], ids[2], ids[3]]);
        assert_eq!(s.edit.selection, Range::new(sel.start, sample_at(s, timeline(&h), c.x)));
        assert_eq!(highlighted_rows(&h), [0, 2, 3]);
    }

    #[test]
    fn shift_and_cmd_click_on_track_names_extend_the_selection() {
        let mut h = harness(5);
        let ids = row_ids(&h);
        let (none, shift, cmd) = (egui::Modifiers::NONE, egui::Modifiers::SHIFT, egui::Modifiers::COMMAND);
        for (i, mods, want) in [(1, none, vec![1]), (3, shift, vec![1, 2, 3]), (2, cmd, vec![1, 3]), (0, cmd, vec![0, 1, 3]), (4, none, vec![4])] {
            let at = row(&h, i).min + vec2(60.0, 10.0);
            click_with(&mut h, at, mods);
            let want: Vec<TrackId> = want.into_iter().map(|k| ids[k]).collect();
            assert_eq!(h.state().engine.session().edit.selected_tracks, want, "row {i} clicked with {mods:?}");
        }
    }

    #[test]
    fn a_quick_drag_from_a_clip_edge_trims_it() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xe > tl.min.x + 100.0 && xe < tl.max.x - 20.0 && xe - xs > 100.0);
        // Mid-height: below it, at a join (this clip ends where the next begins), the Smart Tool
        // draws a crossfade instead.
        let press = pos2(x_of(h.state().engine.session(), tl, clip.end()) - 2.0, lane.center().y);
        quick_drag(&mut h, press, press - vec2(40.0, 0.0));
        let after = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert_eq!(after.start, clip.start, "the clip moved instead of being trimmed");
        assert!(after.end() < clip.end(), "the clip end did not move");
    }

    /// Presses at `at`, moves to `to` a frame at a time and stays pressed.
    fn hold_drag(h: &mut Harness<SoundApp>, at: Pos2, to: Pos2) {
        h.hover_at(at);
        h.step();
        h.drag_at(at);
        h.step();
        for k in 1..=6 {
            h.hover_at(at + (to - at) * (k as f32 / 6.0));
            h.step();
        }
    }

    /// How many times `text` was painted in the last frame.
    fn painted_text(h: &Harness<SoundApp>, text: &str) -> usize {
        h.output().shapes.iter().filter(|c| matches!(&c.shape, Shape::Text(t) if t.galley.job.text == text)).count()
    }

    #[test]
    fn a_dragged_clip_follows_the_pointer_and_moves_once_on_release() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xe - xs > 120.0 && (xs + xe) / 2.0 > tl.min.x + 80.0 && (xs + xe) / 2.0 < tl.max.x - 80.0);
        let s = h.state().engine.session().clone();
        let grab = pos2((x_of(&s, tl, clip.start) + x_of(&s, tl, clip.end())) / 2.0, lane.min.y + lane.height() * 0.75);
        let by = sample_at(&s, tl, grab.x + 60.0) - sample_at(&s, tl, grab.x);
        let (undo, revision) = (h.state().engine.undo_history().len(), h.state().engine.revision);
        let names = painted_text(&h, &clip.name);
        hold_drag(&mut h, grab, grab + vec2(60.0, 0.0));
        // While held: the session is untouched, the clip is drawn where it would land as well as
        // (dimmed) where it is.
        assert_eq!(h.state().engine.revision, revision, "the drag changed the session before the release");
        assert_eq!(h.state().engine.session().find_clip(clip.id).unwrap().1.start, clip.start);
        let app = h.state();
        let moved = move_preview(&h.ctx, app.engine.session(), app.engine.revision, app.gesture.as_ref());
        assert_eq!(moved.iter().find(|m| m.clip == clip.id).map(|m| m.start), Some(clip.start + by), "{moved:?}");
        assert!(left_behind(&h.ctx, app.engine.session(), app.engine.revision, app.gesture.as_ref()).contains(&clip.id));
        assert_eq!(painted_text(&h, &clip.name), names + 1, "the moving clip is drawn with its name");
        h.drop_at(grab + vec2(60.0, 0.0));
        h.step();
        assert_eq!(h.state().engine.session().find_clip(clip.id).unwrap().1.start, clip.start + by);
        assert_eq!(h.state().engine.undo_history().len(), undo + 1, "one undo step for the drag");
        assert_eq!(painted_text(&h, &clip.name), names, "the preview goes with the release");
    }

    #[test]
    fn esc_lets_go_of_a_clip_drag_or_trim_without_changing_anything() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xe - xs > 120.0 && xs > tl.min.x + 80.0 && xe < tl.max.x - 80.0);
        let s = h.state().engine.session().clone();
        let mid = pos2((x_of(&s, tl, clip.start) + x_of(&s, tl, clip.end())) / 2.0, lane.min.y + lane.height() * 0.75);
        let end = pos2(x_of(&s, tl, clip.end()) - 2.0, lane.center().y);
        let undo = h.state().engine.undo_history().len();
        for (from, to) in [(mid, mid + vec2(60.0, 0.0)), (end, end - vec2(40.0, 0.0))] {
            hold_drag(&mut h, from, to);
            assert!(h.state().gesture.is_some());
            h.key_press(egui::Key::Escape);
            h.step();
            assert!(h.state().gesture.is_none(), "Esc dropped the gesture");
            h.drop_at(to);
            h.step();
            let after = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
            assert_eq!((after.start, after.length), (clip.start, clip.length));
            assert_eq!(h.state().engine.undo_history().len(), undo);
        }
    }

    #[test]
    fn a_trimmed_edge_follows_the_pointer_and_trims_once_on_release() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xe > tl.min.x + 100.0 && xe < tl.max.x - 20.0 && xe - xs > 100.0);
        let press = pos2(x_of(h.state().engine.session(), tl, clip.end()) - 2.0, lane.center().y);
        let (undo, revision) = (h.state().engine.undo_history().len(), h.state().engine.revision);
        hold_drag(&mut h, press, press - vec2(40.0, 0.0));
        assert_eq!(h.state().engine.revision, revision, "the trim changed the session before the release");
        let (_, shown) = trim_preview(h.state().engine.session(), h.state().gesture.as_ref()).expect("a trim preview");
        assert_eq!(shown.start, clip.start);
        assert!(shown.end() < clip.end(), "the preview's end follows the pointer");
        h.drop_at(press - vec2(40.0, 0.0));
        h.step();
        let after = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert_eq!(after.end(), shown.end(), "the release trims to where the preview showed");
        assert_eq!(h.state().engine.undo_history().len(), undo + 1);
    }

    /// Pictures of a clip drag, a trim and the light theme's track headers, for a person to look
    /// at: `FREEDAWM_FADE_SHOTS=<folder> cargo test -p soundcraft-ui-egui --lib edit_feel_pictures -- --ignored`.
    #[test]
    #[ignore = "writes pictures; run by hand with FREEDAWM_FADE_SHOTS set"]
    fn edit_feel_pictures() {
        let _palette = crate::theme::lock_test_palette();
        let mut h = smart_demo();
        h.run_steps(2);
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xe - xs > 120.0 && xs > tl.min.x + 80.0 && xe < tl.max.x - 200.0);
        let s = h.state().engine.session().clone();
        let mid = pos2((x_of(&s, tl, clip.start) + x_of(&s, tl, clip.end())) / 2.0, lane.min.y + lane.height() * 0.75);
        fade_shot(&mut h, "drag-before");
        hold_drag(&mut h, mid, mid + vec2(140.0, 40.0));
        fade_shot(&mut h, "drag-during");
        h.key_press(egui::Key::Escape);
        h.drop_at(mid);
        h.run_steps(2);
        let end = pos2(x_of(&s, tl, clip.end()) - 2.0, lane.center().y);
        fade_shot(&mut h, "trim-before");
        hold_drag(&mut h, end, end - vec2(70.0, 0.0));
        fade_shot(&mut h, "trim-during");
        h.key_press(egui::Key::Escape);
        h.drop_at(end);
        h.run_steps(2);
        h.state_mut().run("ui.theme", json!({"mode": "light"})).unwrap();
        h.run_steps(3);
        fade_shot(&mut h, "light-headers");
        h.state_mut().run("ui.theme", json!({"mode": "dark"})).unwrap();
        h.run_steps(2);
    }

    #[test]
    fn the_trim_zone_is_ten_points_but_leaves_a_short_clip_a_middle_to_move_by() {
        // A wide clip: 10 points either side of each edge trims; further in moves.
        assert_eq!(trim_zone(300.0), 10.0);
        assert_eq!(edge_under(109.0, 100.0, 400.0), Some(true));
        assert_eq!(edge_under(91.0, 100.0, 400.0), Some(true));
        assert_eq!(edge_under(111.0, 100.0, 400.0), None);
        assert_eq!(edge_under(391.0, 100.0, 400.0), Some(false));
        assert_eq!(edge_under(409.0, 100.0, 400.0), Some(false));
        // A short one: a third of its width, so its middle third still moves it.
        assert_eq!(trim_zone(24.0), 8.0);
        assert_eq!(edge_under(107.0, 100.0, 124.0), Some(true));
        assert_eq!(edge_under(112.0, 100.0, 124.0), None, "the middle of a short clip moves it");
        assert_eq!(edge_under(117.0, 100.0, 124.0), Some(false));
        for w in [0.0, 1.0, 3.0, 9.0, 29.0, 30.0, 31.0, 1000.0] {
            let z = trim_zone(w);
            assert!(z <= 10.0 && z <= w / 3.0 + 1e-6, "{w}: {z}");
            assert_eq!(edge_under(100.0 + w / 2.0, 100.0, 100.0 + w), None, "{w}: the middle moves");
        }
        assert_eq!(trim_zone(-5.0), 0.0);
    }

    #[test]
    fn a_trim_preview_keeps_the_material_where_it_sounds() {
        let s = Session::default();
        let c = Clip::audio(ClipId(1), "a", soundcraft_model::SourceId(1), 2000, 1000, 4000);
        // The start trimmed in: the material at a time is the same before and after.
        let n = trimmed_clip(&s, &c, true, 1500, false, false);
        assert_eq!((n.start, n.length), (1500, 3500));
        assert_eq!(n.material_at(0), c.material_at(500));
        // Out past where it was: earlier material shows.
        let n = trimmed_clip(&s, &c, true, 800, false, false);
        assert_eq!((n.start, n.length), (800, 4200));
        // A stretch trim of the end stretches it; the loop trim repeats it.
        let n = trimmed_clip(&s, &c, false, 9000, true, false);
        assert_eq!((n.start, n.length), (1000, 8000));
        assert!((n.stretch - 2.0).abs() < 1e-9);
        let n = trimmed_clip(&s, &c, false, 13_000, false, true);
        assert_eq!((n.length, n.loop_len), (12_000, 4000));
        // Never past the other edge.
        assert_eq!(trimmed_clip(&s, &c, true, 99_999, false, false).length, 1);
        assert_eq!(trimmed_clip(&s, &c, false, -5, false, false).length, 1);
    }

    #[test]
    fn a_quick_clip_drag_keeps_the_clip_under_the_pointer() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xe - xs > 120.0 && (xs + xe) / 2.0 > tl.min.x + 60.0 && (xs + xe) / 2.0 < tl.max.x - 60.0);
        let s = h.state().engine.session();
        let grab = pos2((x_of(s, tl, clip.start) + x_of(s, tl, clip.end())) / 2.0, lane.min.y + lane.height() * 0.75);
        let by = sample_at(s, tl, grab.x + 40.0) - sample_at(s, tl, grab.x);
        quick_drag(&mut h, grab, grab + vec2(40.0, 0.0));
        let after = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert_eq!(after.start - clip.start, by, "the clip trails the pointer");
    }

    #[test]
    fn fade_drag_ranges_handle_empty_short_and_saturated_clips() {
        let mut c = Clip::audio(ClipId(1), "test", soundcraft_model::SourceId(1), 0, 100, 1);
        for side in [true, false] {
            for to in [i64::MIN, 100, 101, i64::MAX] {
                assert_eq!(fade_drag_range(&c, side, to), Some(Range::new(100, 101)));
            }
            c.length = 0;
            assert_eq!(fade_drag_range(&c, side, 100), None);
            c.length = -1;
            assert_eq!(fade_drag_range(&c, side, 100), None);
            c.length = 1;
        }
        c.start = i64::MAX - 1;
        c.length = 10;
        for side in [true, false] {
            assert_eq!(fade_drag_range(&c, side, i64::MAX), Some(Range::new(i64::MAX - 1, i64::MAX)));
            c.start = i64::MAX;
            assert_eq!(fade_drag_range(&c, side, i64::MAX), None);
            c.start = i64::MAX - 1;
        }
    }

    fn fade_shot(h: &mut Harness<SoundApp>, name: &str) {
        if let Some(dir) = soundcraft_engine::brand::env_var_os("FADE_SHOTS") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            h.render().unwrap().save(dir.join(format!("{name}.png"))).unwrap();
        }
    }

    fn fade_curves(h: &Harness<SoundApp>, clip_rect: Rect) -> Vec<(egui::epaint::PathShape, Rect)> {
        h.output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Path(path)
                    if path.stroke == egui::epaint::PathStroke::new(1.2, Color32::from_rgba_unmultiplied(255, 255, 255, 90))
                        && path.points.iter().all(|point| clip_rect.contains(*point)) =>
                {
                    Some((path.clone(), shape.clip_rect))
                }
                _ => None,
            })
            .collect()
    }

    fn waveform_geometry(h: &Harness<SoundApp>, clip_rect: Rect) -> Vec<Vec<Pos2>> {
        h.output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                // The waveform's columns snap to physical pixels and fade out over half of one.
                Shape::Mesh(mesh) if !mesh.vertices.is_empty() && mesh.vertices.iter().all(|vertex| clip_rect.expand(1.0).contains(vertex.pos)) => {
                    Some(mesh.vertices.iter().map(|vertex| vertex.pos).collect())
                }
                _ => None,
            })
            .collect()
    }

    /// A clip reversed in place draws its waveform reversed: loud where its file's loud end
    /// plays, mirrored back when the reverse is taken off.
    #[test]
    fn a_reversed_clip_draws_its_waveform_reversed() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
        let source = clip.source().unwrap();
        // The clip's window: silent in its first half, loud in its second.
        let rate = h.state().engine.session().sample_rate.hz();
        let frames = usize::try_from(clip.source_offset() + clip.length).unwrap() + 10;
        let half = usize::try_from(clip.source_offset() + clip.length / 2).unwrap();
        let wave: Vec<f32> = (0..frames).map(|i| if i < half { 0.0 } else { 0.8 * if i % 2 == 0 { 1.0 } else { -1.0 } }).collect();
        let audio = soundcraft_model::SourceAudio::new(soundcraft_audio_io::AudioBuffer { sample_rate: rate, channels: vec![wave] });
        h.state_mut().engine.session_mut().pool.insert(source, std::sync::Arc::new(audio));
        let tid = h.state().engine.session().find_clip(clip.id).unwrap().0;
        h.state_mut().engine.session_mut().track_mut(tid).unwrap().format = soundcraft_model::ChannelFormat::Mono;
        let loudness = |h: &Harness<SoundApp>| {
            let s = h.state().engine.session().clone();
            let (xs, xe) = (x_of(&s, tl, clip.start), x_of(&s, tl, clip.end()));
            let mid = (xs + xe) * 0.5;
            let clip_rect = Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y)).intersect(tl);
            // The waveform: the mesh across the clip (not the narrow ones at its edges).
            let meshes = waveform_geometry(h, clip_rect);
            let wide =
                |m: &Vec<Pos2>| m.iter().map(|p| p.x).fold(f32::MIN, f32::max) - m.iter().map(|p| p.x).fold(f32::MAX, f32::min) > (xe - xs) * 0.5;
            let pts: Vec<Pos2> = meshes.into_iter().filter(wide).flatten().collect();
            let spread = |left: bool| {
                let ys: Vec<f32> = pts.iter().filter(|p| (p.x < mid - 4.0) == left && (p.x - mid).abs() > 4.0).map(|p| p.y).collect();
                ys.iter().copied().fold(f32::MIN, f32::max) - ys.iter().copied().fold(f32::MAX, f32::min)
            };
            (spread(true), spread(false))
        };
        h.step();
        let (l, r) = loudness(&h);
        assert!(r > l + 10.0, "forwards: loud on the right ({l} vs {r})");
        h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap().reversed = true;
        h.step();
        let (l, r) = loudness(&h);
        assert!(l > r + 10.0, "reversed: loud on the left ({l} vs {r})");
        // Looped in place over its whole window, it is still drawn reversed.
        h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap().loop_len = clip.length;
        h.step();
        let (l, r) = loudness(&h);
        assert!(l > r + 10.0, "looped and reversed: loud on the left ({l} vs {r})");
    }

    #[test]
    fn waveforms_follow_fade_drags_before_release_and_match_the_committed_waveform() {
        for channels in [1, 2] {
            for fade_in in [true, false] {
                for bend in [false, true] {
                    for mode in ["peak", "power", "rectified", "outlines"] {
                        let mut h = smart_demo();
                        let tl = timeline(&h);
                        let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
                        let (tid, _) = h.state().engine.session().find_clip(clip.id).unwrap();
                        let neighbour = h
                            .state()
                            .engine
                            .session()
                            .track(tid)
                            .unwrap()
                            .clips()
                            .iter()
                            .find(|c| c.id != clip.id && c.start >= clip.end())
                            .unwrap()
                            .clone();
                        let source = clip.source().unwrap();
                        if channels == 2 {
                            let audio = h.state().engine.session().pool.get(source).unwrap().clone();
                            let left = audio.buffer().channels[0].clone();
                            let right = left.iter().map(|sample| sample * 0.5).collect();
                            let audio = soundcraft_model::SourceAudio::new(soundcraft_audio_io::AudioBuffer {
                                sample_rate: audio.sample_rate(),
                                channels: vec![left, right],
                            });
                            let s = h.state_mut().engine.session_mut();
                            s.pool.insert(source, std::sync::Arc::new(audio));
                            s.track_mut(tid).unwrap().format = soundcraft_model::ChannelFormat::Stereo;
                        }
                        if mode == "power" {
                            h.state_mut().engine.execute("view.waveform_power", &json!({})).unwrap();
                        }
                        h.state_mut().engine.execute("view.waveform_rectified", &json!({"value": mode == "rectified"})).unwrap();
                        h.state_mut().engine.execute("view.waveform_outlines", &json!({"value": mode == "outlines"})).unwrap();
                        h.state_mut().engine.execute("view.waveform_zoom", &json!({"value": 1.4})).unwrap();
                        let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
                        c.gain_db = -3.0;
                        c.gain_env = vec![(0, -3.0), (c.length, 3.0)];
                        let target = soundcraft_model::Fade {
                            len: if bend { c.length * 2 / 3 } else { c.length / 4 },
                            shape: soundcraft_model::FadeShape::SCurve,
                            curvature: 0.0,
                        };
                        let other = soundcraft_model::Fade { len: c.length / 8, shape: soundcraft_model::FadeShape::Linear, curvature: 0.2 };
                        (c.fade_in, c.fade_out) = if fade_in { (target, other) } else { (other, target) };
                        h.step();
                        let before = h.state().engine.session().clone();
                        let undo_len = h.state().engine.undo_history().len();
                        let audio = before.pool.get(source).unwrap().clone();
                        let (xs, xe) = (x_of(&before, tl, clip.start), x_of(&before, tl, clip.end()));
                        let clip_rect = Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y)).intersect(tl);
                        let neighbour_rect = Rect::from_min_max(
                            pos2(x_of(&before, tl, neighbour.start), lane.min.y),
                            pos2(x_of(&before, tl, neighbour.end()), lane.max.y),
                        )
                        .intersect(tl);
                        let original = waveform_geometry(&h, clip_rect);
                        let neighbour_wave = waveform_geometry(&h, neighbour_rect);
                        assert_eq!(original.len(), channels);
                        let side = if fade_in { "in" } else { "out" };
                        let operation = if bend { "bend" } else { "length" };
                        let screenshot = channels == 1 && mode == "peak";
                        if screenshot {
                            fade_shot(&mut h, &format!("waveform-{side}-{operation}-before"));
                        }
                        let (press, to) = if bend {
                            let c = before.find_clip(clip.id).unwrap().1;
                            let midpoint = fade_midpoint(&before, tl, lane, c, fade_in).unwrap();
                            (midpoint, midpoint - vec2(0.0, 16.0))
                        } else {
                            (
                                pos2(if fade_in { xs + 6.0 } else { xe - 6.0 }, lane.min.y + 4.0),
                                pos2(xs + (xe - xs) * if fade_in { 0.7 } else { 0.3 }, lane.min.y + 4.0),
                            )
                        };
                        h.hover_at(press);
                        h.drag_at(press);
                        h.hover_at(to);
                        h.step();
                        h.step();
                        assert!(if bend {
                            matches!(h.state().gesture, Some(Gesture::FadeCurve { .. }))
                        } else {
                            matches!(h.state().gesture, Some(Gesture::Fade { .. }))
                        });
                        let preview = waveform_geometry(&h, clip_rect);
                        assert_eq!(preview.len(), channels);
                        for channel in 0..channels {
                            assert_ne!(
                                preview[channel], original[channel],
                                "the waveform must respond while the button is held: {side}, {operation}, {mode}, channel={channel}"
                            );
                        }
                        assert_eq!(waveform_geometry(&h, neighbour_rect), neighbour_wave);
                        assert_eq!(h.state().engine.session(), &before);
                        assert_eq!(h.state().engine.undo_history().len(), undo_len);
                        assert!(
                            std::sync::Arc::ptr_eq(h.state().engine.session().pool.get(source).unwrap(), &audio),
                            "preview must retain cached media and peaks"
                        );
                        if screenshot {
                            fade_shot(&mut h, &format!("waveform-{side}-{operation}-preview"));
                        }
                        h.drop_at(to);
                        h.step();
                        assert!(h.state().gesture.is_none());
                        assert_eq!(waveform_geometry(&h, clip_rect), preview, "release must not cause a waveform jump");
                        assert_eq!(waveform_geometry(&h, neighbour_rect), neighbour_wave);
                        assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
                        assert!(std::sync::Arc::ptr_eq(h.state().engine.session().pool.get(source).unwrap(), &audio));
                        if screenshot {
                            fade_shot(&mut h, &format!("waveform-{side}-{operation}-released"));
                        }
                        assert!(h.state_mut().engine.undo());
                        assert_eq!(h.state().engine.session(), &before);
                        h.step();
                        assert_eq!(waveform_geometry(&h, clip_rect), original);
                    }
                }
            }
        }
    }

    #[test]
    fn fade_drag_previews_and_commits_stay_inside_the_clip() {
        for fade_in in [true, false] {
            for release_outside in [false, true] {
                let mut h = smart_demo();
                let tl = timeline(&h);
                let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
                let s = h.state().engine.session();
                let (xs, xe) = (x_of(s, tl, clip.start), x_of(s, tl, clip.end()));
                let corner = pos2(if fade_in { xs + 6.0 } else { xe - 6.0 }, lane.min.y + 4.0);
                let before = s.clone();
                let undo_len = h.state().engine.undo_history().len();
                start_drag(&mut h, corner);
                assert!(matches!(h.state().gesture, Some(Gesture::Fade { fade_in: side, .. }) if side == fade_in));
                let name = if fade_in { "fade-in" } else { "fade-out" };
                for (label, x) in [("left", xs - 60.0), ("right", xe + 60.0), ("inside", (xs + xe) / 2.0)] {
                    h.hover_at(pos2(x, corner.y));
                    h.step();
                    let s = h.state().engine.session();
                    let range = fade_drag_range(&clip, fade_in, sample_at(s, tl, x)).unwrap();
                    let curves = fade_curves(&h, Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y)));
                    assert_eq!(curves.len(), 1, "only one fade curve should be painted");
                    let (curve, clip_rect) = &curves[0];
                    let points = &curve.points;
                    assert_eq!(points.first().unwrap().x, x_of(s, tl, range.start));
                    assert_eq!(points.last().unwrap().x, x_of(s, tl, range.end));
                    assert!(points.iter().all(|p| p.x >= xs && p.x <= xe && lane.contains(*p)));
                    assert!(clip_rect.min.x >= xs && clip_rect.max.x <= xe);
                    assert_eq!(h.state().engine.session(), &before, "drag must only preview");
                    if !release_outside {
                        fade_shot(&mut h, &format!("{name}-{label}"));
                    }
                }
                // Releasing at a new point without an intervening move must use that point.
                let release = pos2(if release_outside { if fade_in { xe + 60.0 } else { xs - 60.0 } } else { xs + (xe - xs) * 0.3 }, corner.y);
                h.drop_at(release);
                h.step();
                assert!(h.state().gesture.is_none());
                let range = fade_drag_range(&clip, fade_in, sample_at(&before, tl, release.x)).unwrap();
                let mut expected = before.clone();
                let c = expected.find_clip_mut(clip.id).unwrap();
                // A new fade is equal power; one already there keeps its shape and bend.
                let orig = if fade_in { clip.fade_in } else { clip.fade_out };
                let (shape, curvature) = if orig.len > 0 { (orig.shape, orig.curvature) } else { (soundcraft_model::FadeShape::EqualPower, 0.0) };
                let fade = soundcraft_model::Fade { len: range.end - range.start, shape, curvature };
                if fade_in {
                    c.fade_in = fade;
                } else {
                    c.fade_out = fade;
                }
                assert_eq!(h.state().engine.session(), &expected);
                assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
                if release_outside {
                    assert_eq!(fade.len, clip.length);
                    fade_shot(&mut h, &format!("{name}-committed"));
                }
                assert!(h.state_mut().engine.undo());
                assert_eq!(h.state().engine.session(), &before);
                assert!(h.state_mut().engine.redo());
                assert_eq!(h.state().engine.session(), &expected);
            }
        }
    }

    #[test]
    fn a_fade_drag_replaces_the_old_curve_and_matches_the_released_curve() {
        for fade_in in [true, false] {
            for show_name in [true, false] {
                let mut h = smart_demo();
                h.state_mut().engine.execute("view.clip_name", &json!({"value": show_name})).unwrap();
                h.step();
                let tl = timeline(&h);
                let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
                let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
                c.fade_in = soundcraft_model::Fade { len: c.length / 8, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
                c.fade_out = soundcraft_model::Fade { len: c.length / 8, shape: soundcraft_model::FadeShape::EqualPower, curvature: 0.0 };
                h.step();
                let s = h.state().engine.session();
                let (xs, xe) = (x_of(s, tl, clip.start), x_of(s, tl, clip.end()));
                let clip_rect = Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y));
                let original = fade_curves(&h, clip_rect);
                assert_eq!(original.len(), 2);
                let (edited, opposite) = if fade_in { (0, 1) } else { (1, 0) };
                let before = s.clone();
                let corner = pos2(if fade_in { xs + 6.0 } else { xe - 6.0 }, lane.min.y + 4.0);
                start_drag(&mut h, corner);
                let to = pos2(if fade_in { xs + (xe - xs) * 0.65 } else { xs + (xe - xs) * 0.35 }, corner.y);
                h.hover_at(to);
                h.step();
                let preview = fade_curves(&h, clip_rect);
                assert_eq!(preview.len(), 2, "one curve per side, without the old curve underneath");
                assert_ne!(preview[edited], original[edited]);
                assert_eq!(preview[opposite], original[opposite]);
                assert_eq!(h.state().engine.session(), &before);
                assert!(!h.output().shapes.iter().any(|shape| {
                    matches!(&shape.shape, Shape::LineSegment { points, stroke } if stroke.width == 2.0 && stroke.color == Color32::WHITE && points.iter().all(|p| clip_rect.contains(*p)))
                }), "the straight preview must be gone");
                let side = if fade_in { "in" } else { "out" };
                if show_name {
                    fade_shot(&mut h, &format!("fade-{side}-curve-dragging"));
                }
                h.drop_at(to);
                h.step();
                assert_eq!(fade_curves(&h, clip_rect), preview, "curve geometry, thickness and colour must be identical after release");
                if show_name {
                    fade_shot(&mut h, &format!("fade-{side}-curve-released"));
                }
            }
        }
    }

    #[test]
    fn fade_curve_sampling_keeps_steep_bends_below_a_quarter_pixel_error() {
        for (width, height) in [(420.0, 180.0), (75.0, 320.0), (10_000.0, 80.0)] {
            let body = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
            for scale in [1.0, 2.0, 4.0] {
                for shape in soundcraft_model::FadeShape::ALL {
                    for curvature in [-1.0, 1.0] {
                        for fade_in in [true, false] {
                            let fade = soundcraft_model::Fade { len: 1000, shape, curvature };
                            let points = fade_curve_points(fade, fade_in, 0.0, width, body, scale);
                            assert!(points.len() > 17 && points.len() <= 4097);
                            assert_eq!((points.len() - 1) % 2, 0);
                            let segments = (points.len() - 1) as f32;
                            for (i, pair) in points.windows(2).enumerate() {
                                let line = pair[1] - pair[0];
                                for fraction in [0.25, 0.5, 0.75] {
                                    let t = (i as f32 + fraction) / segments;
                                    let actual = pos2(width * t, height - height * fade.gain(if fade_in { t } else { 1.0 - t }));
                                    let along = ((actual - pair[0]).dot(line) / line.length_sq()).clamp(0.0, 1.0);
                                    let distance = actual.distance(pair[0] + line * along) * scale;
                                    assert!(
                                        distance < 0.25,
                                        "{width}x{height}, scale={scale}, {shape:?}, curve={curvature}, side={fade_in}, error={distance}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        let body = Rect::from_min_size(Pos2::ZERO, vec2(1e20, 1e20));
        for scale in [f32::NAN, f32::INFINITY, 1.0] {
            let points = fade_curve_points(soundcraft_model::Fade::default(), true, 0.0, 1e20, body, scale);
            assert!(points.len() <= 4097);
        }
    }

    fn painted_fade_control(h: &Harness<SoundApp>, clip_rect: Rect) -> Pos2 {
        let controls: Vec<_> = h
            .output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Circle(circle) if circle.radius == 3.5 && clip_rect.contains(circle.center) => {
                    let radius = circle.radius + circle.stroke.width * 0.5;
                    for offset in [vec2(radius, 0.0), vec2(-radius, 0.0), vec2(0.0, radius), vec2(0.0, -radius)] {
                        assert!(shape.clip_rect.contains(circle.center + offset), "the complete control must remain visible");
                    }
                    Some(circle.center)
                }
                _ => None,
            })
            .collect();
        assert_eq!(controls.len(), 1, "the midpoint must stay visible without hover or a held mouse button");
        controls[0]
    }

    #[test]
    fn fade_midpoint_handles_remain_visible_and_can_be_grabbed_again() {
        for fade_in in [true, false] {
            for show_name in [true, false] {
                for shape in [soundcraft_model::FadeShape::SCurve, soundcraft_model::FadeShape::Exponential] {
                    for height in ["micro", "jumbo"] {
                        let mut h = smart_demo();
                        let tl = timeline(&h);
                        let (clip, _) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
                        let (tid, _) = h.state().engine.session().find_clip(clip.id).unwrap();
                        let spp = h.state().engine.session().edit.zoom.samples_per_px * 0.5;
                        h.state_mut().engine.execute("view.clip_name", &json!({"value": show_name})).unwrap();
                        h.state_mut().engine.execute("track.height", &json!({"tracks": [tid.0], "height": height})).unwrap();
                        h.state_mut().engine.execute("view.zoom_set", &json!({"samples_per_px": spp})).unwrap();
                        h.state_mut().engine.execute("view.scroll", &json!({"to": clip.start - clip.length / 5})).unwrap();
                        let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
                        let fade = soundcraft_model::Fade { len: c.length * 2 / 3, shape, curvature: 0.0 };
                        if fade_in {
                            c.fade_in = fade;
                        } else {
                            c.fade_out = fade;
                        }
                        h.step();
                        let row = h.state().edit_layout.rows.iter().find(|(id, _)| *id == tid.0).unwrap().1;
                        let lane = lane_rect(h.state().engine.session().track(tid).unwrap(), rect(row), tl);
                        let s = h.state().engine.session();
                        let clip_rect = Rect::from_min_max(pos2(x_of(s, tl, clip.start), lane.min.y), pos2(x_of(s, tl, clip.end()), lane.max.y));
                        let control = painted_fade_control(&h, clip_rect);
                        let undo_len = h.state().engine.undo_history().len();
                        start_drag(&mut h, control);
                        let outside = control + vec2(0.0, 500.0);
                        h.hover_at(outside);
                        h.step();
                        h.drop_at(outside);
                        h.step();
                        let c = h.state().engine.session().find_clip(clip.id).unwrap().1;
                        assert_eq!(if fade_in { c.fade_in.curvature } else { c.fade_out.curvature }, -1.0);
                        assert!(h.state().gesture.is_none());
                        painted_fade_control(&h, clip_rect);
                        let side = if fade_in { "in" } else { "out" };
                        let screenshot = show_name && height == "jumbo" && shape == soundcraft_model::FadeShape::SCurve;
                        if screenshot {
                            fade_shot(&mut h, &format!("fade-{side}-smooth-released"));
                        }
                        for iteration in 0..2 {
                            let before = h.state().engine.session().clone();
                            let control = painted_fade_control(&h, clip_rect);
                            h.hover_at(control);
                            h.step();
                            assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeVertical);
                            start_drag(&mut h, control);
                            let to = control - vec2(0.0, (lane.height() - 2.0 - clip_name_height(&before, lane)) * 0.1);
                            h.hover_at(to);
                            h.step();
                            assert!(
                                matches!(h.state().gesture, Some(Gesture::FadeCurve { clip: id, fade_in: side, .. }) if id == clip.id && side == fade_in)
                            );
                            h.drop_at(to);
                            h.step();
                            let c = h.state().engine.session().find_clip(clip.id).unwrap().1;
                            let current = if fade_in { c.fade_in } else { c.fade_out };
                            let previous = before.find_clip(clip.id).unwrap().1;
                            let previous = if fade_in { previous.fade_in } else { previous.fade_out };
                            assert!(current.curvature > previous.curvature);
                            assert_eq!((current.len, current.shape), (previous.len, previous.shape));
                            painted_fade_control(&h, clip_rect);
                            assert_eq!(h.state().engine.undo_history().len(), undo_len + iteration + 2);
                            if screenshot && iteration == 1 {
                                fade_shot(&mut h, &format!("fade-{side}-smooth-regrabbed"));
                            }
                            let after = h.state().engine.session().clone();
                            assert!(h.state_mut().engine.undo());
                            assert_eq!(h.state().engine.session(), &before);
                            assert!(h.state_mut().engine.redo());
                            assert_eq!(h.state().engine.session(), &after);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fade_midpoints_drag_vertically_without_moving_the_endpoints() {
        for fade_in in [true, false] {
            for show_name in [true, false] {
                for dy in [-16.0, 16.0] {
                    let mut h = smart_demo();
                    h.state_mut().engine.execute("view.clip_name", &json!({"value": show_name})).unwrap();
                    h.step();
                    let tl = timeline(&h);
                    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
                    let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
                    let target = soundcraft_model::Fade { len: c.length * 2 / 3, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.0 };
                    let other = soundcraft_model::Fade { len: c.length / 8, shape: soundcraft_model::FadeShape::Linear, curvature: -0.2 };
                    (c.fade_in, c.fade_out) = if fade_in { (target, other) } else { (other, target) };
                    h.step();
                    let before = h.state().engine.session().clone();
                    let clip_rect =
                        Rect::from_min_max(pos2(x_of(&before, tl, clip.start), lane.min.y), pos2(x_of(&before, tl, clip.end()), lane.max.y));
                    let original = fade_curves(&h, clip_rect);
                    let (edited, opposite) = if fade_in { (0, 1) } else { (1, 0) };
                    let middle = original[edited].0.points.len() / 2;
                    let midpoint = original[edited].0.points[middle];
                    let undo_len = h.state().engine.undo_history().len();
                    h.hover_at(midpoint);
                    h.step();
                    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeVertical);
                    click(&mut h, midpoint);
                    assert_eq!(h.state().engine.session(), &before, "clicking the curve control should not change the selection");
                    h.drag_at(midpoint);
                    let to = midpoint + vec2(0.0, dy);
                    h.hover_at(to);
                    h.step();
                    h.step(); // Paint the frame requested when the drag gesture starts.
                    let curvature = match h.state().gesture {
                        Some(Gesture::FadeCurve { clip: id, fade_in: side, curvature, .. }) if id == clip.id && side == fade_in => curvature,
                        _ => panic!("the midpoint must start a curve gesture"),
                    };
                    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeVertical);
                    assert!(if dy < 0.0 { curvature > 0.0 } else { curvature < 0.0 });
                    let preview = fade_curves(&h, clip_rect);
                    assert_eq!(preview.len(), 2);
                    assert_eq!(preview[opposite], original[opposite]);
                    assert_eq!(preview[edited].0.points.first(), original[edited].0.points.first());
                    assert_eq!(preview[edited].0.points.last(), original[edited].0.points.last());
                    assert_eq!(preview[edited].0.points[middle].x, midpoint.x);
                    assert!(
                        (preview[edited].0.points[middle].y - (midpoint.y + dy)).abs() < 0.001,
                        "side={fade_in}, names={show_name}, dy={dy}, midpoint={midpoint:?}, drawn={:?}, gesture={:?}",
                        preview[edited].0.points[middle],
                        h.state().gesture
                    );
                    assert_eq!(h.state().engine.session(), &before);
                    let side = if fade_in { "in" } else { "out" };
                    let direction = if dy < 0.0 { "up" } else { "down" };
                    if show_name {
                        fade_shot(&mut h, &format!("fade-{side}-bend-{direction}-preview"));
                    }
                    h.drop_at(to);
                    h.step();
                    let mut expected = before.clone();
                    let c = expected.find_clip_mut(clip.id).unwrap();
                    if fade_in {
                        c.fade_in.curvature = curvature;
                    } else {
                        c.fade_out.curvature = curvature;
                    }
                    assert_eq!(h.state().engine.session(), &expected);
                    assert_eq!(fade_curves(&h, clip_rect), preview, "the released envelope must match the preview");
                    let rel = if fade_in { target.len / 2 } else { clip.length - target.len / 2 };
                    let previous_gain = before.find_clip(clip.id).unwrap().1.gain_at(rel);
                    let new_gain = expected.find_clip(clip.id).unwrap().1.gain_at(rel);
                    assert!(if dy < 0.0 { new_gain > previous_gain } else { new_gain < previous_gain });
                    assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
                    if show_name {
                        fade_shot(&mut h, &format!("fade-{side}-bend-{direction}-released"));
                    }
                    assert!(h.state_mut().engine.undo());
                    assert_eq!(h.state().engine.session(), &before);
                    assert!(h.state_mut().engine.redo());
                    assert_eq!(h.state().engine.session(), &expected);
                }
            }
        }
    }

    #[test]
    fn fade_curve_drags_cancel_safely_or_return_to_the_original_curve() {
        for invalidate in [0, 1, 2] {
            let mut h = smart_demo();
            let tl = timeline(&h);
            let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
            let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
            c.fade_out = soundcraft_model::Fade { len: c.length * 2 / 3, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.0 };
            h.step();
            let midpoint =
                fade_midpoint(h.state().engine.session(), tl, lane, h.state().engine.session().find_clip(clip.id).unwrap().1, false).unwrap();
            let before = h.state().engine.session().clone();
            let undo_len = h.state().engine.undo_history().len();
            start_drag(&mut h, midpoint);
            h.hover_at(midpoint - vec2(0.0, 16.0));
            h.step();
            assert!(matches!(h.state().gesture, Some(Gesture::FadeCurve { .. })));
            if invalidate == 1 {
                h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap().length = 0;
            } else if invalidate == 2 {
                let (tid, _) = before.find_clip(clip.id).unwrap();
                h.state_mut().engine.session_mut().track_mut(tid).unwrap().playlist_mut().unwrap().clips.retain(|c| c.id != clip.id);
            }
            h.hover_at(midpoint);
            h.step();
            h.drop_at(midpoint);
            h.step();
            assert!(h.state().gesture.is_none());
            assert_eq!(h.state().engine.undo_history().len(), undo_len);
            if invalidate == 0 {
                assert_eq!(h.state().engine.session(), &before);
            }
        }
    }

    #[test]
    fn existing_fades_drag_from_their_upper_curve_endpoints() {
        for fade_in in [true, false] {
            for show_name in [true, false] {
                for full_length in [false, true] {
                    let mut h = smart_demo();
                    h.state_mut().engine.execute("view.clip_name", &json!({"value": show_name})).unwrap();
                    h.step();
                    let tl = timeline(&h);
                    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
                    let len = if full_length { clip.length } else { clip.length * 2 / 3 };
                    let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
                    let fade = soundcraft_model::Fade { len, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.35 };
                    if fade_in {
                        c.fade_in = fade;
                    } else {
                        c.fade_out = fade;
                    }
                    h.step();
                    let s = h.state().engine.session();
                    let (xs, xe) = (x_of(s, tl, clip.start), x_of(s, tl, clip.end()));
                    let curves = fade_curves(&h, Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y)));
                    assert_eq!(curves.len(), 1);
                    let curve = &curves[0].0;
                    // Take the handle from the painted curve, rather than duplicating hit geometry.
                    let head = *if fade_in { curve.points.last() } else { curve.points.first() }.unwrap();
                    let press = head + vec2(3.0, 2.0);
                    if fade_in && full_length {
                        let (tid, _) = s.find_clip(clip.id).unwrap();
                        assert_ne!(
                            clip_at(s.track(tid).unwrap(), sample_at(s, tl, press.x)).unwrap().id,
                            clip.id,
                            "the pointer should be over the adjacent clip"
                        );
                    }
                    let before = s.clone();
                    let undo_len = h.state().engine.undo_history().len();
                    h.hover_at(press);
                    h.step();
                    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeNwSe);
                    let side = if fade_in { "in" } else { "out" };
                    if show_name && !full_length {
                        fade_shot(&mut h, &format!("fade-{side}-endpoint-hover"));
                    }
                    h.drag_at(press);
                    let to = head + vec2(if fade_in { -35.0 } else { 35.0 }, 0.0);
                    h.hover_at(to);
                    h.step();
                    assert!(matches!(h.state().gesture, Some(Gesture::Fade { clip: id, fade_in: side, .. }) if id == clip.id && side == fade_in));
                    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeNwSe);
                    assert_eq!(h.state().engine.session(), &before, "pressing the handle must not move the edit selection");
                    if show_name && !full_length {
                        fade_shot(&mut h, &format!("fade-{side}-endpoint-dragging"));
                    }
                    h.drop_at(to);
                    h.step();
                    let range = fade_drag_range(&clip, fade_in, sample_at(&before, tl, to.x)).unwrap();
                    let mut expected = before.clone();
                    let c = expected.find_clip_mut(clip.id).unwrap();
                    let fade = soundcraft_model::Fade { len: range.end - range.start, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.35 };
                    assert!(fade.len < len);
                    if fade_in {
                        c.fade_in = fade;
                    } else {
                        c.fade_out = fade;
                    }
                    assert_eq!(h.state().engine.session(), &expected);
                    assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
                    assert!(h.state_mut().engine.undo());
                    assert_eq!(h.state().engine.session(), &before);
                }
            }
        }
    }

    #[test]
    fn existing_fade_handles_preserve_selector_and_other_smart_tool_zones() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
        let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
        c.fade_out = soundcraft_model::Fade { len: c.length / 2, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.0 };
        h.step();
        let s = h.state().engine.session();
        let rect = Rect::from_min_max(pos2(x_of(s, tl, clip.start), lane.min.y), pos2(x_of(s, tl, clip.end()), lane.max.y));
        let curves = fade_curves(&h, rect);
        let head = *curves[0].0.points.first().unwrap();
        h.hover_at(head + vec2(0.0, 16.0));
        h.step();
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Text);
        h.state_mut().engine.execute("edit.tool", &json!({"tool": "selector"})).unwrap();
        h.step();
        h.hover_at(head);
        h.step();
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Text);
        start_drag(&mut h, head);
        assert!(matches!(h.state().gesture, Some(Gesture::Select { .. })));
        h.drop_at(head + vec2(20.0, 0.0));
        h.step();
    }

    #[test]
    fn a_fade_drag_handles_its_clip_shrinking_to_one_sample() {
        for fade_in in [true, false] {
            let mut h = smart_demo();
            let tl = timeline(&h);
            let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 20.0 && xe < tl.max.x - 20.0 && xe - xs > 100.0);
            let s = h.state().engine.session();
            let corner = pos2(x_of(s, tl, if fade_in { clip.start } else { clip.end() }) + if fade_in { 6.0 } else { -6.0 }, lane.min.y + 4.0);
            start_drag(&mut h, corner);
            assert!(matches!(h.state().gesture, Some(Gesture::Fade { .. })));
            let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
            c.length = 1;
            c.clamp_fades();
            let undo_len = h.state().engine.undo_history().len();
            h.drop_at(corner + vec2(40.0, 0.0));
            h.step();
            let c = h.state().engine.session().find_clip(clip.id).unwrap().1;
            assert_eq!(if fade_in { c.fade_in.len } else { c.fade_out.len }, 1);
            assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
            assert!(h.state().gesture.is_none());
        }
    }

    #[test]
    fn a_fade_drag_cancels_if_its_clip_disappears() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 20.0 && xe - xs > 100.0);
        let corner = pos2(x_of(h.state().engine.session(), tl, clip.start) + 6.0, lane.min.y + 4.0);
        start_drag(&mut h, corner);
        assert!(matches!(h.state().gesture, Some(Gesture::Fade { .. })));
        let (tid, _) = h.state().engine.session().find_clip(clip.id).unwrap();
        h.state_mut().engine.session_mut().track_mut(tid).unwrap().playlist_mut().unwrap().clips.retain(|c| c.id != clip.id);
        let undo_len = h.state().engine.undo_history().len();
        h.hover_at(corner + vec2(40.0, 0.0));
        h.step();
        h.drop_at(corner + vec2(40.0, 0.0));
        h.step();
        assert!(h.state().gesture.is_none());
        assert_eq!(h.state().engine.undo_history().len(), undo_len);
    }

    #[test]
    fn a_fade_drag_survives_its_clip_shrinking_to_nothing() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 20.0 && xe - xs > 100.0);
        let corner = pos2(x_of(h.state().engine.session(), tl, clip.start) + 6.0, lane.min.y + 4.0);
        start_drag(&mut h, corner);
        assert!(matches!(h.state().gesture, Some(Gesture::Fade { .. })));
        if let Some(c) = h.state_mut().engine.session_mut().find_clip_mut(clip.id) {
            c.length = 0;
        }
        let undo_len = h.state().engine.undo_history().len();
        h.hover_at(corner + vec2(20.0, 0.0));
        h.step();
        assert!(h.state().gesture.is_none());
        h.drop_at(corner + vec2(20.0, 0.0));
        h.step();
        assert!(h.state().gesture.is_none());
        assert_eq!(h.state().engine.undo_history().len(), undo_len);
    }

    /// Track › Pin: a pinned track stays at the top of the track area while the others scroll
    /// under it; unpinned, it scrolls with them again.
    #[test]
    fn a_pinned_track_stays_in_view_while_the_others_scroll() {
        let mut h = harness(20);
        let ids = row_ids(&h);
        h.state_mut().engine.execute("track.pin", &json!({"tracks": [ids[12].0], "value": true})).unwrap();
        h.step();
        let top = timeline(&h).min.y;
        let pinned = |h: &Harness<SoundApp>| rect(h.state().edit_layout.rows.iter().find(|(i, _)| *i == ids[12].0).unwrap().1);
        assert!((pinned(&h).min.y - top).abs() < 0.5, "pinned at the top: {} vs {top}", pinned(&h).min.y);
        assert_eq!(h.state().edit_layout.rows[1].0, ids[0].0, "the others follow under it");
        h.state_mut().edit_layout.scroll_y = 500.0;
        h.step();
        assert!((pinned(&h).min.y - top).abs() < 0.5, "still at the top after scrolling");
        assert!(row(&h, 1).max.y < pinned(&h).max.y, "the first unpinned track scrolled away under it");
        h.state_mut().engine.execute("track.pin", &json!({"tracks": [ids[12].0], "value": false})).unwrap();
        h.state_mut().edit_layout.scroll_y = 0.0;
        h.step();
        assert_eq!(row_ids(&h), ids, "back in its place");
    }

    #[test]
    fn a_drag_keeps_going_when_its_row_scrolls_away() {
        let mut h = harness(20);
        let (ids, a) = (row_ids(&h), lane_point(&h, 0));
        start_drag(&mut h, a);
        h.state_mut().edit_layout.scroll_y = 500.0;
        h.step();
        assert!(row(&h, 0).max.y < timeline(&h).min.y, "the first row is still on screen");
        let b = lane_point(&h, 8);
        h.hover_at(b);
        h.drop_at(b);
        h.step();
        assert_eq!(h.state().engine.session().edit.selected_tracks, ids[..=8]);
        assert!(h.state().gesture.is_none(), "the drag outlived the release");
    }

    #[test]
    fn a_gesture_left_over_after_the_release_is_dropped() {
        let mut h = harness(1);
        h.state_mut().gesture = Some(Gesture::Scrub { last: 0, tracks: Vec::new() });
        h.step();
        assert!(h.state().gesture.is_none());
    }

    #[test]
    fn a_flick_past_the_last_track_selects_down_to_it() {
        let mut h = harness(4);
        let ids = row_ids(&h);
        let a = lane_point(&h, 1);
        let below = pos2(a.x + 60.0, row(&h, 3).max.y + 100.0);
        start_drag(&mut h, a);
        h.hover_at(below);
        h.drop_at(below);
        h.step();
        assert_eq!(h.state().engine.session().edit.selected_tracks, ids[1..]);
    }

    #[test]
    fn dragging_past_the_bottom_scrolls_and_keeps_selecting() {
        let mut h = harness(20);
        let first = row_ids(&h)[0];
        let a = lane_point(&h, 0);
        let below = pos2(a.x + 60.0, timeline(&h).max.y + 40.0);
        start_drag(&mut h, a);
        h.hover_at(below);
        h.step();
        h.run_steps(60);
        assert!(h.state().edit_layout.scroll_y > 300.0, "scrolled {} px", h.state().edit_layout.scroll_y);
        h.drop_at(below);
        h.step();
        let tl = timeline(&h);
        let last_seen = h.state().edit_layout.rows.iter().filter(|(_, r)| r[1] < tl.max.y).count();
        let sel = &h.state().engine.session().edit.selected_tracks;
        assert_eq!((sel.first(), sel.len()), (Some(&first), last_seen));
    }

    #[test]
    fn dragging_past_the_right_edge_scrolls_the_timeline() {
        let mut h = harness(2);
        let a = lane_point(&h, 0);
        let right = pos2(timeline(&h).max.x + 40.0, a.y);
        let s = h.state().engine.session();
        let (before, pointed) = (s.edit.zoom.scroll, sample_at(s, timeline(&h), right.x));
        start_drag(&mut h, a);
        h.hover_at(right);
        h.step();
        h.run_steps(30);
        h.drop_at(right);
        h.step();
        let s = h.state().engine.session();
        assert!(s.edit.zoom.scroll > before, "the timeline did not scroll");
        assert!(s.edit.selection.end > pointed, "the selection did not follow the scroll");
    }

    #[test]
    fn a_redrawn_frame_counts_once_in_the_frame_time() {
        let mut h = harness(4);
        let mut t = 1.0;
        let mut frame = |h: &mut Harness<SoundApp>| {
            t += 1.0 / 60.0;
            h.input_mut().time = Some(t);
            h.step();
        };
        for _ in 0..120 {
            frame(&mut h);
        }
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for k in 0..30 {
            let at = lane_point(&h, k % 4) + vec2(k as f32 * 7.0, 0.0);
            h.hover_at(at);
            frame(&mut h);
            h.event(button(at, true));
            frame(&mut h);
            h.event(button(at, false));
            frame(&mut h);
        }
        let ms = h.state().frame_ms;
        assert!((ms - 1000.0 / 60.0).abs() < 0.5, "{ms} ms/frame");
    }

    #[test]
    fn dragging_a_name_plate_down_drops_it_where_released() {
        let mut h = harness(4);
        let order = |h: &Harness<SoundApp>| -> Vec<TrackId> { h.state().engine.session().tracks.iter().map(|t| t.id).collect() };
        let before = order(&h);
        let grab = row(&h, 0).min + vec2(40.0, 12.0);
        let release = pos2(grab.x, row(&h, 2).min.y);
        drag(&mut h, grab, release);
        let want: Vec<TrackId> = [1, 0, 2, 3].iter().map(|&i| before[i]).collect();
        assert_eq!(order(&h), want);
    }

    #[test]
    fn a_pencil_click_on_a_plugin_lane_uses_the_plugin_range() {
        let mut engine = soundcraft_engine::demo::demo_engine();
        engine.execute("track.view", &json!({"track": "Kick", "view": "plugin:a:input_gain"})).unwrap();
        engine.execute("edit.tool", &json!({"tool": "pencil"})).unwrap();
        let mut h = harness_with(engine);
        let s = h.state().engine.session_arc();
        let kick = s.track_by_name("Kick").unwrap();
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.id.0).unwrap();
        let lane = lane_rect(kick, row(&h, i), timeline(&h));
        // A quarter up the lane: -12 dB in the Input range of -24..24 dB.
        let at = pos2(lane.min.x + 100.0, lane.max.y - 4.0 - (lane.height() - 8.0) * 0.25);
        click(&mut h, at);
        let s = h.state().engine.session_arc();
        let param = AutoParam::Plugin {
            module: s.track_by_name("Kick").and_then(|t| t.mixer.inserts.first()).map(|i| i.id).unwrap(),
            param: "input_gain".into(),
        };
        let points = s.track_by_name("Kick").and_then(|t| t.lane(&param)).map(|l| l.points.clone()).unwrap_or_default();
        assert_eq!(points.len(), 1, "status: {}", h.state().ui.status);
        assert!((points[0].value + 12.0).abs() < 0.01, "{}", points[0].value);
    }

    /// A volume lane over a clip, with two breakpoints low enough that the Smart tool would grab
    /// the clip there: the screen position of each, and the clips as they were.
    fn breakpoints_over_a_clip(tool: &str) -> (Harness<'static, SoundApp>, TrackId, [Pos2; 2], Vec<Clip>) {
        let mut engine = soundcraft_engine::demo::demo_engine();
        engine.execute("edit.tool", &json!({"tool": tool})).unwrap();
        engine.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        let mut h = harness_with(engine);
        let tl = timeline(&h);
        let (clip, _) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 200.0);
        let track = h.state().engine.session().find_clip(clip.id).unwrap().0;
        let (xs, xe) = (x_of(h.state().engine.session(), tl, clip.start), x_of(h.state().engine.session(), tl, clip.end()));
        let xs_at = [xs + (xe - xs) * 0.3, xs + (xe - xs) * 0.6];
        for x in xs_at {
            let at = sample_at(h.state().engine.session(), tl, x);
            h.state_mut().engine.execute("automation.set_point", &json!({"track": track.0, "param": "volume", "at": at, "value": -40.0})).unwrap();
        }
        h.state_mut().engine.execute("track.view", &json!({"track": track.0, "view": "volume"})).unwrap();
        h.run_steps(2);
        let s = h.state().engine.session_arc();
        let t = s.track(track).unwrap();
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap();
        let lane = lane_rect(t, row(&h, i), tl);
        let y = lane.max.y - 4.0 - (lane.height() - 8.0) * (20.0 / 72.0);
        assert!(y > lane.center().y, "the breakpoints sit where the Smart tool grabs");
        let at = t.lane(&AutoParam::Volume).unwrap().points.iter().map(|p| pos2(x_of(&s, tl, p.at), y)).collect::<Vec<_>>();
        (h, track, [at[0], at[1]], t.clips().to_vec())
    }

    fn volume_points(h: &Harness<SoundApp>, track: TrackId) -> Vec<(Samples, f32)> {
        let s = h.state().engine.session();
        s.track(track).and_then(|t| t.lane(&AutoParam::Volume)).map(|l| l.points.iter().map(|p| (p.at, p.value)).collect()).unwrap_or_default()
    }

    #[test]
    fn dragging_a_breakpoint_moves_it_not_the_clip_under_it() {
        for tool in ["smart", "grabber"] {
            let (mut h, track, [a, b], clips) = breakpoints_over_a_clip(tool);
            let before = volume_points(&h, track);
            let to = b + vec2(-40.0, -15.0);
            drag(&mut h, b, to);
            let s = h.state().engine.session_arc();
            assert_eq!(s.track(track).unwrap().clips(), clips.as_slice(), "{tool}: the clip stays");
            let points = volume_points(&h, track);
            assert_eq!(points.len(), 2, "{tool}: {points:?}");
            assert_eq!(points[0], before[0], "{tool}: the other breakpoint stays");
            let want = sample_at(&s, timeline(&h), to.x);
            assert!((points[1].0 - want).abs() as f64 <= s.edit.zoom.samples_per_px, "{tool}: {} vs {want}", points[1].0);
            assert!(points[1].1 > -40.0 + 1.0, "{tool}: dragged up, {}", points[1].1);
            assert!(x_of(&s, timeline(&h), points[1].0) > a.x, "{tool}");
            h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(volume_points(&h, track), before, "{tool}: one undo step");
        }
    }

    /// A clip with two points of its own on its volume lane (-20 dB at 30% and 60% of it), the
    /// track showing Volume: the screen position of each point, the clip and its track.
    fn clip_points_on_screen(tool: &str) -> (Harness<'static, SoundApp>, TrackId, ClipId, [Pos2; 2]) {
        let mut engine = soundcraft_engine::demo::demo_engine();
        engine.execute("edit.tool", &json!({"tool": tool})).unwrap();
        let mut h = harness_with(engine);
        let tl = timeline(&h);
        let (clip, _) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 200.0);
        let track = h.state().engine.session().find_clip(clip.id).unwrap().0;
        for f in [0.3, 0.6] {
            let at = (clip.length as f64 * f) as i64;
            h.state_mut().engine.execute("clip.automation_point", &json!({"clip": clip.id.0, "param": "volume", "at": at, "value": -20.0})).unwrap();
        }
        h.state_mut().engine.execute("track.view", &json!({"track": track.0, "view": "volume"})).unwrap();
        h.run_steps(2);
        let s = h.state().engine.session_arc();
        let t = s.track(track).unwrap();
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap();
        let lane = lane_rect(t, row(&h, i), tl);
        let y = auto_y(lane, lane_range(t, &AutoParam::Volume), -20.0);
        let c = s.find_clip(clip.id).unwrap().1;
        let at: Vec<Pos2> = c.automation[0].points.iter().map(|p| pos2(x_of(&s, tl, c.start + p.at), y)).collect();
        (h, track, clip.id, [at[0], at[1]])
    }

    fn clip_volume_points(h: &Harness<SoundApp>, clip: ClipId) -> Vec<(Samples, f32)> {
        let s = h.state().engine.session();
        s.find_clip(clip)
            .and_then(|(_, c)| c.automation.iter().find(|l| l.param == AutoParam::Volume))
            .map(|l| l.points.iter().map(|p| (p.at, p.value)).collect())
            .unwrap_or_default()
    }

    /// A clip's own points are edited by mouse where they are drawn: a drag moves one (one undo
    /// step), Alt-click deletes it, and a click of the Pencil inside the clip adds one to the
    /// clip, not the track; the clip and the track's lane stay as they were.
    #[test]
    fn a_clips_own_points_are_dragged_deleted_and_added_by_mouse() {
        for tool in ["smart", "grabber"] {
            let (mut h, track, clip, [a, b]) = clip_points_on_screen(tool);
            let clips = h.state().engine.session().track(track).unwrap().clips().to_vec();
            let before = clip_volume_points(&h, clip);
            let to = b + vec2(-30.0, -15.0);
            drag(&mut h, b, to);
            let s = h.state().engine.session_arc();
            let points = clip_volume_points(&h, clip);
            assert_eq!(points.len(), 2, "{tool}: {points:?} ({})", h.state().ui.status);
            assert_eq!(points[0], before[0], "{tool}: the other point stays");
            let start = s.find_clip(clip).unwrap().1.start;
            let want = sample_at(&s, timeline(&h), to.x) - start;
            assert!((points[1].0 - want).abs() as f64 <= s.edit.zoom.samples_per_px * 2.0, "{tool}: {} vs {want}", points[1].0);
            assert!(points[1].1 > -20.0 + 1.0, "{tool}: dragged up, {}", points[1].1);
            assert!(x_of(&s, timeline(&h), start + points[1].0) > a.x, "{tool}");
            assert!(volume_points(&h, track).is_empty(), "{tool}: the track's lane has no points");
            assert_eq!(
                s.track(track).unwrap().clips().iter().map(|c| (c.id, c.start)).collect::<Vec<_>>(),
                clips.iter().map(|c| (c.id, c.start)).collect::<Vec<_>>(),
                "{tool}: the clips stay"
            );
            h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(clip_volume_points(&h, clip), before, "{tool}: one undo step");
            h.run_steps(2);
            click_with(&mut h, a, egui::Modifiers::ALT);
            assert_eq!(clip_volume_points(&h, clip), before[1..], "{tool}: Alt-click deleted it");
        }
        let (mut h, track, clip, [a, b]) = clip_points_on_screen("pencil");
        let between = pos2((a.x + b.x) / 2.0, a.y - 20.0);
        click(&mut h, between);
        assert_eq!(clip_volume_points(&h, clip).len(), 3, "{}", h.state().ui.status);
        assert!(volume_points(&h, track).is_empty(), "the Pencil wrote on the clip, not the track");
    }

    #[test]
    fn alt_click_on_a_breakpoint_deletes_it() {
        for tool in ["smart", "grabber", "pencil"] {
            let (mut h, track, [_, b], clips) = breakpoints_over_a_clip(tool);
            let before = volume_points(&h, track);
            click_with(&mut h, b, egui::Modifiers::ALT);
            assert_eq!(volume_points(&h, track), before[..1], "{tool}");
            assert_eq!(h.state().engine.session().track(track).unwrap().clips(), clips.as_slice(), "{tool}");
        }
    }

    #[test]
    fn a_click_selects_a_breakpoint_and_delete_removes_it() {
        for tool in ["smart", "grabber"] {
            let (mut h, track, [a, b], clips) = breakpoints_over_a_clip(tool);
            let before = volume_points(&h, track);
            click(&mut h, b);
            let sel = h.state().auto_sel.clone().expect("selected");
            assert_eq!((sel.track, sel.points.len()), (track, 1), "{tool}");
            assert_eq!(volume_points(&h, track), before, "{tool}: a click never adds or moves a point");
            // Shift-click adds the other one; Delete removes both and leaves the clip alone.
            click_with(&mut h, a, egui::Modifiers::SHIFT);
            assert_eq!(h.state().auto_sel.as_ref().map(|s| s.points.len()), Some(2), "{tool}");
            h.key_press(egui::Key::Delete);
            h.step();
            assert!(volume_points(&h, track).is_empty(), "{tool}: {:?}", volume_points(&h, track));
            assert_eq!(h.state().engine.session().track(track).unwrap().clips(), clips.as_slice(), "{tool}");
            assert!(h.state().auto_sel.is_none(), "{tool}");
            h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(volume_points(&h, track), before, "{tool}: one undo step");
            // A click on empty lane space selects nothing and adds no point.
            click(&mut h, pos2(b.x + 60.0, b.y));
            assert!(h.state().auto_sel.is_none(), "{tool}");
            assert_eq!(volume_points(&h, track), before, "{tool}");
        }
    }

    #[test]
    fn a_pencil_drag_replaces_the_points_under_it() {
        let (mut h, track, [a, b], clips) = breakpoints_over_a_clip("pencil");
        let before = volume_points(&h, track);
        assert_eq!(before.len(), 2);
        // Drag across both old points, a little higher: they go, the drawn line stays, one step.
        let from = pos2(a.x - 30.0, a.y - 10.0);
        let to = pos2(b.x + 30.0, b.y - 10.0);
        drag(&mut h, from, to);
        let s = h.state().engine.session_arc();
        let tl = timeline(&h);
        let (first, last) = (sample_at(&s, tl, from.x), sample_at(&s, tl, to.x));
        let after = volume_points(&h, track);
        assert!(!after.iter().any(|(at, v)| before.contains(&(*at, *v))), "no old points under the drag: {after:?}");
        let inside: Vec<_> = after.iter().filter(|(at, _)| *at >= first && *at <= last).collect();
        // A straight drawn line thins to its two ends; the anchors sit just outside the span.
        assert_eq!(inside.len(), 2, "{after:?}");
        assert_eq!(after.len(), 4, "two anchors + the drawn line: {after:?}");
        assert!(inside.iter().all(|(_, v)| *v > -40.0 + 1.0), "drawn higher: {after:?}");
        assert_eq!(s.track(track).unwrap().clips(), clips.as_slice(), "the clip stays");
        assert_eq!(h.state().engine.undo_label(), Some("Draw Automation"));
        h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(volume_points(&h, track), before, "one undo step");
        // Shift: a straight line from press to release, two points.
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        drag(&mut h, pos2(from.x, from.y + 20.0), pos2(to.x, to.y - 20.0));
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        let after = volume_points(&h, track);
        let inside: Vec<_> = after.iter().filter(|(at, _)| *at >= first && *at <= last).collect();
        assert_eq!(inside.len(), 2, "{after:?}");
        assert!(inside[1].1 > inside[0].1, "rising line: {inside:?}");
    }

    #[test]
    fn a_rubber_band_selects_points_and_dragging_one_moves_them_all() {
        for tool in ["smart", "grabber"] {
            let (mut h, track, [a, b], clips) = breakpoints_over_a_clip(tool);
            let before = volume_points(&h, track);
            // A Grabber drag on empty lane space (below the points: the Smart tool's lower half).
            drag(&mut h, pos2(a.x - 40.0, a.y - 12.0), pos2(b.x + 40.0, b.y + 12.0));
            let sel = h.state().auto_sel.clone().unwrap_or_else(|| panic!("{tool}: rubber band selected nothing"));
            assert_eq!(sel.points.len(), 2, "{tool}");
            assert_eq!(volume_points(&h, track), before, "{tool}: selecting moves nothing");
            // Dragging one selected point moves both, time and value, in one undo step.
            let to = b + vec2(30.0, -20.0);
            drag(&mut h, b, to);
            let after = volume_points(&h, track);
            assert_eq!(after.len(), 2, "{tool}: {after:?}");
            let s = h.state().engine.session_arc();
            let spp = s.edit.zoom.samples_per_px;
            for (i, (at, v)) in after.iter().enumerate() {
                assert!(*at > before[i].0, "{tool}: later: {after:?}");
                assert!(*v > before[i].1 + 1.0, "{tool}: higher: {after:?}");
            }
            let dt = after[1].0 - before[1].0;
            assert!(((after[0].0 - before[0].0) - dt).abs() as f64 <= spp, "{tool}: the same time shift: {after:?}");
            assert!(((after[0].1 - before[0].1) - (after[1].1 - before[1].1)).abs() < 0.05, "{tool}: the same value shift");
            assert_eq!(s.track(track).unwrap().clips(), clips.as_slice(), "{tool}: the clip stays");
            assert_eq!(h.state().auto_sel.as_ref().map(|x| x.points.clone()), Some(after.iter().map(|p| p.0).collect::<Vec<_>>()), "{tool}");
            h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(volume_points(&h, track), before, "{tool}: one undo step");
        }
    }

    #[test]
    fn selected_points_take_up_down_copy_and_paste() {
        let (mut h, track, [a, b], _) = breakpoints_over_a_clip("grabber");
        let before = volume_points(&h, track);
        click(&mut h, a);
        click_with(&mut h, b, egui::Modifiers::SHIFT);
        h.key_press(egui::Key::ArrowUp);
        h.step();
        let up = volume_points(&h, track);
        assert!(up.iter().zip(&before).all(|(n, o)| n.0 == o.0 && (n.1 - o.1 - 0.5).abs() < 1e-4), "{up:?}");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::C);
        h.step();
        assert_eq!(h.state().engine.clipboard.auto_points.len(), 2);
        let at = before[1].0 + 4 * (before[1].0 - before[0].0);
        h.state_mut().engine.execute("edit.select", &json!({"tracks": [track.0], "start": at, "end": at})).unwrap();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::V);
        h.step();
        let pasted = volume_points(&h, track);
        assert_eq!(pasted.len(), 4, "{pasted:?}");
        assert_eq!(pasted[2].0, at);
        assert_eq!(pasted[3].0, at + before[1].0 - before[0].0);
        assert_eq!(h.state().auto_sel.as_ref().map(|s| s.points.clone()), Some(vec![pasted[2].0, pasted[3].0]), "the pasted points are selected");
    }

    #[test]
    fn dragging_a_segment_midpoint_bends_it_and_a_double_click_straightens_it() {
        for tool in ["smart", "grabber"] {
            let (mut h, track, [a, b], clips) = breakpoints_over_a_clip(tool);
            let before = volume_points(&h, track);
            let curve = |h: &Harness<SoundApp>| {
                h.state().engine.session().track(track).and_then(|t| t.lane(&AutoParam::Volume)).map(|l| l.points[0].curve).unwrap()
            };
            // The two points sit at the same value: lift the second so the segment rises, then
            // drag its midpoint up.
            drag(&mut h, b, b + vec2(0.0, -40.0));
            let lifted = volume_points(&h, track);
            assert!(lifted[1].1 > before[1].1 + 5.0, "{lifted:?}");
            let mid = pos2((a.x + b.x) * 0.5, (a.y + b.y - 40.0) * 0.5);
            assert_eq!(curve(&h), 0.0);
            drag(&mut h, mid, mid + vec2(0.0, -25.0));
            let k = curve(&h);
            assert!(k < -0.2, "{tool}: upward drag on a rising segment bows it up: {k}");
            assert_eq!(volume_points(&h, track), lifted, "{tool}: the points stay");
            assert_eq!(h.state().engine.session().track(track).unwrap().clips(), clips.as_slice(), "{tool}: the clip stays");
            // One undo step for the whole drag.
            h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(curve(&h), 0.0, "{tool}");
            h.state_mut().engine.execute("edit.redo", &json!({})).unwrap();
            assert!((curve(&h) - k).abs() < 1e-6, "{tool}");
            // The handle sits on the bowed curve now: find it and double-click it.
            let s = h.state().engine.session_arc();
            let t = s.track(track).unwrap();
            let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap();
            let lane = lane_rect(t, row(&h, i), timeline(&h));
            let (handle, _) = segment_handles(&s, timeline(&h), lane, t, &AutoParam::Volume)[0];
            assert!(handle.y < mid.y - 2.0, "{tool}: the handle follows the bow: {handle:?} vs {mid:?}");
            click(&mut h, handle);
            click(&mut h, handle);
            assert_eq!(curve(&h), 0.0, "{tool}: double-click straightens");
            assert_eq!(volume_points(&h, track), lifted, "{tool}: no point added");
        }
    }

    #[test]
    fn one_pencil_click_adds_a_point_on_the_line_and_on_always_shown_volume() {
        let (mut h, track, [a, b], clips) = breakpoints_over_a_clip("pencil");
        // On the line between the two points: right on the segment's midpoint handle.
        let mid = pos2((a.x + b.x) * 0.5, a.y);
        click(&mut h, mid);
        let points = volume_points(&h, track);
        assert_eq!(points.len(), 3, "{points:?}");
        let s = h.state().engine.session_arc();
        assert!((points[1].0 - sample_at(&s, timeline(&h), mid.x)).abs() as f64 <= s.edit.zoom.samples_per_px);
        assert_eq!(s.track(track).unwrap().clips(), clips.as_slice());
        // Master shows volume without a lane view: one click adds a point there too.
        let master = s.tracks.iter().find(|t| t.kind == TrackKind::Master).map(|t| t.id).expect("demo has a master");
        let tl = timeline(&h);
        h.state_mut().edit_layout.scroll_by(2000.0, tl.height());
        h.run_steps(2);
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == master.0).expect("master row");
        let lane = lane_rect(s.track(master).unwrap(), row(&h, i), timeline(&h));
        click(&mut h, pos2(lane.min.x + 150.0, lane.center().y));
        assert_eq!(volume_points(&h, master).len(), 1, "{lane:?} {:?}", timeline(&h));
        // Smart still needs a double-click on empty lane space.
        h.state_mut().engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
        click(&mut h, pos2(lane.min.x + 300.0, lane.center().y));
        assert_eq!(volume_points(&h, master).len(), 1);
    }

    #[test]
    fn breakpoint_values_read_and_type_in_the_lane_unit() {
        assert_eq!(auto_value_text(&AutoParam::Volume, -6.0), "-6.0 dB");
        assert_eq!(auto_value_text(&AutoParam::Volume, -144.0), "-inf dB");
        assert_eq!(auto_value_text(&AutoParam::Pan(0), -0.5), "L50");
        assert_eq!(auto_value_text(&AutoParam::Pan(0), 0.0), "C");
        assert_eq!(auto_value_text(&AutoParam::Mute, 1.0), "Muted");
        for (param, text, want) in [
            (AutoParam::Volume, "-12", Some(-12.0)),
            (AutoParam::Volume, "+3.5 dB", Some(3.5)),
            (AutoParam::Volume, "-inf", Some(-144.0)),
            (AutoParam::Volume, "loud", None),
            (AutoParam::Volume, "NaN", None),
            (AutoParam::Pan(0), "L50", Some(-0.5)),
            (AutoParam::Pan(0), "30 r", Some(0.3)),
            (AutoParam::Pan(0), "-100", Some(-1.0)),
            (AutoParam::Pan(0), "c", Some(0.0)),
            (AutoParam::Mute, "muted", Some(1.0)),
            (AutoParam::Mute, "maybe", None),
        ] {
            assert_eq!(parse_auto_value(&param, text), want, "{param:?} {text}");
        }
        for v in [-6.0, -0.5, 0.25] {
            let p = if v < -1.0 { AutoParam::Volume } else { AutoParam::Pan(0) };
            assert_eq!(parse_auto_value(&p, &auto_value_text(&p, v)), Some(v));
        }
    }

    #[test]
    fn dragging_a_breakpoint_shows_its_value_and_time_and_a_double_click_types_it() {
        for tool in ["smart", "grabber"] {
            let (mut h, track, [a, b], _) = breakpoints_over_a_clip(tool);
            // Mid-drag: the readout names the point's value and time, and it is painted.
            start_drag(&mut h, b);
            h.hover_at(b + vec2(20.0, -20.0));
            h.step();
            let text = h.state().point_readout.clone().unwrap_or_else(|| panic!("{tool}: no readout"));
            let s = h.state().engine.session_arc();
            let (at, v) = volume_points(&h, track)[1];
            assert!(text.starts_with(&auto_value_text(&AutoParam::Volume, v)), "{tool}: {text}");
            assert!(text.ends_with(&s.format_position(at, s.edit.main_counter)), "{tool}: {text}");
            let painted = h.output().shapes.iter().any(|c| matches!(&c.shape, Shape::Text(t) if t.galley.text() == text));
            assert!(painted, "{tool}: the readout is drawn");
            h.drop_at(b + vec2(20.0, -20.0));
            h.step();
            h.step();
            assert!(h.state().point_readout.is_none(), "{tool}: gone after the release");
            // Double-click the other point: Set Point Value, type -12, Enter.
            let before = volume_points(&h, track);
            click(&mut h, a);
            click(&mut h, a);
            assert_eq!(h.state().dialogs.open_name(), Some("point_value"), "{tool}");
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.event(egui::Event::Text("-12".into()));
            h.step();
            h.key_press(egui::Key::Enter);
            h.run_steps(2);
            let after = volume_points(&h, track);
            assert_eq!(after.len(), 2, "{tool}: {after:?}");
            assert_eq!(after[0], (before[0].0, -12.0), "{tool}: {after:?}");
            assert_eq!(after[1], before[1], "{tool}");
        }
    }

    #[test]
    fn ctrl_dragging_a_clip_to_another_track_duplicates_it() {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xe - xs > 120.0 && (xs + xe) / 2.0 > tl.min.x + 60.0 && (xs + xe) / 2.0 < tl.max.x - 60.0);
        let s = h.state().engine.session_arc();
        let from = s.find_clip(clip.id).unwrap().0;
        let from_clips = s.track(from).unwrap().clips().to_vec();
        // The next audio track below.
        let ids = row_ids(&h);
        let i = ids.iter().position(|t| *t == from).unwrap();
        let (j, to) =
            ids.iter().enumerate().skip(i + 1).find(|(_, t)| s.track(**t).is_some_and(|t| t.kind == TrackKind::Audio)).map(|(j, t)| (j, *t)).unwrap();
        let to_before = s.track(to).unwrap().clips().len();
        let grab = pos2((x_of(&s, tl, clip.start) + x_of(&s, tl, clip.end())) / 2.0, lane.min.y + lane.height() * 0.75);
        let drop = pos2(grab.x + 40.0, row(&h, j).min.y + lane.height() * 0.75);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::CTRL));
        drag(&mut h, grab, drop);
        assert_eq!(h.state().ui.status, "", "the Copy status is cleared after the drop");
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        let s = h.state().engine.session_arc();
        assert_eq!(s.track(from).unwrap().clips(), from_clips.as_slice(), "the original stays where it was");
        let to_clips = s.track(to).unwrap().clips();
        assert_eq!(to_clips.len(), to_before + 1, "one copy landed");
        let copy = to_clips.iter().find(|c| c.content == clip.content && c.length == clip.length).expect("the copy");
        let by = sample_at(&s, tl, drop.x) - sample_at(&s, tl, grab.x);
        assert!((copy.start - clip.start - by).abs() as f64 <= s.edit.zoom.samples_per_px, "{} vs {}", copy.start, clip.start + by);
        assert_eq!(s.edit.selected_clips, [copy.id], "the copy is selected");
        h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(h.state().engine.session().track(to).unwrap().clips().len(), to_before, "one undo step");
    }

    #[test]
    fn the_lane_picker_offers_what_the_drawer_does_and_keeps_existing_lanes() {
        let mut engine = soundcraft_engine::demo::demo_engine();
        engine.execute("mix.module_add", &json!({"track": "Kick", "plugin": "fs_cleanq"})).unwrap();
        engine.execute("mix.module_add", &json!({"track": "Kick", "plugin": "fs_filter"})).unwrap();
        let s = engine.session_arc();
        let kick = s.track_by_name("Kick").unwrap();
        let ids = |t: &Track, plugin: &str| {
            let ins = t.mixer.inserts.iter().find(|i| i.plugin == plugin).unwrap();
            lane_params(t, ins, soundcraft_dsp::plugin_info(plugin).unwrap()).iter().map(|p| p.id).collect::<Vec<_>>()
        };
        let cq = ids(kick, "fs_cleanq");
        // CleanQ's ceiling is offered (B3 made it real); its engine's own bypass is not.
        assert!(!cq.contains(&"bypass") && cq.contains(&"ceilOn") && cq.contains(&"ceilThr"), "{cq:?}");
        assert!(cq.contains(&"outGain"));
        let f = ids(kick, "fs_filter");
        assert!(!f.contains(&"bypass") && !f.contains(&"tempoSrc") && !f.contains(&"bpm"), "{f:?}");

        // A lane made before (by a session or a command) on a hidden parameter stays listed, and
        // still takes points.
        let module = kick.mixer.inserts.iter().find(|i| i.plugin == "fs_cleanq").unwrap().id;
        let lane = AutoParam::Plugin { module, param: "bypass".into() };
        engine.execute("automation.set_point", &json!({"track": kick.id.0, "param": lane.id(), "at": 0, "value": 0.0})).unwrap();
        engine.execute("automation.set_point", &json!({"track": kick.id.0, "param": lane.id(), "at": 4800, "value": 1.0})).unwrap();
        let s = engine.session_arc();
        let kick = s.track_by_name("Kick").unwrap();
        assert_eq!(kick.lane(&lane).map(|l| l.points.len()), Some(2));
        let cq = ids(kick, "fs_cleanq");
        assert!(cq.contains(&"bypass"), "{cq:?}");
        // So does the one the track shows, and Filter's Tempo Source once it is off Host.
        let fm = kick.mixer.inserts.iter().find(|i| i.plugin == "fs_filter").unwrap().id;
        engine.execute("track.view", &json!({"track": "Kick", "view": AutoParam::Plugin { module: fm, param: "bpm".into() }.id()})).unwrap();
        let s = engine.session_arc();
        let kick = s.track_by_name("Kick").unwrap();
        let f = ids(kick, "fs_filter");
        assert!(f.contains(&"bpm") && !f.contains(&"tempoSrc"), "{f:?}");
        engine.execute("mix.module_param", &json!({"track": kick.id.0, "module": fm.0, "param": "tempoSrc", "value": 1.0})).unwrap();
        let s = engine.session_arc();
        let kick = s.track_by_name("Kick").unwrap();
        let f = ids(kick, "fs_filter");
        assert!(f.contains(&"tempoSrc") && f.contains(&"bpm"), "{f:?}");
    }

    /// Kick (row 0 of the demo) with volume, pan and mute lanes under it, the Pencil chosen.
    fn kick_with_three_lanes() -> (Harness<'static, SoundApp>, TrackId) {
        let mut engine = soundcraft_engine::demo::demo_engine();
        let kick = engine.session().track_by_name("Kick").unwrap().id;
        engine.execute("automation.set_point", &json!({"track": kick.0, "param": "pan", "at": 0, "value": -0.5})).unwrap();
        for p in ["volume", "pan", "mute"] {
            engine.execute("track.auto_lane", &json!({"track": kick.0, "param": p, "show": true})).unwrap();
        }
        (harness_with(engine), kick)
    }

    fn kick_lanes(h: &Harness<SoundApp>, kick: TrackId) -> Vec<(AutoParam, Rect, Rect)> {
        let s = h.state().engine.session_arc();
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
        auto_lane_rects(s.track(kick).unwrap(), row(h, i), timeline(h))
    }

    #[test]
    fn a_track_shows_several_automation_lanes_under_its_main_lane() {
        let (h, kick) = kick_with_three_lanes();
        let s = h.state().engine.session_arc();
        let t = s.track(kick).unwrap();
        let lanes = kick_lanes(&h, kick);
        assert_eq!(lanes.iter().map(|l| l.0.clone()).collect::<Vec<_>>(), [AutoParam::Volume, AutoParam::Pan(0), AutoParam::Mute]);
        // The row grows by the lanes; each lane sits below the last, under the main lane.
        let r = row(&h, 0);
        assert_eq!(r.height(), t.height.points() + 3.0 * AUTO_LANE_H);
        assert_eq!(lanes[0].2.min.y, r.min.y + t.height.points());
        assert_eq!(lanes[2].2.max.y, r.max.y);
        // The next track starts below them.
        assert!(row(&h, 1).min.y >= r.max.y);
        // Each lane has its header with its name, + and -.
        for name in ["volume", "pan", "mute"] {
            h.get_by_label(&format!("Kick lane {name}"));
            h.get_by_label(&format!("Kick add lane below {name}"));
            h.get_by_label(&format!("Kick hide lane {name}"));
        }
        // The main lane still shows the waveform: the lane's view is unchanged.
        assert_eq!(t.view, "waveform");
    }

    #[test]
    fn the_pencil_writes_to_the_lane_it_is_used_on() {
        let (mut h, kick) = kick_with_three_lanes();
        h.state_mut().engine.execute("edit.tool", &json!({"tool": "pencil"})).unwrap();
        h.run_steps(1);
        let lanes = kick_lanes(&h, kick);
        let mute_lane = lanes[2].2;
        click(&mut h, pos2(mute_lane.min.x + 200.0, mute_lane.min.y + 6.0));
        let s = h.state().engine.session_arc();
        let t = s.track(kick).unwrap();
        let mute = t.lane(&AutoParam::Mute).map(|l| l.points.clone()).unwrap_or_default();
        assert_eq!(mute.len(), 1, "{mute:?}");
        assert!(mute[0].value >= 0.5, "the top of the mute lane is on");
        assert!(t.lane(&AutoParam::Volume).is_none_or(|l| l.points.is_empty()), "volume untouched");
        // A Pencil drag across the pan lane draws there.
        let pan_lane = kick_lanes(&h, kick)[1].2;
        drag(&mut h, pos2(pan_lane.min.x + 300.0, pan_lane.max.y - 6.0), pos2(pan_lane.min.x + 420.0, pan_lane.min.y + 6.0));
        let s = h.state().engine.session_arc();
        let pan = s.track(kick).unwrap().lane(&AutoParam::Pan(0)).unwrap().points.len();
        assert!(pan > 2, "{pan} pan points");
        // And a breakpoint on a lane drags on that lane.
        let lanes = kick_lanes(&h, kick);
        h.state_mut().engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
        h.run_steps(1);
        let s = h.state().engine.session_arc();
        let t = s.track(kick).unwrap();
        let first = t.lane(&AutoParam::Pan(0)).unwrap().points[0];
        let x = x_of(&s, timeline(&h), first.at);
        let y = auto_y(lanes[1].2, lane_range(t, &AutoParam::Pan(0)), first.value);
        if lanes[1].2.contains(pos2(x, y)) {
            drag(&mut h, pos2(x, y), pos2(x, lanes[1].2.min.y + 6.0));
            let s = h.state().engine.session_arc();
            let v = s.track(kick).unwrap().lane(&AutoParam::Pan(0)).unwrap().points[0].value;
            assert!(v > first.value, "{v} after {}", first.value);
        }
    }

    #[test]
    fn plus_opens_the_lane_picker_and_minus_hides_the_lane() {
        let (mut h, kick) = kick_with_three_lanes();
        h.get_by_label("Kick hide lane mute").click();
        h.run_steps(2);
        assert_eq!(h.state().engine.session().track(kick).unwrap().auto_lanes, ["volume", "pan"]);
        h.state_mut().engine.execute("track.auto_lane", &json!({"track": kick.0, "param": "mute", "show": true})).unwrap();
        h.run_steps(2);
        h.get_by_label("Kick add lane below pan").click();
        h.run_steps(2);
        // The picker lists the fader section; pan has automation (the dot).
        h.get_by_label("pan  \u{2022}");
        h.get_by_label("volume").click();
        h.run_steps(2);
        // Volume was already shown: it moves right under pan.
        assert_eq!(h.state().engine.session().track(kick).unwrap().auto_lanes, ["pan", "volume", "mute"]);
        h.run_steps(4);
        h.get_by_label("Kick hide lane pan").click();
        h.run_steps(2);
        assert_eq!(h.state().engine.session().track(kick).unwrap().auto_lanes, ["volume", "mute"]);
        assert_eq!(kick_lanes(&h, kick).len(), 2);
        // The header key hides them all, and shows the ones with automation again.
        h.get_by_label("Kick automation lanes").click();
        h.run_steps(2);
        assert!(h.state().engine.session().track(kick).unwrap().auto_lanes.is_empty());
        h.get_by_label("Kick automation lanes").click();
        h.run_steps(2);
        assert_eq!(h.state().engine.session().track(kick).unwrap().auto_lanes, ["pan"]);
    }

    #[test]
    fn the_picker_marks_parameters_with_automation_and_lists_modules() {
        let mut engine = soundcraft_engine::demo::demo_engine();
        engine.execute("mix.module_add", &json!({"track": "Kick", "plugin": "fs_cleanq"})).unwrap();
        let kick = engine.session().track_by_name("Kick").unwrap().clone();
        let m = kick.mixer.inserts.iter().find(|i| i.plugin == "fs_cleanq").unwrap().id;
        let og = AutoParam::Plugin { module: m, param: "outGain".into() };
        engine.execute("automation.set_point", &json!({"track": kick.id.0, "param": og.id(), "at": 0, "value": 0.5})).unwrap();
        let kick = engine.session().track(kick.id).unwrap().clone();
        let all = crate::auto_lanes::choices(engine.session(), &kick);
        let c = all.iter().find(|c| c.param == og).expect("CleanQ out gain listed");
        assert_eq!(c.group.as_deref(), Some(soundcraft_dsp::plugin_info("fs_cleanq").unwrap().name));
        assert!(crate::auto_lanes::menu_label(&kick, c).ends_with('\u{2022}'));
        let vol = all.iter().find(|c| c.param == AutoParam::Volume).unwrap();
        assert!(!crate::auto_lanes::menu_label(&kick, vol).contains('\u{2022}'));
        // A lane whose module is removed is no longer drawn.
        engine.execute("track.auto_lane", &json!({"track": kick.id.0, "param": og.id()})).unwrap();
        assert_eq!(crate::auto_lanes::shown_lanes(engine.session().track(kick.id).unwrap()), std::slice::from_ref(&og));
        let mut t = engine.session().track(kick.id).unwrap().clone();
        t.mixer.inserts.clear();
        assert!(crate::auto_lanes::shown_lanes(&t).is_empty());
    }

    #[test]
    fn the_picker_lists_both_panners_trim_and_each_sends_level_pan_and_mute() {
        let mut engine = soundcraft_engine::demo::demo_engine();
        let stereo = engine.session().tracks.iter().find(|t| t.mixer.pan.len() == 2 && t.kind == TrackKind::Audio).unwrap().name.clone();
        engine.execute("mix.send", &json!({"track": stereo, "slot": 1, "bus": "Verb"})).unwrap();
        let s = engine.session_arc();
        let t = s.track_by_name(&stereo).unwrap();
        let all = crate::auto_lanes::choices(&s, t);
        let find = |p: &AutoParam| all.iter().find(|c| &c.param == p).cloned();
        assert_eq!(find(&AutoParam::Pan(0)).unwrap().label, "pan left");
        assert_eq!(find(&AutoParam::Pan(1)).unwrap().label, "pan right");
        assert!(find(&AutoParam::Trim).is_some_and(|c| c.group.is_none()));
        for (p, label) in [(AutoParam::SendLevel(1), "send b level"), (AutoParam::SendPan(1), "send b pan"), (AutoParam::SendMute(1), "send b mute")]
        {
            let c = find(&p).unwrap_or_else(|| panic!("{p:?} listed"));
            assert_eq!(c.label, label);
            assert_eq!(c.group.as_deref(), Some("Send B (Verb)"));
        }
        // An empty send slot is not offered, unless it still has automation.
        let empty = t.mixer.sends.iter().position(Option::is_none).map(|i| i as u8).expect("an empty send slot");
        assert!(find(&AutoParam::SendLevel(empty)).is_none());
        let id = AutoParam::SendLevel(empty).id();
        engine.execute("automation.set_point", &json!({"track": stereo, "param": id, "at": 0, "value": -6.0})).unwrap();
        let s = engine.session_arc();
        let all = crate::auto_lanes::choices(&s, s.track_by_name(&stereo).unwrap());
        let group = format!("Send {}", char::from(b'A' + empty));
        assert!(all.iter().any(|c| c.param == AutoParam::SendLevel(empty) && c.group.as_deref() == Some(group.as_str())));
        // A mono track has one panner.
        let mono = s.tracks.iter().find(|t| t.mixer.pan.len() == 1 && t.kind == TrackKind::Audio).unwrap();
        let all = crate::auto_lanes::choices(&s, mono);
        assert!(all.iter().any(|c| c.param == AutoParam::Pan(0) && c.label == "pan"));
        assert!(!all.iter().any(|c| c.param == AutoParam::Pan(1)));
        // The trim lane spans +-24 dB.
        assert_eq!(lane_range(mono, &AutoParam::Trim), (-24.0, 24.0));
    }

    #[test]
    fn the_lane_picker_opens_with_sends_and_plugin_parameters_and_adds_a_send_lane() {
        let mut engine = soundcraft_engine::demo::demo_engine();
        let kick = engine.session().track_by_name("Kick").unwrap().id;
        engine.execute("mix.send", &json!({"track": kick.0, "slot": 0, "bus": "Verb"})).unwrap();
        engine.execute("mix.module_add", &json!({"track": kick.0, "plugin": "fs_cleanq"})).unwrap();
        engine.execute("track.auto_lane", &json!({"track": kick.0, "param": "volume"})).unwrap();
        let mut h = harness_with(engine);
        h.get_by_label("Kick add lane below volume").click();
        h.run_steps(2);
        h.get_by_label("trim");
        let cq = soundcraft_dsp::plugin_info("fs_cleanq").unwrap().name;
        h.get_by_label_contains(cq);
        h.get_by_label_contains("Send A (Verb)").hover();
        h.run_steps(3);
        h.get_by_label("send a pan").click();
        h.run_steps(2);
        assert_eq!(h.state().engine.session().track(kick).unwrap().auto_lanes, ["volume", "send_a_pan"]);
        assert_eq!(kick_lanes(&h, kick).last().map(|l| l.0.clone()), Some(AutoParam::SendPan(0)));
        // The track view menu offers the same list: send pan as the main view.
        h.state_mut().engine.execute("track.view", &json!({"track": kick.0, "view": "send_a_level"})).unwrap();
        h.run_steps(2);
        assert_eq!(view_label(h.state().engine.session().track(kick).unwrap(), "send_a_level"), "send A level");
    }
}
