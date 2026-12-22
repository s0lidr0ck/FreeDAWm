//! Windows and macOS: open editors in a real top-level window of this process (standing in for the
//! DAW's), feed them OS messages/events, and check the UI reacts, the child follows the parent,
//! and 20 open/close cycles leave nothing behind. Prints whether the GPU drew (CI runners may have
//! no usable GPU; the UI and input path is checked either way). Linux has `x11_embed`.
#![allow(unsafe_code)]

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {}

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    let tests: &[(&str, fn())] = &[
        ("click_and_type", imp::click_and_type),
        ("parent_resize", imp::parent_resize),
        ("two_windows", imp::two_windows),
        ("open_close_20_times", imp::open_close_20_times),
    ];
    let mut failed = 0;
    for (name, f) in tests {
        match std::panic::catch_unwind(f) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed += 1;
            }
        }
    }
    println!("desktop_smoke: {} passed, {failed} failed", tests.len() - failed);
    if failed > 0 {
        std::process::exit(1);
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod common {
    use std::sync::{Arc, Mutex};

    use soundcraft_plugin_window::egui;

    pub const BUTTON: egui::Rect = egui::Rect { min: egui::pos2(20.0, 20.0), max: egui::pos2(140.0, 60.0) };
    pub const EDIT: egui::Rect = egui::Rect { min: egui::pos2(20.0, 150.0), max: egui::pos2(220.0, 180.0) };

    #[derive(Default)]
    pub struct State {
        pub clicks: u32,
        pub text: String,
        pub frames: u64,
        pub screen: egui::Vec2,
    }

    pub fn ui(state: Arc<Mutex<State>>) -> soundcraft_plugin_window::UiFn {
        Box::new(move |ui: &mut egui::Ui| {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.frames += 1;
            s.screen = ui.ctx().content_rect().size();
            if ui.put(BUTTON, egui::Button::new("Click")).clicked() {
                s.clicks += 1;
            }
            let mut t = std::mem::take(&mut s.text);
            ui.put(EDIT, egui::TextEdit::singleline(&mut t));
            s.text = t;
        })
    }

    pub fn st(s: &Arc<Mutex<State>>) -> std::sync::MutexGuard<'_, State> {
        s.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use soundcraft_plugin_window::{PluginWindow, RawParent};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    use crate::common::*;

    unsafe extern "system" fn parent_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn parent(w: i32, h: i32) -> HWND {
        let class = wide("PluginWindowSmokeParent");
        unsafe {
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(parent_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: GetModuleHandleW(std::ptr::null()),
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                wide("host").as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                0,
                0,
                w,
                h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            );
            assert!(!hwnd.is_null(), "parent window");
            hwnd
        }
    }

    fn client(h: HWND) -> (u32, u32) {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe { GetClientRect(h, &mut r) };
        ((r.right - r.left) as u32, (r.bottom - r.top) as u32)
    }

    fn pump_until(secs: u64, mut ok: impl FnMut() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(secs) {
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn child_of(parent: HWND) -> HWND {
        unsafe { FindWindowExW(parent, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) }
    }

    fn lp(x: f32, y: f32) -> LPARAM {
        ((x as u16 as u32) | ((y as u16 as u32) << 16)) as LPARAM
    }

    fn click(child: HWND, x: f32, y: f32) {
        unsafe {
            SendMessageW(child, WM_MOUSEMOVE, 0, lp(x, y));
            SendMessageW(child, WM_LBUTTONDOWN, 1, lp(x, y));
            SendMessageW(child, WM_LBUTTONUP, 0, lp(x, y));
        }
    }

    fn open(p: HWND, state: &Arc<Mutex<State>>) -> PluginWindow {
        let (w, h) = client(p);
        PluginWindow::open(RawParent::Win32 { hwnd: p as isize }, (w, h), 1.0, ui(state.clone())).expect("open")
    }

    pub fn click_and_type() {
        let p = parent(500, 400);
        let state = Arc::new(Mutex::new(State::default()));
        let w = open(p, &state);
        assert!(pump_until(20, || st(&state).frames > 0), "the UI ran");
        pump_until(5, || w.frames_drawn() > 0);
        println!("  frames drawn: {}, renderer: {:?}", w.frames_drawn(), w.renderer_info());
        let child = child_of(p);
        assert!(!child.is_null(), "a child window");
        let mut name = [0u16; 128];
        let n = unsafe { GetClassNameW(child, name.as_mut_ptr(), 128) } as usize;
        let name = String::from_utf16_lossy(&name[..n]);
        assert!(name.starts_with("FreeDAWmPluginWindow"), "class {name}");
        click(child, BUTTON.center().x, BUTTON.center().y);
        assert!(pump_until(5, || st(&state).clicks == 1), "button clicked");
        click(child, EDIT.center().x, EDIT.center().y);
        pump_until(1, || false);
        for c in "0.5".encode_utf16() {
            unsafe { SendMessageW(child, WM_CHAR, c as WPARAM, 1) };
        }
        assert!(pump_until(5, || st(&state).text == "0.5"), "typed text, got {:?}", st(&state).text);
        drop(w);
        assert!(child_of(p).is_null(), "child gone");
        unsafe { DestroyWindow(p) };
    }

    pub fn parent_resize() {
        let p = parent(500, 400);
        let state = Arc::new(Mutex::new(State::default()));
        let w = open(p, &state);
        assert!(pump_until(20, || st(&state).frames > 0));
        unsafe { SetWindowPos(p, std::ptr::null_mut(), 0, 0, 700, 500, SWP_NOZORDER | SWP_NOMOVE) };
        let target = client(p);
        assert!(pump_until(5, || w.size() == target), "child follows the parent: {:?} vs {:?}", w.size(), target);
        w.set_size(300, 200);
        drop(w);
        unsafe { DestroyWindow(p) };
    }

    pub fn two_windows() {
        let (p1, p2) = (parent(400, 300), parent(400, 300));
        let (s1, s2) = (Arc::new(Mutex::new(State::default())), Arc::new(Mutex::new(State::default())));
        let (w1, w2) = (open(p1, &s1), open(p2, &s2));
        assert!(pump_until(20, || st(&s1).frames > 0 && st(&s2).frames > 0));
        click(child_of(p2), BUTTON.center().x, BUTTON.center().y);
        assert!(pump_until(5, || st(&s2).clicks == 1));
        assert_eq!(st(&s1).clicks, 0);
        drop(w1);
        click(child_of(p2), BUTTON.center().x, BUTTON.center().y);
        assert!(pump_until(5, || st(&s2).clicks == 2), "second still works after the first closed");
        drop(w2);
        unsafe {
            DestroyWindow(p1);
            DestroyWindow(p2);
        }
    }

    pub fn open_close_20_times() {
        let p = parent(400, 300);
        let state = Arc::new(Mutex::new(State::default()));
        for i in 0..20 {
            let before = st(&state).frames;
            let w = open(p, &state);
            assert!(pump_until(20, || st(&state).frames > before), "cycle {i} ran");
            if i % 2 == 0 {
                w.close()
            } else {
                drop(w)
            }
            assert!(child_of(p).is_null(), "cycle {i} left a window");
        }
        unsafe { DestroyWindow(p) };
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::CString;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{Encode, Encoding, msg_send};
    use soundcraft_plugin_window::{PluginWindow, RawParent};

    use crate::common::*;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: f64,
        y: f64,
    }
    unsafe impl Encode for Point {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Size {
        w: f64,
        h: f64,
    }
    unsafe impl Encode for Size {
        const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        o: Point,
        s: Size,
    }
    unsafe impl Encode for Rect {
        const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]);
    }

    fn cls(name: &str) -> &'static AnyClass {
        AnyClass::get(&CString::new(name).unwrap()).expect(name)
    }

    fn ns_string(s: &str) -> Retained<AnyObject> {
        let c = CString::new(s).unwrap();
        unsafe { msg_send![cls("NSString"), stringWithUTF8String: c.as_ptr()] }
    }

    /// A host window; returns (window, content view).
    fn host(w: f64, h: f64) -> (Retained<AnyObject>, *mut AnyObject) {
        unsafe {
            let _app: *mut AnyObject = msg_send![cls("NSApplication"), sharedApplication];
            let win: Allocated<AnyObject> = msg_send![cls("NSWindow"), alloc];
            let rect = Rect { o: Point { x: 100.0, y: 100.0 }, s: Size { w, h } };
            // Titled | closable | resizable, buffered backing.
            let win: Retained<AnyObject> = msg_send![win, initWithContentRect: rect, styleMask: 1usize | 2 | 8, backing: 2usize, defer: Bool::NO];
            let _: () = msg_send![&*win, setReleasedWhenClosed: Bool::NO];
            let nil: *mut AnyObject = std::ptr::null_mut();
            let _: () = msg_send![&*win, makeKeyAndOrderFront: nil];
            let content: *mut AnyObject = msg_send![&*win, contentView];
            (win, content)
        }
    }

    fn spin(secs: f64) {
        unsafe {
            let date: *mut AnyObject = msg_send![cls("NSDate"), dateWithTimeIntervalSinceNow: secs];
            let rl: *mut AnyObject = msg_send![cls("NSRunLoop"), currentRunLoop];
            let _: () = msg_send![rl, runUntilDate: date];
        }
    }

    fn spin_until(secs: u64, mut ok: impl FnMut() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(secs) {
            spin(0.02);
            if ok() {
                return true;
            }
        }
        false
    }

    fn subviews(view: *mut AnyObject) -> Vec<*mut AnyObject> {
        unsafe {
            let arr: *mut AnyObject = msg_send![view, subviews];
            let n: usize = msg_send![arr, count];
            (0..n).map(|i| msg_send![arr, objectAtIndex: i]).collect()
        }
    }

    fn mouse(win: &AnyObject, view: *mut AnyObject, x: f32, y: f32, down: bool) {
        unsafe {
            let content: *mut AnyObject = msg_send![win, contentView];
            let bounds: Rect = msg_send![content, bounds];
            // Window coordinates have their origin bottom-left.
            let loc = Point { x: f64::from(x), y: bounds.s.h - f64::from(y) };
            let number: isize = msg_send![win, windowNumber];
            let nil: *mut AnyObject = std::ptr::null_mut();
            let ev: *mut AnyObject = msg_send![
                cls("NSEvent"),
                mouseEventWithType: if down { 1usize } else { 2usize },
                location: loc,
                modifierFlags: 0usize,
                timestamp: 0.0f64,
                windowNumber: number,
                context: nil,
                eventNumber: 0isize,
                clickCount: 1isize,
                pressure: 1.0f32
            ];
            if down {
                let _: () = msg_send![view, mouseDown: ev];
            } else {
                let _: () = msg_send![view, mouseUp: ev];
            }
        }
    }

    fn key(win: &AnyObject, view: *mut AnyObject, chars: &str, code: u16) {
        unsafe {
            let number: isize = msg_send![win, windowNumber];
            let nil: *mut AnyObject = std::ptr::null_mut();
            let s = ns_string(chars);
            let ev: *mut AnyObject = msg_send![
                cls("NSEvent"),
                keyEventWithType: 10usize,
                location: Point::default(),
                modifierFlags: 0usize,
                timestamp: 0.0f64,
                windowNumber: number,
                context: nil,
                characters: &*s,
                charactersIgnoringModifiers: &*s,
                isARepeat: Bool::NO,
                keyCode: code
            ];
            let _: () = msg_send![view, keyDown: ev];
        }
    }

    fn open(content: *mut AnyObject, state: &Arc<Mutex<State>>) -> PluginWindow {
        PluginWindow::open(RawParent::Cocoa { ns_view: content as usize }, (400, 300), 1.0, ui(state.clone())).expect("open")
    }

    fn click(win: &AnyObject, view: *mut AnyObject, x: f32, y: f32) {
        mouse(win, view, x, y, true);
        spin(0.05);
        mouse(win, view, x, y, false);
        spin(0.05);
    }

    pub fn click_and_type() {
        let (win, content) = host(400.0, 300.0);
        let state = Arc::new(Mutex::new(State::default()));
        let w = open(content, &state);
        assert!(spin_until(20, || st(&state).frames > 0), "the UI ran");
        spin_until(5, || w.frames_drawn() > 0);
        println!("  frames drawn: {}, renderer: {:?}", w.frames_drawn(), w.renderer_info());
        let kids = subviews(content);
        assert_eq!(kids.len(), 1, "one editor view");
        let view = kids[0];
        click(&win, view, BUTTON.center().x, BUTTON.center().y);
        assert!(spin_until(5, || st(&state).clicks == 1), "button clicked");
        click(&win, view, EDIT.center().x, EDIT.center().y);
        key(&win, view, "4", 0x15);
        key(&win, view, "2", 0x13);
        assert!(spin_until(5, || st(&state).text == "42"), "typed text, got {:?}", st(&state).text);
        drop(w);
        assert!(subviews(content).is_empty(), "view removed");
        unsafe {
            let _: () = msg_send![&*win, close];
        }
    }

    pub fn parent_resize() {
        let (win, content) = host(400.0, 300.0);
        let state = Arc::new(Mutex::new(State::default()));
        let w = open(content, &state);
        assert!(spin_until(20, || st(&state).frames > 0));
        unsafe {
            let _: () = msg_send![&*win, setContentSize: Size { w: 600.0, h: 450.0 }];
        }
        assert!(spin_until(5, || w.size() == (600, 450)), "view follows the parent: {:?}", w.size());
        drop(w);
        unsafe {
            let _: () = msg_send![&*win, close];
        }
    }

    pub fn two_windows() {
        let (win1, c1) = host(400.0, 300.0);
        let (win2, c2) = host(400.0, 300.0);
        let (s1, s2) = (Arc::new(Mutex::new(State::default())), Arc::new(Mutex::new(State::default())));
        let (w1, w2) = (open(c1, &s1), open(c2, &s2));
        assert!(spin_until(20, || st(&s1).frames > 0 && st(&s2).frames > 0));
        click(&win2, subviews(c2)[0], BUTTON.center().x, BUTTON.center().y);
        assert!(spin_until(5, || st(&s2).clicks == 1));
        assert_eq!(st(&s1).clicks, 0);
        drop(w1);
        click(&win2, subviews(c2)[0], BUTTON.center().x, BUTTON.center().y);
        assert!(spin_until(5, || st(&s2).clicks == 2));
        drop(w2);
        unsafe {
            let _: () = msg_send![&*win1, close];
            let _: () = msg_send![&*win2, close];
        }
    }

    pub fn open_close_20_times() {
        let (win, content) = host(400.0, 300.0);
        let state = Arc::new(Mutex::new(State::default()));
        for i in 0..20 {
            let before = st(&state).frames;
            let w = open(content, &state);
            assert!(spin_until(20, || st(&state).frames > before), "cycle {i} ran");
            if i % 2 == 0 {
                w.close()
            } else {
                drop(w)
            }
            assert!(subviews(content).is_empty(), "cycle {i} left a view");
        }
        unsafe {
            let _: () = msg_send![&*win, close];
        }
    }
}
