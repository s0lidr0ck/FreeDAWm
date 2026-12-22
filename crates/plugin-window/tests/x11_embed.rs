//! Opens editor windows inside plain X11 parent windows on an X server (an Xvfb this test starts
//! when `DISPLAY` is unset) and drives them with XTEST: clicks, a drag, typing, the clipboard, a
//! parent resize, pixel readback, two windows at once, 20 open/close cycles, the host-driven tick,
//! a resize request and a panicking UI.
//!
//! Needs an X server (or `Xvfb` on `PATH`) and a Vulkan or GL driver (Mesa's lavapipe/llvmpipe
//! is enough). Without either it says so and exits 0.
#![allow(unsafe_code)]

#[cfg(not(all(unix, not(target_vendor = "apple"))))]
fn main() {}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn main() {
    linux::main();
}

#[cfg(all(unix, not(target_vendor = "apple")))]
mod linux {
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use soundcraft_plugin_window::{Driver, PluginWindow, RawParent, WindowOptions, egui, request_resize};
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, ImageFormat, PropMode, SELECTION_NOTIFY_EVENT,
        SelectionNotifyEvent, WindowClass,
    };
    use x11rb::protocol::xtest::ConnectionExt as _;
    use x11rb::wrapper::ConnectionExt as _;
    use x11rb::xcb_ffi::XCBConnection;

    const BUTTON: egui::Rect = egui::Rect { min: egui::pos2(20.0, 20.0), max: egui::pos2(140.0, 60.0) };
    const SLIDER: egui::Rect = egui::Rect { min: egui::pos2(20.0, 90.0), max: egui::pos2(320.0, 120.0) };
    const EDIT: egui::Rect = egui::Rect { min: egui::pos2(20.0, 150.0), max: egui::pos2(220.0, 180.0) };
    const EDIT2: egui::Rect = egui::Rect { min: egui::pos2(20.0, 200.0), max: egui::pos2(220.0, 230.0) };
    const ASK: egui::Rect = egui::Rect { min: egui::pos2(240.0, 20.0), max: egui::pos2(340.0, 60.0) };

    #[derive(Default)]
    struct State {
        clicks: u32,
        slider: f32,
        text: String,
        text2: String,
        screen: egui::Vec2,
        frames: u64,
    }

    fn test_ui(state: Arc<Mutex<State>>) -> soundcraft_plugin_window::UiFn {
        Box::new(move |ui: &mut egui::Ui| {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.frames += 1;
            s.screen = ui.ctx().content_rect().size();
            if ui.put(BUTTON, egui::Button::new("Click")).clicked() {
                s.clicks += 1;
            }
            let mut v = s.slider;
            ui.put(SLIDER, egui::Slider::new(&mut v, 0.0..=1.0).show_value(false));
            s.slider = v;
            let mut t = std::mem::take(&mut s.text);
            ui.put(EDIT, egui::TextEdit::singleline(&mut t));
            s.text = t;
            let mut t2 = std::mem::take(&mut s.text2);
            ui.put(EDIT2, egui::TextEdit::singleline(&mut t2));
            s.text2 = t2;
            if ui.put(ASK, egui::Button::new("Bigger")).clicked() {
                request_resize(ui.ctx(), (600, 450));
            }
        })
    }

    struct X {
        conn: XCBConnection,
        root: u32,
        min_keycode: u8,
        per: u8,
        syms: Vec<u32>,
    }

    impl X {
        fn connect() -> X {
            let (conn, screen) = XCBConnection::connect(None).expect("X connection");
            let s = &conn.setup().roots[screen];
            let root = s.root;
            let (lo, hi) = (conn.setup().min_keycode, conn.setup().max_keycode);
            let map = conn.get_keyboard_mapping(lo, hi - lo + 1).unwrap().reply().unwrap();
            X { conn, root, min_keycode: lo, per: map.keysyms_per_keycode, syms: map.keysyms }
        }

        fn parent(&self, x: i16, y: i16, w: u16, h: u16) -> u32 {
            let id = self.conn.generate_id().unwrap();
            self.conn
                .create_window(
                    x11rb::COPY_DEPTH_FROM_PARENT,
                    id,
                    self.root,
                    x,
                    y,
                    w,
                    h,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    x11rb::COPY_FROM_PARENT,
                    &CreateWindowAux::new().background_pixel(0x00ff_00ff).event_mask(EventMask::STRUCTURE_NOTIFY),
                )
                .unwrap()
                .check()
                .unwrap();
            self.conn.map_window(id).unwrap();
            self.conn.flush().unwrap();
            id
        }

        fn children(&self, w: u32) -> Vec<u32> {
            self.conn.query_tree(w).unwrap().reply().unwrap().children
        }

        fn origin(&self, w: u32) -> (i16, i16) {
            let r = self.conn.translate_coordinates(w, self.root, 0, 0).unwrap().reply().unwrap();
            (r.dst_x, r.dst_y)
        }

        fn geometry(&self, w: u32) -> (u16, u16) {
            let g = self.conn.get_geometry(w).unwrap().reply().unwrap();
            (g.width, g.height)
        }

        fn motion(&self, x: i16, y: i16) {
            self.conn.xtest_fake_input(6, 0, 0, self.root, x, y, 0).unwrap();
            self.conn.flush().unwrap();
        }

        fn button(&self, pressed: bool) {
            self.conn.xtest_fake_input(if pressed { 4 } else { 5 }, 1, 0, self.root, 0, 0, 0).unwrap();
            self.conn.flush().unwrap();
        }

        fn key(&self, code: u8, pressed: bool) {
            self.conn.xtest_fake_input(if pressed { 2 } else { 3 }, code, 0, self.root, 0, 0, 0).unwrap();
            self.conn.flush().unwrap();
        }

        fn keycode(&self, sym: u32) -> u8 {
            let per = self.per as usize;
            let i = self.syms.iter().position(|s| *s == sym).expect("keysym on the keyboard");
            self.min_keycode + (i / per) as u8
        }

        fn tap(&self, sym: u32) {
            let c = self.keycode(sym);
            self.key(c, true);
            pause(15);
            self.key(c, false);
            pause(15);
        }

        fn chord(&self, modifier: u32, sym: u32) {
            let m = self.keycode(modifier);
            self.key(m, true);
            pause(15);
            self.tap(sym);
            self.key(m, false);
            pause(15);
        }

        /// Click at window-relative (x, y) of window `w`.
        fn click(&self, w: u32, x: f32, y: f32) {
            let (ox, oy) = self.origin(w);
            self.motion(ox + x as i16, oy + y as i16);
            pause(40);
            self.button(true);
            pause(40);
            self.button(false);
            pause(40);
        }
    }

    fn pause(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn wait(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(secs) {
            if ok() {
                return;
            }
            pause(10);
        }
        panic!("timed out waiting for: {what}");
    }

    fn st(s: &Arc<Mutex<State>>) -> std::sync::MutexGuard<'_, State> {
        s.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn rss_kb() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()))
            .unwrap_or(0)
    }

    fn start_xvfb() -> Option<Child> {
        for n in 80..100 {
            if std::path::Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() || std::path::Path::new(&format!("/tmp/.X{n}-lock")).exists() {
                continue;
            }
            let child = Command::new("Xvfb")
                .args([format!(":{n}"), "-screen".into(), "0".into(), "1280x1024x24".into(), "-nolisten".into(), "tcp".into()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(10) {
                if std::path::Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() {
                    // SAFETY: single-threaded here (harness = false, before any window or thread).
                    unsafe { std::env::set_var("DISPLAY", format!(":{n}")) };
                    pause(200);
                    return Some(child);
                }
                pause(50);
            }
            return None;
        }
        None
    }

    pub fn main() {
        let mut xvfb = None;
        if std::env::var_os("DISPLAY").is_none() {
            xvfb = start_xvfb();
            if xvfb.is_none() {
                println!("x11_embed: no DISPLAY and no Xvfb on PATH: nothing to test here (install xvfb)");
                return;
            }
        }
        let tests: &[(&str, fn(&X))] = &[
            ("click_drag_type_resize_pixels", click_drag_type_resize_pixels),
            ("clipboard_from_another_client", clipboard_from_another_client),
            ("host_set_size_and_resize_request", host_set_size_and_resize_request),
            ("two_windows_at_once", two_windows_at_once),
            ("host_driven_tick", host_driven_tick),
            ("panicking_ui_is_contained", panicking_ui_is_contained),
            ("open_close_20_times", open_close_20_times),
            ("bad_parent_is_an_error", bad_parent_is_an_error),
        ];
        let x = X::connect();
        let mut failed = 0;
        for (name, f) in tests {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&x)));
            match r {
                Ok(()) => println!("test {name} ... ok"),
                Err(_) => {
                    println!("test {name} ... FAILED");
                    failed += 1;
                }
            }
        }
        if let Some(mut c) = xvfb {
            let _ = c.kill();
            let _ = c.wait();
        }
        println!("x11_embed: {} passed, {failed} failed", tests.len() - failed);
        if failed > 0 {
            std::process::exit(1);
        }
    }

    fn open(parent: u32, size: (u32, u32), driver: Driver, state: &Arc<Mutex<State>>) -> PluginWindow {
        PluginWindow::open_with(RawParent::X11 { window: parent }, WindowOptions { size, driver, ..Default::default() }, test_ui(state.clone()))
            .expect("open")
    }

    fn click_drag_type_resize_pixels(x: &X) {
        let parent = x.parent(0, 0, 400, 300);
        let state = Arc::new(Mutex::new(State::default()));
        let w = open(parent, (400, 300), Driver::Internal, &state);
        wait("first frame", 20, || w.frames_drawn() > 0);
        println!("  renderer: {}", w.renderer_info());
        let kids = x.children(parent);
        assert_eq!(kids.len(), 1, "one child window in the parent");
        let child = kids[0];
        assert_eq!(x.geometry(child), (400, 300));

        // Click the button.
        x.click(child, BUTTON.center().x, BUTTON.center().y);
        wait("button click", 5, || st(&state).clicks == 1);

        // Drag the slider from its left end to past its right end.
        let (ox, oy) = x.origin(child);
        let y = oy + SLIDER.center().y as i16;
        x.motion(ox + SLIDER.min.x as i16 + 4, y);
        pause(40);
        x.button(true);
        for i in 0..=20 {
            x.motion(ox + SLIDER.min.x as i16 + 4 + i * 16, y);
            pause(15);
        }
        x.button(false);
        wait("slider dragged to the top", 5, || st(&state).slider > 0.95);

        // Type a value into the text field (focus by click, Shift for the colon-free text).
        x.click(child, EDIT.center().x, EDIT.center().y);
        pause(100);
        for sym in [0x30u32, 0x2e, 0x37, 0x35] {
            x.tap(sym); // "0.75"
        }
        x.tap(0xff08); // BackSpace
        x.chord(0xffe1, 0x61); // Shift+a → "A"
        wait("typed text", 5, || st(&state).text == "0.7A");

        // Copy it (select all, Ctrl+C) and paste into the second field (we own the clipboard).
        x.chord(0xffe3, 0x61);
        x.chord(0xffe3, 0x63);
        pause(100);
        let clipboard = x.conn.intern_atom(false, b"CLIPBOARD").unwrap().reply().unwrap().atom;
        wait("clipboard owned by the editor", 5, || x.conn.get_selection_owner(clipboard).unwrap().reply().unwrap().owner == child);
        x.click(child, EDIT2.center().x, EDIT2.center().y);
        pause(100);
        x.chord(0xffe3, 0x76);
        wait("pasted text", 5, || st(&state).text2 == "0.7A");

        // Pixels: the parent is magenta; the editor drew over it, and the button differs from the
        // background.
        pause(100);
        let img = x.conn.get_image(ImageFormat::Z_PIXMAP, child, 0, 0, 400, 300, !0).unwrap().reply().unwrap();
        let px = |px: u32, py: u32| -> u32 {
            let i = ((py * 400 + px) * 4) as usize;
            u32::from_le_bytes([img.data[i], img.data[i + 1], img.data[i + 2], 0])
        };
        let distinct: std::collections::HashSet<u32> =
            (0..300).step_by(3).flat_map(|py| (0..400).step_by(3).map(move |pxx| (pxx, py))).map(|(a, b)| px(a, b)).collect();
        assert!(distinct.len() > 8, "a drawn UI has many colours, got {}", distinct.len());
        assert!(!distinct.contains(&0x00ff_00ff) || distinct.len() > 8);
        assert_ne!(px(390, 290), 0x00ff_00ff, "the parent's magenta is covered");
        assert_ne!(px(BUTTON.min.x as u32 + 3, BUTTON.center().y as u32), px(390, 290), "the button is visible");
        println!("  {} distinct colours in the window", distinct.len());

        // Resize the parent: the child follows and egui sees the new size.
        x.conn.configure_window(parent, &ConfigureWindowAux::new().width(520).height(360)).unwrap();
        x.conn.flush().unwrap();
        wait("child follows parent", 5, || w.size() == (520, 360) && x.geometry(child) == (520, 360));
        wait("ui sees new size", 5, || (st(&state).screen - egui::vec2(520.0, 360.0)).length() < 1.0);
        w.close();
        assert!(x.children(parent).is_empty(), "the child window is gone after close");
        x.conn.destroy_window(parent).unwrap();
        x.conn.flush().unwrap();
    }

    fn clipboard_from_another_client(x: &X) {
        let parent = x.parent(0, 0, 400, 300);
        let state = Arc::new(Mutex::new(State::default()));
        let w = open(parent, (400, 300), Driver::Internal, &state);
        wait("first frame", 20, || w.frames_drawn() > 0);
        let child = x.children(parent)[0];
        // This test client owns CLIPBOARD (on its parent window) with "4.25".
        let clipboard = x.conn.intern_atom(false, b"CLIPBOARD").unwrap().reply().unwrap().atom;
        let utf8 = x.conn.intern_atom(false, b"UTF8_STRING").unwrap().reply().unwrap().atom;
        x.conn.set_selection_owner(parent, clipboard, x11rb::CURRENT_TIME).unwrap();
        x.conn.flush().unwrap();
        x.click(child, EDIT.center().x, EDIT.center().y);
        pause(100);
        let ctrl = x.keycode(0xffe3);
        x.key(ctrl, true);
        pause(15);
        x.tap(0x76);
        x.key(ctrl, false);
        // Serve the editor's request.
        let t = Instant::now();
        let mut served = false;
        while t.elapsed() < Duration::from_secs(5) && !served {
            while let Ok(Some(ev)) = x.conn.poll_for_event() {
                if let Event::SelectionRequest(e) = ev {
                    assert_eq!(e.target, utf8);
                    x.conn.change_property8(PropMode::REPLACE, e.requestor, e.property, utf8, b"4.25").unwrap();
                    let n = SelectionNotifyEvent {
                        response_type: SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: e.time,
                        requestor: e.requestor,
                        selection: e.selection,
                        target: e.target,
                        property: e.property,
                    };
                    x.conn.send_event(false, e.requestor, EventMask::NO_EVENT, n).unwrap();
                    x.conn.flush().unwrap();
                    served = true;
                }
            }
            pause(5);
        }
        assert!(served, "the editor asked for the clipboard");
        wait("pasted from another client", 5, || st(&state).text == "4.25");
        x.conn.set_selection_owner(x11rb::NONE, clipboard, x11rb::CURRENT_TIME).unwrap();
        drop(w);
        let _ = AtomEnum::NONE;
        x.conn.destroy_window(parent).unwrap();
        x.conn.flush().unwrap();
    }

    fn host_set_size_and_resize_request(x: &X) {
        let parent = x.parent(0, 0, 400, 300);
        let state = Arc::new(Mutex::new(State::default()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let r2 = requests.clone();
        let w = PluginWindow::open_with(
            RawParent::X11 { window: parent },
            WindowOptions {
                size: (400, 300),
                follow_parent: false,
                on_resize_request: Some(Box::new(move |w, h| r2.lock().unwrap().push((w, h)))),
                ..Default::default()
            },
            test_ui(state.clone()),
        )
        .unwrap();
        wait("first frame", 20, || w.frames_drawn() > 0);
        let child = x.children(parent)[0];
        // The host sets a size (onSize / set_size).
        w.set_size(300, 200);
        wait("child resized by set_size", 5, || x.geometry(child) == (300, 200));
        assert_eq!(w.size(), (300, 200));
        // Scale 2: egui's points halve.
        w.set_scale(2.0);
        wait("ui at scale 2", 5, || (st(&state).screen - egui::vec2(150.0, 100.0)).length() < 1.0);
        w.set_scale(1.0);
        wait("ui at scale 1", 5, || (st(&state).screen - egui::vec2(300.0, 200.0)).length() < 1.0);
        // The UI asks to grow.
        x.click(child, ASK.center().x, ASK.center().y);
        wait("resize request delivered", 5, || requests.lock().unwrap().as_slice() == [(600, 450)]);
        w.close();
        x.conn.destroy_window(parent).unwrap();
        x.conn.flush().unwrap();
    }

    fn two_windows_at_once(x: &X) {
        let p1 = x.parent(0, 0, 400, 300);
        let p2 = x.parent(500, 0, 400, 300);
        let s1 = Arc::new(Mutex::new(State::default()));
        let s2 = Arc::new(Mutex::new(State::default()));
        let w1 = open(p1, (400, 300), Driver::Internal, &s1);
        let w2 = open(p2, (400, 300), Driver::Internal, &s2);
        wait("both draw", 20, || w1.frames_drawn() > 0 && w2.frames_drawn() > 0);
        let c2 = x.children(p2)[0];
        x.click(c2, BUTTON.center().x, BUTTON.center().y);
        wait("second window clicked", 5, || st(&s2).clicks == 1);
        assert_eq!(st(&s1).clicks, 0, "the first window saw nothing");
        let c1 = x.children(p1)[0];
        x.click(c1, BUTTON.center().x, BUTTON.center().y);
        x.click(c1, BUTTON.center().x, BUTTON.center().y);
        wait("first window clicked twice", 5, || st(&s1).clicks == 2);
        assert_eq!(st(&s2).clicks, 1);
        drop(w1);
        // The second keeps working after the first closed.
        x.click(c2, BUTTON.center().x, BUTTON.center().y);
        wait("second window still alive", 5, || st(&s2).clicks == 2);
        drop(w2);
        x.conn.destroy_window(p1).unwrap();
        x.conn.destroy_window(p2).unwrap();
        x.conn.flush().unwrap();
    }

    fn host_driven_tick(x: &X) {
        let parent = x.parent(0, 0, 400, 300);
        let state = Arc::new(Mutex::new(State::default()));
        let w = open(parent, (400, 300), Driver::Host, &state);
        assert!(w.event_fd().is_some_and(|fd| fd >= 0));
        pause(200);
        assert_eq!(w.frames_drawn(), 0, "nothing runs until the host ticks");
        let t = Instant::now();
        while w.frames_drawn() == 0 && t.elapsed() < Duration::from_secs(20) {
            w.tick();
            pause(10);
        }
        assert!(w.frames_drawn() > 0);
        let child = x.children(parent)[0];
        let (ox, oy) = x.origin(child);
        x.motion(ox + BUTTON.center().x as i16, oy + BUTTON.center().y as i16);
        x.button(true);
        x.button(false);
        let t = Instant::now();
        while st(&state).clicks == 0 && t.elapsed() < Duration::from_secs(5) {
            w.tick();
            pause(10);
        }
        assert_eq!(st(&state).clicks, 1, "click handled from host ticks");
        // Idle: no input, no animation → no new frames.
        for _ in 0..20 {
            w.tick();
            pause(5);
        }
        let f = w.frames_drawn();
        for _ in 0..20 {
            w.tick();
            pause(5);
        }
        assert_eq!(w.frames_drawn(), f, "an idle editor draws nothing");
        w.request_repaint();
        w.tick();
        assert_eq!(w.frames_drawn(), f + 1, "request_repaint draws one frame");
        drop(w);
        x.conn.destroy_window(parent).unwrap();
        x.conn.flush().unwrap();
    }

    fn panicking_ui_is_contained(x: &X) {
        let parent = x.parent(0, 0, 300, 200);
        let w = PluginWindow::open(
            RawParent::X11 { window: parent },
            (300, 200),
            1.0,
            Box::new(|ui: &mut egui::Ui| {
                if ui.ctx().cumulative_pass_nr() > 1 {
                    panic!("editor bug");
                }
                ui.label("ok");
            }),
        )
        .unwrap();
        wait("frames continue after the panic", 20, || w.frames_drawn() >= 3);
        drop(w);
        x.conn.destroy_window(parent).unwrap();
        x.conn.flush().unwrap();
    }

    fn open_close_20_times(x: &X) {
        let parent = x.parent(0, 0, 400, 300);
        let state = Arc::new(Mutex::new(State::default()));
        // Warm up (driver caches) before measuring.
        for _ in 0..2 {
            let w = open(parent, (400, 300), Driver::Internal, &state);
            wait("frame", 20, || w.frames_drawn() > 0);
        }
        let cycles: usize = std::env::var("PLUGIN_WINDOW_CYCLES").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
        let before = rss_kb();
        for i in 0..cycles {
            let w = open(parent, (400, 300), if i % 2 == 0 { Driver::Internal } else { Driver::Host }, &state);
            let t = Instant::now();
            while w.frames_drawn() == 0 && t.elapsed() < Duration::from_secs(20) {
                w.tick();
                pause(5);
            }
            assert!(w.frames_drawn() > 0, "cycle {i} drew");
            assert_eq!(x.children(parent).len(), 1);
            if i % 3 == 0 {
                w.close();
            } else {
                drop(w);
            }
            assert!(x.children(parent).is_empty(), "cycle {i} left no window behind");
            if i % 20 == 19 {
                println!("  after {} cycles: RSS {} kB", i + 1, rss_kb());
            }
        }
        let after = rss_kb();
        println!("  RSS {before} kB → {after} kB over {cycles} cycles");
        assert!(
            after < before + 60_000 + 2_000 * (cycles as u64).saturating_sub(20),
            "memory grew by {} kB over {cycles} open/close cycles",
            after.saturating_sub(before)
        );
        x.conn.destroy_window(parent).unwrap();
        x.conn.flush().unwrap();
    }

    fn bad_parent_is_an_error(_x: &X) {
        let r = PluginWindow::open(RawParent::X11 { window: 0x7fff_fff0 }, (100, 100), 1.0, Box::new(|_ui: &mut egui::Ui| {}));
        assert!(r.is_err());
        let r = PluginWindow::open(RawParent::Win32 { hwnd: 1 }, (100, 100), 1.0, Box::new(|_ui: &mut egui::Ui| {}));
        assert!(r.is_err());
    }
}
