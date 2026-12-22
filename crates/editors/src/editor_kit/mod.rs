//! The editor kit: what every VST-faithful plugin editor (`crate::editors`) is built from.
//!
//! - [`VstEditor`] and [`run`]: the wide-drawer frame. The editor is drawn at its VST editor's own
//!   size (`setSize`, or `requiredHeight()` where the VST has one) at the top of a column as tall
//!   as the strips; the space below is left blank, and when the Mix window is shorter than the
//!   editor the column scrolls vertically. Never stretched, never squashed.
//! - The command helpers: every gesture changes the session through a command (a drag or a wheel
//!   burst is one undo step).
//! - [`palette`], [`look`], [`controls`], [`cards`], [`icons`], [`presets`], [`family`]: the
//!   translation of FireStation's `Common/` (`Theme.h`, `EngineLook.h`, `Controls.h`,
//!   `PresetBrowser`, `PresetManager`) and the CleanQ pilot's generic pieces.

pub mod cards;
pub mod controls;
pub mod crossover;
pub mod family;
pub mod host;
pub mod icons;
pub mod link_cal;
pub mod look;
pub mod palette;
pub mod presets;
pub mod slim;
pub mod standalone;

pub use host::{EditorHost, GestureEvent, ParamGestures};
pub use palette::{VstPalette, argb, rgb};

use crate::meters::Meters;
use egui::{Id, Rect, Ui, Vec2, vec2};
use serde_json::{Map, Value};
use soundcraft_dsp::PluginInfo;
use soundcraft_dsp::analysis::LiveValues;
use soundcraft_model::{Insert, ModuleId, TrackId};

/// Which keys an editor takes from the DAW while the pointer is over it (`keyPressed`).
pub type KeyOwner = fn(egui::Key, egui::Modifiers) -> bool;

/// A plugin's VST editor, translated.
///
/// State that is purely visual (selection, open cards, display range, hover) lives in the
/// implementing struct, which [`run`] keeps in egui memory per track and module; anything the VST
/// persists goes into the module's parameters or state through commands.
pub trait VstEditor: Clone + Default + Send + Sync + 'static {
    /// The plugin id (`fs_cleanq`).
    const PLUGIN: &'static str;
    /// `setSize`: the default width, and `requiredHeight()` for this state where the VST has one.
    fn size(&self, ins: &Insert) -> Vec2;
    /// Paints the editor into `host.rect` and handles its gestures, against any [`EditorHost`]
    /// (the app, or a plug-in wrapper: see [`standalone`]).
    fn draw(&mut self, app: &mut dyn EditorHost, ui: &mut Ui, host: &Host<'_>);
    /// The DAW's slim layout (View › Slim Editors), for an editor that has one; a plug-in
    /// wrapper never sets it, so it always shows the full editor.
    fn set_slim(&mut self, _slim: bool) {}
    /// `keyPressed`: the keys this editor takes from the DAW while hovered.
    fn owns_key(_key: egui::Key, _mods: egui::Modifiers) -> bool {
        false
    }
    /// The editor's constructor: what it reads from the module when it opens (its `uiState`).
    fn opened(&mut self, _ins: &Insert) {}
}

/// What an editor needs to know about where it is drawn.
pub struct Host<'a> {
    pub track: TrackId,
    pub ins: &'a Insert,
    pub info: &'static PluginInfo,
    pub meters: Option<&'a Meters>,
    /// The session's sample rate (48 kHz when it is missing or nonsense).
    pub sr: f64,
    /// The editor's own rectangle, exactly its `size`.
    pub rect: Rect,
    /// The session as this frame draws it (track names, Scout's shown guides).
    pub session: std::sync::Arc<soundcraft_model::Session>,
}

impl Host<'_> {
    /// A merge key unique to this module and `gesture`.
    pub fn key(&self, gesture: &str) -> String {
        format!("vst:{}:{}:{gesture}", self.track.0, self.ins.id.0)
    }
}

/// The smallest and largest editor the frame accepts (a hostile `size` is clamped).
pub const MIN_SIDE: f32 = 64.0;
pub const MAX_SIDE: f32 = 4096.0;

pub fn sane_size(v: Vec2) -> Vec2 {
    let s = |x: f32, d: f32| if x.is_finite() { x.clamp(MIN_SIDE, MAX_SIDE) } else { d };
    vec2(s(v.x, 800.0), s(v.y, 500.0))
}

pub fn frame_key(track: TrackId, module: ModuleId) -> Id {
    Id::new(("vst-editor-frame", track.0, module.0))
}

/// The sizes View › Plugin Editor Size steps through.
pub const EDITOR_SCALES: [f32; 6] = [0.75, 0.9, 1.0, 1.25, 1.5, 2.0];

/// A plugin editor size as drawn: one of [`EDITOR_SCALES`]'s range (a hostile or unset one is 1).
pub fn editor_scale(s: f32) -> f32 {
    if s.is_finite() { s.clamp(EDITOR_SCALES[0], EDITOR_SCALES[EDITOR_SCALES.len() - 1]) } else { 1.0 }
}

/// The next size up (`larger`) or down from `s`, staying at the ends.
pub fn step_editor_scale(s: f32, larger: bool) -> f32 {
    let s = editor_scale(s);
    if larger {
        EDITOR_SCALES.iter().copied().find(|x| *x > s + 1e-3).unwrap_or(s)
    } else {
        EDITOR_SCALES.iter().rev().copied().find(|x| *x < s - 1e-3).unwrap_or(s)
    }
}

/// The editor's rectangle as last drawn, on screen (`None` if it was not drawn last frame, e.g.
/// the narrow drawer is showing). For tests and scripts.
pub fn frame_rect(ctx: &egui::Context, track: TrackId, module: ModuleId) -> Option<Rect> {
    let (rect, pass) = ctx.data(|d| d.get_temp::<(Rect, u64)>(frame_key(track, module)))?;
    (pass + 1 >= ctx.cumulative_pass_nr()).then_some(rect)
}

// ---------------------------------------------------------------------------- commands
//
// The editors' changes, through their [`EditorHost`] (in the app: commands on the session).

/// A complete change of `list`: one undo step.
pub fn set_params(app: &mut dyn EditorHost, host: &Host, list: &[(&str, f32)]) {
    app.set_params(host, list);
}

/// `list` merged into the open `gesture` (a drag or a wheel burst): one undo step until
/// [`end_gesture`].
pub fn set_params_merged(app: &mut dyn EditorHost, host: &Host, list: &[(&str, f32)], gesture: &str) {
    app.set_params_merged(host, list, gesture);
}

/// Ends the open gesture: the next change is a new undo step.
pub fn end_gesture(app: &mut dyn EditorHost) {
    app.end_gesture();
}

/// The editor changed the module's stored state, one undo step.
pub fn set_state(app: &mut dyn EditorHost, host: &Host, bytes: &[u8]) {
    app.set_state(host, bytes, None);
}

/// The module's stored state merged into `gesture`.
pub fn set_state_merged(app: &mut dyn EditorHost, host: &Host, bytes: &[u8], gesture: &str) {
    app.set_state(host, bytes, Some(gesture));
}

/// Several changes as ONE undo step: `body` runs with a fresh merge `gesture` open (use the
/// `*_merged` helpers with it inside), which is closed after.
pub fn one_step<A: EditorHost + ?Sized>(app: &mut A, body: impl FnOnce(&mut A)) {
    app.end_gesture();
    body(app);
    app.end_gesture();
}

/// Recalls a preset: `params` and its name, merged into `gesture` (so a state change that goes
/// with it joins the same undo step).
pub fn recall_preset_merged(app: &mut dyn EditorHost, host: &Host, name: &str, params: &Map<String, Value>, gesture: &str) {
    app.recall_preset(host, name, params, gesture);
    // `setCurrentPreset (name, false)`: the loaded preset starts clean.
    presets::set_dirty(app, host, false);
}

/// The module's `uiState` (what the VST keeps beside its parameters and saves with the session,
/// outside the undo history: a panel left open, a display span): a JSON object in the module's
/// stored state. Empty when there is none or it is not JSON.
pub fn ui_state(ins: &Insert) -> Map<String, Value> {
    ins.state_bytes().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

/// `uiState.setProperty`: `entries` merged into the module's `uiState` (not undoable, as in the
/// C++).
pub fn set_ui_state(app: &mut dyn EditorHost, host: &Host, entries: &[(&str, Value)]) {
    app.set_ui_state(host, entries);
}

/// A one-shot module action (`mix.module_action {action: name}` in the app).
pub fn action(app: &mut dyn EditorHost, host: &Host, name: &str) {
    app.action(host, name);
}

/// The module's live values ([`soundcraft_dsp::analysis::Analysis::live`]) while it plays.
pub fn live<'a>(host: &Host<'a>) -> Option<&'a LiveValues> {
    let m = host.meters?;
    m.analysis.iter().find(|(id, _)| *id == host.ins.id).map(|(_, a)| &a.live).filter(|l| !l.is_empty())
}

/// The module's eight engine readouts for the last block (`Plugin::readouts`; NaN where it wrote
/// nothing), while it plays.
pub fn readouts(host: &Host) -> Option<[f32; 8]> {
    host.meters?.modules.iter().find(|m| m.module == host.ins.id).map(|m| m.readouts)
}

/// A parameter's value as the plugin would clamp it (its default when missing).
pub fn param(host: &Host, id: &str) -> f32 {
    host.info.params.iter().find(|p| p.id == id).map_or(0.0, |p| p.clamp(host.ins.params.get(id).copied().unwrap_or(p.default)))
}

// ---------------------------------------------------------------------------- the wheel

/// juce_Windowing_windows.cpp: a notch is `WHEEL_DELTA` (120) and `deltaY = amount / 256.0f`.
pub const JUCE_NOTCH_DELTA_Y: f32 = 120.0 / 256.0;

/// JUCE's `MouseWheelDetails::deltaY` for this frame's wheel events (positive: wheel up, as egui).
/// Line units are notches; point units (smooth scrolling, trackpads) are
/// `widgets::KNOB_NOTCH_PX` points to a notch. 0 in the Mix window's strips and drawers, where the
/// wheel only scrolls and the editors' knobs, sliders, fields and graphs leave it alone
/// ([`crate::widgets::wheel_scrolls`], spec 2026-11-02 item 3).
pub fn juce_wheel_delta_y(ui: &Ui) -> f32 {
    if crate::widgets::wheel_scrolls(ui.ctx()) { 0.0 } else { juce_wheel_delta_y_any(ui) }
}

fn juce_wheel_delta_y_any(ui: &Ui) -> f32 {
    ui.input(|i| {
        i.events
            .iter()
            .map(|e| match e {
                egui::Event::MouseWheel { unit, delta, .. } => match unit {
                    egui::MouseWheelUnit::Line => delta.y * JUCE_NOTCH_DELTA_Y,
                    egui::MouseWheelUnit::Page => delta.y * 3.0 * JUCE_NOTCH_DELTA_Y,
                    egui::MouseWheelUnit::Point => delta.y / crate::widgets::KNOB_NOTCH_PX * JUCE_NOTCH_DELTA_Y,
                },
                _ => 0.0,
            })
            .sum::<f32>()
    })
}

/// Takes this frame's wheel away from scroll areas around the editor (the control used it).
pub fn consume_wheel(ui: &Ui) {
    ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
}
