//! macOS: an `NSView` subclass added as a subview of the host's view, driven by an `NSTimer` on the
//! main run loop (common modes, so it keeps firing during menu tracking and live resize).
//!
//! The class is built at run time with a name unique to this loaded binary and process
//! (`FreeDAWmPluginView_<addr>_<nanos>`): Objective-C classes are process-global, so two plug-in
//! bundles registering one fixed name would collide. Everything here runs on the main thread, as
//! AppKit and the plug-in APIs require.
#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{Encode, Encoding, MainThreadMarker, msg_send, sel};
use raw_window_handle::{AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle};

use crate::core::{ClipboardAction, Shared, clipboard_shortcut, guard, is_printable, key_from_char, lock};
use crate::gpu::Gpu;
use crate::{RawParent, WindowOptions};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Point {
    x: f64,
    y: f64,
}
// SAFETY: matches CGPoint (CGFloat is f64 on 64-bit macOS).
unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Size {
    width: f64,
    height: f64,
}
// SAFETY: matches CGSize.
unsafe impl Encode for Size {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Rect {
    origin: Point,
    size: Size,
}
// SAFETY: matches CGRect.
unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]);
}

const IVAR: &CStr = c"fdPluginWindowState";

struct Inner {
    shared: Arc<Shared>,
    visible: AtomicBool,
    hovered: AtomicBool,
    wants_keyboard: AtomicBool,
    cursor: Mutex<egui::CursorIcon>,
    view: AtomicUsize,
}

pub(crate) struct Window {
    inner: Arc<Inner>,
    /// Retained `NSView*` and `NSTimer*` (as integers so the window stays `Send`; only touched on
    /// the main thread).
    view: usize,
    timer: usize,
}

fn class() -> Result<&'static AnyClass, String> {
    static CLASS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    CLASS.get_or_init(build_class).ok_or_else(|| "could not register the editor view class".to_string())
}

fn build_class() -> Option<&'static AnyClass> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let name = CString::new(format!("FreeDAWmPluginView_{:x}_{:x}", build_class as *const () as usize, nanos)).ok()?;
    let superclass = AnyClass::get(c"NSView")?;
    let mut b = ClassBuilder::new(&name, superclass)?;
    b.add_ivar::<usize>(IVAR);
    type Getter = extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool;
    type Getter1 = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool;
    type Handler = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);
    type Notify = extern "C-unwind" fn(*mut AnyObject, Sel);
    // SAFETY: each function's signature matches its selector's.
    unsafe {
        b.add_method(sel!(isFlipped), yes as Getter);
        b.add_method(sel!(acceptsFirstResponder), yes as Getter);
        b.add_method(sel!(acceptsFirstMouse:), yes1 as Getter1);
        b.add_method(sel!(performKeyEquivalent:), key_equivalent as Getter1);
        for s in [
            sel!(mouseDown:),
            sel!(mouseUp:),
            sel!(mouseDragged:),
            sel!(mouseMoved:),
            sel!(rightMouseDown:),
            sel!(rightMouseUp:),
            sel!(rightMouseDragged:),
            sel!(otherMouseDown:),
            sel!(otherMouseUp:),
            sel!(otherMouseDragged:),
            sel!(mouseEntered:),
            sel!(mouseExited:),
            sel!(scrollWheel:),
            sel!(keyDown:),
            sel!(keyUp:),
            sel!(flagsChanged:),
            sel!(fdTick:),
        ] {
            b.add_method(s, on_event as Handler);
        }
        b.add_method(sel!(viewDidChangeBackingProperties), on_backing as Notify);
    }
    Some(b.register())
}

extern "C-unwind" fn yes(_this: *mut AnyObject, _sel: Sel) -> Bool {
    Bool::YES
}

extern "C-unwind" fn yes1(_this: *mut AnyObject, _sel: Sel, _arg: *mut AnyObject) -> Bool {
    Bool::YES
}

/// The view's state, if it's one of ours and still open.
fn inner_of(this: *mut AnyObject) -> Option<Arc<Inner>> {
    // SAFETY: `this` is an instance of our class (the runtime only calls our methods on those).
    let obj = unsafe { this.as_ref()? };
    let ivar = obj.class().instance_variable(IVAR)?;
    // SAFETY: the ivar is a usize holding a Box<Arc<Inner>> pointer, or 0.
    let raw = unsafe { *ivar.load::<usize>(obj) };
    if raw == 0 {
        return None;
    }
    // SAFETY: set in `open`, cleared in `close` before the box is freed (both on the main thread).
    Some(unsafe { (*(raw as *const Arc<Inner>)).clone() })
}

fn set_state(view: *mut AnyObject, value: usize) {
    // SAFETY: as in `inner_of`.
    if let Some(obj) = unsafe { view.as_ref() }
        && let Some(ivar) = obj.class().instance_variable(IVAR)
    {
        // SAFETY: the ivar is a usize.
        unsafe { *ivar.load_ptr::<usize>(obj) = value };
    }
}

fn ns_string(s: &str) -> Option<Retained<AnyObject>> {
    let c = CString::new(s).ok()?;
    let cls = AnyClass::get(c"NSString")?;
    // SAFETY: +stringWithUTF8String: returns an autoreleased NSString (retained here).
    unsafe { msg_send![cls, stringWithUTF8String: c.as_ptr()] }
}

fn rust_string(ns: *mut AnyObject) -> Option<String> {
    if ns.is_null() {
        return None;
    }
    // SAFETY: an NSString; UTF8String is valid while the string lives (we copy at once).
    let p: *const c_char = unsafe { msg_send![ns, UTF8String] };
    if p.is_null() {
        return None;
    }
    // SAFETY: NUL-terminated per the API.
    Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

impl Window {
    pub fn open(parent: RawParent, options: &WindowOptions, shared: Arc<Shared>) -> Result<Window, String> {
        let RawParent::Cocoa { ns_view: parent } = parent else {
            return Err("this build embeds in NSViews only".into());
        };
        if MainThreadMarker::new().is_none() {
            return Err("the editor must be opened on the main thread".into());
        }
        let parent = parent as *mut AnyObject;
        let ns_view = AnyClass::get(c"NSView").ok_or("no NSView")?;
        // SAFETY: plain AppKit messages on the main thread.
        let is_view: Bool = unsafe { msg_send![parent, isKindOfClass: ns_view] };
        if !is_view.as_bool() {
            return Err("the parent is not an NSView".into());
        }
        let cls = class()?;
        let (w, h) = shared.host_size();
        let frame = Rect { origin: Point::default(), size: Size { width: f64::from(w), height: f64::from(h) } };
        // SAFETY: alloc/init of our NSView subclass.
        let view: Option<Retained<AnyObject>> = unsafe {
            let obj: Allocated<AnyObject> = msg_send![cls, alloc];
            msg_send![obj, initWithFrame: frame]
        };
        let view = view.ok_or("could not create the editor view")?;
        let inner = Arc::new(Inner {
            shared: shared.clone(),
            visible: AtomicBool::new(true),
            hovered: AtomicBool::new(false),
            wants_keyboard: AtomicBool::new(false),
            cursor: Mutex::new(egui::CursorIcon::Default),
            view: AtomicUsize::new(0),
        });
        let view_ptr = Retained::into_raw(view);
        inner.view.store(view_ptr as usize, Ordering::Release);
        set_state(view_ptr, Box::into_raw(Box::new(inner.clone())) as usize);
        // SAFETY: AppKit configuration of our own view and the host's parent, on the main thread.
        let timer = unsafe {
            let _: () = msg_send![view_ptr, setWantsLayer: Bool::YES];
            if options.follow_parent {
                // NSViewWidthSizable | NSViewHeightSizable: follow the host's view.
                let _: () = msg_send![view_ptr, setAutoresizingMask: 2usize | 16usize];
            }
            let _: () = msg_send![parent, addSubview: view_ptr];
            // Mouse moves/enter/exit over the visible rect, also while another view is key.
            let options = 0x01usize | 0x02 | 0x80 | 0x200 | 0x400;
            if let Some(tracking_cls) = AnyClass::get(c"NSTrackingArea") {
                let area: Allocated<AnyObject> = msg_send![tracking_cls, alloc];
                let nil: *mut AnyObject = std::ptr::null_mut();
                let area: Option<Retained<AnyObject>> =
                    msg_send![area, initWithRect: Rect::default(), options: options, owner: view_ptr, userInfo: nil];
                if let Some(area) = area {
                    let _: () = msg_send![view_ptr, addTrackingArea: &*area];
                }
            }
            let interval = shared.frame_interval.as_secs_f64();
            let timer_cls = AnyClass::get(c"NSTimer").ok_or("no NSTimer")?;
            let nil: *mut AnyObject = std::ptr::null_mut();
            let timer: Option<Retained<AnyObject>> = msg_send![
                timer_cls,
                timerWithTimeInterval: interval,
                target: view_ptr,
                selector: sel!(fdTick:),
                userInfo: nil,
                repeats: Bool::YES
            ];
            let timer = timer.ok_or("could not create the repaint timer")?;
            let run_loop_cls = AnyClass::get(c"NSRunLoop").ok_or("no NSRunLoop")?;
            let run_loop: *mut AnyObject = msg_send![run_loop_cls, currentRunLoop];
            if let Some(mode) = ns_string("kCFRunLoopCommonModes") {
                let _: () = msg_send![run_loop, addTimer: &*timer, forMode: &*mode];
            }
            Retained::into_raw(timer) as usize
        };
        Ok(Window { inner, view: view_ptr as usize, timer })
    }

    pub fn set_size(&self, w: u32, h: u32) {
        let size = Size { width: f64::from(w), height: f64::from(h) };
        // SAFETY: our view, main thread.
        unsafe {
            let _: () = msg_send![self.view as *mut AnyObject, setFrameSize: size];
        }
    }

    pub fn set_visible(&self, visible: bool) {
        self.inner.visible.store(visible, Ordering::Release);
        // SAFETY: our view, main thread.
        unsafe {
            let _: () = msg_send![self.view as *mut AnyObject, setHidden: Bool::new(!visible)];
        }
        self.inner.shared.request_repaint();
    }

    pub fn tick(&self) {
        tick(&self.inner);
    }

    pub fn event_fd(&self) -> Option<i32> {
        None
    }

    pub fn close(self) {
        // Surface first, then the view it draws into.
        lock(&self.inner.shared.core).gpu = None;
        let view = self.view as *mut AnyObject;
        // SAFETY: our retained timer and view, released exactly once here, on the main thread.
        unsafe {
            let timer = self.timer as *mut AnyObject;
            let _: () = msg_send![timer, invalidate];
            drop(Retained::from_raw(timer));
            let state = {
                let obj = &*view;
                obj.class().instance_variable(IVAR).map(|iv| *iv.load::<usize>(obj)).unwrap_or(0)
            };
            set_state(view, 0);
            if state != 0 {
                drop(Box::from_raw(state as *mut Arc<Inner>));
            }
            let _: () = msg_send![view, removeFromSuperview];
            drop(Retained::from_raw(view));
        }
        self.inner.view.store(0, Ordering::Release);
    }
}

fn backing_scale(view: *mut AnyObject) -> Option<f64> {
    // SAFETY: our view, main thread; `window` may be nil.
    unsafe {
        let window: *mut AnyObject = msg_send![view, window];
        if window.is_null() {
            return None;
        }
        let scale: f64 = msg_send![window, backingScaleFactor];
        Some(scale)
    }
}

fn tick(inner: &Inner) {
    let shared = &inner.shared;
    let view = inner.view.load(Ordering::Acquire) as *mut AnyObject;
    if view.is_null() || shared.is_closed() {
        return;
    }
    if let Some(scale) = backing_scale(view) {
        shared.set_backing(scale as f32);
    }
    // SAFETY: our view.
    let bounds: Rect = unsafe { msg_send![view, bounds] };
    let (w, h) = (bounds.size.width.round().max(1.0) as u32, bounds.size.height.round().max(1.0) as u32);
    shared.set_host_size(w, h);
    let mut make_gpu = || -> Result<Gpu, String> {
        let handle = AppKitWindowHandle::new(NonNull::new(view.cast()).ok_or("no view")?);
        // SAFETY: the view lives until `close`, which drops the Gpu first.
        unsafe {
            Gpu::new(Some(RawDisplayHandle::AppKit(AppKitDisplayHandle::new())), &|| None, RawWindowHandle::AppKit(handle), shared.pixel_size())
        }
    };
    if let Some(out) = shared.frame(inner.visible.load(Ordering::Acquire), &mut make_gpu) {
        inner.wants_keyboard.store(out.wants_keyboard, Ordering::Release);
        let changed = {
            let mut c = lock(&inner.cursor);
            let changed = *c != out.cursor;
            *c = out.cursor;
            changed
        };
        if changed && inner.hovered.load(Ordering::Acquire) {
            set_cursor(out.cursor);
        }
        if let Some(text) = out.copied_text {
            set_clipboard(&text);
        }
    }
    shared.deliver_resize_request();
}

fn set_cursor(icon: egui::CursorIcon) {
    use egui::CursorIcon as C;
    let Some(cls) = AnyClass::get(c"NSCursor") else { return };
    // SAFETY: class methods returning a shared NSCursor; `set` makes it current.
    unsafe {
        let cursor: *mut AnyObject = match icon {
            C::Text | C::VerticalText => msg_send![cls, IBeamCursor],
            C::PointingHand => msg_send![cls, pointingHandCursor],
            C::ResizeHorizontal | C::ResizeColumn | C::ResizeEast | C::ResizeWest => msg_send![cls, resizeLeftRightCursor],
            C::ResizeVertical | C::ResizeRow | C::ResizeNorth | C::ResizeSouth => msg_send![cls, resizeUpDownCursor],
            C::Grab => msg_send![cls, openHandCursor],
            C::Grabbing | C::Move | C::AllScroll => msg_send![cls, closedHandCursor],
            C::Crosshair => msg_send![cls, crosshairCursor],
            C::NotAllowed | C::NoDrop => msg_send![cls, operationNotAllowedCursor],
            _ => msg_send![cls, arrowCursor],
        };
        if !cursor.is_null() {
            let _: () = msg_send![cursor, set];
        }
    }
}

fn pasteboard() -> Option<*mut AnyObject> {
    let cls = AnyClass::get(c"NSPasteboard")?;
    // SAFETY: the shared general pasteboard.
    let pb: *mut AnyObject = unsafe { msg_send![cls, generalPasteboard] };
    (!pb.is_null()).then_some(pb)
}

fn get_clipboard() -> Option<String> {
    let pb = pasteboard()?;
    let ty = ns_string("public.utf8-plain-text")?;
    // SAFETY: -stringForType: returns an autoreleased NSString or nil.
    let s: *mut AnyObject = unsafe { msg_send![pb, stringForType: &*ty] };
    rust_string(s)
}

fn set_clipboard(text: &str) {
    let (Some(pb), Some(ty), Some(s)) = (pasteboard(), ns_string("public.utf8-plain-text"), ns_string(text)) else { return };
    // SAFETY: standard pasteboard calls.
    unsafe {
        let _: isize = msg_send![pb, clearContents];
        let _: Bool = msg_send![pb, setString: &*s, forType: &*ty];
    }
}

fn modifiers(flags: usize) -> egui::Modifiers {
    let (shift, ctrl, alt, cmd) = (flags & (1 << 17) != 0, flags & (1 << 18) != 0, flags & (1 << 19) != 0, flags & (1 << 20) != 0);
    egui::Modifiers { alt, ctrl, shift, mac_cmd: cmd, command: cmd }
}

/// egui keys for macOS virtual key codes that aren't characters.
fn special_key(code: u16) -> Option<egui::Key> {
    use egui::Key as K;
    Some(match code {
        0x24 | 0x4c => K::Enter,
        0x30 => K::Tab,
        0x31 => K::Space,
        0x33 => K::Backspace,
        0x35 => K::Escape,
        0x75 => K::Delete,
        0x73 => K::Home,
        0x77 => K::End,
        0x74 => K::PageUp,
        0x79 => K::PageDown,
        0x7b => K::ArrowLeft,
        0x7c => K::ArrowRight,
        0x7d => K::ArrowDown,
        0x7e => K::ArrowUp,
        0x7a => K::F1,
        0x78 => K::F2,
        0x63 => K::F3,
        0x76 => K::F4,
        0x60 => K::F5,
        0x61 => K::F6,
        0x62 => K::F7,
        0x64 => K::F8,
        0x65 => K::F9,
        0x6d => K::F10,
        0x67 => K::F11,
        0x6f => K::F12,
        _ => return None,
    })
}

extern "C-unwind" fn on_backing(this: *mut AnyObject, _sel: Sel) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let (Some(inner), Some(scale)) = (inner_of(this), backing_scale(this)) {
            inner.shared.set_backing(scale as f32);
            // SAFETY: our view's layer (wgpu's CAMetalLayer, or its host layer).
            unsafe {
                let layer: *mut AnyObject = msg_send![this, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setContentsScale: scale];
                }
            }
        }
    }));
}

/// Cmd-key combinations reach `performKeyEquivalent:` before the host's menus: take them while a
/// text field has focus (so Cmd+C/V/X/A edit the field instead of the host's selection).
extern "C-unwind" fn key_equivalent(this: *mut AnyObject, _sel: Sel, event: *mut AnyObject) -> Bool {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let Some(inner) = inner_of(this) else { return false };
        if !inner.wants_keyboard.load(Ordering::Acquire) {
            return false;
        }
        // SAFETY: our view; is it the first responder?
        let focused = unsafe {
            let window: *mut AnyObject = msg_send![this, window];
            !window.is_null() && {
                let first: *mut AnyObject = msg_send![window, firstResponder];
                first == this
            }
        };
        if !focused {
            return false;
        }
        // SAFETY: an NSEvent.
        unsafe { handle_key(&inner, event, true) };
        true
    }));
    Bool::new(matches!(r, Ok(true)))
}

/// Feed a key event to egui.
unsafe fn handle_key(inner: &Inner, event: *mut AnyObject, pressed: bool) {
    let shared = &inner.shared;
    // SAFETY: an NSEvent of a key type.
    let (flags, code, chars, chars_plain, repeat) = unsafe {
        let flags: usize = msg_send![event, modifierFlags];
        let code: u16 = msg_send![event, keyCode];
        let chars: *mut AnyObject = msg_send![event, characters];
        let plain: *mut AnyObject = msg_send![event, charactersIgnoringModifiers];
        let repeat: Bool = msg_send![event, isARepeat];
        (flags, code, rust_string(chars), rust_string(plain), repeat.as_bool())
    };
    let m = modifiers(flags);
    shared.set_modifiers(m);
    let key = special_key(code).or_else(|| chars_plain.as_deref().and_then(|s| s.chars().next()).and_then(key_from_char));
    if let Some(key) = key {
        if pressed {
            match clipboard_shortcut(key, m.command) {
                Some(ClipboardAction::Copy) => shared.push_event(egui::Event::Copy),
                Some(ClipboardAction::Cut) => shared.push_event(egui::Event::Cut),
                Some(ClipboardAction::Paste) => {
                    if let Some(t) = get_clipboard() {
                        shared.push_event(egui::Event::Paste(t));
                    }
                }
                None => {}
            }
        }
        shared.push_event(egui::Event::Key { key, physical_key: None, pressed, repeat: pressed && repeat, modifiers: m });
    }
    if pressed
        && !m.command
        && !m.ctrl
        && let Some(text) = chars
        && !text.is_empty()
        && text.chars().all(is_printable)
    {
        shared.push_event(egui::Event::Text(text));
    }
}

extern "C-unwind" fn on_event(this: *mut AnyObject, sel: Sel, event: *mut AnyObject) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: called by AppKit with an NSEvent (or the timer) for our view.
        unsafe { handle_event(this, sel, event) }
    }));
}

unsafe fn handle_event(this: *mut AnyObject, sel: Sel, event: *mut AnyObject) {
    let Some(inner) = inner_of(this) else { return };
    let shared = &inner.shared;
    if sel == sel!(fdTick:) {
        guard("timer", || tick(&inner));
        return;
    }
    if event.is_null() {
        return;
    }
    // SAFETY: an NSEvent from AppKit.
    let flags: usize = unsafe { msg_send![event, modifierFlags] };
    let m = modifiers(flags);
    let pos = || -> egui::Pos2 {
        // SAFETY: mouse events have a window location; convert to our (flipped) view.
        unsafe {
            let p: Point = msg_send![event, locationInWindow];
            let nil: *mut AnyObject = std::ptr::null_mut();
            let p: Point = msg_send![this, convertPoint: p, fromView: nil];
            let k = shared.host_to_points();
            egui::pos2(p.x as f32 * k, p.y as f32 * k)
        }
    };
    let button = |pressed: bool, button: egui::PointerButton| {
        if pressed {
            // SAFETY: focus on click, so typed keys come here.
            unsafe {
                let window: *mut AnyObject = msg_send![this, window];
                if !window.is_null() {
                    let _: Bool = msg_send![window, makeFirstResponder: this];
                }
            }
        }
        shared.set_modifiers(m);
        shared.push_event(egui::Event::PointerButton { pos: pos(), button, pressed, modifiers: m });
    };
    if sel == sel!(mouseDown:) {
        button(true, egui::PointerButton::Primary);
    } else if sel == sel!(mouseUp:) {
        button(false, egui::PointerButton::Primary);
    } else if sel == sel!(rightMouseDown:) {
        button(true, egui::PointerButton::Secondary);
    } else if sel == sel!(rightMouseUp:) {
        button(false, egui::PointerButton::Secondary);
    } else if sel == sel!(otherMouseDown:) || sel == sel!(otherMouseUp:) {
        // SAFETY: a mouse event.
        let n: isize = unsafe { msg_send![event, buttonNumber] };
        let b = match n {
            2 => egui::PointerButton::Middle,
            3 => egui::PointerButton::Extra1,
            4 => egui::PointerButton::Extra2,
            _ => return,
        };
        button(sel == sel!(otherMouseDown:), b);
    } else if sel == sel!(mouseMoved:)
        || sel == sel!(mouseDragged:)
        || sel == sel!(rightMouseDragged:)
        || sel == sel!(otherMouseDragged:)
        || sel == sel!(mouseEntered:)
    {
        if sel == sel!(mouseEntered:) {
            inner.hovered.store(true, Ordering::Release);
            set_cursor(*lock(&inner.cursor));
        }
        let p = pos();
        lock(&shared.input).pointer = Some(p);
        shared.push_event(egui::Event::PointerMoved(p));
    } else if sel == sel!(mouseExited:) {
        inner.hovered.store(false, Ordering::Release);
        lock(&shared.input).pointer = None;
        shared.push_event(egui::Event::PointerGone);
    } else if sel == sel!(scrollWheel:) {
        // SAFETY: a scroll event.
        let (dx, dy, precise) = unsafe {
            let dx: f64 = msg_send![event, scrollingDeltaX];
            let dy: f64 = msg_send![event, scrollingDeltaY];
            let precise: Bool = msg_send![event, hasPreciseScrollingDeltas];
            (dx, dy, precise.as_bool())
        };
        let unit = if precise { egui::MouseWheelUnit::Point } else { egui::MouseWheelUnit::Line };
        shared.push_event(egui::Event::MouseWheel { unit, delta: egui::vec2(dx as f32, dy as f32), phase: egui::TouchPhase::Move, modifiers: m });
    } else if sel == sel!(keyDown:) || sel == sel!(keyUp:) {
        let pressed = sel == sel!(keyDown:);
        // SAFETY: a key event.
        unsafe { handle_key(&inner, event, pressed) };
        // Keys the editor doesn't want go up the responder chain to the host (space = play).
        if !inner.wants_keyboard.load(Ordering::Acquire) {
            // SAFETY: forwarding the same event to the next responder.
            unsafe {
                let next: *mut AnyObject = msg_send![this, nextResponder];
                if !next.is_null() {
                    if pressed {
                        let _: () = msg_send![next, keyDown: event];
                    } else {
                        let _: () = msg_send![next, keyUp: event];
                    }
                }
            }
        }
    } else if sel == sel!(flagsChanged:) {
        shared.set_modifiers(m);
        shared.request_repaint();
    }
}
