//! The OS-independent half: the egui context, the input queue the OS callbacks fill, one frame
//! (input → UI → tessellate → wgpu), and the outputs the platform applies afterwards.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::gpu::Gpu;
use crate::{ResizeFn, UiFn, WindowOptions};

/// Run `f`, turning a panic into `None` (logged): nothing unwinds into the host.
pub(crate) fn guard<R>(what: &str, f: impl FnOnce() -> R) -> Option<R> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => Some(r),
        Err(_) => {
            log::error!("plugin-window: panic in {what} (caught)");
            None
        }
    }
}

/// Lock, recovering from poisoning (a caught panic must not wedge the window).
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn resize_request_id() -> egui::Id {
    egui::Id::new("soundcraft-plugin-window-resize-request")
}

/// Input gathered by the OS callbacks between frames.
#[derive(Default)]
pub(crate) struct Input {
    pub events: Vec<egui::Event>,
    pub modifiers: egui::Modifiers,
    pub pointer: Option<egui::Pos2>,
    pub focused: bool,
}

#[derive(Clone, Copy)]
struct Geometry {
    /// Host units (pixels on Windows/Linux, points on macOS).
    size: (u32, u32),
    /// Host content scale (Windows/Linux).
    scale: f32,
    /// Backing scale (macOS: pixels per point of the view; 1 elsewhere).
    backing: f32,
}

/// What a frame left for the platform to do (outside every lock).
#[derive(Default)]
pub(crate) struct FrameOutput {
    pub copied_text: Option<String>,
    pub cursor: egui::CursorIcon,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub wants_keyboard: bool,
}

/// The state behind the GPU: built lazily on the first frame so `open` stays quick and a GPU
/// failure leaves an empty window instead of failing the host's `attached`.
pub(crate) struct Core {
    pub gpu: Option<Gpu>,
    gpu_failed: bool,
}

pub(crate) struct Shared {
    pub input: Mutex<Input>,
    geometry: Mutex<Geometry>,
    ui: Mutex<Option<UiFn>>,
    ctx: egui::Context,
    pub core: Mutex<Core>,
    start: Instant,
    next_frame: Mutex<Option<Instant>>,
    repaint: AtomicBool,
    closed: AtomicBool,
    ui_failed: AtomicBool,
    frames: AtomicU64,
    renderer: Mutex<String>,
    resize_request: Mutex<Option<(u32, u32)>>,
    on_resize: Mutex<Option<ResizeFn>>,
    pub min_size: (u32, u32),
    pub max_size: (u32, u32),
    pub frame_interval: Duration,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub follow_parent: bool,
}

impl Shared {
    pub fn new(options: &WindowOptions, ui: UiFn) -> Shared {
        let ctx = egui::Context::default();
        if let Some(fonts) = &options.fonts {
            ctx.set_fonts(fonts.clone());
        }
        if let Some(style) = &options.style {
            ctx.set_global_style(style.clone());
        }
        let size = crate::constrain_size(options.size, options.min_size, options.max_size);
        let scale = if options.scale.is_finite() && options.scale > 0.0 { options.scale } else { 1.0 };
        Shared {
            input: Mutex::new(Input::default()),
            geometry: Mutex::new(Geometry { size, scale: if cfg!(target_os = "macos") { 1.0 } else { scale }, backing: 1.0 }),
            ui: Mutex::new(Some(ui)),
            ctx,
            core: Mutex::new(Core { gpu: None, gpu_failed: false }),
            start: Instant::now(),
            next_frame: Mutex::new(Some(Instant::now())),
            repaint: AtomicBool::new(true),
            closed: AtomicBool::new(false),
            ui_failed: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            renderer: Mutex::new(String::new()),
            resize_request: Mutex::new(None),
            on_resize: Mutex::new(None),
            min_size: options.min_size,
            max_size: options.max_size,
            frame_interval: Duration::from_millis(1000 / u64::from(options.frame_rate.clamp(1, 120))),
            follow_parent: options.follow_parent,
        }
    }

    pub fn set_resize_callback(&self, f: Option<ResizeFn>) {
        *lock(&self.on_resize) = f;
    }

    pub fn host_size(&self) -> (u32, u32) {
        lock(&self.geometry).size
    }

    pub fn set_host_size(&self, w: u32, h: u32) {
        let mut g = lock(&self.geometry);
        if g.size != (w, h) {
            g.size = (w, h);
            self.request_repaint();
        }
    }

    pub fn scale(&self) -> f32 {
        lock(&self.geometry).scale
    }

    pub fn set_scale(&self, scale: f32) {
        lock(&self.geometry).scale = scale;
        self.request_repaint();
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn set_backing(&self, backing: f32) {
        if backing.is_finite() && backing > 0.0 {
            let mut g = lock(&self.geometry);
            if (g.backing - backing).abs() > f32::EPSILON {
                g.backing = backing;
                self.request_repaint();
            }
        }
    }

    /// Surface size in physical pixels.
    pub fn pixel_size(&self) -> (u32, u32) {
        let g = *lock(&self.geometry);
        let px = |v: u32| ((v as f32 * g.backing).round() as u32).max(1);
        (px(g.size.0), px(g.size.1))
    }

    /// Physical pixels per egui point.
    pub fn pixels_per_point(&self) -> f32 {
        let g = *lock(&self.geometry);
        (g.scale * g.backing).clamp(0.25, 8.0)
    }

    /// Host units → egui points (for mouse positions the OS reports in host units).
    pub fn host_to_points(&self) -> f32 {
        let g = *lock(&self.geometry);
        1.0 / g.scale.clamp(0.25, 8.0)
    }

    pub fn request_repaint(&self) {
        self.repaint.store(true, Ordering::Release);
    }

    /// Record the modifier state (egui learns it from `ModifiersChanged` events).
    pub fn set_modifiers(&self, m: egui::Modifiers) {
        let mut input = lock(&self.input);
        if input.modifiers != m {
            input.modifiers = m;
            input.events.push(egui::Event::ModifiersChanged(m));
        }
    }

    pub fn push_event(&self, e: egui::Event) {
        lock(&self.input).events.push(e);
        self.request_repaint();
    }

    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Acquire)
    }

    pub fn renderer_info(&self) -> String {
        lock(&self.renderer).clone()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn take_resize_request(&self) -> Option<(u32, u32)> {
        lock(&self.resize_request).take()
    }

    /// Hand a pending resize request to the callback (never while a lock is held: the host's
    /// `resizeView` calls `set_size` back synchronously).
    pub fn deliver_resize_request(&self) {
        let Some(cb) = lock(&self.on_resize).take() else { return };
        let mut cb = cb;
        if let Some((w, h)) = self.take_resize_request() {
            guard("resize request", || cb(w, h));
        }
        let mut slot = lock(&self.on_resize);
        if slot.is_none() {
            *slot = Some(cb);
        }
    }

    /// Drop the GPU state and the UI closure (the window is going away).
    pub fn shut_down(&self) {
        self.closed.store(true, Ordering::Release);
        // A frame in progress on another thread finishes first (lock), then the surface goes,
        // before the native window it draws into.
        lock(&self.core).gpu = None;
        lock(&self.ui).take();
        lock(&self.on_resize).take();
    }

    /// Is a frame due (input, animation, repaint request)?
    pub fn frame_due(&self) -> bool {
        if self.repaint.load(Ordering::Acquire) {
            return true;
        }
        matches!(*lock(&self.next_frame), Some(t) if Instant::now() >= t)
    }

    /// Draw a frame if one is due. `make_gpu` builds the surface the first time. Returns what the
    /// platform should apply, or `None` when nothing was drawn (not due, busy elsewhere, closed).
    pub fn frame(&self, visible: bool, make_gpu: &mut dyn FnMut() -> Result<Gpu, String>) -> Option<FrameOutput> {
        if self.is_closed() || !visible || !self.frame_due() {
            return None;
        }
        // Another thread (or a re-entrant OS callback) is mid-frame: skip, don't block the host.
        let mut core = self.core.try_lock().ok()?;
        if core.gpu.is_none() && !core.gpu_failed {
            match guard("gpu setup", &mut *make_gpu).unwrap_or_else(|| Err("panic".into())) {
                Ok(gpu) => {
                    *lock(&self.renderer) = gpu.info.clone();
                    core.gpu = Some(gpu);
                }
                Err(e) => {
                    log::error!("plugin-window: no GPU surface: {e}");
                    core.gpu_failed = true;
                }
            }
        }
        self.repaint.store(false, Ordering::Release);
        let (w, h) = self.pixel_size();
        let ppp = self.pixels_per_point();
        let raw = {
            let mut input = lock(&self.input);
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32 / ppp, h as f32 / ppp))),
                time: Some(self.start.elapsed().as_secs_f64()),
                predicted_dt: self.frame_interval.as_secs_f32(),
                events: std::mem::take(&mut input.events),
                focused: input.focused,
                max_texture_side: core.gpu.as_ref().map(|g| g.max_texture_side),
                viewports: std::iter::once((
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo { native_pixels_per_point: Some(ppp), focused: Some(input.focused), ..Default::default() },
                ))
                .collect(),
                ..Default::default()
            }
        };
        if (self.ctx.pixels_per_point() - ppp).abs() > f32::EPSILON {
            self.ctx.set_pixels_per_point(ppp);
        }
        let output = {
            let mut ui_slot = lock(&self.ui);
            let failed = &self.ui_failed;
            self.ctx.run_ui(raw, |ui| {
                if failed.load(Ordering::Acquire) {
                    ui.centered_and_justified(|ui| ui.label("This editor stopped after an error."));
                    return;
                }
                if let Some(f) = ui_slot.as_mut()
                    && guard("editor UI", || f(ui)).is_none()
                {
                    failed.store(true, Ordering::Release);
                    ui.ctx().request_repaint();
                }
            })
        };
        // The UI's resize request, if any.
        if let Some(size) = self.ctx.data_mut(|d| d.remove_temp::<(u32, u32)>(resize_request_id())) {
            *lock(&self.resize_request) = Some(crate::constrain_size(size, self.min_size, self.max_size));
        }
        let delay = output.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(Duration::MAX);
        *lock(&self.next_frame) = Instant::now().checked_add(delay);
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let mut textures = output.textures_delta;
        let painted = core.gpu.as_mut().map(|gpu| gpu.paint((w, h), output.pixels_per_point, &primitives, &textures));
        // Applied (or, without a GPU, never needed): epaint insists deltas are cleared, not dropped.
        textures.clear();
        if let Some(painted) = painted {
            if let Err(e) = painted {
                log::warn!("plugin-window: frame not drawn: {e}");
                self.request_repaint();
            } else {
                self.frames.fetch_add(1, Ordering::AcqRel);
            }
        }
        drop(core);
        let mut out =
            FrameOutput { cursor: output.platform_output.cursor_icon, wants_keyboard: self.ctx.egui_wants_keyboard_input(), ..Default::default() };
        for cmd in output.platform_output.commands {
            if let egui::OutputCommand::CopyText(t) = cmd {
                out.copied_text = Some(t);
            }
        }
        Some(out)
    }
}

/// Map a character typed with Ctrl/Cmd to the egui clipboard events (egui reads `Copy`/`Cut`/
/// `Paste` events, not the key combination).
pub(crate) fn clipboard_shortcut(key: egui::Key, command: bool) -> Option<ClipboardAction> {
    if !command {
        return None;
    }
    match key {
        egui::Key::C => Some(ClipboardAction::Copy),
        egui::Key::X => Some(ClipboardAction::Cut),
        egui::Key::V => Some(ClipboardAction::Paste),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClipboardAction {
    Copy,
    Cut,
    Paste,
}

/// The egui key for a character (letters, digits, punctuation egui names).
pub(crate) fn key_from_char(c: char) -> Option<egui::Key> {
    let s = c.to_ascii_uppercase().to_string();
    egui::Key::from_name(&s)
}

/// Text events only carry printable characters (no control characters, no private-use keys).
pub(crate) fn is_printable(c: char) -> bool {
    !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_text() {
        assert_eq!(key_from_char('a'), Some(egui::Key::A));
        assert_eq!(key_from_char('7'), Some(egui::Key::Num7));
        assert_eq!(clipboard_shortcut(egui::Key::V, true), Some(ClipboardAction::Paste));
        assert_eq!(clipboard_shortcut(egui::Key::V, false), None);
        assert!(is_printable('é'));
        assert!(!is_printable('\u{8}'));
        assert!(!is_printable('\u{f700}'));
    }
}
