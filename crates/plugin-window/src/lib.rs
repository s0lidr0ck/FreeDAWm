//! An egui UI inside a window a DAW supplies: the editor half of an exported plug-in.
//!
//! A plug-in shell (VST3 `IPlugView`, CLAP `clap.gui`) gets a parent window from the host and calls
//! [`PluginWindow::open`] with it. This crate makes a child window in that parent (a `WS_CHILD`
//! HWND on Windows, an `NSView` subview on macOS, an X11 child window on Linux), feeds the OS's
//! mouse, keyboard, scroll and clipboard events to egui, and draws egui with wgpu (DX12/Vulkan/GL,
//! Metal, Vulkan/GL). See `docs/plugin-window.md` for how the shell maps the host calls.
//!
//! **Size units are the host's**: physical pixels on Windows and Linux (VST3 `ViewRect` and CLAP
//! sizes there), points on macOS. The `scale` is the host's content scale (VST3
//! `setContentScaleFactor`, CLAP `set_scale`): egui's points are `size / scale`. macOS ignores it and
//! uses the view's backing scale.
//!
//! Every OS callback is wrapped in `catch_unwind`; a panicking UI closure is replaced by an error
//! label rather than unwinding into the host. There is no process-wide state besides the Windows
//! window class and the macOS view class, both named per loaded binary.

mod core;
mod gpu;

#[cfg(all(unix, not(target_vendor = "apple")))]
mod x11;
#[cfg(all(unix, not(target_vendor = "apple")))]
use x11 as platform;

#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as platform;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as platform;

use std::sync::Arc;

pub use egui;

/// The editor's UI: called once per frame with the window's root [`egui::Ui`].
pub type UiFn = Box<dyn FnMut(&mut egui::Ui) + Send>;

/// Called (on the thread that runs the window, outside every lock) when the UI asked for a new size
/// with [`request_resize`]. The shell forwards it to the host (VST3 `IPlugFrame::resizeView`, CLAP
/// `host_gui->request_resize`); the host then calls [`PluginWindow::set_size`] back.
pub type ResizeFn = Box<dyn FnMut(u32, u32) + Send>;

/// The parent window a host handed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawParent {
    /// A Win32 `HWND` (VST3 `"HWND"`, CLAP `"win32"`).
    Win32 { hwnd: isize },
    /// An `NSView*` (VST3 `"NSView"`, CLAP `"cocoa"`).
    Cocoa { ns_view: usize },
    /// An X11 window id (VST3 `"X11EmbedWindowID"`, CLAP `"x11"`).
    X11 { window: u32 },
}

/// The VST3 platform type string for this OS's parent windows (`IPlugView::isPlatformTypeSupported`).
pub const VST3_PLATFORM_TYPE: &str = if cfg!(windows) {
    "HWND"
} else if cfg!(target_os = "macos") {
    "NSView"
} else {
    "X11EmbedWindowID"
};

/// The CLAP window API name for this OS (`clap.gui` `get_preferred_api` / `is_api_supported`).
pub const CLAP_API: &str = if cfg!(windows) {
    "win32"
} else if cfg!(target_os = "macos") {
    "cocoa"
} else {
    "x11"
};

/// VST3 `IPlugView::isPlatformTypeSupported`.
pub fn vst3_platform_supported(platform_type: &str) -> bool {
    platform_type == VST3_PLATFORM_TYPE
}

/// CLAP `clap.gui` `is_api_supported`: embedded windows only (no floating windows).
pub fn clap_api_supported(api: &str, is_floating: bool) -> bool {
    !is_floating && api == CLAP_API
}

impl RawParent {
    /// From VST3 `IPlugView::attached(parent, type)`. On X11 the "pointer" is the window id.
    pub fn from_vst3(platform_type: &str, parent: *mut std::ffi::c_void) -> Result<Self, String> {
        let value = parent as usize;
        if value == 0 {
            return Err("the host passed no parent window".into());
        }
        match platform_type {
            "HWND" => Ok(RawParent::Win32 { hwnd: value as isize }),
            "NSView" => Ok(RawParent::Cocoa { ns_view: value }),
            "X11EmbedWindowID" => u32::try_from(value).map(|window| RawParent::X11 { window }).map_err(|_| "X11 window id out of range".to_string()),
            other => Err(format!("unsupported VST3 platform type {other:?}")),
        }
    }

    /// From CLAP `clap.gui` `set_parent(window)`: `api` is `window->api`, `handle` the union's value
    /// (`win32`/`cocoa` pointer or the `x11` window id).
    pub fn from_clap(api: &str, handle: usize) -> Result<Self, String> {
        if handle == 0 {
            return Err("the host passed no parent window".into());
        }
        match api {
            "win32" => Ok(RawParent::Win32 { hwnd: handle as isize }),
            "cocoa" => Ok(RawParent::Cocoa { ns_view: handle }),
            "x11" => u32::try_from(handle).map(|window| RawParent::X11 { window }).map_err(|_| "X11 window id out of range".to_string()),
            other => Err(format!("unsupported CLAP window api {other:?}")),
        }
    }
}

/// Who drives the window's event loop and repaints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Driver {
    /// The window drives itself: a `SetTimer` timer on Windows, an `NSTimer` on macOS (both on the
    /// UI thread), a thread of its own on Linux (its own X connection; the UI closure then runs on
    /// that thread).
    #[default]
    Internal,
    /// The shell calls [`PluginWindow::tick`] from the host's timer (CLAP `timer-support`, VST3
    /// `Linux::IRunLoop::registerTimer`), ideally also when [`PluginWindow::event_fd`] is readable
    /// (CLAP `posix-fd-support`, `IRunLoop::registerEventHandler`). Everything then runs on the
    /// host's UI thread. On Windows and macOS the OS timer still runs too (ticks are cheap and
    /// idempotent).
    Host,
}

/// How to open a [`PluginWindow`].
pub struct WindowOptions {
    /// Initial size in host units (pixels on Windows/Linux, points on macOS).
    pub size: (u32, u32),
    /// Host content scale (ignored on macOS, which uses the backing scale).
    pub scale: f32,
    /// Fonts for the egui context (e.g. the app's Inter set); egui's own when `None`.
    pub fonts: Option<egui::FontDefinitions>,
    /// Visual style; egui's dark style when `None`.
    pub style: Option<egui::Style>,
    pub driver: Driver,
    /// Repaint timer rate in Hz (clamped to 1..=120). Frames are only drawn when egui asks for one
    /// (input, animation, `request_repaint`), so an idle editor costs a timer tick.
    pub frame_rate: u32,
    /// Resize the child to the parent's size whenever the parent changes size. Right for VST3 and
    /// CLAP, whose parent is the plug-in's own area.
    pub follow_parent: bool,
    /// Smallest and largest size in host units, used by [`constrain_size`] and by
    /// [`request_resize`].
    pub min_size: (u32, u32),
    pub max_size: (u32, u32),
    /// Called when the UI asks for another size (see [`ResizeFn`]).
    pub on_resize_request: Option<ResizeFn>,
}

impl Default for WindowOptions {
    fn default() -> Self {
        WindowOptions {
            size: (640, 400),
            scale: 1.0,
            fonts: None,
            style: None,
            driver: Driver::Internal,
            frame_rate: 60,
            follow_parent: true,
            min_size: (64, 64),
            max_size: (8192, 8192),
            on_resize_request: None,
        }
    }
}

/// Clamp a size to `min..=max` (VST3 `checkSizeConstraint`, CLAP `adjust_size`).
pub fn constrain_size(size: (u32, u32), min: (u32, u32), max: (u32, u32)) -> (u32, u32) {
    let clamp = |v: u32, lo: u32, hi: u32| v.max(lo).min(hi.max(lo));
    (clamp(size.0, min.0, max.0), clamp(size.1, min.1, max.1))
}

/// Ask, from inside the UI closure, for the window to become `size` (host units). The request goes
/// to [`WindowOptions::on_resize_request`] and [`PluginWindow::take_resize_request`] after the frame.
pub fn request_resize(ctx: &egui::Context, size: (u32, u32)) {
    ctx.data_mut(|d| d.insert_temp(core::resize_request_id(), size));
}

/// An open editor window. Close it with [`PluginWindow::close`] or by dropping it, on the thread
/// that opened it (the host's UI thread).
pub struct PluginWindow {
    shared: Arc<core::Shared>,
    platform: Option<platform::Window>,
}

impl PluginWindow {
    /// Open a child window of `parent` at `size` (host units) and `scale`, running `ui`.
    pub fn open(parent: RawParent, size: (u32, u32), scale: f32, ui: UiFn) -> Result<PluginWindow, String> {
        PluginWindow::open_with(parent, WindowOptions { size, scale, ..WindowOptions::default() }, ui)
    }

    /// [`PluginWindow::open`] with every option.
    pub fn open_with(parent: RawParent, mut options: WindowOptions, ui: UiFn) -> Result<PluginWindow, String> {
        let shared = Arc::new(core::Shared::new(&options, ui));
        shared.set_resize_callback(options.on_resize_request.take());
        let platform = core::guard("open", || platform::Window::open(parent, &options, shared.clone()))
            .unwrap_or_else(|| Err("the window could not be opened (panic)".into()))?;
        Ok(PluginWindow { shared, platform: Some(platform) })
    }

    /// Resize to `size` host units (VST3 `onSize`, CLAP `set_size`).
    pub fn set_size(&self, width: u32, height: u32) {
        let (w, h) = constrain_size((width, height), self.shared.min_size, self.shared.max_size);
        self.shared.set_host_size(w, h);
        if let Some(p) = &self.platform {
            core::guard("set_size", || p.set_size(w, h));
        }
    }

    /// The current size in host units (VST3 `getSize`, CLAP `get_size`).
    pub fn size(&self) -> (u32, u32) {
        self.shared.host_size()
    }

    /// Set the host content scale (VST3 `setContentScaleFactor`, CLAP `set_scale`). Ignored on macOS.
    pub fn set_scale(&self, scale: f32) {
        if scale.is_finite() && scale > 0.0 && !cfg!(target_os = "macos") {
            self.shared.set_scale(scale);
        }
    }

    pub fn scale(&self) -> f32 {
        self.shared.scale()
    }

    /// Show or hide the window (CLAP `show`/`hide`). Hidden windows don't draw.
    pub fn set_visible(&self, visible: bool) {
        if let Some(p) = &self.platform {
            core::guard("set_visible", || p.set_visible(visible));
        }
    }

    /// Pump events and draw a frame if one is due. Call from the host's timer / run loop when
    /// [`Driver::Host`]; harmless otherwise. Never blocks on a frame in progress elsewhere.
    pub fn tick(&self) {
        if let Some(p) = &self.platform {
            core::guard("tick", || p.tick());
        }
        self.shared.deliver_resize_request();
    }

    /// A file descriptor that becomes readable when the window has events (Linux: the X
    /// connection). Register it with CLAP `posix-fd-support` or VST3 `IRunLoop::registerEventHandler`
    /// and call [`PluginWindow::tick`] when it fires. `None` on Windows and macOS.
    pub fn event_fd(&self) -> Option<i32> {
        self.platform.as_ref().and_then(|p| p.event_fd())
    }

    /// Ask for a frame at the next tick (e.g. after a parameter changed from the host).
    pub fn request_repaint(&self) {
        self.shared.request_repaint();
    }

    /// A resize the UI asked for that hasn't been delivered (when no `on_resize_request` is set).
    pub fn take_resize_request(&self) -> Option<(u32, u32)> {
        self.shared.take_resize_request()
    }

    /// Frames drawn so far (for tests and diagnostics).
    pub fn frames_drawn(&self) -> u64 {
        self.shared.frames()
    }

    /// The renderer in use, e.g. `"Vulkan llvmpipe"` (empty before the first frame).
    pub fn renderer_info(&self) -> String {
        self.shared.renderer_info()
    }

    /// Close the window now (VST3 `removed`, CLAP `destroy`). Also done on drop.
    pub fn close(mut self) {
        self.close_inner();
    }

    fn close_inner(&mut self) {
        if let Some(p) = self.platform.take() {
            core::guard("close", move || p.close());
        }
        self.shared.shut_down();
    }
}

impl Drop for PluginWindow {
    fn drop(&mut self) {
        self.close_inner();
    }
}

/// The shell keeps a window in its plug-in object, which hosts may move between threads.
const _: () = {
    const fn is_send<T: Send>() {}
    is_send::<PluginWindow>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents_from_host_strings() {
        assert_eq!(RawParent::from_vst3("X11EmbedWindowID", 0x1234 as *mut _), Ok(RawParent::X11 { window: 0x1234 }));
        assert_eq!(RawParent::from_vst3("HWND", 8 as *mut _), Ok(RawParent::Win32 { hwnd: 8 }));
        assert_eq!(RawParent::from_vst3("NSView", 16 as *mut _), Ok(RawParent::Cocoa { ns_view: 16 }));
        assert!(RawParent::from_vst3("HWND", std::ptr::null_mut()).is_err());
        assert!(RawParent::from_vst3("Wayland", 8 as *mut _).is_err());
        assert_eq!(RawParent::from_clap("x11", 77), Ok(RawParent::X11 { window: 77 }));
        assert_eq!(RawParent::from_clap("win32", 5), Ok(RawParent::Win32 { hwnd: 5 }));
        assert_eq!(RawParent::from_clap("cocoa", 5), Ok(RawParent::Cocoa { ns_view: 5 }));
        assert!(RawParent::from_clap("wayland", 5).is_err());
        assert!(RawParent::from_clap("x11", usize::MAX).is_err() || usize::BITS == 32);
    }

    #[test]
    fn api_names_match_this_os() {
        assert!(vst3_platform_supported(VST3_PLATFORM_TYPE));
        assert!(!vst3_platform_supported("nope"));
        assert!(clap_api_supported(CLAP_API, false));
        assert!(!clap_api_supported(CLAP_API, true));
    }

    #[test]
    fn sizes_are_clamped() {
        assert_eq!(constrain_size((10, 10_000), (64, 64), (800, 600)), (64, 600));
        assert_eq!(constrain_size((300, 200), (64, 64), (800, 600)), (300, 200));
        // A max below the min keeps the min.
        assert_eq!(constrain_size((300, 200), (100, 100), (50, 50)), (100, 100));
    }
}
