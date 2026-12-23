//! The six instrument windows (Burley, Steeple, Cicada, Lift, Pantry, Juke) drawn without the
//! app, against a fake plug-in host ([`InstrumentHost`]), as the VST3 / CLAP plug-ins draw them:
//!
//! - each draws the same pixels standalone as with the app as its host (same instrument, same
//!   sample, same place);
//! - a drag on a control reaches the host as parameter operations merged into one gesture, then
//!   the gesture's end, and the host's instrument follows;
//! - loading content goes through the host: Lift's Load Sample… and Juke's cell Load… pick a file
//!   and ask for the load operation; Cicada's Import asks the host to import a wavetable; Pantry's
//!   Load… opens the host's loader; the windows register their drop targets with the host.

use egui::{Modifiers, PointerButton, Pos2, Rect, Vec2, pos2, vec2};
use egui_kittest::Harness;
use serde_json::{Value, json};
use soundcraft_audio_io::{AudioBuffer, BitDepth, EncodeOptions, FileFormat};
use soundcraft_dsp::plugins::synth_mod::LiveRead;
// The standalone side comes from `soundcraft-editors` alone, as a plug-in links it.
use soundcraft_editors::editor_kit::standalone::fonts_and_theme;
use soundcraft_editors::instrument_host::{DropTarget, InstOp, InstrumentHost, WindowSwitches};
use soundcraft_editors::instruments::{INSTRUMENTS, ui as instrument_ui};
use soundcraft_model::{Insert, SourceAudio, SourceId, TrackId};
use soundcraft_ui_egui::{Services, SoundApp};
use std::path::PathBuf;
use std::sync::Arc;

const SCREEN: Vec2 = vec2(1400.0, 1000.0);
const AT: Pos2 = pos2(10.0, 10.0);

/// What a plug-in keeps: the instrument, its samples, and every operation the window asked for.
struct FakeHost {
    ins: Insert,
    track: TrackId,
    sources: Vec<(SourceId, String, Arc<SourceAudio>)>,
    /// (command id, its parameters, merge key) of each operation, in order.
    ops: Vec<(String, Value, Option<String>)>,
    ends: usize,
    status: Vec<String>,
    /// What the file picker answers.
    pick: Option<String>,
    picked: Vec<String>,
    drops: Vec<DropTarget>,
    wavetables: Vec<Option<String>>,
    pantry: Vec<bool>,
    /// What the host answers for its file picker and window switches (the app's, in the pixel test).
    can_pick: bool,
    switches: Option<WindowSwitches>,
}

impl FakeHost {
    fn new(ins: Insert, track: TrackId, sources: Vec<(SourceId, String, Arc<SourceAudio>)>) -> Self {
        FakeHost {
            ins,
            track,
            sources,
            ops: vec![],
            ends: 0,
            status: vec![],
            pick: None,
            picked: vec![],
            drops: vec![],
            wavetables: vec![],
            pantry: vec![],
            can_pick: true,
            switches: Some(WindowSwitches::default()),
        }
    }
}

impl InstrumentHost for FakeHost {
    fn op(&mut self, track: TrackId, op: InstOp, merge: Option<&str>) -> Result<Value, String> {
        if let InstOp::Param { param, value } = &op {
            self.ins.params.insert(param.clone(), *value);
        }
        let (id, p) = op.command(track);
        self.ops.push((id.to_string(), p, merge.map(str::to_string)));
        Ok(Value::Null)
    }
    fn end_gesture(&mut self) {
        self.ends += 1;
    }
    fn status(&mut self, msg: String) {
        self.status.push(msg);
    }
    fn instrument(&self, track: TrackId) -> Option<Insert> {
        (track == self.track).then(|| self.ins.clone())
    }
    fn source(&self, id: SourceId) -> Option<Arc<SourceAudio>> {
        self.sources.iter().find(|s| s.0 == id).map(|s| s.2.clone())
    }
    fn source_name(&self, id: SourceId) -> Option<String> {
        self.sources.iter().find(|s| s.0 == id).map(|s| s.1.clone())
    }
    fn live_read(&self, _track: TrackId) -> Option<LiveRead> {
        None
    }
    fn preset_root(&self) -> Option<PathBuf> {
        None
    }
    fn can_pick_open(&self) -> bool {
        self.can_pick
    }
    fn window_switches(&self, _track: TrackId) -> Option<WindowSwitches> {
        self.switches
    }
    fn pick_open(&mut self, purpose: &str, _exts: &[&str]) -> Option<String> {
        self.picked.push(purpose.to_string());
        self.pick.clone()
    }
    fn drop_target(&mut self, _r: egui::Rect, _track: TrackId, target: DropTarget) {
        self.drops.push(target);
    }
    fn import_wavetable(&mut self, _track: TrackId, path: Option<String>) {
        self.wavetables.push(path);
    }
    fn pantry_dialog(&mut self, _track: TrackId, save: bool) {
        self.pantry.push(save);
    }
}

fn wav(freq: f32, secs: f32) -> Vec<u8> {
    let n = (48_000.0 * secs) as usize;
    let one: Vec<f32> = (0..n).map(|i| 0.4 * (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * (1.0 - i as f32 / n as f32)).collect();
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![one; 2] };
    let opts = EncodeOptions { format: FileFormat::Wav, bit_depth: BitDepth::Int16, dither: false, bwf: None, bitrate_kbps: 0 };
    soundcraft_audio_io::encode(&buf, &opts).unwrap_or_else(|e| panic!("{e}"))
}

fn dir() -> PathBuf {
    // A folder per call: the tests run in parallel, and one rewriting a file another is reading
    // made that read fail now and then.
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("sc-standalone-inst-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("{e}"));
    for (n, f, s) in [("tone.wav", 220.0, 1.0), ("Piano C3 v95.wav", 130.8, 0.8), ("Piano C4 v95.wav", 261.6, 0.8), ("Piano C5 v95.wav", 523.3, 0.8)]
    {
        std::fs::write(d.join(n), wav(f, s)).unwrap_or_else(|e| panic!("{e}"));
    }
    d
}

/// A session with one instrument track playing `plugin`, its content loaded: Lift a tone, Pantry
/// three notes, Cicada a user wavetable, the synths a modulation and a macro.
fn app_with(plugin: &str) -> (SoundApp, TrackId) {
    let d = dir();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    fn run(app: &mut SoundApp, id: &str, p: Value) -> Value {
        app.run(id, p).unwrap_or_else(|e| panic!("{id}: {e}"))
    }
    if plugin == "juke" {
        let v = run(&mut app, "track.new_beat", json!({}));
        let t: TrackId = serde_json::from_value(v["track"].clone()).unwrap_or_else(|e| panic!("{e}"));
        return (app, t);
    }
    run(&mut app, "track.new", json!({"kind": "instrument", "name": "Inst 1"}));
    run(&mut app, "mix.instrument", json!({"track": "Inst 1", "plugin": plugin}));
    let t = app.engine.session().track_by_name("Inst 1").unwrap_or_else(|| panic!("no track")).id;
    let tone = d.join("tone.wav").to_string_lossy().into_owned();
    match plugin {
        "sampler" => {
            run(&mut app, "mix.sampler_load", json!({"track": t.0, "path": tone}));
        }
        "multisampler" => {
            let paths: Vec<String> =
                ["Piano C3 v95.wav", "Piano C4 v95.wav", "Piano C5 v95.wav"].iter().map(|n| d.join(n).to_string_lossy().into_owned()).collect();
            run(&mut app, "mix.multisample_import", json!({"track": t.0, "paths": paths}));
        }
        "wavetable_synth" => {
            run(&mut app, "mix.wavetable_import", json!({"track": t.0, "path": tone}));
        }
        _ => {
            app.run("mix.mod_add", json!({"track": t.0, "source": "lfo", "dest": "cutoff"})).ok();
            app.run("mix.macro_assign", json!({"track": t.0, "macro": 1, "dest": "level"})).ok();
        }
    }
    (app, t)
}

fn instrument_of(app: &SoundApp, t: TrackId) -> Insert {
    app.engine.session().track(t).and_then(|tr| tr.instrument.clone()).unwrap_or_else(|| panic!("no instrument"))
}

/// A fake host holding what the app holds for track `t`: its instrument and samples.
fn fake_from(app: &SoundApp, t: TrackId) -> FakeHost {
    let ins = instrument_of(app, t);
    let s = app.engine.session();
    let ids: Vec<SourceId> = ins.sample.into_iter().chain(ins.samples.values().copied()).collect();
    let sources =
        ids.into_iter().filter_map(|id| Some((id, s.source(id).map(|x| x.name.clone()).unwrap_or_default(), s.pool.get(id)?.clone()))).collect();
    FakeHost::new(ins, t, sources)
}

struct Plug {
    host: FakeHost,
    frame: usize,
    rect: Rect,
}

fn plug_harness(host: FakeHost, wgpu: bool) -> Harness<'static, Plug> {
    let b = Harness::builder().with_size(SCREEN).with_pixels_per_point(1.0).with_step_dt(1.0 / 60.0);
    let b = if wgpu { b.wgpu() } else { b };
    b.build_ui_state(
        |ui, p: &mut Plug| {
            p.frame += 1;
            if p.frame == 1 {
                fonts_and_theme(ui.ctx());
                ui.ctx().request_repaint();
                return;
            }
            ui.set_style(ui.ctx().global_style());
            let ins = p.host.ins.clone();
            let t = p.host.track;
            let size = soundcraft_editors::instruments::size(&ins.plugin).unwrap_or(SCREEN);
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(AT, size)));
            p.rect = instrument_ui(&mut p.host, &mut c, t, &ins, false);
        },
        Plug { host, frame: 0, rect: Rect::NOTHING },
    )
}

/// The app drawing track `t`'s instrument window contents at the same place, as its instrument
/// windows do (the app as the host).
fn app_harness(app: SoundApp, t: TrackId) -> Harness<'static, (SoundApp, usize)> {
    Harness::builder().with_size(SCREEN).with_pixels_per_point(1.0).with_step_dt(1.0 / 60.0).wgpu().build_ui_state(
        move |ui, s: &mut (SoundApp, usize)| {
            s.1 += 1;
            if s.1 == 1 {
                fonts_and_theme(ui.ctx());
                ui.ctx().request_repaint();
                return;
            }
            ui.set_style(ui.ctx().global_style());
            let app = &mut s.0;
            let ins = instrument_of(app, t);
            let size = soundcraft_editors::instruments::size(&ins.plugin).unwrap_or(SCREEN);
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(AT, size)));
            app_contents(app, &mut c, t, &ins);
        },
        (app, 0),
    )
}

/// The app's instrument window contents for `ins`, as `panels::plugin_contents` draws them.
fn app_contents(app: &mut SoundApp, ui: &mut egui::Ui, t: TrackId, ins: &Insert) {
    use soundcraft_ui_egui::{juke_window, pantry, sampler_window, synth_face};
    match ins.plugin.as_str() {
        juke_window::JUKE => juke_window::draw(app, ui, t, ins, false),
        sampler_window::SAMPLER => {
            ui.scope(|ui| sampler_window::editor(app, ui, t, ins));
        }
        pantry::PANTRY => {
            ui.scope(|ui| pantry::editor(app, ui, t, ins));
        }
        _ => {
            ui.scope(|ui| synth_face::draw(app, ui, t, ins, false));
        }
    }
}

fn settle<S>(h: &mut Harness<S>) {
    for _ in 0..12 {
        h.step();
    }
    for _ in 0..6 {
        std::thread::sleep(std::time::Duration::from_millis(40));
        h.step();
    }
}

fn diff(a: &image::RgbaImage, b: &image::RgbaImage) -> (f64, u8, f64) {
    assert_eq!(a.dimensions(), b.dimensions());
    let (mut sum, mut max, mut differ) = (0u64, 0u8, 0u64);
    for (pa, pb) in a.pixels().zip(b.pixels()) {
        let d = pa.0.iter().zip(pb.0.iter()).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        sum += u64::from(d);
        max = max.max(d);
        differ += u64::from(d > 0);
    }
    let n = (a.width() * a.height()).max(1) as f64;
    (sum as f64 / n, max, differ as f64 / n)
}

fn crop(img: &image::RgbaImage, r: Rect) -> image::RgbaImage {
    image::imageops::crop_imm(img, r.min.x.round() as u32, r.min.y.round() as u32, r.width().round() as u32, r.height().round() as u32).to_image()
}

#[test]
fn the_instrument_windows_draw_standalone_as_in_the_app() {
    let out = std::env::var_os("STANDALONE_DIFF_DIR").map(PathBuf::from);
    let mut report = Vec::new();
    let mut worst = (0u8, 0.0f64);
    for plugin in INSTRUMENTS {
        let (mut app, t) = app_with(plugin);
        app.ui.juke_tabs.insert(t, soundcraft_ui_egui::juke_window::Tab::Kit);
        let mut host = fake_from(&app, t);
        // The fake host answers as the app does here.
        host.can_pick = InstrumentHost::can_pick_open(&app);
        host.switches = InstrumentHost::window_switches(&app, t);
        let mut ha = app_harness(app, t);
        settle(&mut ha);
        let in_app = ha.render().unwrap_or_else(|e| panic!("{plugin}: {e}"));
        drop(ha);
        let mut hs = plug_harness(host, true);
        settle(&mut hs);
        let rect = hs.state().rect.intersect(Rect::from_min_size(Pos2::ZERO, SCREEN));
        assert!(rect.width() > 300.0 && rect.height() > 200.0, "{plugin}: drew {rect:?}");
        // A plug-in window opens at `size`: it must hold the whole window, with no empty margin.
        let want = soundcraft_editors::instruments::size(plugin).unwrap();
        assert!((rect.size() - want).abs().max_elem() <= 1.0, "{plugin}: drew {:?}, but its window opens at {want:?}", rect.size());
        let alone = hs.render().unwrap_or_else(|e| panic!("{plugin}: {e}"));
        let (a, b) = (crop(&in_app, rect), crop(&alone, rect));
        let (mean, max, share) = diff(&a, &b);
        if let Some(d) = &out {
            let _ = std::fs::create_dir_all(d);
            let _ = a.save(d.join(format!("{plugin}-app.png")));
            let _ = b.save(d.join(format!("{plugin}-standalone.png")));
        }
        report.push(format!("{plugin}: {}x{} px, {:.4}% pixels differ, mean {mean:.4}, max {max}", a.width(), a.height(), share * 100.0));
        worst = (worst.0.max(max), worst.1.max(share));
    }
    eprintln!("{}", report.join("\n"));
    assert!(worst.0 <= 1 && worst.1 < 1e-4, "{}", report.join("\n"));
}

fn press(h: &mut Harness<Plug>, pos: Pos2, pressed: Option<bool>) {
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        h.input_mut().events.push(egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.step();
}

/// Drags up from `at`; returns the operations during the drag and the gesture ends after it.
fn drag(h: &mut Harness<Plug>, at: Pos2) -> (Vec<(String, Value, Option<String>)>, usize) {
    h.state_mut().host.ops.clear();
    h.state_mut().host.ends = 0;
    press(h, at, None);
    press(h, at, Some(true));
    for k in 1..=8 {
        press(h, at - vec2(0.0, 5.0 * k as f32), None);
    }
    press(h, at - vec2(0.0, 40.0), Some(false));
    press(h, pos2(1.0, 1.0), None);
    h.run_steps(2);
    let s = h.state_mut();
    (std::mem::take(&mut s.host.ops), s.host.ends)
}

#[test]
fn a_drag_on_each_window_reaches_the_host_as_one_gesture() {
    for plugin in INSTRUMENTS {
        let (app, t) = app_with(plugin);
        let host = fake_from(&app, t);
        drop(app);
        let mut h = plug_harness(host, false);
        h.run_steps(4);
        let r = h.state().rect;
        let mut found = None;
        'scan: for fy in (4..24).map(|k| k as f32 / 25.0) {
            for fx in (1..25).map(|k| k as f32 / 25.0) {
                let at = pos2(r.left() + r.width() * fx, r.top() + r.height() * fy);
                let (ops, ends) = drag(&mut h, at);
                let params: Vec<&(String, Value, Option<String>)> = ops.iter().filter(|o| o.0 == "mix.instrument_param" && o.2.is_some()).collect();
                if params.len() < 2 || ends == 0 || params.len() != ops.len() {
                    continue;
                }
                let key = params[0].2.clone();
                assert!(params.iter().all(|o| o.2 == key), "{plugin}: one gesture: {ops:?}");
                let id = params[0].1["param"].as_str().unwrap_or_default().to_string();
                let last = params.iter().rev().find(|o| o.1["param"] == id.as_str()).and_then(|o| o.1["value"].as_f64()).unwrap_or(f64::NAN) as f32;
                assert_eq!(h.state().host.ins.params.get(&id).copied(), Some(last), "{plugin}: the host's instrument follows");
                assert!(soundcraft_dsp::plugin_info(plugin).is_some_and(|i| i.param(&id).is_some()), "{plugin}: {id} is a parameter");
                found = Some((id, at - r.min, params.len()));
                break 'scan;
            }
        }
        let (id, at, n) = found.unwrap_or_else(|| panic!("{plugin}: no drag found a control"));
        eprintln!("{plugin}: drag at {at:?} → {n} merged changes of {id}, then the gesture's end");
    }
}

#[test]
fn loading_content_goes_through_the_host() {
    use egui_kittest::kittest::Queryable;
    let tone = dir().join("tone.wav").to_string_lossy().into_owned();
    // Lift: Load Sample… picks a file and asks for the load.
    let (app, t) = app_with("sampler");
    let mut host = fake_from(&app, t);
    host.pick = Some(tone.clone());
    let mut h = plug_harness(host, false);
    h.run_steps(4);
    h.get_by_label("Load Sample…").click();
    h.run_steps(3);
    let s = &h.state().host;
    assert_eq!(s.picked, ["mix.sampler_load"]);
    assert_eq!(s.ops.iter().map(|o| (o.0.as_str(), o.1.clone())).collect::<Vec<_>>(), [("mix.sampler_load", json!({"track": t.0, "path": tone}))]);
    // Juke: a pad's Load picks a file into its first cell.
    let (app, t) = app_with("juke");
    let mut host = fake_from(&app, t);
    host.pick = Some(tone.clone());
    let mut h = plug_harness(host, false);
    h.run_steps(4);
    h.get_all_by_label("Load a sample onto the pad").next().unwrap_or_else(|| panic!("no Load")).click();
    h.run_steps(3);
    let s = &h.state().host;
    assert_eq!(s.picked, ["mix.kit_sample_load"]);
    let load: Vec<_> = s.ops.iter().filter(|o| o.0 == "mix.kit_sample_load").map(|o| o.1.clone()).collect();
    assert_eq!(load, [json!({"track": t.0, "pad": 1, "layer": 1, "robin": 1, "path": tone})]);
    assert!(s.drops.contains(&DropTarget::KitImport { pad: None }) && s.drops.contains(&DropTarget::KitImport { pad: Some(0) }));
    // The Pad view's sample cells are drop targets.
    h.state_mut().host.drops.clear();
    h.get_by_label("Pad").click();
    h.run_steps(3);
    assert!(h.state().host.drops.contains(&DropTarget::KitCell { pad: 0, layer: 0, robin: 0 }), "{:?}", h.state().host.drops);
    // Cicada: the wave display is a drop target and its menu imports a wavetable.
    let (app, t) = app_with("wavetable_synth");
    let mut h = plug_harness(fake_from(&app, t), false);
    h.run_steps(4);
    assert!(h.state().host.drops.contains(&DropTarget::Wavetable));
    h.get_by_label("Wave display").click_secondary();
    h.run_steps(3);
    h.get_by_label("Import Wavetable...").click();
    h.run_steps(3);
    assert_eq!(h.state().host.wavetables, [None]);
    // Pantry: Load… opens the host's loader; Clear empties the shelves through the host.
    let (app, t) = app_with("multisampler");
    let mut h = plug_harness(fake_from(&app, t), false);
    h.run_steps(4);
    h.get_by_label("Load…").click();
    h.run_steps(3);
    assert_eq!(h.state().host.pantry, [false]);
    h.get_by_label("Clear").click();
    h.run_steps(3);
    assert_eq!(h.state().host.ops.iter().map(|o| o.0.as_str()).collect::<Vec<_>>(), ["mix.multisample_clear"]);
}
