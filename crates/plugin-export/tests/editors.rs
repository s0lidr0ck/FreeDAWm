//! The plug-ins' own editors, opened by FreeDAWm's own VST3 host and CLAP host in X11 parent
//! windows on an X server (an Xvfb this test starts when `DISPLAY` is unset), driven with XTEST:
//!
//! - every pilot plug-in's editor opens in both hosts at the size the editor asks for and draws
//!   (a picture read back from the host window), the same picture in both formats;
//! - a drag on a dial reaches the host as gesture begin, values, end, and the audio that follows
//!   is bit-identical to the `soundcraft_dsp` engine run with the dial's new value;
//! - a host-side parameter change (automation) redraws the dial, and changing it back restores
//!   the picture;
//! - 20 open/close cycles in each host, two editors open at once, and the plug-ins without an
//!   editor offer none (the host's generic editor);
//! - the six instruments open their FreeDAWm windows in both hosts; a drag on a control reaches
//!   the host as one gesture and the notes that follow play bit-identical to the engine with the
//!   new value; a state that names sample files (Lift's sample, a Juke pad, Pantry's notes,
//!   Cicada's wavetable) loads them again, and the instrument then plays bit-identical to the
//!   engine given the same samples.
//!
//! Needs an X server (or `Xvfb` on `PATH`) and a Vulkan or GL driver (Mesa's lavapipe/llvmpipe
//! is enough). Without an X server it says so and exits 0.
#![allow(unsafe_code)]

mod common;

#[cfg(not(all(unix, not(target_vendor = "apple"))))]
fn main() {}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn main() {
    linux::main();
}

#[cfg(all(unix, not(target_vendor = "apple")))]
mod linux {
    use super::common::*;
    use soundcraft_dsp::{EditGesture, Plugin, PluginEditor};
    use soundcraft_plugin_export::{EXPORTS, Export, editor};
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConfigureWindowAux, ConnectionExt as _};
    use x11rb::protocol::xtest::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    #[derive(Clone, Copy, Debug)]
    enum Host {
        Vst3,
        Clap,
    }

    impl Host {
        fn name(self) -> &'static str {
            match self {
                Host::Vst3 => "VST3",
                Host::Clap => "CLAP",
            }
        }
    }

    struct X {
        conn: RustConnection,
        root: u32,
    }

    impl X {
        fn connect() -> X {
            let (conn, screen) = x11rb::connect(None).expect("X connection");
            let root = conn.setup().roots[screen].root;
            X { conn, root }
        }

        fn sync(&self) {
            let _ = self.conn.get_input_focus().map(|c| c.reply());
        }

        fn motion(&self, x: i16, y: i16) {
            self.conn.xtest_fake_input(6, 0, 0, self.root, x, y, 0).expect("motion");
            self.sync();
        }

        fn button(&self, pressed: bool) {
            self.conn.xtest_fake_input(if pressed { 4 } else { 5 }, 1, 0, self.root, 0, 0, 0).expect("button");
            self.sync();
        }

        fn name(&self, w: u32) -> String {
            self.conn
                .get_property(false, w, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| String::from_utf8_lossy(&r.value).into_owned())
                .unwrap_or_default()
        }

        /// The host's top-level editor windows titled `title`, bottom to top.
        fn editor_windows(&self, title: &str) -> Vec<u32> {
            let Ok(tree) = self.conn.query_tree(self.root).expect("query_tree").reply() else { return Vec::new() };
            tree.children.into_iter().filter(|&w| self.name(w) == title).collect()
        }

        fn origin(&self, w: u32) -> (i16, i16) {
            let r = self.conn.translate_coordinates(w, self.root, 0, 0).expect("translate").reply().expect("translate reply");
            (r.dst_x, r.dst_y)
        }

        fn move_to(&self, w: u32, x: i32, y: i32) {
            self.conn.configure_window(w, &ConfigureWindowAux::new().x(x).y(y)).expect("move");
            self.sync();
        }
    }

    fn pause(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    /// Whether display `:n` is in use: its lock names a running process (a lock left by a server
    /// that died is stale, and Xvfb takes the display over).
    fn display_in_use(n: u32) -> bool {
        std::fs::read_to_string(format!("/tmp/.X{n}-lock"))
            .ok()
            .and_then(|pid| pid.trim().parse::<u32>().ok())
            .is_some_and(|pid| std::path::Path::new(&format!("/proc/{pid}")).exists())
    }

    /// An Xvfb server on a free display (`DISPLAY` set to it); `None` when Xvfb is not
    /// installed. One that is installed but does not start fails the run.
    fn start_xvfb() -> Option<Child> {
        for n in 70..200 {
            if display_in_use(n) {
                continue;
            }
            let child = Command::new("Xvfb")
                .args([format!(":{n}"), "-screen".into(), "0".into(), "2560x1440x24".into(), "-nolisten".into(), "tcp".into()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(10) {
                // Ready: the lock is this server's and its socket is there.
                let ours = std::fs::read_to_string(format!("/tmp/.X{n}-lock")).ok().and_then(|p| p.trim().parse::<u32>().ok()) == Some(child.id());
                if ours && std::path::Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() {
                    // SAFETY: single-threaded here (harness = false, before any window or thread).
                    unsafe { std::env::set_var("DISPLAY", format!(":{n}")) };
                    pause(200);
                    return Some(child);
                }
                pause(50);
            }
            panic!("editors: Xvfb did not start on :{n}");
        }
        panic!("editors: no free X display for Xvfb");
    }

    fn installed() -> &'static (PathBuf, PathBuf) {
        static DIRS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
        DIRS.get_or_init(|| {
            let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("plugin-export-editors-{}", std::process::id()));
            let (v, c) = install(&built_binary(), &root, "FreeDAWm FireStation");
            assert_eq!(soundcraft_vst3_host::add_search_dir(&v), EXPORTS.len(), "VST3 classes in the bundle");
            assert_eq!(soundcraft_clap_host::add_search_dir(&c), EXPORTS.len(), "CLAP descriptors in the bundle");
            (v, c)
        })
    }

    fn export(id: &str) -> &'static Export {
        EXPORTS.iter().find(|e| e.id == id).unwrap_or_else(|| panic!("no export {id}"))
    }

    fn host_plugin(h: Host, e: &Export) -> Box<dyn Plugin> {
        installed();
        let mut p = match h {
            Host::Vst3 => soundcraft_vst3_host::create(&vst3_id(e)),
            Host::Clap => soundcraft_clap_host::create(&clap_id(e)),
        }
        .unwrap_or_else(|| panic!("{} does not instantiate", e.id));
        if let Some(state) = engine_state(e) {
            let shared = soundcraft_plugin_export::export(e.id).and_then(soundcraft_plugin_export::core::Shared::new).expect("shared");
            shared.set_engine_state(state);
            assert!(p.load_state(&shared.save_state(&shared.engine_state())), "{}: state refused", e.id);
        }
        p.prepare(RATE, BLOCK, 2);
        p
    }

    /// The engine's own state a plug-in starts from here: CopyQ matches a bright target (with
    /// none it passes its input through, whatever its controls say).
    fn engine_state(e: &Export) -> Option<Vec<u8>> {
        use soundcraft_dsp::plugins::fs::copyq::profile::{CopyQState, Profile};
        (e.id == "fs_copyq")
            .then(|| CopyQState { targets: vec![(1.0, Profile::tilt("Bright", 6.0))], source: Some(Profile::tilt("Flat", 0.0)) }.write())
    }

    /// The engine as the plug-in runs it, from the same state as [`host_plugin`].
    fn with_state(e: &Export, params: &[(&'static str, f32)]) -> Box<dyn Plugin> {
        reference_with_state(e, 2, params, &engine_state(e).unwrap_or_default())
    }

    /// Services the editor (the host's per-frame `idle`) for `ms`.
    fn pump(ed: &mut dyn PluginEditor, ms: u64) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(ms) {
            let _ = ed.idle();
            pause(8);
        }
    }

    type Picture = (u32, u32, Vec<u8>);

    /// How many different colours a picture has (sampled): a drawn editor has many, a blank or
    /// cleared window one or two.
    fn colours(p: &Picture) -> usize {
        p.2.chunks_exact(4).step_by(7).map(|c| (c[0], c[1], c[2])).collect::<HashSet<_>>().len()
    }

    /// Pumps until the editor's picture shows a drawn editor, and returns it.
    fn drawn(ed: &mut dyn PluginEditor, what: &str) -> Picture {
        let t = Instant::now();
        loop {
            pump(ed, 50);
            if let Some(mut p) = ed.capture().filter(|p| colours(p) >= 24) {
                // Settled: the picture unchanged for 1.5 s (fonts, first layout, displays an
                // editor works out on a worker thread, such as Sat's harmonics, and a busy
                // machine that draws late). An editor that never holds still (a running
                // animation) gives its picture after a while.
                let since = Instant::now();
                let mut still = Instant::now();
                loop {
                    pump(ed, 150);
                    let Some(q) = ed.capture() else { return p };
                    if q != p {
                        still = Instant::now();
                        p = q;
                    } else if still.elapsed() >= Duration::from_millis(1500) {
                        return p;
                    }
                    if since.elapsed() > Duration::from_secs(20) {
                        return p;
                    }
                }
            }
            assert!(t.elapsed() < Duration::from_secs(30), "{what}: the editor never drew");
        }
    }

    /// Share of pixels that differ (any channel by more than 2) in the square of half-size `r`
    /// around `(cx, cy)`.
    fn differ(a: &Picture, b: &Picture, cx: i32, cy: i32, r: i32) -> f64 {
        assert_eq!((a.0, a.1), (b.0, b.1), "picture sizes");
        let (w, h) = (a.0 as i32, a.1 as i32);
        let (mut n, mut d) = (0usize, 0usize);
        for y in (cy - r).max(0)..(cy + r).min(h) {
            for x in (cx - r).max(0)..(cx + r).min(w) {
                let i = ((y * w + x) * 4) as usize;
                n += 1;
                if (0..3).any(|k| a.2[i + k].abs_diff(b.2[i + k]) > 2) {
                    d += 1;
                }
            }
        }
        d as f64 / n.max(1) as f64
    }

    /// The square around the pixels that differ between two pictures (centre and half-size).
    fn changed_box(a: &Picture, b: &Picture) -> Option<(i32, i32, i32)> {
        let w = a.0 as usize;
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for (i, (p, q)) in a.2.chunks_exact(4).zip(b.2.chunks_exact(4)).enumerate() {
            if (0..3).any(|k| p[k].abs_diff(q[k]) > 2) {
                let (x, y) = (i % w, i / w);
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
        }
        (x0 <= x1).then(|| (((x0 + x1) / 2) as i32, ((y0 + y1) / 2) as i32, ((x1 - x0).max(y1 - y0) / 2 + 4) as i32))
    }

    /// The editor's size in host pixels, as the editor itself asks for it.
    fn expected_size(e: &Export) -> (u32, u32) {
        editor::default_size(e.id, 1.0).expect("an editor")
    }

    /// The window of the editor just opened (the newest titled with the plug-in's name).
    fn window(x: &X, e: &Export) -> u32 {
        let t = Instant::now();
        loop {
            if let Some(&w) = x.editor_windows(e.name).last() {
                return w;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "{}: no editor window", e.id);
            pause(20);
        }
    }

    /// A drag up from `at` (window coordinates): press, eight steps of 5 px with the editor
    /// serviced between them, release.
    /// Whether a plug-in's editor is driven by horizontal drags here: CleanQ's one continuous
    /// control at its defaults is the top bar's Out slider (its graph has no band yet).
    fn horizontal(e: &Export) -> bool {
        e.id == "fs_cleanq"
    }

    fn drag(x: &X, ed: &mut dyn PluginEditor, win: u32, at: (i32, i32), sideways: bool) {
        let (ox, oy) = x.origin(win);
        let (px, py) = (i32::from(ox) + at.0, i32::from(oy) + at.1);
        x.motion(px as i16, py as i16);
        pump(ed, 60);
        x.button(true);
        pump(ed, 60);
        for k in 1..=8 {
            let (mx, my) = if sideways { (px + 5 * k, py) } else { (px, py - 5 * k) };
            x.motion(mx as i16, my as i16);
            pump(ed, 40);
        }
        x.button(false);
        pump(ed, 60);
        // Away from the editor, so no hover highlight stays in the pictures.
        x.motion(4, 4);
        pump(ed, 120);
    }

    /// A drag's gestures, checked: one parameter, begin, at least two values, end, in order.
    /// Returns its SoundCraft id (the host's id) and its last value.
    fn one_gesture(g: &[EditGesture]) -> Option<(String, f32)> {
        let EditGesture::Begin(id) = g.first()? else { return None };
        let values: Vec<f32> = g.iter().filter_map(|s| if let EditGesture::Perform(p, v) = s { (p == id).then_some(*v) } else { None }).collect();
        let end = g.iter().position(|s| *s == EditGesture::End(id.clone()))?;
        let last_value = g.iter().rposition(|s| matches!(s, EditGesture::Perform(p, _) if p == id))?;
        (values.len() >= 2 && end > last_value && g.iter().all(|s| !matches!(s, EditGesture::Begin(p) | EditGesture::End(p) if p != id)))
            .then(|| (id.clone(), *values.last().unwrap_or(&f32::NAN)))
    }

    /// The `soundcraft_dsp` id of a host parameter id.
    fn dsp_param(e: &Export, host_id: &str) -> &'static str {
        let info = soundcraft_dsp::plugin_info(e.id).expect("info");
        info.params.iter().find(|p| host_param(p.id) == host_id).map(|p| p.id).unwrap_or_else(|| panic!("{}: no parameter {host_id}", e.id))
    }

    /// The meters: their output is their input, whatever their controls say; their editors are
    /// displays (checked by [`meter_in_host`]).
    const METERS: [&str; 4] = ["spectrum", "loudness", "phase_meter", "tuner"];

    /// Where the dials are, per plug-in (window coordinates), found once with the VST3 host by
    /// the same scan the standalone editor test uses: the first spot a drag begins, moves and
    /// ends one parameter's edit.
    fn find_dial(x: &X, e: &Export) -> (i32, i32) {
        let (w, h) = expected_size(e);
        let grid = [0.35f32, 0.45, 0.55, 0.65, 0.75, 0.85, 0.25].into_iter().flat_map(|fy| {
            [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9].into_iter().map(move |fx| ((w as f32 * fx) as i32, (h as f32 * fy) as i32))
        });
        // The top bar (20 host px down, scaled like the editor): finer steps, for its sliders.
        let scale = h as f32 / editor::default_size(e.id, 1.0).map_or(h as f32, |s| s.1 as f32);
        let bar = (1..40).map(|k| ((w as f32 * k as f32 / 40.0) as i32, (20.0 * scale) as i32));
        for at in grid.chain(bar) {
            {
                let mut p = host_plugin(Host::Vst3, e);
                let mut ed = p.editor().expect("editor");
                ed.open().expect("open");
                drawn(ed.as_mut(), e.id);
                let win = window(x, e);
                drag(x, ed.as_mut(), win, at, horizontal(e));
                let g = ed.take_gestures();
                ed.close();
                // A dial whose new value is audible on the test signal (some act only in a mode
                // the defaults leave off, like Comp's crossovers).
                if let Some((host_id, v)) = one_gesture(&g) {
                    let param = dsp_param(e, &host_id);
                    let input = signal(FRAMES / 8);
                    let mut a = with_state(e, &[(param, v)]);
                    let mut b = with_state(e, &[]);
                    if run_reference(a.as_mut(), false, &input, None, &[], &[]) != run_reference(b.as_mut(), false, &input, None, &[], &[]) {
                        return at;
                    }
                    eprintln!("{}: {param} at {at:?} is not audible with the defaults; looking on", e.id);
                }
            }
        }
        panic!("{}: no drag found a dial", e.id);
    }

    /// Opens, drags, checks audio and automation for one plug-in in one host. Returns the first
    /// settled picture (for the cross-format comparison).
    fn editor_in_host(x: &X, h: Host, e: &Export, at: (i32, i32)) -> Picture {
        let what = format!("{} via {}", e.id, h.name());
        let mut p = host_plugin(h, e);
        // One silent block first: the host sends its initial values with it (as it does after
        // every activation), so the editor's edit below is the newest value either way.
        p.set_transport(&transport());
        p.process(&mut vec![vec![0.0f32; BLOCK]; 2], BLOCK);
        let mut ed = p.editor().unwrap_or_else(|| panic!("{what}: no editor"));
        ed.open().unwrap_or_else(|err| panic!("{what}: open: {err}"));
        assert!(ed.is_open(), "{what}: not open");
        let first = drawn(ed.as_mut(), &what);
        assert_eq!((first.0, first.1), expected_size(e), "{what}: the window is the editor's size");
        let win = window(x, e);

        // A drag on the dial: nothing processed yet, so the engine starts from the new value.
        drag(x, ed.as_mut(), win, at, horizontal(e));
        let mut g = ed.take_gestures();
        let changed = drawn(ed.as_mut(), &what);
        // Where the picture changed: the dial, its value readout, or both (Sift's band controls
        // show their value away from the spot dragged).
        let (cx, cy, r) = if differ(&first, &changed, at.0, at.1, 40) > 0.002 {
            (at.0, at.1, 40)
        } else {
            changed_box(&first, &changed).unwrap_or_else(|| panic!("{what}: the drag changed nothing on screen ({g:?})"))
        };

        // The audio from here on, then the engine with the dial's value from the start.
        let input = signal(FRAMES / 8);
        let got = run_host(p.as_mut(), &input, None, &[], &[]);
        // CLAP reports the editor's gestures from `process` (the plug-in's output events).
        g.extend(ed.take_gestures());
        let (host_id, last) = one_gesture(&g).unwrap_or_else(|| panic!("{what}: no begin, values, end for one parameter: {g:?}"));
        let param = dsp_param(e, &host_id);
        // The engine: the same silent block, then the dial's value from the next block on.
        let padded: Vec<Vec<f32>> = input.iter().map(|c| [vec![0.0f32; BLOCK], c.clone()].concat()).collect();
        let tail = |o: Vec<Vec<f32>>| -> Vec<Vec<f32>> { o.into_iter().map(|c| c[BLOCK..].to_vec()).collect() };
        let mut want = with_state(e, &[]);
        let want = tail(run_reference(want.as_mut(), false, &padded, None, &[Change { at: BLOCK, param, value: last }], &[]));
        let mut plain = with_state(e, &[]);
        let plain = tail(run_reference(plain.as_mut(), false, &padded, None, &[], &[]));
        assert!(got != plain, "{what}: the drag on {param} changed nothing audible");
        assert!(got == want, "{what}: the audio is not bit-identical to the engine with {param} = {last}");
        eprintln!(
            "{what}: drag at {at:?} → {param} {} → {last}, audio bit-identical",
            soundcraft_dsp::plugin_info(e.id).and_then(|i| i.param(param)).map_or(f32::NAN, |p| p.default)
        );

        // Host automation: another value redraws the dial, the old one restores it.
        // Live displays (levels, spectra, holds) fed by the run above decay first: silence, a
        // second at a time, until the picture holds still.
        let quiet = |p: &mut dyn Plugin, ed: &mut dyn PluginEditor| {
            let mut last: Option<Picture> = None;
            for _ in 0..20 {
                let mut block = vec![vec![0.0f32; BLOCK]; 2];
                for _ in 0..(RATE as usize / BLOCK) {
                    p.set_transport(&transport());
                    p.process(&mut block, BLOCK);
                    block.iter_mut().for_each(|c| c.fill(0.0));
                }
                pump(ed, 400);
                let now = drawn(ed, "quiet");
                if last.as_ref() == Some(&now) {
                    return now;
                }
                last = Some(now);
            }
            last.unwrap_or_else(|| drawn(ed, "quiet"))
        };
        let settled = quiet(p.as_mut(), ed.as_mut());
        let info = soundcraft_dsp::plugin_info(e.id).expect("info");
        let pi = info.param(param).expect("param");
        let other = if (last - pi.min).abs() > (pi.max - last).abs() { pi.min } else { pi.max };
        assert!(p.set_param(&host_id, other), "{what}: set_param");
        let moved = quiet(p.as_mut(), ed.as_mut());
        assert!(differ(&settled, &moved, cx, cy, r) > 0.002, "{what}: automation of {param} to {other} did not redraw the dial");
        assert!(p.set_param(&host_id, last), "{what}: set_param back");
        let back = quiet(p.as_mut(), ed.as_mut());
        let d = differ(&settled, &back, cx, cy, r);
        assert!(d < 0.01, "{what}: setting {param} back did not restore the dial ({d})");

        ed.close();
        assert!(!ed.is_open(), "{what}: still open after close");
        pump(ed.as_mut(), 50);
        assert!(x.editor_windows(e.name).is_empty(), "{what}: the window outlived close");
        first
    }

    /// A meter's editor: it opens and draws, its display follows the audio the plug-in hears
    /// (the shared meters and analysis), and the audio passes through as the engine passes it.
    fn meter_in_host(x: &X, h: Host, e: &Export) -> Picture {
        let what = format!("{} via {}", e.id, h.name());
        let mut p = host_plugin(h, e);
        let mut ed = p.editor().unwrap_or_else(|| panic!("{what}: no editor"));
        ed.open().unwrap_or_else(|err| panic!("{what}: open: {err}"));
        let first = drawn(ed.as_mut(), &what);
        assert_eq!((first.0, first.1), expected_size(e), "{what}: the window is the editor's size");
        let input = signal(FRAMES / 2);
        let got = run_host(p.as_mut(), &input, None, &[], &[]);
        let mut want = with_state(e, &[]);
        assert!(got == run_reference(want.as_mut(), false, &input, None, &[], &[]), "{what}: the audio is not the engine's");
        pump(ed.as_mut(), 300);
        let live = drawn(ed.as_mut(), &what);
        let (w, hh) = (live.0 as i32, live.1 as i32);
        let d = differ(&first, &live, w / 2, hh / 2, w.max(hh));
        assert!(d > 0.002, "{what}: the display did not follow the audio ({d})");
        eprintln!("{what}: the display follows the audio ({:.1}% of the editor changed), audio as the engine's", d * 100.0);
        ed.close();
        pump(ed.as_mut(), 50);
        assert!(x.editor_windows(e.name).is_empty(), "{what}: the window outlived close");
        first
    }

    fn every_editor(x: &X) {
        // `EDITOR_TEST_ONLY=fs_sift,…` narrows the run (for debugging one editor).
        let only = std::env::var("EDITOR_TEST_ONLY").unwrap_or_default();
        for &id in editor::EDITORS.iter().filter(|id| only.is_empty() || only.split(',').any(|o| o == **id)) {
            let e = export(id);
            let (v, c) = if METERS.contains(&id) {
                (meter_in_host(x, Host::Vst3, e), meter_in_host(x, Host::Clap, e))
            } else {
                let at = find_dial(x, e);
                (editor_in_host(x, Host::Vst3, e, at), editor_in_host(x, Host::Clap, e, at))
            };
            let (w, h) = (v.0 as i32, v.1 as i32);
            let d = differ(&v, &c, w / 2, h / 2, w.max(h));
            if d >= 0.01 {
                // Both pictures, for a look (PPM files in the temp folder).
                for (name, p) in [("vst3", &v), ("clap", &c)] {
                    let mut out = format!("P6 {} {} 255\n", p.0, p.1).into_bytes();
                    out.extend(p.2.chunks_exact(4).flat_map(|px| [px[2], px[1], px[0]]));
                    let path = std::env::temp_dir().join(format!("editor-{id}-{name}.ppm"));
                    let _ = std::fs::write(&path, out);
                    eprintln!("{id}: wrote {}", path.display());
                }
            }
            assert!(d < 0.01, "{id}: the VST3 and CLAP editors draw differently ({d})");
        }
    }

    fn open_close_20_times(x: &X) {
        let e = export("fs_comp");
        for h in [Host::Vst3, Host::Clap] {
            let mut p = host_plugin(h, e);
            for i in 0..20 {
                let mut ed = p.editor().expect("editor");
                ed.open().unwrap_or_else(|err| panic!("{} cycle {i}: {err}", h.name()));
                drawn(ed.as_mut(), &format!("{} cycle {i}", h.name()));
                ed.close();
                assert!(!ed.is_open());
                pump(ed.as_mut(), 20);
            }
            assert!(x.editor_windows(e.name).is_empty(), "{}: windows left after 20 cycles", h.name());
            // Still a working plug-in.
            let input = signal(BLOCK * 8);
            let got = run_host(p.as_mut(), &input, None, &[], &[]);
            let mut want = with_state(e, &[]);
            assert!(got == run_reference(want.as_mut(), false, &input, None, &[], &[]), "{}: audio after 20 editor cycles", h.name());
        }
    }

    fn two_editors_at_once(x: &X) {
        let comp = export("fs_comp");
        let delay = export("fs_delay");
        let mut a = host_plugin(Host::Vst3, comp);
        let mut b = host_plugin(Host::Clap, delay);
        let mut c = host_plugin(Host::Vst3, delay);
        let mut ea = a.editor().expect("editor a");
        let mut eb = b.editor().expect("editor b");
        let mut ec = c.editor().expect("editor c");
        ea.open().expect("open a");
        drawn(ea.as_mut(), "a");
        let wa = window(x, comp);
        x.move_to(wa, 0, 0);
        eb.open().expect("open b");
        drawn(eb.as_mut(), "b");
        let wb = window(x, delay);
        x.move_to(wb, 1000, 0);
        ec.open().expect("open c");
        drawn(ec.as_mut(), "c");
        let wc = window(x, delay);
        assert_ne!(wb, wc);
        x.move_to(wc, 0, 720);
        for _ in 0..10 {
            for ed in [&mut ea, &mut eb, &mut ec] {
                pump(ed.as_mut(), 20);
            }
        }
        let pa = drawn(ea.as_mut(), "a");
        let pb = drawn(eb.as_mut(), "b");
        let pc = drawn(ec.as_mut(), "c");
        assert_eq!((pa.0, pa.1), expected_size(comp));
        assert_eq!((pb.0, pb.1), expected_size(delay));
        assert_eq!((pc.0, pc.1), expected_size(delay));
        // A drag in one changes only that plug-in.
        let at = find_dial_on(x, ec.as_mut(), wc, delay);
        let _ = (ea.take_gestures(), eb.take_gestures());
        let _ = ea.idle();
        assert!(ea.take_gestures().is_empty(), "the comp editor saw the delay's drag");
        let mut block = vec![vec![0.0f32; BLOCK]; 2];
        b.process(&mut block, BLOCK);
        assert!(eb.take_gestures().is_empty(), "the other delay (CLAP) saw the drag");
        eprintln!("two editors: a drag at {at:?} in one reached only its own plug-in");
        for ed in [&mut ea, &mut eb, &mut ec] {
            ed.close();
        }
        pump(ea.as_mut(), 50);
        assert!(x.editor_windows(comp.name).is_empty() && x.editor_windows(delay.name).is_empty(), "windows left");
    }

    /// A drag that begins an edit in an open editor (rows across the editor), its spot.
    fn find_dial_on(x: &X, ed: &mut dyn PluginEditor, win: u32, e: &Export) -> (i32, i32) {
        let (w, h) = expected_size(e);
        for fy in [0.35f32, 0.45, 0.55, 0.65, 0.75] {
            for fx in [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9] {
                let at = ((w as f32 * fx) as i32, (h as f32 * fy) as i32);
                drag(x, ed, win, at, horizontal(e));
                if one_gesture(&ed.take_gestures()).is_some() {
                    return at;
                }
            }
        }
        panic!("{}: no dial in the open editor", e.id);
    }

    const INSTRUMENTS: [&str; 6] = ["subtractive_synth", "fm_synth", "wavetable_synth", "sampler", "multisampler", "juke"];

    /// A decaying stereo tone as a 48 kHz WAV called `name` (in the test's folder); its path.
    fn tone(name: &str, freq: f32) -> String {
        let n = 24_000;
        let one: Vec<f32> = (0..n).map(|i| 0.5 * (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * (1.0 - i as f32 / n as f32)).collect();
        let buf = soundcraft_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![one.clone(), one] };
        let opts = soundcraft_audio_io::EncodeOptions {
            format: soundcraft_audio_io::FileFormat::Wav,
            bit_depth: soundcraft_audio_io::BitDepth::Float32,
            dither: false,
            bwf: None,
            bitrate_kbps: 0,
        };
        let dir = installed().0.parent().unwrap().join("samples");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, soundcraft_audio_io::encode(&buf, &opts).unwrap()).unwrap();
        path.display().to_string()
    }

    /// The audio after one silent block, with the instrument's notes (shifted past that block),
    /// from the host, and from the engine with `changes` from that block on and `prepare` run
    /// on it first (samples handed over).
    fn after_one_block(
        p: &mut dyn Plugin,
        e: &Export,
        changes: &[(&'static str, f32)],
        prepare: &dyn Fn(&mut dyn Plugin),
    ) -> (Vec<Vec<f32>>, Vec<Vec<f32>>) {
        after_blocks(p, e, 1, changes, prepare)
    }

    /// As [`after_one_block`], after `lead` silent blocks (what the host's instance ran before).
    fn after_blocks(
        p: &mut dyn Plugin,
        e: &Export,
        lead: usize,
        changes: &[(&'static str, f32)],
        prepare: &dyn Fn(&mut dyn Plugin),
    ) -> (Vec<Vec<f32>>, Vec<Vec<f32>>) {
        let notes = melody(e);
        let input = vec![vec![0.0f32; FRAMES]; 2];
        let got = run_host(p, &input, None, &[], &notes);
        let pad = lead * BLOCK;
        let shifted: Vec<Note> = notes.iter().map(|(at, m)| (at + pad, *m)).collect();
        let padded = vec![vec![0.0f32; FRAMES + pad]; 2];
        let mut d = reference(e, 2, &[]);
        prepare(d.as_mut());
        let cs: Vec<Change> = changes.iter().map(|(param, value)| Change { at: pad, param, value: *value }).collect();
        let want = run_reference(d.as_mut(), false, &padded, None, &cs, &shifted).into_iter().map(|c| c[pad..].to_vec()).collect();
        (got, want)
    }

    /// The sample an instrument plays in the tests (Lift's, Juke's first pad, a Pantry note,
    /// Cicada's user table): its key, its file, and the parameters a load sets with it.
    fn content(id: &str) -> Option<(&'static str, String, Vec<(&'static str, f32)>)> {
        match id {
            "sampler" => Some((soundcraft_plugin_export::assets::SAMPLE, tone("Kick.wav", 90.0), vec![])),
            "juke" => Some(("p1.v1.r1", tone("Kick.wav", 90.0), vec![("p1_source", 0.0)])),
            "multisampler" => Some(("n60.v100.r1", tone("Keys C3 v100.wav", 130.81), vec![])),
            "wavetable_synth" => Some((soundcraft_dsp::PREPARED_ASSET_KEY, tone("Table.wav", 187.5), vec![])),
            _ => None,
        }
    }

    /// Hands `id`'s test sample (see [`content`]) to a reference engine, as the plug-in does.
    fn prepare(id: &str, d: &mut dyn Plugin) {
        let Some((key, path, params)) = content(id) else { return };
        let asset: std::sync::Arc<dyn soundcraft_dsp::SampleSource> = if key == soundcraft_dsp::PREPARED_ASSET_KEY {
            soundcraft_plugin_export::assets::wavetable(&path).unwrap()
        } else {
            std::sync::Arc::new(soundcraft_plugin_export::assets::decode(&path).unwrap())
        };
        if key == soundcraft_plugin_export::assets::SAMPLE {
            d.set_sample(Some(asset));
        } else {
            d.set_asset(key, Some(asset));
        }
        for (k, v) in &params {
            d.set_param(k, *v);
        }
    }

    /// A host's instance of `e` given `content(e.id)` (Cicada keeps its built-in tables for the
    /// drags): through a state naming the file, as a reopened project gives it.
    fn with_content(host: Host, e: &Export) -> Box<dyn Plugin> {
        let mut p = host_plugin(host, e);
        let Some((key, path, params)) = content(e.id).filter(|c| c.0 != soundcraft_dsp::PREPARED_ASSET_KEY) else { return p };
        for (k, v) in &params {
            assert!(p.set_param(&host_param(k), *v));
        }
        p.set_transport(&transport());
        p.process(&mut vec![vec![0.0f32; BLOCK]; 2], BLOCK);
        let blob = with_files(p.save_state().expect("state"), &soundcraft_plugin_export::assets::encode_paths(&[(key.to_string(), path)]));
        assert!(p.load_state(&blob), "{}: the state with its file was refused", e.id);
        // The file loads on a thread of its own.
        pause(400);
        p
    }

    fn instruments_in_both_hosts(x: &X) {
        let only = std::env::var("EDITOR_TEST_ONLY").unwrap_or_default();
        for id in INSTRUMENTS.into_iter().filter(|id| only.is_empty() || only.split(',').any(|o| o == *id)) {
            let e = export(id);
            assert!(editor::has_editor(id), "{id}: no editor");
            let (w, h) = expected_size(e);
            // Lift, Pantry and Juke play their samples (silent without one): the same loaded
            // through the state's files section, and handed to the engine the test compares with.
            // The silent blocks the host's instance ran before the notes (one more to load a file).
            let lead = if content(id).is_some_and(|c| c.0 != soundcraft_dsp::PREPARED_ASSET_KEY) { 2 } else { 1 };
            let prep = |d: &mut dyn Plugin| {
                if id != "wavetable_synth" {
                    prepare(id, d);
                }
            };
            let mut found: Option<(i32, i32)> = None;
            let mut pictures = Vec::new();
            for host in [Host::Vst3, Host::Clap] {
                let what = format!("{id} via {}", host.name());
                let mut tried = 0;
                'scan: for fy in [0.3f32, 0.4, 0.5, 0.6, 0.7, 0.2, 0.8] {
                    for fx in [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9] {
                        let at = found.unwrap_or(((w as f32 * fx) as i32, (h as f32 * fy) as i32));
                        tried += 1;
                        let mut p = with_content(host, e);
                        p.set_transport(&transport());
                        p.process(&mut vec![vec![0.0f32; BLOCK]; 2], BLOCK);
                        let mut ed = p.editor().unwrap_or_else(|| panic!("{what}: no editor"));
                        ed.open().unwrap_or_else(|err| panic!("{what}: open: {err}"));
                        let first = drawn(ed.as_mut(), &what);
                        assert_eq!((first.0, first.1), (w, h), "{what}: the window is the window's size");
                        let win = window(x, e);
                        drag(x, ed.as_mut(), win, at, false);
                        let mut g = ed.take_gestures();
                        // CLAP reports the editor's gestures from `process`; run the notes.
                        let (got, want_with) = match one_gesture(&g) {
                            Some((host_id, last)) => {
                                let param = dsp_param(e, &host_id);
                                let (got, want) = after_blocks(p.as_mut(), e, lead, &[(param, last)], &prep);
                                (got, Some((param, last, want)))
                            }
                            None => {
                                let (got, _) = after_blocks(p.as_mut(), e, lead, &[], &prep);
                                g.extend(ed.take_gestures());
                                match one_gesture(&g) {
                                    Some((host_id, last)) => {
                                        let param = dsp_param(e, &host_id);
                                        let (_, want) = {
                                            let mut q = with_content(host, e);
                                            after_blocks(q.as_mut(), e, lead, &[(param, last)], &prep)
                                        };
                                        (got, Some((param, last, want)))
                                    }
                                    None => (got, None),
                                }
                            }
                        };
                        ed.close();
                        pump(ed.as_mut(), 30);
                        let Some((param, last, want)) = want_with else {
                            assert!(found.is_none(), "{what}: the drag at {at:?} found no control in this host");
                            continue;
                        };
                        let (_, plain) = {
                            let mut q = with_content(host, e);
                            after_blocks(q.as_mut(), e, lead, &[], &prep)
                        };
                        if want == plain {
                            assert!(found.is_none(), "{what}: {param} is not audible here");
                            eprintln!("{what}: {param} at {at:?} is not audible with the defaults; looking on");
                            continue;
                        }
                        assert!(got == want, "{what}: the audio is not bit-identical to the engine with {param} = {last}");
                        eprintln!("{what}: drag at {at:?} → {param} = {last}, the notes play bit-identical");
                        found = Some(at);
                        pictures.push(first);
                        break 'scan;
                    }
                }
                assert!(found.is_some(), "{what}: no control found in {tried} drags");
                assert!(x.editor_windows(e.name).is_empty(), "{what}: the window outlived close");
            }
            if let [v, c] = pictures.as_slice() {
                let d = differ(v, c, w as i32 / 2, h as i32 / 2, w.max(h) as i32);
                assert!(d < 0.01, "{id}: the VST3 and CLAP windows draw differently ({d})");
            }
        }
    }

    /// The plug-in's own state `b` with its files section (empty: the last 8 bytes, `FDAS` and
    /// a zero count) replaced by `files`.
    fn swap_files(mut b: Vec<u8>, files: &[u8]) -> Vec<u8> {
        assert!(b.ends_with(b"FDAS\0\0\0\0"), "the state ends with an empty files section");
        b.truncate(b.len() - 8);
        b.extend_from_slice(files);
        b
    }

    /// `blob` (a host's saved state) naming `files` (an encoded files section): inside the VST3
    /// host's container (`SCV3`, component state, controller state), else the blob itself.
    fn with_files(blob: Vec<u8>, files: &[u8]) -> Vec<u8> {
        let Some(rest) = blob.strip_prefix(b"SCV3") else {
            return swap_files(blob, files);
        };
        let n = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let comp = swap_files(rest[4..4 + n].to_vec(), files);
        let m = u32::from_le_bytes(rest[4 + n..8 + n].try_into().unwrap()) as usize;
        let ctrl = rest[8 + n..8 + n + m].to_vec();
        soundcraft_vst3_host::vstpreset::pack_state(&comp, &ctrl).unwrap()
    }

    /// The sample-playing instruments: a state naming files loads them again, and the instrument
    /// plays as the engine does given the same samples; saved again, it names them still.
    fn instrument_samples_come_back_with_the_state(_x: &X) {
        use soundcraft_dsp::SampleSource;
        use std::sync::Arc;
        let kick = tone("Kick.wav", 90.0);
        let c3 = tone("Keys C3 v100.wav", 130.81);
        let table = tone("Table.wav", 187.5);
        let decoded = |p: &str| -> Arc<dyn SampleSource> { Arc::new(soundcraft_plugin_export::assets::decode(p).unwrap()) };
        for (id, key, path) in [
            ("sampler", soundcraft_plugin_export::assets::SAMPLE, kick.clone()),
            ("juke", "p1.v1.r1", kick.clone()),
            ("multisampler", "n60.v100.r1", c3.clone()),
            ("wavetable_synth", soundcraft_dsp::PREPARED_ASSET_KEY, table.clone()),
        ] {
            let e = export(id);
            for host in [Host::Vst3, Host::Clap] {
                let what = format!("{id} via {}", host.name());
                let mut a = host_plugin(host, e);
                // Juke's pad plays its sample (as loading one into it sets).
                if id == "juke" {
                    assert!(a.set_param(&host_param("p1_source"), 0.0));
                    a.process(&mut vec![vec![0.0f32; BLOCK]; 2], BLOCK);
                }
                let mut blob = a.save_state().unwrap_or_else(|| panic!("{what}: no state"));
                let files = soundcraft_plugin_export::assets::encode_paths(&[(key.to_string(), path.clone())]);
                blob = with_files(blob, &files);
                let mut b = host_plugin(host, e);
                assert!(b.load_state(&blob), "{what}: the state with its files was refused");
                // The files load on a thread of their own.
                pause(400);
                b.set_transport(&transport());
                b.process(&mut vec![vec![0.0f32; BLOCK]; 2], BLOCK);
                let asset: Arc<dyn SampleSource> =
                    if id == "wavetable_synth" { soundcraft_plugin_export::assets::wavetable(&path).unwrap() } else { decoded(&path) };
                let params: Vec<(&'static str, f32)> = if id == "juke" { vec![("p1_source", 0.0)] } else { vec![] };
                let prepare = |d: &mut dyn Plugin| {
                    if key == soundcraft_plugin_export::assets::SAMPLE {
                        d.set_sample(Some(asset.clone()));
                    } else {
                        d.set_asset(key, Some(asset.clone()));
                    }
                    for (k, v) in &params {
                        d.set_param(k, *v);
                    }
                };
                let (got, want) = after_one_block(b.as_mut(), e, &[], &prepare);
                let (_, plain) = {
                    let mut q = host_plugin(host, e);
                    after_one_block(q.as_mut(), e, &[], &|d: &mut dyn Plugin| {
                        for (k, v) in &params {
                            d.set_param(k, *v);
                        }
                    })
                };
                assert!(want != plain, "{what}: the sample is not audible in the test");
                assert!(got == want, "{what}: not bit-identical to the engine given the same sample");
                let again = b.save_state().unwrap_or_default();
                assert!(again.windows(path.len()).any(|w| w == path.as_bytes()), "{what}: the saved state forgot the file");
                eprintln!("{what}: the state's file loaded again, the notes play bit-identical");
            }
        }
    }

    fn others_have_no_editor(_x: &X) {
        for e in EXPORTS.iter().filter(|e| !editor::has_editor(e.id)) {
            assert!(!editor::has_editor(e.id), "{}", e.id);
            for h in [Host::Vst3, Host::Clap] {
                let mut p = host_plugin(h, e);
                if let Some(mut ed) = p.editor() {
                    assert!(ed.open().is_err(), "{} via {}: an editor opened", e.id, h.name());
                    ed.close();
                }
            }
        }
    }

    pub fn main() {
        let mut xvfb = None;
        if std::env::var_os("DISPLAY").is_none() {
            xvfb = start_xvfb();
            if xvfb.is_none() {
                println!("editors: no DISPLAY and Xvfb is not installed: nothing to test here (install xvfb)");
                return;
            }
        }
        let tests: &[(&str, fn(&X))] = &[
            ("editors_draw_drag_play_and_follow_automation_in_both_hosts", every_editor),
            ("open_close_20_times", open_close_20_times),
            ("two_editors_at_once", two_editors_at_once),
            ("others_have_no_editor", others_have_no_editor),
            ("instruments_draw_drag_and_play_in_both_hosts", instruments_in_both_hosts),
            ("instrument_samples_come_back_with_the_state", instrument_samples_come_back_with_the_state),
        ];
        let x = X::connect();
        let mut failed = 0;
        for (name, f) in tests {
            let t = Instant::now();
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&x))) {
                Ok(()) => println!("test {name} ... ok ({:.1} s)", t.elapsed().as_secs_f32()),
                Err(_) => {
                    println!("test {name} ... FAILED");
                    failed += 1;
                }
            }
        }
        if let Some(mut c) = xvfb {
            // SIGTERM, so the server removes its lock and socket.
            let _ = Command::new("kill").arg(c.id().to_string()).status();
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(5) && matches!(c.try_wait(), Ok(None)) {
                pause(20);
            }
            let _ = c.kill();
            let _ = c.wait();
        }
        println!("editors: {} passed, {failed} failed", tests.len() - failed);
        if failed > 0 {
            std::process::exit(1);
        }
    }
}
