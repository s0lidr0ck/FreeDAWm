//! The app's fonts: the editors' ([`soundcraft_editors::fonts`]), with the system fonts unless
//! `NO_SYSTEM_FONTS` is set.

pub use soundcraft_editors::fonts::*;

/// Whether the system fonts may be used (`NO_SYSTEM_FONTS` unset).
fn system_fonts() -> bool {
    soundcraft_engine::brand::env_var_os("NO_SYSTEM_FONTS").is_none()
}

pub fn definitions() -> egui::FontDefinitions {
    definitions_with(system_fonts())
}

pub fn install(ctx: &egui::Context) {
    install_with(ctx, system_fonts());
}
