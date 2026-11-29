//! FreeDAWm Pocket's "Send to FreeDAWm": the session file the phone writes, opened with the
//! desktop engine's own File > Open (`session.open`), rendered with the desktop's mixer, and its
//! instruments compared with what the desktop's own preset menu (`mix.instrument`) makes.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ClipContent, TrackKind};
use soundcraft_pocket::engine::{preset_count, preset_name};
use soundcraft_pocket::export;
use soundcraft_pocket::idea::Layer;
use soundcraft_pocket::pattern::{Roll, note};
use soundcraft_time::Range;

/// An idea of two layers: Burley's preset 5 with two slider changes and a macro moved, playing a
/// chord; Steeple's preset 2, quieter and muted, playing a line.
fn idea() -> Roll {
    let mut r = Roll::default();
    r.bpm = 104.0;
    r.set_sound(0, 0, 5);
    r.layers[0].edits.insert("cutoff".into(), 1800.0);
    r.layers[0].edits.insert("amp_release".into(), 700.0);
    r.layers[0].edits.insert("macro1".into(), 64.0);
    r.notes = vec![note(48, 0, 1920, 110), note(55, 0, 1920, 100), note(60, 960, 960, 90)];
    let mut second = Layer::new(2, 2, &[r.layers[0].color]);
    second.volume_db = -6.0;
    second.mute = true;
    second.notes = vec![note(72, 0, 240, 100), note(74, 480, 240, 100)];
    r.layers.push(second);
    r
}

fn open(text: &str, tag: &str) -> Engine {
    let path = std::env::temp_dir().join(format!("pocket-check-{tag}-{}.fdawm", std::process::id()));
    std::fs::write(&path, text).unwrap();
    let mut e = Engine::default();
    e.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);
    e
}

#[test]
fn a_pocket_session_opens_with_the_desktops_file_open() {
    let r = idea();
    let text = export::session_file(&r, "Pocket idea").unwrap();
    let e = open(&text, "open");
    let s = e.session();
    assert_eq!(s.name, "Pocket idea");
    assert_eq!(s.tempo.tempo_at_tick(0), 104.0);
    let m = s.tempo.meter_at_tick(0);
    assert_eq!((m.numerator, m.denominator), (4, 4));
    let tracks: Vec<_> = s.tracks.iter().filter(|t| t.kind == TrackKind::Instrument).collect();
    assert_eq!(tracks.len(), 2, "one instrument track per layer");
    for (t, layer) in tracks.iter().zip(&r.layers_now()) {
        assert_eq!(t.name, preset_name(layer.synth, layer.preset).unwrap());
        assert_eq!(t.color, layer.color);
        assert_eq!((t.mixer.volume_db, t.mixer.mute), (layer.volume_db, layer.mute));
        let ins = t.instrument.as_ref().unwrap();
        let want = export::instrument(layer).unwrap();
        assert_eq!(ins.plugin, want.plugin);
        assert_eq!(ins.params, want.params);
        assert_eq!(ins.preset, want.preset);
        assert_eq!(ins.modulation, want.modulation);
        let clip = &t.playlists[t.active_playlist].clips[0];
        let ClipContent::Midi { sequence } = &clip.content else { panic!("a MIDI clip") };
        let mut got: Vec<(u8, i64, i64, u8)> = sequence.notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity)).collect();
        let mut want: Vec<(u8, i64, i64, u8)> = layer.notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity)).collect();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want);
        assert_eq!(clip.start, 0);
        assert_eq!(clip.length, s.tempo.tick_to_samples(r.length(), s.sample_rate));
    }
    let burley = tracks[0].instrument.as_ref().unwrap();
    assert_eq!((burley.params["cutoff"], burley.params["amp_release"], burley.params["macro1"]), (1800.0, 700.0, 64.0));
}

#[test]
fn the_opened_session_plays_through_the_desktop_mixer() {
    let r = idea();
    let e = open(&export::session_file(&r, "Pocket idea").unwrap(), "render");
    let s = e.session();
    let bar = s.tempo.tick_to_samples(3840, s.sample_rate);
    let out = soundcraft_mix::render_range(s, Range::new(0, bar), 512);
    let n = out[0].len().max(1) as f32;
    let rms = (out.iter().flat_map(|c| c.iter()).map(|x| x * x).sum::<f32>() / (2.0 * n)).sqrt();
    assert!(rms > 0.003, "a bar of the idea is heard: rms {rms}");
    assert!(out.iter().flatten().all(|x| x.is_finite()));
}

/// Every factory preset of the three synths: the instrument Pocket writes is the one the
/// desktop's preset menu makes (`mix.instrument` with the preset's values, patch and name).
#[test]
fn the_instruments_are_what_the_desktops_preset_menu_makes() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks.last().unwrap().id;
    for synth in 0..3 {
        let id = soundcraft_pocket::engine::synth_id(synth).unwrap();
        for preset in 0..preset_count(synth) {
            let (_, text) = soundcraft_dsp::plugins::fs::factory_presets(id)[preset];
            let v: serde_json::Value = serde_json::from_str(text).unwrap();
            let p = soundcraft_dsp::plugins::fs::FsPreset::parse(text, soundcraft_dsp::plugin_info(id).unwrap()).unwrap();
            let name = preset_name(synth, preset).unwrap();
            e.execute(
                "mix.instrument",
                &json!({"track": t.0, "plugin": id, "params": p.values, "modulation": v.get("modulation").cloned().unwrap_or(serde_json::Value::Null), "preset": name}),
            )
            .unwrap();
            let desk = e.session().track(t).unwrap().instrument.clone().unwrap();
            let pocket = export::instrument(&Layer::new(synth, preset, &[])).unwrap();
            assert_eq!((pocket.plugin.as_str(), &pocket.preset), (desk.plugin.as_str(), &desk.preset), "{id} {name}");
            assert_eq!(pocket.params, desk.params, "{id} {name}: parameters");
            assert_eq!(pocket.modulation, desk.modulation, "{id} {name}: patch");
        }
    }
}

/// The first sample at or above a tenth of the loudest one: where a sound starts.
fn onset(out: &[Vec<f32>]) -> usize {
    let peak = out.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak > 1e-3, "something is heard");
    (0..out[0].len()).find(|&i| out.iter().any(|c| c[i].abs() >= peak * 0.1)).unwrap()
}

/// An idea with a synth layer playing a short note on beat 2, and an audio layer whose take
/// (recorded at 44.1 kHz, as some phones run) has a click on beat 2 too, nudged `nudge_ms`.
fn idea_with_audio(nudge_ms: f32) -> (Roll, export::Takes) {
    let mut r = Roll::default();
    r.bpm = 120.0;
    r.set_sound(0, 0, 0);
    r.notes = vec![note(60, 960, 240, 127)];
    let a = r.add_audio_layer().unwrap();
    let rate = 44_100u32;
    let n = (4.0 * 2.0 * 60.0 / 120.0 * f64::from(rate)) as usize; // two bars
    let mut take = vec![0.0f32; n];
    let beat2 = (0.5 * f64::from(rate)) as usize;
    for (i, x) in take[beat2..beat2 + 200].iter_mut().enumerate() {
        *x = if i % 2 == 0 { 0.8 } else { -0.8 };
    }
    let t = soundcraft_pocket::idea::Take { id: "tkcheck".into(), frames: n as u64, rate, peak: 0.8 };
    r.add_takes(a, vec![t]);
    r.set_audio(a, nudge_ms, -1.5);
    r.set_mix(a, -3.0, false, false);
    (r, export::Takes::from([(a, (take, rate))]))
}

fn open_bundle(bytes: &[u8], tag: &str) -> (Engine, serde_json::Value, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("pocket-check-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Pocket idea.fdawmz");
    std::fs::write(&path, bytes).unwrap();
    let mut e = Engine::default();
    let v = e.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    (e, v, dir)
}

/// "Send to FreeDAWm" with a recording: the bundle opens with the desktop's File > Open (which
/// unpacks it into a folder beside it), the audio track and its clip are where they belong, and
/// in the desktop's mixdown the recorded click starts with the MIDI note.
#[test]
fn a_bundle_with_a_recording_opens_and_plays_in_time_with_the_notes() {
    let (r, takes) = idea_with_audio(0.0);
    let bytes = export::bundle(&r, "Pocket idea", &takes).unwrap();
    let (e, v, dir) = open_bundle(&bytes, "bundle");
    assert_eq!(v["missing"].as_array().map(Vec::len), Some(0), "the audio file was found and read: {v}");
    let s = e.session().clone();
    let _ = std::fs::remove_dir_all(&dir);
    let audio: Vec<_> = s.tracks.iter().filter(|t| t.kind == TrackKind::Audio).collect();
    assert_eq!(audio.len(), 1);
    let t = audio[0];
    assert_eq!((t.name.as_str(), t.mixer.volume_db), ("Audio 1", -3.0));
    let clip = &t.playlists[t.active_playlist].clips[0];
    let len = s.tempo.tick_to_samples(r.length(), s.sample_rate);
    assert_eq!((clip.start, clip.length, clip.gain_db), (0, len, -1.5));
    let ClipContent::Audio { source, offset } = clip.content else { panic!("an audio clip") };
    assert_eq!(offset, 0);
    let pooled = s.pool.get(source).expect("the take's audio is loaded");
    assert_eq!(pooled.sample_rate(), s.sample_rate.hz(), "converted to the session's rate");
    // In the desktop's mixdown, the click and the note both start on beat 2.
    let beat2 = s.tempo.tick_to_samples(960, s.sample_rate) as usize;
    let mut only_audio = s.clone();
    only_audio.tracks.iter_mut().filter(|t| t.kind == TrackKind::Instrument).for_each(|t| t.mixer.mute = true);
    let mut only_synth = s.clone();
    only_synth.tracks.iter_mut().filter(|t| t.kind == TrackKind::Audio).for_each(|t| t.mixer.mute = true);
    let bar = s.tempo.tick_to_samples(3840, s.sample_rate);
    let a = onset(&soundcraft_mix::render_range(&only_audio, Range::new(0, bar), 512));
    let m = onset(&soundcraft_mix::render_range(&only_synth, Range::new(0, bar), 512));
    let ms = |d: usize| d as f64 / f64::from(s.sample_rate.hz()) * 1000.0;
    assert!(ms(a.abs_diff(beat2)) < 1.0, "the recording's click at {a}, beat 2 at {beat2}");
    assert!(ms(m.abs_diff(beat2)) < 5.0, "the note at {m}, beat 2 at {beat2}");
    assert!(ms(a.abs_diff(m)) < 5.0, "in time with each other: {} ms apart", ms(a.abs_diff(m)));
    // Both together: the recorded signal is in the mix.
    let both = soundcraft_mix::render_range(&s, Range::new(0, bar), 512);
    let at = |i: usize| both.iter().map(|c| c[i].abs()).fold(0.0f32, f32::max);
    assert!((beat2..beat2 + 400).map(at).fold(0.0f32, f32::max) > 0.1);
}

#[test]
fn a_nudge_moves_the_recording_in_the_desktop_too() {
    let (r, takes) = idea_with_audio(20.0);
    let (e, _, dir) = open_bundle(&export::bundle(&r, "Pocket idea", &takes).unwrap(), "nudge");
    let mut s = e.session().clone();
    let _ = std::fs::remove_dir_all(&dir);
    s.tracks.iter_mut().filter(|t| t.kind == TrackKind::Instrument).for_each(|t| t.mixer.mute = true);
    let bar = s.tempo.tick_to_samples(3840, s.sample_rate);
    let a = onset(&soundcraft_mix::render_range(&s, Range::new(0, bar), 512));
    let sr = f64::from(s.sample_rate.hz());
    let want = s.tempo.tick_to_samples(960, s.sample_rate) as usize + (0.020 * sr) as usize;
    assert!(a.abs_diff(want) as f64 <= 0.001 * sr, "nudged 20 ms later: {a} vs {want}");
}
