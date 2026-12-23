# Plug-in editor windows (`soundcraft-plugin-window`)

The exported VST3 and CLAP plug-ins show the same egui editors as the app. The DAW owns the
window; the plug-in gets a parent window handle and must put its UI inside it. The
`crates/plugin-window` crate does that part: it makes a child window in the parent, feeds the OS's
input to egui, and draws egui with wgpu. The plug-in shell (`crates/plugin-export`) maps the host's
calls onto it.

## API

```rust
pub enum RawParent { Win32 { hwnd: isize }, Cocoa { ns_view: usize }, X11 { window: u32 } }
impl RawParent {
    pub fn from_vst3(platform_type: &str, parent: *mut c_void) -> Result<RawParent, String>;
    pub fn from_clap(api: &str, handle: usize) -> Result<RawParent, String>;
}
pub const VST3_PLATFORM_TYPE: &str; // "HWND" | "NSView" | "X11EmbedWindowID" for this OS
pub const CLAP_API: &str;           // "win32" | "cocoa" | "x11"
pub fn vst3_platform_supported(platform_type: &str) -> bool;
pub fn clap_api_supported(api: &str, is_floating: bool) -> bool; // embedded only
pub fn constrain_size(size: (u32, u32), min: (u32, u32), max: (u32, u32)) -> (u32, u32);
pub fn request_resize(ctx: &egui::Context, size: (u32, u32)); // from inside the UI

pub type UiFn = Box<dyn FnMut(&mut egui::Ui) + Send>;
pub type ResizeFn = Box<dyn FnMut(u32, u32) + Send>;
pub enum Driver { Internal, Host }
pub struct WindowOptions {
    pub size: (u32, u32), pub scale: f32,
    pub fonts: Option<egui::FontDefinitions>, pub style: Option<egui::Style>,
    pub driver: Driver, pub frame_rate: u32, pub follow_parent: bool,
    pub min_size: (u32, u32), pub max_size: (u32, u32),
    pub on_resize_request: Option<ResizeFn>,
}

impl PluginWindow {
    pub fn open(parent: RawParent, size: (u32, u32), scale: f32, ui: UiFn) -> Result<PluginWindow, String>;
    pub fn open_with(parent: RawParent, options: WindowOptions, ui: UiFn) -> Result<PluginWindow, String>;
    pub fn set_size(&self, w: u32, h: u32);  pub fn size(&self) -> (u32, u32);
    pub fn set_scale(&self, scale: f32);     pub fn scale(&self) -> f32;
    pub fn set_visible(&self, visible: bool);
    pub fn tick(&self);                      pub fn event_fd(&self) -> Option<i32>;
    pub fn request_repaint(&self);
    pub fn take_resize_request(&self) -> Option<(u32, u32)>;
    pub fn frames_drawn(&self) -> u64;       pub fn renderer_info(&self) -> String;
    pub fn close(self); // also on Drop
}
```

**Units.** Sizes are the host's units: physical pixels on Windows and Linux (VST3 `ViewRect`, CLAP
sizes there), points on macOS. `scale` is the host's content scale; egui's points are
`size / scale`. macOS ignores the host scale (as both APIs specify) and uses the view's backing
scale.

The UI closure gets the window's root `egui::Ui` (egui 0.36's `Context::run_ui`); `ui.ctx()` is
the context. It must be `Send`: with `Driver::Internal` on Linux it runs on the window's own thread.
Fonts are the caller's: pass the editors' set (`soundcraft_editors::fonts::definitions_with(true)`,
the same fonts the app draws them in, without linking the app) in `WindowOptions::fonts`, or egui's
defaults are used.

## How the shell maps the host calls

| VST3 `IPlugView` | CLAP `clap.gui` | `plugin-window` |
|---|---|---|
| `isPlatformTypeSupported(t)` | `is_api_supported(api, floating)` / `get_preferred_api` | `vst3_platform_supported(t)` / `clap_api_supported(api, floating)`, `CLAP_API` |
| `attached(parent, type)` | `create` + `set_parent(window)` (open in `set_parent`) | `PluginWindow::open_with(RawParent::from_vst3(type, parent)? / from_clap(api, handle)?, …)` |
| `removed()` | `destroy()` | `close()` (or drop) |
| `getSize(rect)` | `get_size(w, h)` | `size()` (before opening: the editor's default size) |
| `onSize(rect)` | `set_size(w, h)` | `set_size(w, h)` |
| `canResize()` | `can_resize()` | the editor's own answer (true if `min_size != max_size`) |
| `checkSizeConstraint(rect)` | `adjust_size(w, h)` | `constrain_size(size, min, max)` |
| `setContentScaleFactor(f)` (Windows/Linux) | `set_scale(f)` (win32/x11 only; return false on cocoa) | `set_scale(f)` |
| — | `show()` / `hide()` | `set_visible(true / false)` |
| `IPlugFrame::resizeView` | `host_gui->request_resize` | called from `on_resize_request` (or poll `take_resize_request()` on your timer) |
| `Linux::IRunLoop::registerTimer` / `registerEventHandler(fd)` | `timer-support` / `posix-fd-support` | `Driver::Host`, call `tick()` from both; `event_fd()` is the fd |

Resize requests are delivered after the frame, outside every lock, because `resizeView` calls
`onSize` (→ `set_size`) back synchronously. Never call `PluginWindow` methods from inside the UI
closure.

Everything must happen on the host's UI thread (that is where VST3 and CLAP call the GUI anyway).
`close` must run on the thread that opened the window.

## Per OS

**Windows.** A `WS_CHILD | WS_CLIPCHILDREN` window in the host's HWND. The window class is named
`FreeDAWmPluginWindow<address of a static in this binary>` and registered only while a window of
this binary is open, then unregistered: several of our plug-in DLLs loaded in one DAW get separate
classes, and an unloaded DLL leaves no class whose window procedure points into freed code. A
`SetTimer` timer (default 60 Hz) runs on the UI thread; a frame is drawn only when egui wants one
(input, animation, `request_repaint`). With `follow_parent` the timer also compares the parent's
client rectangle and resizes the child. wgpu picks DX12 or Vulkan, then GL.

**macOS.** An `NSView` subclass built at run time with `objc2`'s `ClassBuilder` under
`FreeDAWmPluginView_<address>_<nanoseconds>` (Objective-C classes are process-wide: two bundles
with one fixed class name would collide, and a reloaded bundle can't replace a class). Added as a
subview of the host's view, flipped, layer-backed, `autoresizingMask` width+height sizable when
`follow_parent`. An `NSTimer` in `NSRunLoopCommonModes` (keeps firing during menu tracking and
live resize) drives frames; `viewDidChangeBackingProperties` updates the scale. wgpu draws with
Metal into a `CAMetalLayer`. All calls must be on the main thread (`open` refuses otherwise).

**Linux (X11).** A child window of the host's X11 window on an xcb connection of its own (libxcb
is loaded at run time; nothing is linked). The host's window gets our `StructureNotify` mask (per
client) so the child can follow its size. Either the shell drives it (`Driver::Host`: `tick()`
from the CLAP timer / `IRunLoop` timer and when `event_fd()` is readable) or a thread of the
window's own does (`Driver::Internal`, the default; the UI closure then runs on that thread and
`on_resize_request` is called there). wgpu picks Vulkan, then GL through EGL (`EGL_EXT_platform_xcb`).
Wayland-only sessions: hosts embed through XWayland, which this handles as plain X11.

## Keyboard, text and clipboard

Keyboard focus in plug-in windows is the classic pain point. What this crate does:

- **Focus on click** on every OS: `SetFocus` (Windows), `makeFirstResponder:` (macOS; the view
  also answers `acceptsFirstResponder` and `acceptsFirstMouse:`), `SetInputFocus` (X11).
- **Windows:** `WM_GETDLGCODE` returns `DLGC_WANTALLKEYS | WANTCHARS | WANTARROWS | WANTTAB`, so
  hosts that run `IsDialogMessage` don't eat Tab, arrows and Enter. Text comes from `WM_CHAR`
  (UTF-16 surrogate pairs joined), so dead keys and IME commits work as the system composes them.
- **Host shortcuts keep working:** when no egui text field has focus, key messages are posted on
  to the parent HWND (Windows) or passed to the next responder (macOS), so space still starts the
  transport while the editor has focus.
- **macOS Cmd+C/V/X/A:** hosts' Edit menus see key equivalents first. `performKeyEquivalent:`
  claims them while the editor is first responder and a text field has focus.
- **Clipboard:** Windows `CF_UNICODETEXT`; macOS `NSPasteboard` (`public.utf8-plain-text`); X11
  the `CLIPBOARD` selection (`UTF8_STRING`, `STRING`, `TARGETS`), served while the editor owns it,
  pasted asynchronously (a `SelectionNotify` within a second) from other clients.
- **X11 keymap:** the core keyboard mapping (Shift, Caps Lock and Num Lock levels; Latin-1 and
  Unicode keysyms). No XIM/compose: dead keys and input methods don't compose in X11 editors.

## Known DAW quirks and risks

- **Hosts that don't give key focus to plug-in windows** (several Windows and Linux hosts):
  focus-on-click covers typing values; some hosts (e.g. Ableton Live on Windows) still route
  certain keys to themselves first.
- **Hosts that resize the parent without calling `onSize`/`set_size`**: `follow_parent` (default
  on) handles it. Turn it off if a host hands over a parent larger than the editor.
- **Re-entrancy:** `resizeView` → `onSize` and `SetWindowPos` → `WM_SIZE` arrive synchronously;
  OS callbacks only touch small locks and a frame in progress makes a re-entrant tick skip, never
  block.
- **GPU in a DAW process:** each editor creates its own wgpu device (tens of ms on open, a few MB).
  wgpu adds several MB to each plug-in binary. A host using the GPU itself is fine; a machine with
  no Vulkan/DX12/Metal and no GL leaves an empty window (logged), not a failed `attached`.
- **Present mode:** Mailbox when offered, else FIFO; frames are paced by the timer, so FIFO rarely
  waits. macOS: the layer's `contentsScale` is updated on backing changes.
- **Panics** in the UI closure are caught: the editor shows "This editor stopped after an error."
  and the host keeps running. Every OS callback is wrapped in `catch_unwind`.
- **Linux with `Driver::Internal`:** the UI closure runs off the host's UI thread; the shell's
  editor state must be thread-safe (it is `Send` by type) and resize requests arrive on that
  thread. Prefer `Driver::Host` when the host offers timer/fd support (CLAP: almost all; VST3:
  `IRunLoop` on the frame).

## Tests

- `cargo test -p soundcraft-plugin-window` on Linux runs `tests/x11_embed.rs`: it starts an Xvfb
  when `DISPLAY` is unset (prints and exits 0 when there is neither), makes plain X11 parent
  windows, opens editors in them and drives them with XTEST: a button click, a slider drag, typing
  with Backspace and Shift, select-all + copy + paste between fields, paste from another X client,
  parent resize (child and egui follow), pixel readback of the presented window, `set_size`,
  `set_scale`, a UI resize request, two editors at once, host-driven ticks (and an idle editor
  drawing nothing), a panicking UI, 20 open/close cycles (no windows left, bounded memory) and bad
  parents. `WGPU_BACKEND=gl` runs it on the GL backend.
- `tests/desktop_smoke.rs` (Windows, macOS): editors in a real top-level window of the test,
  synthetic clicks and typed characters, parent resize, two editors, 20 open/close cycles.
- `.github/workflows/plugin-window.yml` (manual) runs clippy and the tests on all three OSes.
