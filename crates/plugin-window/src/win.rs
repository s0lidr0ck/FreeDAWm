//! Windows: a `WS_CHILD` window in the host's HWND, driven by a `SetTimer` timer on the UI thread.
//!
//! The window class is named after this binary's own address (`FreeDAWmPluginWindow<addr>`) and
//! registered while at least one window is open, so several plug-in DLLs in one DAW process never
//! share (or unregister) each other's class, and an unloaded DLL leaves no class pointing at it.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::num::NonZeroIsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};

use raw_window_handle::{RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle};
use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT, ScreenToClient};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_DBLCLKS, CS_OWNDC, CreateWindowExW, DLGC_WANTALLKEYS, DLGC_WANTARROWS, DLGC_WANTCHARS, DLGC_WANTTAB, DefWindowProcW,
    DestroyWindow, GWLP_USERDATA, GetClientRect, GetWindowLongPtrW, HTCLIENT, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_NO, IDC_SIZEALL,
    IDC_SIZENS, IDC_SIZEWE, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
    SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, UnregisterClassW, WM_CHAR, WM_DESTROY, WM_ERASEBKGND, WM_GETDLGCODE,
    WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SIZE, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
};

use crate::core::{ClipboardAction, Shared, clipboard_shortcut, guard, is_printable, lock};
use crate::gpu::Gpu;
use crate::{RawParent, WindowOptions};

const CF_UNICODETEXT: u32 = 13;
const TIMER_ID: usize = 1;
/// `WM_MOUSELEAVE` (in windows-sys' `Win32_UI_Controls`, a large feature for one constant).
const WM_MOUSELEAVE: u32 = 0x02a3;

/// Registered-class bookkeeping: open windows of this binary and the class name.
static CLASS: Mutex<u32> = Mutex::new(0);

fn class_name() -> Vec<u16> {
    let name = format!("FreeDAWmPluginWindow{:x}", &CLASS as *const _ as usize);
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

fn module() -> *mut c_void {
    let mut module = std::ptr::null_mut();
    // SAFETY: the address is a function of this module; the flag keeps the refcount unchanged.
    unsafe {
        GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, wndproc as *const u16, &mut module);
    }
    module
}

fn register_class() -> Result<(), String> {
    let mut count = lock(&CLASS);
    if *count == 0 {
        let name = class_name();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_OWNDC | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: module(),
            hIcon: std::ptr::null_mut(),
            // SAFETY: a system cursor.
            hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) },
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        // SAFETY: `wc` and `name` are valid for the call.
        if unsafe { RegisterClassExW(&wc) } == 0 {
            return Err("RegisterClassExW failed".into());
        }
    }
    *count += 1;
    Ok(())
}

fn unregister_class() {
    let mut count = lock(&CLASS);
    *count = count.saturating_sub(1);
    if *count == 0 {
        let name = class_name();
        // SAFETY: our own class, no windows of it left.
        unsafe { UnregisterClassW(name.as_ptr(), module()) };
    }
}

struct Inner {
    shared: Arc<Shared>,
    hwnd: AtomicIsize,
    parent: isize,
    visible: AtomicBool,
    tracking: AtomicBool,
    high_surrogate: AtomicU16,
    wants_keyboard: AtomicBool,
    cursor: Mutex<egui::CursorIcon>,
}

pub(crate) struct Window {
    inner: Arc<Inner>,
    hwnd: isize,
}

fn hwnd_of(v: isize) -> HWND {
    v as HWND
}

impl Window {
    pub fn open(parent: RawParent, options: &WindowOptions, shared: Arc<Shared>) -> Result<Window, String> {
        let RawParent::Win32 { hwnd: parent } = parent else {
            return Err("this build embeds in Win32 windows only".into());
        };
        register_class()?;
        let inner = Arc::new(Inner {
            shared: shared.clone(),
            hwnd: AtomicIsize::new(0),
            parent,
            visible: AtomicBool::new(true),
            tracking: AtomicBool::new(false),
            high_surrogate: AtomicU16::new(0),
            wants_keyboard: AtomicBool::new(false),
            cursor: Mutex::new(egui::CursorIcon::Default),
        });
        let (w, h) = shared.host_size();
        let name = class_name();
        // The window owns one reference (freed in WM_NCDESTROY).
        let param = Box::into_raw(Box::new(inner.clone()));
        // SAFETY: the class is registered; `param` is reclaimed by WM_NCDESTROY, or below on failure.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                name.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                w.min(i32::MAX as u32) as i32,
                h.min(i32::MAX as u32) as i32,
                hwnd_of(parent),
                std::ptr::null_mut(),
                module(),
                param as *const c_void,
            )
        };
        if hwnd.is_null() {
            // WM_NCCREATE may not have run: reclaim the reference only if it didn't take it.
            if inner.hwnd.load(Ordering::Acquire) == 0 {
                // SAFETY: not stored anywhere.
                drop(unsafe { Box::from_raw(param) });
            }
            unregister_class();
            return Err("CreateWindowExW failed (bad parent HWND?)".into());
        }
        let hwnd = hwnd as isize;
        inner.hwnd.store(hwnd, Ordering::Release);
        let ms = shared.frame_interval.as_millis().clamp(8, 1000) as u32;
        // SAFETY: our window.
        unsafe { SetTimer(hwnd_of(hwnd), TIMER_ID, ms, None) };
        let _ = options;
        Ok(Window { inner, hwnd })
    }

    pub fn set_size(&self, w: u32, h: u32) {
        // SAFETY: our window; WM_SIZE comes back synchronously and only touches small locks.
        unsafe {
            SetWindowPos(
                hwnd_of(self.hwnd),
                std::ptr::null_mut(),
                0,
                0,
                w.min(i32::MAX as u32) as i32,
                h.min(i32::MAX as u32) as i32,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE,
            )
        };
    }

    pub fn set_visible(&self, visible: bool) {
        self.inner.visible.store(visible, Ordering::Release);
        // SAFETY: our window.
        unsafe { ShowWindow(hwnd_of(self.hwnd), if visible { SW_SHOW } else { SW_HIDE }) };
        self.inner.shared.request_repaint();
    }

    pub fn tick(&self) {
        tick(&self.inner);
    }

    pub fn event_fd(&self) -> Option<i32> {
        None
    }

    pub fn close(self) {
        // Surface first, then the window it draws into.
        lock(&self.inner.shared.core).gpu = None;
        // SAFETY: our window, on its own thread (the host's UI thread).
        unsafe {
            KillTimer(hwnd_of(self.hwnd), TIMER_ID);
            DestroyWindow(hwnd_of(self.hwnd));
        }
        unregister_class();
    }
}

fn tick(inner: &Inner) {
    let shared = &inner.shared;
    let hwnd = inner.hwnd.load(Ordering::Acquire);
    if hwnd == 0 || shared.is_closed() {
        return;
    }
    if shared.follow_parent {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: the host's window; a stale handle just fails.
        if unsafe { GetClientRect(hwnd_of(inner.parent), &mut r) } != 0 {
            let (w, h) = ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32);
            let (w, h) = crate::constrain_size((w, h), shared.min_size, shared.max_size);
            if shared.host_size() != (w, h) {
                shared.set_host_size(w, h);
                // SAFETY: our window.
                unsafe { SetWindowPos(hwnd_of(hwnd), std::ptr::null_mut(), 0, 0, w as i32, h as i32, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE) };
            }
        }
    }
    let mut make_gpu = || -> Result<Gpu, String> {
        let mut handle = Win32WindowHandle::new(NonZeroIsize::new(hwnd).ok_or("no window")?);
        handle.hinstance = NonZeroIsize::new(module() as isize);
        // SAFETY: the HWND lives until `close`, which drops the Gpu first.
        unsafe {
            Gpu::new(Some(RawDisplayHandle::Windows(WindowsDisplayHandle::new())), &|| None, RawWindowHandle::Win32(handle), shared.pixel_size())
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
        if changed && inner.tracking.load(Ordering::Acquire) {
            set_cursor(out.cursor);
        }
        if let Some(text) = out.copied_text {
            set_clipboard(hwnd, &text);
        }
    }
    shared.deliver_resize_request();
}

fn set_cursor(icon: egui::CursorIcon) {
    use egui::CursorIcon as C;
    let id = match icon {
        C::Text | C::VerticalText => IDC_IBEAM,
        C::PointingHand => IDC_HAND,
        C::ResizeHorizontal | C::ResizeColumn | C::ResizeEast | C::ResizeWest => IDC_SIZEWE,
        C::ResizeVertical | C::ResizeRow | C::ResizeNorth | C::ResizeSouth => IDC_SIZENS,
        C::Grab | C::Grabbing | C::Move | C::AllScroll => IDC_SIZEALL,
        C::Crosshair => IDC_CROSS,
        C::NotAllowed | C::NoDrop => IDC_NO,
        _ => IDC_ARROW,
    };
    // SAFETY: system cursors.
    unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), id)) };
}

fn get_clipboard(hwnd: isize) -> Option<String> {
    // SAFETY: standard clipboard protocol; the handle is only read while locked, within its size.
    unsafe {
        if OpenClipboard(hwnd_of(hwnd)) == 0 {
            return None;
        }
        let mut out = None;
        let h = GetClipboardData(CF_UNICODETEXT);
        if !h.is_null() {
            let p = GlobalLock(h) as *const u16;
            if !p.is_null() {
                let max = GlobalSize(h) / 2;
                let slice = std::slice::from_raw_parts(p, max);
                let len = slice.iter().position(|&c| c == 0).unwrap_or(max);
                out = Some(String::from_utf16_lossy(&slice[..len]));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        out
    }
}

fn set_clipboard(hwnd: isize, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: standard clipboard protocol; the allocation is written within its size and handed to
    // the system on success (freed by us on failure).
    unsafe {
        if OpenClipboard(hwnd_of(hwnd)) == 0 {
            return;
        }
        EmptyClipboard();
        let bytes = wide.len() * 2;
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if !h.is_null() {
            let p = GlobalLock(h) as *mut u16;
            if p.is_null() {
                GlobalFree(h);
            } else {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                GlobalUnlock(h);
                if SetClipboardData(CF_UNICODETEXT, h).is_null() {
                    GlobalFree(h);
                }
            }
        }
        CloseClipboard();
    }
}

fn modifiers() -> egui::Modifiers {
    // SAFETY: plain state queries.
    let down = |vk: i32| unsafe { GetKeyState(vk) } < 0;
    let ctrl = down(0x11);
    egui::Modifiers { alt: down(0x12), ctrl, shift: down(0x10), mac_cmd: false, command: ctrl }
}

fn vk_key(vk: u32) -> Option<egui::Key> {
    use egui::Key as K;
    Some(match vk {
        0x08 => K::Backspace,
        0x09 => K::Tab,
        0x0d => K::Enter,
        0x1b => K::Escape,
        0x20 => K::Space,
        0x21 => K::PageUp,
        0x22 => K::PageDown,
        0x23 => K::End,
        0x24 => K::Home,
        0x25 => K::ArrowLeft,
        0x26 => K::ArrowUp,
        0x27 => K::ArrowRight,
        0x28 => K::ArrowDown,
        0x2d => K::Insert,
        0x2e => K::Delete,
        0x30..=0x39 => crate::core::key_from_char(char::from_u32(vk)?)?,
        0x41..=0x5a => crate::core::key_from_char(char::from_u32(vk)?)?,
        0x60..=0x69 => crate::core::key_from_char(char::from_u32(vk - 0x60 + 0x30)?)?,
        0x6b | 0xbb => K::Plus,
        0x6d | 0xbd => K::Minus,
        0x6e | 0xbe => K::Period,
        0xbc => K::Comma,
        0x70..=0x7b => egui::Key::from_name(&format!("F{}", vk - 0x70 + 1))?,
        _ => return None,
    })
}

fn lo_word_signed(l: LPARAM) -> i16 {
    (l as usize & 0xffff) as u16 as i16
}

fn hi_word_signed(l: LPARAM) -> i16 {
    ((l as usize >> 16) & 0xffff) as u16 as i16
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let r = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: called by the system for our class's windows.
        unsafe { handle(hwnd, msg, wparam, lparam) }
    }));
    match r {
        Ok(Some(v)) => v,
        // SAFETY: default processing.
        Ok(None) | Err(_) => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// `None`: let `DefWindowProcW` handle it.
unsafe fn handle(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if msg == WM_NCCREATE {
        // SAFETY: lParam is the CREATESTRUCTW whose lpCreateParams is our Box<Arc<Inner>>.
        unsafe {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let param = cs.lpCreateParams as *mut Arc<Inner>;
            if !param.is_null() {
                (&*param).hwnd.store(hwnd as isize, Ordering::Release);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, param as isize);
            }
        }
        return None;
    }
    // SAFETY: GWLP_USERDATA holds our Box<Arc<Inner>> from WM_NCCREATE until WM_NCDESTROY.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Arc<Inner>;
    if ptr.is_null() {
        return None;
    }
    if msg == WM_NCDESTROY {
        // SAFETY: reclaim the window's reference exactly once.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
        return None;
    }
    // SAFETY: valid until WM_NCDESTROY (above).
    let inner: Arc<Inner> = unsafe { (&*ptr).clone() };
    let shared = &inner.shared;
    let k = shared.host_to_points();
    let pos = |l: LPARAM| egui::pos2(f32::from(lo_word_signed(l)) * k, f32::from(hi_word_signed(l)) * k);
    match msg {
        WM_TIMER if wparam == TIMER_ID => {
            guard("timer", || tick(&inner));
            Some(0)
        }
        WM_PAINT => {
            // SAFETY: validate the update region.
            unsafe {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                BeginPaint(hwnd, &mut ps);
                EndPaint(hwnd, &ps);
            }
            shared.request_repaint();
            Some(0)
        }
        WM_ERASEBKGND => Some(1),
        WM_SIZE => {
            let (w, h) = ((lparam as usize & 0xffff) as u32, ((lparam as usize >> 16) & 0xffff) as u32);
            if w > 0 && h > 0 {
                shared.set_host_size(w, h);
            }
            Some(0)
        }
        WM_MOUSEMOVE => {
            if !inner.tracking.swap(true, Ordering::AcqRel) {
                let mut tme =
                    TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                // SAFETY: our window.
                unsafe { TrackMouseEvent(&mut tme) };
                set_cursor(*lock(&inner.cursor));
            }
            let p = pos(lparam);
            lock(&shared.input).pointer = Some(p);
            shared.push_event(egui::Event::PointerMoved(p));
            Some(0)
        }
        WM_MOUSELEAVE => {
            inner.tracking.store(false, Ordering::Release);
            lock(&shared.input).pointer = None;
            shared.push_event(egui::Event::PointerGone);
            Some(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP => {
            let (button, pressed) = match msg {
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => (egui::PointerButton::Primary, true),
                WM_LBUTTONUP => (egui::PointerButton::Primary, false),
                WM_RBUTTONDOWN => (egui::PointerButton::Secondary, true),
                WM_RBUTTONUP => (egui::PointerButton::Secondary, false),
                WM_MBUTTONDOWN => (egui::PointerButton::Middle, true),
                _ => (egui::PointerButton::Middle, false),
            };
            // SAFETY: our window. Focus on click: hosts don't give child windows keyboard focus.
            unsafe {
                if pressed {
                    SetFocus(hwnd);
                    SetCapture(hwnd);
                } else {
                    ReleaseCapture();
                }
            }
            let m = modifiers();
            shared.set_modifiers(m);
            shared.push_event(egui::Event::PointerButton { pos: pos(lparam), button, pressed, modifiers: m });
            Some(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let d = f32::from(((wparam >> 16) & 0xffff) as u16 as i16) / 120.0;
            let delta = if msg == WM_MOUSEWHEEL { egui::vec2(0.0, d) } else { egui::vec2(-d, 0.0) };
            // Wheel positions are in screen coordinates.
            let mut pt = POINT { x: i32::from(lo_word_signed(lparam)), y: i32::from(hi_word_signed(lparam)) };
            // SAFETY: our window.
            unsafe { ScreenToClient(hwnd, &mut pt) };
            let p = egui::pos2(pt.x as f32 * k, pt.y as f32 * k);
            shared.push_event(egui::Event::PointerMoved(p));
            shared.push_event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta,
                phase: egui::TouchPhase::Move,
                modifiers: modifiers(),
            });
            Some(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let pressed = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let m = modifiers();
            shared.set_modifiers(m);
            if let Some(key) = vk_key(wparam as u32) {
                if pressed {
                    match clipboard_shortcut(key, m.command) {
                        Some(ClipboardAction::Copy) => shared.push_event(egui::Event::Copy),
                        Some(ClipboardAction::Cut) => shared.push_event(egui::Event::Cut),
                        Some(ClipboardAction::Paste) => {
                            if let Some(t) = get_clipboard(hwnd as isize) {
                                shared.push_event(egui::Event::Paste(t));
                            }
                        }
                        None => {}
                    }
                }
                let repeat = pressed && (lparam as usize >> 30) & 1 == 1;
                shared.push_event(egui::Event::Key { key, physical_key: None, pressed, repeat, modifiers: m });
            }
            // Keys the editor doesn't want (no text field focused) go on to the host, so its
            // shortcuts (space = play) keep working while the editor has focus.
            if !inner.wants_keyboard.load(Ordering::Acquire) && inner.parent != 0 {
                // SAFETY: posting to the host's window; a stale handle just fails.
                unsafe { PostMessageW(hwnd_of(inner.parent), msg, wparam, lparam) };
            }
            if msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP { None } else { Some(0) }
        }
        WM_CHAR => {
            let unit = wparam as u16;
            let text = if (0xd800..0xdc00).contains(&unit) {
                inner.high_surrogate.store(unit, Ordering::Release);
                None
            } else if (0xdc00..0xe000).contains(&unit) {
                let hi = inner.high_surrogate.swap(0, Ordering::AcqRel);
                String::from_utf16(&[hi, unit]).ok()
            } else {
                String::from_utf16(&[unit]).ok()
            };
            let m = modifiers();
            if let Some(t) = text
                && !(m.ctrl && !m.alt)
                && t.chars().all(is_printable)
            {
                shared.push_event(egui::Event::Text(t));
            }
            Some(0)
        }
        WM_GETDLGCODE => Some((DLGC_WANTALLKEYS | DLGC_WANTARROWS | DLGC_WANTCHARS | DLGC_WANTTAB) as LRESULT),
        WM_SETFOCUS | WM_KILLFOCUS => {
            let focused = msg == WM_SETFOCUS;
            lock(&shared.input).focused = focused;
            shared.push_event(egui::Event::WindowFocused(focused));
            Some(0)
        }
        WM_SETCURSOR if (lparam as usize & 0xffff) as u32 == HTCLIENT => {
            set_cursor(*lock(&inner.cursor));
            Some(1)
        }
        WM_DESTROY => {
            inner.hwnd.store(0, Ordering::Release);
            None
        }
        _ => None,
    }
}
