//! The six built-in instruments' windows, drawn standalone against an [`InstrumentHost`] (as a
//! VST3 / CLAP plug-in draws them): Burley, Steeple and Cicada ([`crate::synth_face`]), Lift
//! ([`crate::lift`]), Pantry ([`crate::pantry`]) and Juke ([`crate::juke_window`]). Inside FreeDAWm
//! the same drawing runs in the app's instrument windows.

use crate::instrument_host::InstrumentHost;
use egui::{Rect, Ui, Vec2, vec2};
use soundcraft_model::{Insert, TrackId};

/// The instruments with a standalone window.
pub const INSTRUMENTS: [&str; 6] = ["subtractive_synth", "fm_synth", "wavetable_synth", "sampler", "multisampler", "juke"];

/// Whether `plugin` has a standalone window.
pub fn has_window(plugin: &str) -> bool {
    INSTRUMENTS.contains(&plugin)
}

/// The size `plugin`'s window opens at: what it draws at its defaults.
pub fn size(plugin: &str) -> Option<Vec2> {
    match plugin {
        crate::juke_window::JUKE => Some(crate::juke_window::WINDOW_SIZE),
        // What each window draws at its defaults (checked by ui-egui's standalone_instruments
        // test), so a plug-in window shows all of it with no empty margin.
        crate::sampler_window::SAMPLER => Some(vec2(crate::lift::W - 16.0, 860.0)),
        crate::pantry::PANTRY => Some(vec2(crate::pantry::W - 16.0, 600.0)),
        _ => crate::synth_face::size(plugin).map(|s| s + vec2(8.0, 12.0)),
    }
}

/// Draws `ins`'s window (the instrument of `track`) in `ui` and returns the rectangle it used.
///
/// A drag's parameter changes reach the host merged under one key; the gesture ends when the
/// pointer is let go ([`InstrumentHost::end_gesture`]), as FreeDAWm ends it in its frame loop.
pub fn ui(host: &mut dyn InstrumentHost, ui: &mut Ui, track: TrackId, ins: &Insert, frozen: bool) -> Rect {
    let r = draw(host, ui, track, ins, frozen);
    let down = ui.ctx().input(|i| i.pointer.any_down());
    let id = egui::Id::new(("instrument-pointer-down", track.0));
    let was = ui.ctx().data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if was && !down {
        host.end_gesture();
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, down));
    r
}

fn draw(host: &mut dyn InstrumentHost, ui: &mut Ui, track: TrackId, ins: &Insert, frozen: bool) -> Rect {
    match ins.plugin.as_str() {
        crate::juke_window::JUKE => ui.scope(|ui| crate::juke_window::standalone(host, ui, track, ins, frozen)).response.rect,
        crate::sampler_window::SAMPLER => {
            ui.scope(|ui| {
                if frozen {
                    ui.disable();
                }
                crate::lift::editor(host, ui, track, ins);
            })
            .response
            .rect
        }
        crate::pantry::PANTRY => {
            ui.scope(|ui| {
                if frozen {
                    ui.disable();
                }
                crate::pantry::editor(host, ui, track, ins);
            })
            .response
            .rect
        }
        _ => ui.scope(|ui| crate::synth_face::draw(host, ui, track, ins, frozen)).response.rect,
    }
}
