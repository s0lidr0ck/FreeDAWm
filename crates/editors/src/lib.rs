//! SoundCraft's VST-faithful plug-in editors (FireStation's engines and our own), translated to
//! egui, and the kit they are built from. They draw against [`editor_kit::EditorHost`]: the DAW
//! implements it in `soundcraft-ui-egui`, a plug-in wrapper (VST3/CLAP) implements it for its
//! host. Nothing here knows about sessions, tracks or other modules, the engine, audio devices or
//! the network, so a plug-in links this crate alone ([`editor_kit::standalone`]).
//!
//! The module paths mirror the app's (`crate::theme`, `crate::widgets`, `crate::module_graphs`,
//! ...): the app re-exports each piece from where it always was.

pub mod chain_view;
pub mod chamber_plan;
pub mod cleanq_ceiling;
pub mod curve_worker;
pub mod editor_kit;
pub mod editors;
pub mod fm_panel;
pub mod fonts;
pub mod fs_presets;
pub mod hardware_credit;
pub mod icons;
pub mod instrument_host;
pub mod instruments;
pub mod juke_fx;
pub mod juke_window;
pub mod levelup_ui;
pub mod lift;
pub mod meters;
pub mod module_drawer;
pub mod module_graphs;
pub mod pantry;
pub mod preset_house;
pub mod sampler_window;
pub mod scout_guides;
pub mod shale_ui;
pub mod swale_ui;
pub mod synth_face;
pub mod synth_panel;
pub mod theme;
pub mod value_entry;
pub mod widgets;

/// A plug-in id as a folder name: anything but ASCII letters, digits, `.`, `-` and `_` becomes `_`.
pub fn preset_folder_name(plugin: &str) -> String {
    plugin.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// A name made safe for a file name: what the app's `soundcraft_engine::io::sanitize_name` does
/// (the app's tests hold them equal).
pub fn sanitize_name(n: &str) -> String {
    let s: String = n.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') { c } else { '_' }).collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() { "untitled".into() } else { s.chars().take(100).collect() }
}
