//! The standalone editors ([`PLUGINS`]: the pilot Comp, Delay, Dist, Twine and Amp, the
//! FireStation engines with no session ties, then Rez, Lull, Sprawl, Keel, Heft and the meters) drawn without the app, against a fake plug-in host,
//! as a VST3 / CLAP wrapper would draw them:
//!
//! - a drag on a dial reaches the host as begin, perform (several), end, with the end only after
//!   the release, and the host's snapshot follows;
//! - each editor, in a factory preset and fed meters from a test signal run through its plugin,
//!   draws the same pixels standalone as inside the Mix window.

use egui::{Modifiers, PointerButton, Pos2, Rect, Vec2, pos2, vec2};
use egui_kittest::Harness;
use serde_json::{Map, Value, json};
use soundcraft_mix::{ModuleMeter, StripMeter};
use soundcraft_model::{Insert, ModuleId, Session};
use soundcraft_playback::MeterSnapshot;
// The standalone side comes from `soundcraft-editors` alone, as a plug-in wrapper links it.
use soundcraft_editors::editor_kit::presets::DirtyRef;
use soundcraft_editors::editor_kit::standalone::{PLUGINS, StandaloneEditor, fonts_and_theme};
use soundcraft_editors::editor_kit::{EditorHost, GestureEvent, Host, ParamGestures};
use soundcraft_editors::meters::Meters;
use soundcraft_ui_egui::editor_kit::{editor_meters, frame_rect};
use soundcraft_ui_egui::{Services, SoundApp};
use std::collections::BTreeMap;
use std::path::PathBuf;

const SR: f32 = 48_000.0;

/// What a plug-in wrapper keeps: the module's snapshot, and every gesture event for its host.
struct FakeHost {
    ins: Insert,
    gestures: ParamGestures,
    events: Vec<GestureEvent>,
    dirty: Option<DirtyRef>,
    status: Vec<String>,
    /// Whether to act as the app does (a session that links modules, with a session-wide undo
    /// and a drawer to fold), for the pixel match; a plug-in host does not.
    links: bool,
}

impl FakeHost {
    fn new(ins: Insert) -> Self {
        Self { ins, gestures: ParamGestures::default(), events: Vec::new(), dirty: None, status: Vec::new(), links: false }
    }

    fn put(&mut self, list: &[(&str, f32)]) {
        for (k, v) in list {
            self.ins.params.insert((*k).to_string(), *v);
        }
    }

    fn flush(&mut self) {
        self.events.extend(self.gestures.drain());
    }
}

impl EditorHost for FakeHost {
    fn set_params(&mut self, _host: &Host, list: &[(&str, f32)]) {
        self.put(list);
        self.gestures.set(list);
        self.flush();
    }
    fn set_params_merged(&mut self, _host: &Host, list: &[(&str, f32)], _gesture: &str) {
        self.put(list);
        self.gestures.merged(list);
        self.flush();
    }
    fn end_gesture(&mut self) {
        self.gestures.end();
        self.flush();
    }
    fn recall_preset(&mut self, _host: &Host, name: &str, params: &Map<String, Value>, _gesture: &str) {
        let list: Vec<(String, f32)> = params.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()? as f32))).collect();
        let list: Vec<(&str, f32)> = list.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        self.put(&list);
        self.gestures.merged(&list);
        self.flush();
        self.ins.preset = name.to_string();
    }
    fn name_preset(&mut self, _host: &Host, name: &str) {
        self.ins.preset = name.to_string();
    }
    fn restore_with_memory(&mut self, host: &Host, params: &Map<String, Value>, memory: &BTreeMap<String, f32>) {
        self.ins.memory = memory.clone();
        self.recall_preset(host, &self.ins.preset.clone(), params, "");
        self.end_gesture();
    }
    fn set_state(&mut self, _host: &Host, bytes: &[u8], _gesture: Option<&str>) {
        self.ins.state = Some(soundcraft_model::b64::encode(bytes));
    }
    fn set_ui_state(&mut self, _host: &Host, entries: &[(&str, Value)]) {
        let mut m = soundcraft_ui_egui::editor_kit::ui_state(&self.ins);
        for (k, v) in entries {
            m.insert((*k).to_string(), v.clone());
        }
        self.ins.state = Some(soundcraft_model::b64::encode(Value::Object(m).to_string().as_bytes()));
    }
    fn action(&mut self, _host: &Host, name: &str) {
        self.status.push(format!("action {name}"));
    }
    fn links(&self) -> bool {
        self.links
    }
    fn has_undo(&self) -> bool {
        self.links
    }
    fn can_close(&self) -> bool {
        self.links
    }
    fn set_bypass(&mut self, _host: &Host, on: bool) {
        self.ins.bypass = on;
        self.status.push(format!("bypass {on}"));
    }
    fn load_impulse(&mut self, _host: &Host, amp: usize, path: &str) {
        self.status.push(format!("ir {amp} {path}"));
    }
    fn live_module(&self, _host: &Host) -> Option<Insert> {
        Some(self.ins.clone())
    }
    fn preset_root(&self) -> Option<PathBuf> {
        None
    }
    fn dirty_ref(&mut self, _host: &Host) -> Option<&mut DirtyRef> {
        self.dirty.as_mut()
    }
    fn put_dirty_ref(&mut self, _host: &Host, r: DirtyRef) {
        self.dirty = Some(r);
    }
    fn status(&mut self, msg: String) {
        self.status.push(msg);
    }
    fn pick_open(&mut self, _purpose: &str, _exts: &[&str]) -> Option<String> {
        None
    }
    fn take_script_tab(&mut self, _host: &Host) -> Option<String> {
        None
    }
    fn channels(&self, _host: &Host) -> usize {
        2
    }
    fn tempo_bpm(&self) -> f32 {
        Session::default().tempo.tempo_at_tick(0) as f32
    }
}

/// The factory preset each editor is shown in (the browser cards' settings; else its first).
fn preset(plugin: &str) -> &'static str {
    let named = match plugin {
        "fs_comp" => "Punchy VCA",
        "fs_delay" => "Dotted Eighth",
        "fs_dist" => "Klon Noon",
        "fs_twine" => "Loud Master",
        "fs_amp" => "AC30 Top Boost Chime",
        "fs_sat" => "Tube Warmth",
        "fs_tape" => "Cassette Deck",
        "fs_vint" => "Pultec Low End",
        "fs_pitch" => "Octave Up",
        "fs_mod" => "Uni-Vibe",
        "fs_transient" => "Punch",
        "fs_filter" => "Cry Baby Pedal",
        "fs_reverb" => "Big Hall",
        "fs_swale" => "Slow Gear",
        "fs_chamber" => "Hollywood Seven",
        _ => "",
    };
    if !named.is_empty() {
        return named;
    }
    let info = soundcraft_dsp::plugin_info(plugin).unwrap_or_else(|| panic!("no plugin {plugin}"));
    soundcraft_ui_egui::fs_presets::factory_groups(info)
        .iter()
        .flat_map(|(_, list)| list.iter())
        .map(|(n, _)| *n)
        .next()
        // Our own plug-ins (Rez, Lull, the meters...) may have none: their defaults.
        .unwrap_or("")
}

fn preset_params(info: &soundcraft_dsp::PluginInfo) -> Map<String, Value> {
    let name = preset(info.id);
    if name.is_empty() {
        return Map::new();
    }
    soundcraft_ui_egui::fs_presets::factory_groups(info)
        .iter()
        .flat_map(|(_, list)| list.iter())
        .find(|(n, _)| *n == name)
        .and_then(|(n, js)| soundcraft_ui_egui::fs_presets::factory_recall(info, n, js))
        .map(|(_, m)| m)
        .unwrap_or_else(|| panic!("{}: no preset {name}", info.id))
}

/// A kick, a noise snare and a saw chord, stereo, 1.5 s.
fn test_signal() -> [Vec<f32>; 2] {
    let n = (SR * 1.53) as usize;
    let mut seed = 0x2545_f491u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    };
    let mut out = [vec![0.0; n], vec![0.0; n]];
    for i in 0..n {
        let t = i as f32 / SR;
        let beat = t % 0.5;
        let kick = (std::f32::consts::TAU * (50.0 * beat + 2.0 * (1.0 - (-beat * 30.0).exp()))).sin() * (-beat * 9.0).exp() * 0.5;
        let snare = if (t % 1.0) >= 0.5 { noise() * (-beat * 25.0).exp() * 0.22 } else { 0.0 };
        let pad: f32 = [110.0f32, 164.8, 220.0].iter().map(|f| ((t * f).fract() * 2.0 - 1.0) * 0.05).sum();
        for ch in out.iter_mut() {
            ch[i] = kick + snare + pad;
        }
    }
    out
}

/// The module's meters after the test signal ran through its plugin with `ins`'s parameters.
fn feed(ins: &Insert) -> StripMeter {
    let mut p = soundcraft_dsp::create(&ins.plugin).unwrap_or_else(|| panic!("no plugin {}", ins.plugin));
    p.prepare(SR, 480, 2);
    for (k, v) in &ins.params {
        p.set_param(k, *v);
    }
    let input = test_signal();
    let mut m = ModuleMeter { module: ins.id, ..ModuleMeter::default() };
    let mut start = 0;
    while start < input[0].len() {
        let frames = 480.min(input[0].len() - start);
        let mut io: Vec<Vec<f32>> = input.iter().map(|ch| ch[start..start + frames].to_vec()).collect();
        m.in_peak = io.iter().flat_map(|c| c.iter()).fold(0.0f32, |a, x| a.max(x.abs()));
        p.process(&mut io, frames);
        m.out_peak = io.iter().flat_map(|c| c.iter()).fold(0.0f32, |a, x| a.max(x.abs())).min(4.0);
        start += frames;
    }
    m.gr_db = p.gain_reduction_db().max(0.0);
    p.readouts(&mut m.readouts);
    for r in m.readouts.iter_mut().filter(|r| r.is_infinite()) {
        *r = f32::NAN;
    }
    let analysis = p.analysis().map(|a| vec![(ins.id, a)]).unwrap_or_default();
    StripMeter { peak: [m.out_peak; 2], peaks: vec![m.out_peak; 2], gain_reduction_db: m.gr_db, modules: vec![m], analysis, ..StripMeter::default() }
}

/// The app with `plugin` on a track, in its preset, its wide editor open in the Mix window, its
/// meters fed. Returns the app and the module as the session has it.
fn app_with(plugin: &str) -> (SoundApp, Insert, StripMeter) {
    let info = soundcraft_dsp::plugin_info(plugin).unwrap_or_else(|| panic!("no plugin {plugin}"));
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let run = |app: &mut SoundApp, id: &str, p: Value| app.run(id, p).unwrap_or_else(|e| panic!("{id}: {e}"));
    run(&mut app, "ui.set", json!({"theme": "dark"}));
    app.ui.wide_editors = true;
    app.ui.slim_editors = false;
    run(&mut app, "track.new", json!({"name": "Audio 1"}));
    run(&mut app, "mix.module_add", json!({"track": "Audio 1", "plugin": plugin}));
    let (t, m) = {
        let tr = app.engine.session().track_by_name("Audio 1").unwrap_or_else(|| panic!("no track"));
        (tr.id, tr.mixer.inserts.iter().rev().find(|i| i.plugin == plugin).map(|i| i.id).unwrap_or_else(|| panic!("no module")))
    };
    run(&mut app, "mix.module_params", json!({"track": t.0, "module": m.0, "params": preset_params(info), "preset": preset(plugin)}));
    let ins = app.engine.session().track(t).and_then(|tr| tr.module(m)).cloned().unwrap_or_else(|| panic!("no module"));
    let strip = feed(&ins);
    app.preview_meters = Some(MeterSnapshot { tracks: [(t, strip.clone())].into_iter().collect(), main: StripMeter::default() });
    app.ui.drawers.insert(t, m);
    run(&mut app, "window.mix", json!({}));
    (app, ins, strip)
}

const SCREEN: Vec2 = vec2(2000.0, 1400.0);
const STEPS: usize = 12;

/// The frames each render gets: [`STEPS`], then a few more with time for the curve workers
/// (SatEngine's harmonics, TapeEngine's scope measure off the UI thread) to answer.
fn settle<S>(h: &mut Harness<S>) {
    for _ in 0..STEPS {
        h.step();
    }
    for _ in 0..8 {
        std::thread::sleep(std::time::Duration::from_millis(60));
        h.step();
    }
}

/// The standalone editor's harness state: the editor, its host, its meters and where it draws.
struct Plug {
    ed: StandaloneEditor,
    host: FakeHost,
    meters: Option<Meters>,
    at: Pos2,
    frame: usize,
    rect: Rect,
}

fn plug_harness(plugin: &str, ins: Insert, meters: Option<StripMeter>, at: Pos2, wgpu: bool) -> Harness<'static, Plug> {
    let ed = StandaloneEditor::new(plugin).unwrap_or_else(|| panic!("no standalone editor for {plugin}"));
    // The app's view of the same strip meter (`editor_meters`), as a wrapper would fill its own.
    let meters = meters.as_ref().map(editor_meters);
    let plug = Plug { ed, host: FakeHost::new(ins), meters, at, frame: 0, rect: Rect::NOTHING };
    let b = Harness::builder().with_size(SCREEN).with_pixels_per_point(1.0);
    let b = if wgpu { b.wgpu() } else { b };
    b.build_ui_state(
        |ui, p: &mut Plug| {
            p.frame += 1;
            if p.frame == 1 {
                // As the app does: fonts first, drawing from the next frame.
                fonts_and_theme(ui.ctx());
                ui.ctx().request_repaint();
                return;
            }
            ui.set_style(ui.ctx().global_style());
            let ins = p.host.ins.clone();
            let size = p.ed.size(&ins);
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(p.at, size)));
            p.rect = p.ed.ui(&mut p.host, &mut c, &ins, p.meters.as_ref(), 48_000.0);
        },
        plug,
    )
}

fn press(h: &mut Harness<Plug>, pos: Pos2, pressed: Option<bool>) {
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        h.input_mut().events.push(egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.step();
}

/// A drag up from `at`: the events before the release and after it.
fn drag(h: &mut Harness<Plug>, at: Pos2) -> (Vec<GestureEvent>, Vec<GestureEvent>) {
    press(h, at, None);
    press(h, at, Some(true));
    for k in 1..=8 {
        press(h, at - vec2(0.0, 5.0 * k as f32), None);
    }
    let held = std::mem::take(&mut h.state_mut().host.events);
    press(h, at - vec2(0.0, 40.0), Some(false));
    press(h, pos2(1.0, 1.0), None);
    h.run_steps(2);
    (held, std::mem::take(&mut h.state_mut().host.events))
}

/// The meters have no dials: their controls are choice rows and toggles, a click a complete edit.
const CLICK_ONLY: [&str; 4] = ["spectrum", "loudness", "phase_meter", "tuner"];

/// A click at `at`: every event it gave the host.
fn click(h: &mut Harness<Plug>, at: Pos2) -> Vec<GestureEvent> {
    press(h, at, None);
    press(h, at, Some(true));
    press(h, at, Some(false));
    press(h, pos2(1.0, 1.0), None);
    h.run_steps(2);
    std::mem::take(&mut h.state_mut().host.events)
}

/// A dial somewhere on the editor: a drag on it begins one parameter's edit, performs it while
/// held, and ends it on the release. On the meters (no dials), a click on a control is one
/// complete edit: begin, perform, end.
#[test]
fn a_drag_reaches_the_plug_in_host_as_begin_perform_end() {
    for plugin in CLICK_ONLY {
        let info = soundcraft_dsp::plugin_info(plugin).unwrap_or_else(|| panic!("no plugin {plugin}"));
        let mut ins = Insert::new(plugin);
        ins.id = ModuleId(1);
        let mut found = None;
        'scan_click: for fy in [0.05f32, 0.1, 0.15, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9] {
            for fx in [0.05f32, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 0.95] {
                let mut h = plug_harness(plugin, ins.clone(), Some(feed(&ins)), pos2(10.0, 10.0), false);
                h.run_steps(3);
                let r = h.state().rect;
                let at = pos2(r.left() + r.width() * fx, r.top() + r.height() * fy);
                let ev = click(&mut h, at);
                let (Some(GestureEvent::Begin(id)), Some(GestureEvent::End(end))) = (ev.first(), ev.last()) else { continue };
                let Some(GestureEvent::Perform(p, v)) = ev.get(1) else { continue };
                if p != id || end != id {
                    continue;
                }
                assert_eq!(h.state().host.ins.params.get(id.as_str()).copied(), Some(*v), "{plugin}: the snapshot follows");
                assert!(info.params.iter().any(|q| q.id == id.as_str()), "{plugin}: {id} is a parameter");
                found = Some((id.clone(), at - r.min));
                break 'scan_click;
            }
        }
        let (id, at) = found.unwrap_or_else(|| panic!("{plugin}: no click found a control"));
        eprintln!("{plugin}: click at {at:?} → begin {id}, perform, end");
    }
    for plugin in PLUGINS.into_iter().filter(|p| !CLICK_ONLY.contains(p)) {
        let info = soundcraft_dsp::plugin_info(plugin).unwrap_or_else(|| panic!("no plugin {plugin}"));
        let mut ins = Insert::new(plugin);
        ins.id = ModuleId(1);
        ins.params.extend(preset_params(info).iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()? as f32))));
        ins.preset = preset(plugin).to_string();
        let mut found = None;
        // Rows below the header, across the editor, then the header (CleanQ's one slider, Out,
        // is in its top bar); a fresh editor for each try (a press can open a panel).
        'scan: for fy in [0.35f32, 0.45, 0.55, 0.65, 0.75, 0.85, 0.25, 0.036] {
            for fx in [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9] {
                let mut h = plug_harness(plugin, ins.clone(), Some(feed(&ins)), pos2(10.0, 10.0), false);
                h.run_steps(3);
                let r = h.state().rect;
                let at = pos2(r.left() + r.width() * fx, r.top() + r.height() * fy);
                let (held, after) = drag(&mut h, at);
                let Some(GestureEvent::Begin(id)) = held.first() else { continue };
                let performs: Vec<f32> =
                    held.iter().filter_map(|e| if let GestureEvent::Perform(p, v) = e { (p == id).then_some(*v) } else { None }).collect();
                let ended_early = held.iter().any(|e| matches!(e, GestureEvent::End(_)));
                if performs.len() < 2 || ended_early {
                    continue;
                }
                assert!(after.contains(&GestureEvent::End(id.clone())), "{plugin}: no end after the release: {after:?}");
                let last = performs.last().copied().unwrap_or(f32::NAN);
                assert_eq!(h.state().host.ins.params.get(id.as_str()).copied(), Some(last), "{plugin}: the snapshot follows");
                assert!(info.params.iter().any(|p| p.id == id.as_str()), "{plugin}: {id} is a parameter");
                found = Some((id.clone(), at - r.min, performs.len()));
                break 'scan;
            }
        }
        let (id, at, n) = found.unwrap_or_else(|| panic!("{plugin}: no drag found a dial"));
        eprintln!("{plugin}: drag at {at:?} → begin {id}, {n} performs, end");
    }
}

/// Mean and max channel difference, the share of differing pixels between two crops, and the
/// first few differing pixels.
fn diff(a: &image::RgbaImage, b: &image::RgbaImage) -> (f64, u8, f64, Vec<(u32, u32)>) {
    let mut sum = 0u64;
    let mut max = 0u8;
    let mut differ = 0u64;
    let mut at = Vec::new();
    for ((x, y, pa), pb) in a.enumerate_pixels().zip(b.pixels()) {
        let d = pa.0.iter().zip(pb.0.iter()).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        sum += u64::from(d);
        max = max.max(d);
        differ += u64::from(d > 0);
        if d > 0 && at.len() < 12 {
            at.push((x, y));
        }
    }
    let n = (a.width() * a.height()).max(1) as f64;
    (sum as f64 / n, max, differ as f64 / n, at)
}

fn crop(img: &image::RgbaImage, r: Rect) -> image::RgbaImage {
    image::imageops::crop_imm(img, r.min.x.round() as u32, r.min.y.round() as u32, r.width().round() as u32, r.height().round() as u32).to_image()
}

/// Each editor, same parameters and meters, inside the app and standalone: the same pixels (to
/// the GPU's last bit). `STANDALONE_DIFF_DIR=<dir>` saves both pictures of each.
#[test]
fn standalone_editors_draw_as_in_the_app() {
    let out = std::env::var_os("STANDALONE_DIFF_DIR").map(PathBuf::from);
    let mut report = Vec::new();
    let mut worst = 0u8;
    let mut worst_share = 0.0f64;
    for plugin in PLUGINS {
        let (app, ins, strip) = app_with(plugin);
        let (t, m) = {
            let s = app.engine.session();
            let tr = s.track_by_name("Audio 1").unwrap_or_else(|| panic!("no track"));
            (tr.id, ins.id)
        };
        let mut ha = Harness::builder().with_size(SCREEN).with_pixels_per_point(1.0).wgpu().build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        ha.input_mut().max_texture_side = Some(8192);
        settle(&mut ha);
        let rect = frame_rect(&ha.ctx, t, m).unwrap_or_else(|| panic!("{plugin}: the app drew no wide editor"));
        let in_app = ha.render().unwrap_or_else(|e| panic!("{plugin}: {e}"));
        let ins_now = ha.state().engine.session().track(t).and_then(|tr| tr.module(m)).cloned().unwrap_or(ins);
        drop(ha);

        // The same meters, fed afresh: the live values are running maxima that a read takes, and
        // the app's editor has taken the first feed's.
        let fresh = feed(&ins_now);
        assert_eq!(fresh.modules.first().map(|m| m.readouts.map(f32::to_bits)), strip.modules.first().map(|m| m.readouts.map(f32::to_bits)));
        let mut hs = plug_harness(plugin, ins_now, Some(fresh), rect.min, true);
        // Drawn as in the app: links, session undo, a drawer to fold.
        hs.state_mut().host.links = true;
        hs.input_mut().max_texture_side = Some(8192);
        settle(&mut hs);
        let srect = hs.state().rect;
        assert_eq!(srect, rect, "{plugin}: same place and size");
        let alone = hs.render().unwrap_or_else(|e| panic!("{plugin}: {e}"));
        let (a, b) = (crop(&in_app, rect), crop(&alone, rect));
        let (mean, max, share, at) = diff(&a, &b);
        if let Some(dir) = &out {
            let _ = std::fs::create_dir_all(dir);
            let _ = a.save(dir.join(format!("{plugin}-app.png")));
            let _ = b.save(dir.join(format!("{plugin}-standalone.png")));
        }
        report.push(format!("{plugin}: {}x{} px, {:.4}% pixels differ, mean {mean:.4}, max {max}, at {at:?}", a.width(), a.height(), share * 100.0));
        worst = worst.max(max);
        worst_share = worst_share.max(share);
    }
    eprintln!("{}", report.join("\n"));
    // What is left is the GPU's last bit: a few edge pixels (well under 0.01 %) one 8-bit step
    // apart. The app's frame has drawn the rest of the Mix window into the same layer and font
    // atlas first; the editor's own shapes and text are the same.
    assert!(worst <= 1 && worst_share < 1e-4, "{}", report.join("\n"));
}
