//! The VST-faithful plugin editors, one module per FireStation plugin, each a translation of that
//! plugin's JUCE editor built on [`crate::editor_kit`]. An engine registers its editor in its own
//! hooks file (`src/engines/<engine>.rs`: `wide_editor: Some(crate::editors::<engine>::draw)`);
//! one without opens the narrow drawer. This module list is written once; each plugin's task
//! fills only its own module.

pub mod autopitch;
pub mod cleanq;
pub mod copyq;
pub mod levelup;
pub mod shale;

/// The editors drawn against [`crate::editor_kit::EditorHost`] (`soundcraft-editors`), each
/// with the app's draw entry (`draw`) next to its re-exported module.
macro_rules! hosted {
    ($($m:ident),* $(,)?) => {
        $(
            pub mod $m {
                pub use soundcraft_editors::editors::$m::*;

                /// The wide editor in the Mix window (`EngineUi::wide_editor`).
                pub(crate) fn draw(
                    app: &mut crate::SoundApp,
                    ui: &mut egui::Ui,
                    track: &soundcraft_model::Track,
                    module: soundcraft_model::ModuleId,
                    meters: Option<&soundcraft_mix::StripMeter>,
                ) {
                    crate::editor_kit::run_hosted::<Editor>(app, ui, track, module, meters);
                }
            }
        )*
    };
}

hosted!(
    amp, chamber, comp, delay, dist, filter, heft, keel, lull, manners, mod_engine, pitch, reverb, rez, sat, sift, sprawl, swale, tape, transient,
    twine, vint
);

/// The meters (Spectrum, Loudness, Phase, Tuner): four editors in one module.
pub mod meters {
    pub use soundcraft_editors::editors::meters::*;
    use soundcraft_mix::StripMeter;
    use soundcraft_model::{ModuleId, Track};

    type App = crate::SoundApp;

    pub(crate) fn draw_spectrum(app: &mut App, ui: &mut egui::Ui, track: &Track, module: ModuleId, meters: Option<&StripMeter>) {
        crate::editor_kit::run_hosted::<SpectrumEditor>(app, ui, track, module, meters);
    }

    pub(crate) fn draw_loudness(app: &mut App, ui: &mut egui::Ui, track: &Track, module: ModuleId, meters: Option<&StripMeter>) {
        crate::editor_kit::run_hosted::<LoudnessEditor>(app, ui, track, module, meters);
    }

    pub(crate) fn draw_phase(app: &mut App, ui: &mut egui::Ui, track: &Track, module: ModuleId, meters: Option<&StripMeter>) {
        crate::editor_kit::run_hosted::<PhaseEditor>(app, ui, track, module, meters);
    }

    pub(crate) fn draw_tuner(app: &mut App, ui: &mut egui::Ui, track: &Track, module: ModuleId, meters: Option<&StripMeter>) {
        crate::editor_kit::run_hosted::<TunerEditor>(app, ui, track, module, meters);
    }
}

use crate::SoundApp;
use egui::Ui;
use soundcraft_mix::StripMeter;
use soundcraft_model::{ModuleId, Track};

/// A wide editor's draw: the editor of `module` on `track` (see `editor_kit::run`).
pub type WideEditor = fn(&mut SoundApp, &mut Ui, &Track, ModuleId, Option<&StripMeter>);

/// Whether `plugin` opens a wide, VST-faithful editor (its engine's `EngineUi::wide_editor`).
pub fn has_wide(plugin: &str) -> bool {
    crate::engine_ui::engine_ui(plugin).is_some_and(|u| u.wide_editor.is_some())
}

/// Draws `module`'s wide editor and returns true, or returns false (drawing nothing) when its
/// plugin has none: the caller then draws the narrow drawer.
pub(crate) fn drawer(app: &mut SoundApp, ui: &mut Ui, track: &Track, module: ModuleId, meters: Option<&StripMeter>) -> bool {
    let Some(ins) = track.module(module) else { return false };
    match crate::engine_ui::engine_ui(&ins.plugin).and_then(|u| u.wide_editor) {
        Some(draw) => {
            draw(app, ui, track, module, meters);
            true
        }
        None => false,
    }
}

/// What `plugin`'s editor keeps out of its presets besides Bypass (each editor's
/// `getPresetParams`): every save path leaves these out of a user preset and every load ignores
/// them, so a preset saved from the narrow drawer is the one the wide editor would write.
pub(crate) fn not_in_presets(plugin: &str) -> &'static [&'static str] {
    match plugin {
        "fs_amp" => &amp::NOT_IN_PRESETS,
        "fs_chamber" => chamber::FAMILY.not_in_presets,
        "fs_comp" => &comp::NOT_IN_PRESETS,
        "fs_copyq" => copyq::FAMILY.not_in_presets,
        "fs_delay" => delay::FAM.not_in_presets,
        "fs_dist" => dist::FAMILY.not_in_presets,
        "fs_filter" => filter::FAMILY.not_in_presets,
        "fs_levelup" => &levelup::NOT_IN_PRESETS,
        "heft" => heft::FAMILY.not_in_presets,
        "autopitch" => autopitch::FAMILY.not_in_presets,
        "keel" => keel::FAMILY.not_in_presets,
        "lull" => lull::FAMILY.not_in_presets,
        "fs_manners" => manners::FAMILY.not_in_presets,
        "fs_mod" => mod_engine::FAMILY.not_in_presets,
        "fs_pitch" => pitch::FAMILY.not_in_presets,
        "fs_reverb" => reverb::FAM.not_in_presets,
        "rez" => rez::FAMILY.not_in_presets,
        "fs_sat" => sat::FAMILY.not_in_presets,
        "fs_shale" => shale::FAM.not_in_presets,
        "fs_sift" => sift::FAMILY.not_in_presets,
        "sprawl" => sprawl::FAMILY.not_in_presets,
        "fs_swale" => swale::FAM.not_in_presets,
        "fs_tape" => tape::FAMILY.not_in_presets,
        "fs_transient" => transient::FAMILY.not_in_presets,
        "fs_twine" => &twine::NOT_IN_PRESETS,
        "fs_vint" => vint::FAMILY.not_in_presets,
        _ => &[],
    }
}
