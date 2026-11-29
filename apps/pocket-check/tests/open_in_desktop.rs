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
