//! The editor kit ([`soundcraft_editors::editor_kit`]) and the app's side of it: the wide-drawer
//! frame an editor is drawn in inside the Mix window ([`run_with`]), the routing rows above it,
//! and the app's [`EditorHost`] ([`app_host`]).

pub use soundcraft_editors::editor_kit::*;

pub mod app_host;

use crate::SoundApp;
use egui::{Id, Rect, Sense, Ui, Vec2, vec2};
use soundcraft_dsp::PluginInfo;
use soundcraft_editors::meters::{Meters, ModuleMeter};
use soundcraft_mix::StripMeter;
use soundcraft_model::{Insert, ModuleId, Track};

/// What the editors are shown of a strip's meters: each module's live values and the analysis
/// streams (a copy of the strip's, the streams shared).
pub fn editor_meters(m: &StripMeter) -> Meters {
    Meters {
        modules: m
            .modules
            .iter()
            .map(|x| ModuleMeter { module: x.module, in_peak: x.in_peak, out_peak: x.out_peak, gr_db: x.gr_db, readouts: x.readouts })
            .collect(),
        analysis: m.analysis.clone(),
    }
}

/// The wide editor of a module drawn against [`EditorHost`], following the app's slim layout
/// (View › Slim Editors).
pub(crate) fn run_hosted<E: VstEditor>(app: &mut SoundApp, ui: &mut Ui, track: &Track, module: ModuleId, meters: Option<&StripMeter>) {
    run_with::<E>(app, ui, track, module, meters, |st, app| st.set_slim(app.ui.slim_editors));
}

/// The wide-drawer frame around editor `E` for `module` on `track` (the unit tests'; every editor
/// draws through [`run_with`]).
#[cfg(test)]
pub(crate) fn run<E: VstEditor>(app: &mut SoundApp, ui: &mut Ui, track: &Track, module: ModuleId, meters: Option<&StripMeter>) {
    run_with::<E>(app, ui, track, module, meters, |_, _| {});
}

/// The wide-drawer frame around editor `E` for `module` on `track`, with `prep` given the editor
/// (and the app) before it is sized and drawn: a DAW-side setting the editor follows (the slim
/// layout).
pub(crate) fn run_with<E: VstEditor>(
    app: &mut SoundApp,
    ui: &mut Ui,
    track: &Track,
    module: ModuleId,
    meters: Option<&StripMeter>,
    prep: impl FnOnce(&mut E, &SoundApp),
) {
    let Some(ins) = track.module(module) else { return };
    let Some(info) = soundcraft_dsp::plugin_info(&ins.plugin) else { return };
    let key = Id::new(("vst-editor", E::PLUGIN, track.id.0, module.0));
    let mut ed: Box<E> = app.editor_states.remove(&key).and_then(|b| b.downcast::<E>().ok()).unwrap_or_else(|| {
        let mut e = Box::<E>::default();
        e.opened(ins);
        e
    });
    prep(&mut ed, app);
    let size = sane_size(ed.size(ins));
    // The editor's size on screen (View › Plugin Editor Size): drawn at its own size in a layer
    // of its own, scaled; the pointer is mapped back, so every gesture works as at 100 %.
    let scale = editor_scale(app.ui.editor_scale);
    let shown = size * scale;

    // The column: the editor's width, as tall as the strips (never less than a sliver).
    // What is visible of it: the Mix window may be shorter than the strips' layout height.
    let visible = ui.clip_rect().bottom() - ui.cursor().top();
    let col_h = ui.available_height().min(visible).max(MIN_SIDE);
    let (col, _) = ui.allocate_exact_size(vec2(shown.x, col_h), Sense::hover());
    // Top-down inside (the mixer lays its strips out left to right).
    let down = egui::Layout::top_down(egui::Align::Min);
    let mut cui = ui.new_child(egui::UiBuilder::new().id_salt(("vst-col", track.id.0, module.0)).max_rect(col).layout(down));
    cui.set_clip_rect(col.intersect(ui.clip_rect()));
    let sr = {
        let s = app.engine.session().sample_rate.as_f64();
        if s.is_finite() && s >= 8000.0 { s } else { 48_000.0 }
    };
    let mut drawn = None;
    egui::ScrollArea::vertical().id_salt(("vst-scroll", track.id.0, module.0)).auto_shrink([false, false]).max_height(col_h).show(&mut cui, |sui| {
        sui.spacing_mut().item_spacing = Vec2::ZERO;
        routing_strip(app, sui, track, ins, info, shown.x);
        let (outer, _) = sui.allocate_exact_size(shown, Sense::hover());
        let builder = egui::UiBuilder::new().id_salt(("vst-ed", E::PLUGIN, track.id.0, module.0)).layout(down);
        let (mut eui, rect) = if (scale - 1.0).abs() < 1e-3 {
            let mut eui = sui.new_child(builder.max_rect(outer));
            eui.set_clip_rect(outer.intersect(sui.clip_rect()));
            (eui, outer)
        } else {
            // A layer drawn just over the column's, at `scale`: the editor lays out at its own size
            // from the origin, and egui maps it (and the pointer) to `outer`.
            let layer = egui::LayerId::new(sui.layer_id().order, sui.id().with(("vst-scaled", track.id.0, module.0)));
            sui.ctx().set_sublayer(sui.layer_id(), layer);
            let to_screen = egui::emath::TSTransform::new(outer.min.to_vec2(), scale);
            let rect = Rect::from_min_size(egui::Pos2::ZERO, size);
            let mut eui = sui.new_child(builder.layer_id(layer).max_rect(rect));
            eui.set_clip_rect(to_screen.inverse() * outer.intersect(sui.clip_rect()));
            sui.ctx().set_transform_layer(layer, to_screen);
            (eui, rect)
        };
        eui.spacing_mut().item_spacing = Vec2::ZERO;
        if sui.rect_contains_pointer(outer) {
            app.ui.wide_key_owner.insert(eui.ctx().viewport_id(), E::owns_key);
        }
        let meters = meters.map(editor_meters);
        let host = Host { track: track.id, ins, info, meters: meters.as_ref(), sr, rect, session: app.engine.session_arc() };
        ed.draw(app, &mut eui, &host);
        drawn = Some(outer);
    });
    if let Some(rect) = drawn {
        let pass = ui.ctx().cumulative_pass_nr();
        ui.data_mut(|d| d.insert_temp(frame_key(track.id, module), (rect, pass)));
    }
    app.editor_states.insert(key, ed);
}

/// The narrow drawer's routing rows above the VST face, in the DAW's look (they are the DAW's,
/// not the plugin's): the sidechain picker and the LINK row on the left, the reference rows on
/// the right (stacked under them when the editor is narrow). Nothing when the module has none.
/// Allocates the strip's height in `ui` and returns it.
fn routing_strip(app: &mut SoundApp, ui: &mut Ui, track: &Track, ins: &Insert, info: &'static PluginInfo, width: f32) -> f32 {
    use crate::{link_picker, sidechain_picker};
    let side = sidechain_picker::shows_picker(info, ins);
    let link = link_picker::shows_link(info, ins);
    let refs = info.references > 0;
    if !(side || link || refs) {
        return 0.0;
    }
    const PAD: f32 = 8.0;
    const GAP: f32 = 6.0;
    const COL_MAX: f32 = 420.0;
    let t = crate::theme::Tokens::current();
    let top = ui.cursor().min;
    let two = (side || link) && refs && width >= 2.0 * 260.0 + 3.0 * PAD;
    let col_w = if two { ((width - 3.0 * PAD) / 2.0).min(COL_MAX) } else { (width - 2.0 * PAD).min(COL_MAX) }.max(120.0);
    let mut cui =
        ui.new_child(egui::UiBuilder::new().id_salt(("vst-routing", track.id.0, ins.id.0)).max_rect(Rect::from_min_size(top, vec2(width, MAX_SIDE))));
    // The background goes under the rows, sized once they are laid out.
    let bg = cui.painter().add(egui::Shape::Noop);
    let left = Rect::from_min_size(top + vec2(PAD, 0.0), vec2(col_w, MAX_SIDE));
    let mut y = top.y + PAD - GAP;
    if side {
        y = sidechain_picker::row(app, &mut cui, track, ins, left, y + GAP);
    }
    if link {
        y = link_picker::link_row(app, &mut cui, track, ins, info, left, y + GAP);
    }
    let mut end = y;
    if refs {
        let (col, start) = if two && (side || link) { (left.translate(vec2(col_w + PAD, 0.0)), top.y + PAD - GAP) } else { (left, y) };
        // `reference_rows` leaves 4 points under each row.
        end = end.max(link_picker::reference_rows(app, &mut cui, track, ins, info, col, start + GAP) - 4.0);
    }
    let h = (end + PAD - top.y).max(0.0);
    let strip = Rect::from_min_size(top, vec2(width, h));
    cui.painter().set(bg, egui::Shape::rect_filled(strip, 0.0, t.strip_bg));
    cui.painter().hline(strip.x_range(), strip.max.y - 0.5, egui::Stroke::new(1.0, t.border));
    ui.allocate_exact_size(vec2(width, h), Sense::hover());
    h
}

#[cfg(test)]
mod tests;
