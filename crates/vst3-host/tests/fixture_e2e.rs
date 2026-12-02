//! End to end: build the test VST3 plugin in `tests/fixture` (a cdylib outside the workspace),
//! install it as a `.vst3` bundle in a temp folder, then scan → instantiate → process → params →
//! notes.

use soundcraft_dsp::{Category, Taper, Unit};

mod common;
use common::fixture_dir;

fn id_of(name: &str) -> String {
    let found = soundcraft_vst3_host::scan_paths(&[fixture_dir().to_path_buf()]);
    found.into_iter().find(|d| d.name == name).unwrap().id
}

#[test]
fn scan_lists_both_audio_modules_but_not_the_controller_class() {
    let dir = fixture_dir();
    let found = soundcraft_vst3_host::scan_paths(&[dir.to_path_buf()]);
    assert_eq!(found.len(), 3, "{found:?}");
    let g = found.iter().find(|d| d.name == "Fixture Gain").unwrap();
    // `uid()` lays out the first 8 bytes differently on Windows (COM GUID order).
    let want = if cfg!(windows) { "vst3:001D0A5C111122223333444455556666" } else { "vst3:5C0A1D00111122223333444455556666" };
    assert_eq!(g.id, want);
    assert_eq!(g.vendor, "SoundCraft tests", "factory vendor fills an empty class vendor");
    assert_eq!(g.version, "1.2.3");
    assert_eq!(g.sdk_version, "VST 3.8.0");
    assert_eq!(g.sub_categories, vec!["Fx"]);
    assert_eq!(g.category, Category::Other);
    assert!(!g.is_instrument);
    assert!(g.path.ends_with("Fixture.vst3"));
    let s = found.iter().find(|d| d.name == "Fixture Synth").unwrap();
    assert_eq!(s.category, Category::Instrument);
    assert!(s.is_instrument);
    let global = soundcraft_vst3_host::cached().unwrap();
    assert!(global.iter().any(|d| d.id == g.id) && global.iter().any(|d| d.id == s.id));
}

#[test]
fn info_exposes_visible_params_with_plain_ranges() {
    let gain = id_of("Fixture Gain");
    let info = soundcraft_vst3_host::plugin_info(&gain).unwrap();
    assert_eq!(info.id, gain);
    assert_eq!(info.short_name, "Fixture ");
    let ids: Vec<&str> = info.params.iter().map(|p| p.id).collect();
    assert_eq!(ids, vec!["7", "3", "12", "13", "14"], "hidden 9 and bypass 11 are skipped");
    let g = info.param("7").unwrap();
    assert_eq!((g.name, g.min, g.max, g.default, g.unit, g.taper), ("Gain", 0.0, 2.0, 1.0, Unit::Db, Taper::Linear));
    let mode = info.param("3").unwrap();
    assert_eq!((mode.unit, mode.min, mode.max), (Unit::Choice, 0.0, 2.0));
    assert_eq!(mode.choices, &["A", "B", "C"]);
    let f = info.param("12").unwrap();
    assert_eq!((f.unit, f.taper), (Unit::Hz, Taper::Log));
    assert!((f.min - 20.0).abs() < 1e-3 && (f.max - 20_000.0).abs() < 1e-1, "{f:?}");
    // Cached: the same leaked info every time.
    assert!(std::ptr::eq(info, soundcraft_vst3_host::plugin_info(&gain).unwrap()));
}

/// #599: a plugin whose `normalizedParamToPlain` is the identity (JUCE, the SDK's default
/// `Parameter`) gives SoundCraft a 0..1 range; its real values are only in its own text, which the
/// editor handle reads from the controller on the main thread only (see `editor_main_thread`).
#[test]
fn identity_mapped_param_text_is_read_on_the_main_thread_only() {
    let id = id_of("Fixture Gain");
    let level = soundcraft_vst3_host::plugin_info(&id).unwrap().param("13").unwrap();
    assert_eq!((level.min, level.max, level.unit), (0.0, 1.0, Unit::Db));
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id).unwrap();
    let mut ed = soundcraft_dsp::Plugin::editor(&mut p).expect("editor handle");
    if cfg!(any(target_os = "macos", windows)) {
        assert_eq!(ed.value_text("13", 0.375), None, "test threads are not the main thread");
    } else {
        assert_eq!(ed.value_text("13", 0.375).as_deref(), Some("\u{2212}6.0 dB"));
    }
}

/// A plugin that refuses `setupProcessing` in `kOffline` mode (the fixture gain does) is set up
/// in `kRealtime` for the render instead of staying unprepared and silent.
#[test]
fn offline_mode_refused_falls_back_to_realtime() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap();
    p.set_offline(true);
    p.prepare(44_100.0, 256, 2);
    assert_eq!(p.latency(), 3, "prepared after the retry");
    let mut io = vec![vec![0.5f32; 256], vec![-0.25f32; 256]];
    p.process(&mut io, 256);
    assert!(io[0].iter().all(|&x| (x - 0.25).abs() < 1e-6), "processes (in realtime mode): {:?}", &io[0][..4]);
}

#[test]
fn gain_processes_audio_and_follows_params() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap();
    p.prepare(44_100.0, 256, 2);
    assert_eq!(p.latency(), 3);
    // The controller was synced from the component state (gain 0.5), not the declared default.
    assert_eq!(p.param("7"), Some(0.5));
    let mut io = vec![vec![0.5f32; 256], vec![-0.25f32; 256]];
    p.process(&mut io, 256);
    assert!(io[0].iter().all(|&x| (x - 0.25).abs() < 1e-6), "{:?}", &io[0][..4]);
    assert!(p.set_param("7", 2.0));
    assert!(!p.set_param("9", 1.0), "hidden params are not exposed");
    assert!(!p.set_param("Gain", 1.0), "ids are VST3 ParamIDs");
    assert!(p.set_param("7", 5.0), "clamped");
    assert_eq!(p.param("7"), Some(2.0));
    assert!(p.set_param("12", 2000.0));
    assert!((p.param("12").unwrap() - 2000.0).abs() < 1e-2);
    assert!(p.set_param("3", 1.6));
    assert_eq!(p.param("3"), Some(2.0), "choices round");
    // A block larger than max_block is chunked.
    let mut io = vec![vec![0.5f32; 700], vec![-0.25f32; 700]];
    p.process(&mut io, 700);
    assert!(io[0].iter().all(|&x| (x - 1.0).abs() < 1e-6));
    assert!(io[1].iter().all(|&x| (x + 0.5).abs() < 1e-6));
    // Mono strip: the plugin accepts a mono arrangement; the session value is re-sent.
    p.prepare(48_000.0, 128, 1);
    let mut mono = vec![vec![0.25f32; 128]];
    p.process(&mut mono, 128);
    assert!(mono[0].iter().all(|&x| (x - 0.5).abs() < 1e-6), "{:?}", &mono[0][..4]);
    // Hostile shapes don't crash.
    p.process(&mut [], 64);
    let mut short = vec![vec![1.0f32; 4]];
    p.process(&mut short, 1_000_000);
    assert!(p.set_param("7", f32::NAN), "NaN becomes the default");
    assert_eq!(p.param("7"), Some(1.0));
    p.reset();
    p.prepare(f32::NAN, 0, 0);
    let mut io = vec![vec![0.1f32; 8]];
    p.process(&mut io, 8);
}

/// A plugin's auxiliary input is its sidechain: the info says it takes a key, the key reaches that
/// bus (the fixture adds it to its output), a mono key feeds both of its channels, and no key
/// leaves it silent.
#[test]
fn the_aux_input_takes_the_key() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap();
    assert!(p.info().sidechain, "an aux input bus offers a key");
    p.prepare(44_100.0, 256, 2);
    let mut io = vec![vec![0.5f32; 256], vec![-0.25f32; 256]];
    let key = vec![vec![0.125f32; 256], vec![0.0625f32; 256]];
    p.process_with_sidechain(&mut io, 256, Some(&key));
    assert!(io[0].iter().all(|&x| (x - 0.375).abs() < 1e-6), "{:?}", &io[0][..4]);
    assert!(io[1].iter().all(|&x| (x + 0.0625).abs() < 1e-6), "{:?}", &io[1][..4]);
    let mut io = vec![vec![0.5f32; 256], vec![-0.25f32; 256]];
    p.process_with_sidechain(&mut io, 256, Some(&key[..1]));
    assert!(io[1].iter().all(|&x| (x - 0.0).abs() < 1e-6), "a mono key on both sides: {:?}", &io[1][..4]);
    let mut io = vec![vec![0.5f32; 256], vec![-0.25f32; 256]];
    p.process(&mut io, 256);
    assert!(io[0].iter().all(|&x| (x - 0.25).abs() < 1e-6), "no key, no key left over: {:?}", &io[0][..4]);
}

#[test]
fn synth_plays_notes_at_their_offsets() {
    let id = id_of("Fixture Synth");
    let info = soundcraft_vst3_host::plugin_info(&id).unwrap();
    assert!(info.is_instrument);
    assert!(info.params.is_empty());
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
    p.note_on(10, 60, 127);
    p.note_off(40, 60);
    p.process(&mut io, 64);
    for (i, &x) in io[0].iter().enumerate() {
        let want = if (10..40).contains(&i) { 1.0 } else { 0.0 };
        assert!((x - want).abs() < 1e-6, "frame {i}: {x}");
    }
    assert_eq!(io[0], io[1]);
    // Offsets past the block are clamped into it; all_notes_off releases held notes.
    p.note_on(1000, 61, 64);
    let mut io = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
    p.process(&mut io, 64);
    assert!(io[0][62].abs() < 1e-6 && (io[0][63] - 64.0 / 127.0).abs() < 1e-6);
    p.all_notes_off();
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|x| x.abs() < 1e-6));
    // MIDI CC 7 reaches the parameter the plugin maps it to, and poly pressure arrives as an event,
    // each at its offset; an unmapped controller is dropped.
    p.midi(10, [0xA0, 60, 32]);
    p.midi(20, [0xB0, 7, 64]);
    p.midi(30, [0xB0, 1, 127]);
    p.process(&mut io, 64);
    assert!(io[0][9].abs() < 1e-6 && (io[0][10] - 32.0 / 127.0).abs() < 1e-6);
    assert!((io[0][20] - 64.0 / 127.0).abs() < 1e-6 && (io[0][63] - 64.0 / 127.0).abs() < 1e-6);
    p.midi(0, [0xB0, 7, 0]);
    p.process(&mut io, 64);
    // A SysEx reaches it whole at its offset, as a data event, before a note at the same offset.
    p.sysex(5, &[0xF0, 0x43, 0x10, 0x4C, 0xF7]);
    p.sysex(20, &[0xF0, 0x41, 0xF7]);
    p.process(&mut io, 64);
    assert!(io[0][4].abs() < 1e-6 && (io[0][5] - 67.0).abs() < 1e-6 && (io[0][19] - 67.0).abs() < 1e-6 && (io[0][20] - 65.0).abs() < 1e-6);
    p.sysex(3, &[0xF0, 0x7E, 0xF7]);
    p.note_on(3, 60, 127);
    p.process(&mut io, 64);
    assert!((io[0][3] - 1.0).abs() < 1e-6, "the note after the SysEx: {}", io[0][3]);
    p.all_notes_off();
    p.process(&mut io, 64);
    // Notes in a later sub-block of a chunked call land at the right frame.
    p.prepare(48_000.0, 32, 2);
    let mut io = vec![vec![0.0f32; 96], vec![0.0f32; 96]];
    p.note_on(50, 62, 127);
    p.process(&mut io, 96);
    assert!(io[0][49].abs() < 1e-6 && (io[0][50] - 1.0).abs() < 1e-6 && (io[0][95] - 1.0).abs() < 1e-6);
    // A mono strip downmixes the stereo output.
    p.prepare(48_000.0, 64, 1);
    let mut mono = vec![vec![0.0f32; 64]];
    p.process(&mut mono, 64);
    assert!(mono[0].iter().all(|&x| (x - 1.0).abs() < 1e-6), "the note is still held");
}

/// The synth's auxiliary output bus ("Aux", half its level) is an extra output a mixer channel
/// can take: active, read after `process` while taken, nothing while not.
#[test]
fn synth_aux_output_bus_is_read_when_taken() {
    let id = id_of("Fixture Synth");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    assert_eq!(p.extra_outputs(), vec!["Aux".to_string()]);
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
    let mut aux = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
    p.note_on(0, 60, 127);
    p.process(&mut io, 64);
    assert!(!p.read_output(0, &mut aux, 64), "not taken: not read");
    p.set_outputs_taken(1);
    p.process(&mut io, 64);
    assert!(p.read_output(0, &mut aux, 64));
    assert!(aux.iter().flatten().all(|x| (x - 0.5).abs() < 1e-6), "{:?}", &aux[0][..4]);
    assert!(io[0].iter().all(|x| (x - 1.0).abs() < 1e-6), "the main output as before");
    assert!(soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap().extra_outputs().is_empty(), "an effect offers none");
}

#[test]
fn many_instances_create_and_drop_cleanly() {
    let (g, s) = (id_of("Fixture Gain"), id_of("Fixture Synth"));
    for _ in 0..50 {
        let mut a = soundcraft_vst3_host::create(&g).unwrap();
        let b = soundcraft_vst3_host::create(&s).unwrap();
        let mut io = vec![vec![0.0f32; 32]; 2];
        a.process(&mut io, 32);
        drop(b);
    }
}

/// Smoke test against whatever real VST3 plugins are installed (none are required): scan, then
/// instantiate, prepare and process each one briefly. Set `FREEDAWM_VST3_SMOKE=1` to run it.
#[test]
fn installed_plugins_smoke() {
    if std::env::var_os("FREEDAWM_VST3_SMOKE").or_else(|| std::env::var_os("SOUNDCRAFT_VST3_SMOKE")).is_none() {
        return;
    }
    for d in soundcraft_vst3_host::scan() {
        eprintln!("found {} ({}) {:?} [{}] at {}", d.name, d.vendor, d.category, d.sub_categories.join("|"), d.path.display());
        let info = soundcraft_vst3_host::plugin_info(&d.id);
        eprintln!(
            "  info: {:?}",
            info.map(|i| (i.params.len(), i.params.iter().take(5).map(|p| (p.id, p.name, p.min, p.max, p.unit)).collect::<Vec<_>>()))
        );
        match soundcraft_vst3_host::instantiate(&d.id) {
            Ok(mut p) => {
                p.prepare(48_000.0, 512, 2);
                let mut io = vec![vec![0.1f32; 512], vec![0.1f32; 512]];
                p.process(&mut io, 512);
                eprintln!("  processed; latency {} out[0] {}", p.latency(), io[0][0]);
            }
            Err(e) => eprintln!("  instantiate: {e}"),
        }
    }
}

#[test]
fn state_saves_component_and_controller_and_restores_them() {
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param("7", 1.5));
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    let blob = p.save_state().expect("component state");
    assert!(blob.starts_with(b"SCV3"));
    let mut q = soundcraft_vst3_host::create(&id).unwrap();
    q.prepare(48_000.0, 64, 2);
    assert_eq!(q.param("7"), Some(0.5));
    assert!(q.load_state(&blob));
    assert_eq!(q.param("7"), Some(1.5), "controller synced from the restored component state");
    let mut io = vec![vec![0.5f32; 64]; 2];
    q.process(&mut io, 64);
    assert!(io[0].iter().all(|&x| (x - 0.75).abs() < 1e-6), "{:?}", &io[0][..4]);
    // The controller part (Freq) round-trips too: write one by hand.
    let mut custom = b"SCV3".to_vec();
    custom.extend_from_slice(&8u32.to_le_bytes());
    custom.extend_from_slice(&0.25f64.to_le_bytes());
    custom.extend_from_slice(&8u32.to_le_bytes());
    custom.extend_from_slice(&1.0f64.to_le_bytes());
    assert!(q.load_state(&custom));
    assert_eq!(q.param("7"), Some(0.5));
    assert!((q.param("12").unwrap() - 20_000.0).abs() < 1.0, "{:?}", q.param("12"));
    // A bare component state is accepted; hostile blobs are refused.
    assert!(q.load_state(&0.5f64.to_le_bytes()));
    assert_eq!(q.param("7"), Some(1.0));
    for bad in [&b""[..], b"SCV3", b"SCV3\xff\xff\xff\xff", &[0xffu8; 8][..], b"abc"] {
        assert!(!q.load_state(bad), "{bad:?}");
    }
    assert_eq!(q.param("7"), Some(1.0));
}

#[test]
fn state_reader_reads_while_another_thread_processes() {
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param("7", 1.5));
    p.process(&mut vec![vec![0.5f32; 64]; 2], 64);
    let mut reader = p.state_reader().expect("every VST3 component has a state");
    let blob = p.save_state().unwrap();
    let audio = std::thread::spawn(move || {
        for _ in 0..2_000 {
            p.process(&mut vec![vec![0.5f32; 64]; 2], 64);
        }
        p
    });
    while !audio.is_finished() {
        assert_eq!(reader.save_state().as_ref(), Some(&blob));
    }
    let p = audio.join().unwrap();
    assert_eq!(reader.save_state(), Some(blob));
    drop(p);
    assert_eq!(reader.save_state(), None);
}

#[test]
fn host_set_controller_param_survives_state_round_trip() {
    // Freq lives only in the controller (the processor ignores it), so processing never carries
    // the host's value there: the state save has to.
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param("7", 1.5));
    assert!(p.set_param("12", 200.0));
    let mut p = std::thread::spawn(move || {
        let mut io = vec![vec![0.5f32; 64]; 2];
        p.process(&mut io, 64);
        assert!(io.iter().flatten().all(|&x| (x - 0.75).abs() < 1e-4));
        p
    })
    .join()
    .unwrap();
    assert!((p.param("12").unwrap() - 200.0).abs() < 0.01);
    let blob = p.save_state().expect("state");
    let mut q = soundcraft_vst3_host::create(&id).unwrap();
    assert!(q.load_state(&blob));
    assert!((q.param("7").unwrap() - 1.5).abs() < 1e-4, "{:?}", q.param("7"));
    assert!((q.param("12").unwrap() - 200.0).abs() < 0.01, "{:?}", q.param("12"));
    assert!(q.set_param("12", 300.0));
    assert!(q.load_state(&blob));
    let mut r = soundcraft_vst3_host::create(&id).unwrap();
    assert!(r.load_state(&q.save_state().unwrap()));
    assert!((r.param("12").unwrap() - 200.0).abs() < 0.01, "a loaded state replaces earlier edits: {:?}", r.param("12"));
}

#[test]
fn editor_view_is_probed_and_edits_come_back_as_plain_values() {
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id).unwrap();
    // Editor windows are hosted on macOS and Windows; elsewhere the probe reports "unsupported".
    if cfg!(any(target_os = "macos", windows)) {
        assert_eq!(p.editor_size(), Ok((320, 240)));
    } else {
        assert!(p.editor_size().is_err());
    }
    let mut ed = soundcraft_dsp::Plugin::editor(&mut p).expect("editor handle");
    // The fixture "edits" Gain to 0.9 (normalized) when it gets the component handler.
    assert_eq!(ed.idle(), vec![("7".to_string(), 1.8)]);
    assert!(ed.idle().is_empty());
    if cfg!(any(target_os = "macos", windows)) {
        assert!(ed.open().unwrap_err().contains("main thread"), "test threads are not the main thread");
    } else {
        assert!(ed.open().is_err(), "unsupported elsewhere");
    }
    assert!(!ed.is_open());
    // The synth's controller has no view.
    let synth = soundcraft_vst3_host::instantiate_plugin(&id_of("Fixture Synth")).unwrap();
    assert!(synth.editor_size().is_err());
}

#[test]
fn vst3_program_change_reaches_the_program_parameter() {
    use soundcraft_dsp::Plugin as _;
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
    // The fixture maps program change on channel 1 to a 127-step parameter and outputs its value.
    p.midi_raw(10, [0xC0, 5, 0]);
    p.process(&mut io, 64);
    assert!(io[0][9].abs() < 1e-6 && (io[0][10] - 5.0 / 127.0).abs() < 1e-6, "{}", io[0][10]);
    assert_eq!(p.dropped_program_changes(), 0);
    // No mapping on channel 2: dropped and counted.
    p.midi_raw(0, [0xC1, 9, 0]);
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|&x| (x - 5.0 / 127.0).abs() < 1e-6));
    assert_eq!(p.dropped_program_changes(), 1);
}

#[test]
fn vst3_note_channel_is_kept() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
    // The fixture outputs velocity + channel; a note-off on another channel leaves the note held.
    p.midi_raw(10, [0x92, 60, 127]);
    p.midi_raw(20, [0x81, 60, 0]);
    p.midi_raw(30, [0x92, 60, 0]);
    p.process(&mut io, 64);
    for (i, &x) in io[0].iter().enumerate() {
        let want = if (10..30).contains(&i) { 3.0 } else { 0.0 };
        assert!((x - want).abs() < 1e-6, "frame {i}: {x}");
    }
    // Controllers are looked up on their own channel: CC 11 is mapped on channel 6 only.
    p.midi_raw(10, [0xB0, 11, 127]);
    p.midi_raw(20, [0xB5, 11, 64]);
    p.process(&mut io, 64);
    assert!(io[0][19].abs() < 1e-6 && (io[0][20] - 64.0 / 127.0).abs() < 1e-6);
}

#[test]
fn vst3_all_notes_off_closes_every_channel() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
    p.midi_raw(0, [0x90, 60, 127]);
    p.midi_raw(1, [0x9F, 60, 127]);
    p.midi_raw(2, [0x93, 62, 127]);
    p.process(&mut io, 64);
    assert!((io[0][63] - 4.0).abs() < 1e-6, "{}", io[0][63]);
    p.all_notes_off();
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|x| x.abs() < 1e-6), "every (channel, key) got its note-off");
}

/// Programs are read once, with the plugin's info: a hidden program-change parameter (the
/// fixture synth's) and no `IUnitInfo` list mean no programs to offer.
#[test]
fn programs_are_known_after_instantiation_and_empty_without_a_list() {
    let synth = id_of("Fixture Synth");
    soundcraft_vst3_host::plugin_info(&synth).unwrap();
    let p = soundcraft_vst3_host::programs(&synth).expect("known once instantiated");
    assert!(p.names.is_empty() && p.values.is_empty(), "{p:?}");
    assert_eq!(soundcraft_vst3_host::programs("vst3:00000000000000000000000000000000"), None);
}

/// A preset loads into the running instance through its state handle (component, then
/// controller), with no new instance: the same plugin then plays the preset's gain.
#[test]
fn state_handle_loads_into_the_running_instance() {
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param("7", 1.5));
    p.process(&mut vec![vec![0.5f32; 64]; 2], 64);
    let blob = p.save_state().unwrap();
    let mut q = soundcraft_vst3_host::create(&id).unwrap();
    q.prepare(48_000.0, 64, 2);
    // Running (its first values sent) before the preset arrives.
    q.process(&mut vec![vec![0.5f32; 64]; 2], 64);
    let mut handle = q.state_reader().unwrap();
    assert!(handle.load_state(&blob));
    assert_eq!(handle.save_state().as_ref(), Some(&blob), "the controller and component hold the preset");
    let mut io = vec![vec![0.5f32; 64]; 2];
    q.process(&mut io, 64);
    assert!(io[0].iter().all(|&x| (x - 0.75).abs() < 1e-6), "{:?}", &io[0][..4]);
    assert!(!handle.load_state(b"abc") && !handle.load_state(b"SCV3"));
    drop(q);
    assert!(!handle.load_state(&blob), "the instance is gone");
}

/// What a chord tool (Scaler, say) does on a click, from inside the host's own call into its
/// controller (the host's editor handle setting a value, under the host's editor lock): it
/// re-enters the host with begin/perform/endEdit, a host message with every kind of attribute
/// for its processor, an attribute list, the optional handler interfaces, interfaces the host
/// does not offer (asked with garbage in the out variable: the host must write null, else the
/// fixture ends the process), and `restartComponent` with every flag. The host survives it,
/// reports the plug-in's own edit, delivers the message, and the processor's notes come out on
/// its event output (the host gives it output event and parameter lists) on the next block.
/// Every click is the calling thread's last plug-in activity for the crash handler.
#[test]
fn a_click_in_a_chord_tool_reenters_the_host_with_everything_and_is_survived() {
    use soundcraft_dsp::Plugin;
    let id = id_of("Fixture Chords");
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id).unwrap();
    assert!(p.info().is_instrument);
    let ids: Vec<&str> = p.info().params.iter().map(|q| q.id).collect();
    assert_eq!(ids, vec!["1", "2"]);
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    let _ = ed.idle();
    for click in 1..=3u8 {
        // The click (the chord tool's GUI changing its own Chord, which reaches the controller
        // the same way).
        ed.set_param("1", f32::from(click));
        let edits = ed.idle();
        let octave = edits.iter().find(|(k, _)| k == "2").map(|(_, v)| *v);
        assert_eq!(octave, Some((1.0 + f32::from(click) / 6.0).round()), "the plug-in's own edit is reported: {edits:?}");
        let mut io = vec![vec![0.0f32; 64]; 2];
        p.process(&mut io, 64);
        assert_eq!(io[0][10], 3.0 * f32::from(click), "the chord's three notes went out on the event output");
    }
    // The thread that drove the clicks was last busy with this plug-in (what a crash right
    // now would report).
    let last = soundcraft_sysmem::crash::activities().into_iter().find(|(mine, _)| *mine).expect("a note on this thread");
    let [nid, name, label, _what] = soundcraft_sysmem::crash::activity_fields(&last.1);
    assert_eq!((nid, name), (id.as_str(), "Fixture Chords"), "{last:?}");
    assert_eq!(label, "Fixture Chords (SoundCraft tests 1.2.3, VST3)");
    // Torn down cleanly after all that.
    drop(ed);
    drop(p);
}
