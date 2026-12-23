//! A VST-faithful editor outside FreeDAWm: the frame a plug-in wrapper (VST3 / CLAP) draws one
//! editor in, against its own [`EditorHost`]. No app, session, track or engine: the wrapper keeps
//! the module's snapshot (an [`Insert`]: parameters, preset name, stored state), feeds meters, and
//! forwards the editor's changes to its host.
//!
//! ```ignore
//! fonts_and_theme(ctx);                             // once, a frame before the first draw
//! let mut ed = StandaloneEditor::new("fs_comp")?;
//! let size = ed.size(&ins);                         // the window the plug-in asks for
//! ed.ui(&mut my_host, ui, &ins, meters.as_ref(), sample_rate);
//! ```
//!
//! Only the editors that draw against [`EditorHost`] are offered ([`PLUGINS`]); the full editor
//! always (the app's slim layout is a Mix-window setting).

use super::{EditorHost, Host, VstEditor, sane_size};
use crate::editors;
use crate::meters::Meters;
use egui::{Rect, Sense, Ui, Vec2};
use soundcraft_model::{Insert, Session, TrackId};
use std::sync::Arc;

/// The plug-ins whose editors run standalone: the pilot, then the FireStation engines with no
/// session ties.
pub const PLUGINS: [&str; 31] = [
    "fs_comp",
    "fs_delay",
    "fs_dist",
    "fs_twine",
    "fs_amp",
    "fs_sat",
    "fs_tape",
    "fs_filter",
    "fs_reverb",
    "fs_chamber",
    "fs_mod",
    "fs_pitch",
    "fs_transient",
    "fs_swale",
    "fs_sift",
    "fs_manners",
    "fs_vint",
    "rez",
    "lull",
    "sprawl",
    "keel",
    "heft",
    "spectrum",
    "loudness",
    "phase_meter",
    "tuner",
    "autopitch",
    "fs_shale",
    "fs_levelup",
    "fs_copyq",
    "fs_cleanq",
];

/// Installs the app's fonts and its dark theme in `ctx` (the editors' look). Fonts take effect
/// from the next frame: draw from then on.
pub fn fonts_and_theme(ctx: &egui::Context) {
    crate::fonts::install_with(ctx, true);
    crate::theme::apply(ctx, false);
}

/// One editor, type-erased.
trait Erased: Send {
    fn size(&self, ins: &Insert) -> Vec2;
    fn opened(&mut self, ins: &Insert);
    fn draw(&mut self, app: &mut dyn EditorHost, ui: &mut Ui, host: &Host<'_>);
    fn owns_key(&self, key: egui::Key, mods: egui::Modifiers) -> bool;
}

impl<E: VstEditor> Erased for E {
    fn size(&self, ins: &Insert) -> Vec2 {
        VstEditor::size(self, ins)
    }
    fn opened(&mut self, ins: &Insert) {
        VstEditor::opened(self, ins);
    }
    fn draw(&mut self, app: &mut dyn EditorHost, ui: &mut Ui, host: &Host<'_>) {
        VstEditor::draw(self, app, ui, host);
    }
    fn owns_key(&self, key: egui::Key, mods: egui::Modifiers) -> bool {
        E::owns_key(key, mods)
    }
}

/// A plug-in's full editor and the editor's own state (selection, its undo and A/B, open panels):
/// what the app keeps per module in `editor_states`, here kept by the wrapper.
pub struct StandaloneEditor {
    plugin: &'static str,
    info: &'static soundcraft_dsp::PluginInfo,
    ed: Box<dyn Erased>,
    opened: bool,
    /// The editors draw from a [`Host`], which still names a session for the editors that are
    /// not standalone yet; these never read it.
    session: Arc<Session>,
}

impl StandaloneEditor {
    /// `plugin`'s editor (`None`: not one of [`PLUGINS`]).
    pub fn new(plugin: &str) -> Option<Self> {
        let info = soundcraft_dsp::plugin_info(plugin)?;
        let ed: Box<dyn Erased> = match plugin {
            "fs_comp" => Box::<editors::comp::Editor>::default(),
            "fs_delay" => Box::<editors::delay::Editor>::default(),
            "fs_dist" => Box::<editors::dist::Editor>::default(),
            "fs_twine" => Box::<editors::twine::Editor>::default(),
            "fs_amp" => Box::<editors::amp::Editor>::default(),
            "fs_sat" => Box::<editors::sat::Editor>::default(),
            "fs_tape" => Box::<editors::tape::Editor>::default(),
            "fs_filter" => Box::<editors::filter::Editor>::default(),
            "fs_reverb" => Box::<editors::reverb::Editor>::default(),
            "fs_chamber" => Box::<editors::chamber::Editor>::default(),
            "fs_mod" => Box::<editors::mod_engine::Editor>::default(),
            "fs_pitch" => Box::<editors::pitch::Editor>::default(),
            "fs_transient" => Box::<editors::transient::Editor>::default(),
            "fs_swale" => Box::<editors::swale::Editor>::default(),
            "fs_sift" => Box::<editors::sift::Editor>::default(),
            "fs_manners" => Box::<editors::manners::Editor>::default(),
            "fs_vint" => Box::<editors::vint::Editor>::default(),
            "rez" => Box::<editors::rez::Editor>::default(),
            "lull" => Box::<editors::lull::Editor>::default(),
            "sprawl" => Box::<editors::sprawl::Editor>::default(),
            "keel" => Box::<editors::keel::Editor>::default(),
            "heft" => Box::<editors::heft::Editor>::default(),
            "spectrum" => Box::<editors::meters::SpectrumEditor>::default(),
            "loudness" => Box::<editors::meters::LoudnessEditor>::default(),
            "phase_meter" => Box::<editors::meters::PhaseEditor>::default(),
            "tuner" => Box::<editors::meters::TunerEditor>::default(),
            "autopitch" => Box::<editors::autopitch::Editor>::default(),
            "fs_shale" => Box::<editors::shale::Editor>::default(),
            "fs_levelup" => Box::<editors::levelup::Editor>::default(),
            "fs_copyq" => Box::<editors::copyq::Editor>::default(),
            "fs_cleanq" => Box::<editors::cleanq::Editor>::default(),
            _ => return None,
        };
        Some(Self { plugin: info.id, info, ed, opened: false, session: Arc::new(Session::default()) })
    }

    /// The plug-in id.
    pub fn plugin(&self) -> &'static str {
        self.plugin
    }

    /// The editor's size for `ins` (`setSize` / `requiredHeight()`): the window to ask the host
    /// for. It can change with a parameter (DistEngine's circuit).
    pub fn size(&self, ins: &Insert) -> Vec2 {
        sane_size(self.ed.size(ins))
    }

    /// Whether the editor takes `key` from the host while it has focus (`keyPressed`).
    pub fn owns_key(&self, key: egui::Key, mods: egui::Modifiers) -> bool {
        self.ed.owns_key(key, mods)
    }

    /// Draws the editor at the top left of `ui`'s cursor at its own size, against `app`, for the
    /// module snapshot `ins` with `meters` (its readouts, gain reduction and analysis; `None`
    /// while it does not play) at `sample_rate`. Returns the rectangle drawn.
    pub fn ui(&mut self, app: &mut dyn EditorHost, ui: &mut Ui, ins: &Insert, meters: Option<&Meters>, sample_rate: f64) -> Rect {
        if !self.opened {
            self.opened = true;
            self.ed.opened(ins);
        }
        let size = self.size(ins);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let down = egui::Layout::top_down(egui::Align::Min);
        let mut eui = ui.new_child(egui::UiBuilder::new().id_salt(("vst-standalone", self.plugin)).max_rect(rect).layout(down));
        eui.set_clip_rect(rect.intersect(ui.clip_rect()));
        eui.spacing_mut().item_spacing = Vec2::ZERO;
        let sr = if sample_rate.is_finite() && sample_rate >= 8000.0 { sample_rate } else { 48_000.0 };
        let host = Host { track: TrackId(0), ins, info: self.info, meters, sr, rect, session: Arc::clone(&self.session) };
        self.ed.draw(app, &mut eui, &host);
        rect
    }
}
