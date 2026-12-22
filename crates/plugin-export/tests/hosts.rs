//! End to end: the exported binary (the all-in-one `FreeDAWm FireStation` bundle) loaded by
//! FreeDAWm's own VST3 host and CLAP host, each exported plug-in checked against the same
//! `soundcraft_dsp` engine run directly: scan, parameters, bit-identical audio, parameter
//! changes and automation at sample offsets, state, the sidechain and latency.

mod common;

use common::*;
use soundcraft_dsp::{Category, Plugin, Unit};
use soundcraft_plugin_export::{EXPORTS, Export};
use std::path::PathBuf;
use std::sync::OnceLock;

fn installed() -> &'static (PathBuf, PathBuf) {
    static DIRS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    DIRS.get_or_init(|| {
        let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("plugin-export-bundle-{}", std::process::id()));
        let (v, c) = install(&built_binary(), &root, "FreeDAWm FireStation");
        assert_eq!(soundcraft_vst3_host::add_search_dir(&v), EXPORTS.len(), "VST3 classes in the bundle");
        assert_eq!(soundcraft_clap_host::add_search_dir(&c), EXPORTS.len(), "CLAP descriptors in the bundle");
        (v, c)
    })
}

/// Where FreeDAWm's own browser files each one (from its VST3 sub-categories and CLAP features).
fn category(e: &Export) -> Category {
    match e.id {
        "fs_delay" => Category::Delay,
        "fs_dist" | "fs_amp" | "fs_sat" | "fs_tape" | "keel" | "heft" => Category::Harmonic,
        "fs_comp" | "fs_twine" | "fs_transient" | "fs_swale" | "fs_sift" | "lull" | "fs_levelup" | "fs_shale" => Category::Dynamics,
        "fs_filter" | "fs_manners" | "fs_vint" | "rez" | "fs_cleanq" | "fs_copyq" => Category::Eq,
        "fs_reverb" | "fs_chamber" => Category::Reverb,
        "fs_mod" => Category::Modulation,
        "fs_pitch" | "autopitch" => Category::PitchShift,
        "sprawl" | "spectrum" | "loudness" | "phase_meter" | "tuner" => Category::Other,
        "subtractive_synth" | "fm_synth" | "wavetable_synth" | "sampler" | "multisampler" | "juke" => Category::Instrument,
        other => panic!("{other}: no expected category"),
    }
}

enum Host {
    Vst3,
    Clap,
}

fn host_plugin(h: &Host, e: &Export) -> Box<dyn Plugin> {
    installed();
    let mut p = match h {
        Host::Vst3 => soundcraft_vst3_host::create(&vst3_id(e)),
        Host::Clap => soundcraft_clap_host::create(&clap_id(e)),
    }
    .unwrap_or_else(|| panic!("{} does not instantiate", e.id));
    p.prepare(RATE, BLOCK, 2);
    p
}

const HOSTS: [Host; 2] = [Host::Vst3, Host::Clap];

fn label(h: &Host, e: &Export) -> String {
    format!("{} via {}", e.id, if matches!(h, Host::Vst3) { "VST3" } else { "CLAP" })
}

#[test]
fn both_hosts_list_every_plugin_with_names_vendor_and_categories() {
    let (v, c) = installed();
    let found = soundcraft_vst3_host::scan_paths(std::slice::from_ref(v));
    assert_eq!(found.len(), EXPORTS.len());
    for e in &EXPORTS {
        let d = found.iter().find(|d| d.id == vst3_id(e)).unwrap_or_else(|| panic!("VST3 {} missing", e.id));
        assert_eq!(d.name, e.name);
        assert_eq!(d.vendor, "FreeDAWm");
        assert_eq!(d.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(d.sub_categories.join("|"), e.vst3_sub_categories);
        assert_eq!(d.category, category(e), "{}", e.id);
        assert_eq!(d.is_instrument, e.info().unwrap().is_instrument, "{}", e.id);
    }
    let found = soundcraft_clap_host::scan_paths(std::slice::from_ref(c));
    assert_eq!(found.len(), EXPORTS.len());
    for e in &EXPORTS {
        let d = found.iter().find(|d| d.id == clap_id(e)).unwrap_or_else(|| panic!("CLAP {} missing", e.id));
        assert_eq!(d.plugin_id, format!("com.freedawm.{}", e.id));
        assert_eq!(d.name, e.name);
        assert_eq!(d.vendor, "FreeDAWm");
        let want: Vec<&str> = e.clap_features.iter().map(|f| f.trim_end_matches('\0')).collect();
        assert_eq!(d.features, want);
        assert_eq!(d.category, category(e), "{}", e.id);
    }
}

#[test]
fn both_hosts_see_every_parameter_with_its_range_and_labels() {
    installed();
    for e in &EXPORTS {
        let dsp = soundcraft_dsp::plugin_info(e.id).unwrap();
        for h in &HOSTS {
            let info = match h {
                Host::Vst3 => soundcraft_vst3_host::plugin_info(&vst3_id(e)),
                Host::Clap => soundcraft_clap_host::plugin_info(&clap_id(e)),
            }
            .unwrap();
            // The VST3 host hides the bypass parameter (it is the host's bypass switch).
            let want: Vec<_> = dsp.params.iter().filter(|p| !(matches!(h, Host::Vst3) && p.id == "bypass")).collect();
            assert_eq!(info.params.len(), want.len(), "{}", label(h, e));
            for p in want {
                let q = info.param(&host_param(p.id)).unwrap_or_else(|| panic!("{}: {} missing", label(h, e), p.id));
                // CLAP shows a parameter's group (`module`) as a path before its name.
                let name = match h {
                    Host::Clap if !p.group.is_empty() => format!("{}/{}", p.group, p.name),
                    _ => p.name.to_string(),
                };
                assert_eq!(q.name, name, "{}", label(h, e));
                match p.unit {
                    Unit::Toggle => assert_eq!(q.unit, Unit::Toggle, "{} {}", label(h, e), p.id),
                    // A two-way list has one VST3 step, which FreeDAWm's VST3 host reads as a
                    // toggle (DAWs show it as a list from `kIsList`).
                    Unit::Choice if matches!(h, Host::Vst3) && p.choices.len() == 2 => {
                        assert_eq!(q.unit, Unit::Toggle, "{} {}", label(h, e), p.id)
                    }
                    Unit::Choice => {
                        assert_eq!(q.unit, Unit::Choice, "{} {}", label(h, e), p.id);
                        assert_eq!(q.choices, p.choices, "{} {}", label(h, e), p.id);
                    }
                    _ => {
                        assert_eq!((q.min, q.max), (p.min, p.max), "{} {}", label(h, e), p.id);
                        assert_eq!(q.default.to_bits(), p.default.to_bits(), "{} {} default", label(h, e), p.id);
                    }
                }
            }
        }
    }
}

#[test]
fn default_sound_is_bit_identical_to_the_engine() {
    let input = signal(FRAMES);
    for e in &EXPORTS {
        let info = soundcraft_dsp::plugin_info(e.id).unwrap();
        let mut d = reference(e, 2, &[]);
        let want = run_reference(d.as_mut(), info.sidechain, &input, None, &[], &melody(e));
        if plays_samples(e.id) {
            // Lift and Pantry have no sample until one is loaded: silent, as in the app.
            assert!(want.iter().flatten().all(|s| *s == 0.0), "{} without a sample", e.id);
        } else {
            assert_audible(e.id, &want);
        }
        for h in &HOSTS {
            let mut p = host_plugin(h, e);
            let got = run_host(p.as_mut(), &input, None, &[], &melody(e));
            assert_identical(&label(h, e), &got, &want);
        }
    }
}

#[test]
fn parameters_and_automation_at_offsets_are_bit_identical() {
    let input = signal(FRAMES);
    for e in &EXPORTS {
        let info = soundcraft_dsp::plugin_info(e.id).unwrap();
        let params = spread_params(e, 0.21);
        // Three continuous parameters move mid-block, at offsets that are not block edges.
        let moving: Vec<_> = info.params.iter().filter(|p| !matches!(p.unit, Unit::Toggle | Unit::Choice)).take(3).collect();
        let mut changes = Vec::new();
        for (k, p) in moving.iter().enumerate() {
            changes.push(Change { at: 1000 + 37 * k, param: p.id, value: p.from_normalized(0.9) });
            changes.push(Change { at: 9000 + 101 * k, param: p.id, value: p.from_normalized(0.1) });
            changes.push(Change { at: 20_480, param: p.id, value: p.from_normalized(0.55) });
        }
        let mut d = reference(e, 2, &params);
        let want = run_reference(d.as_mut(), info.sidechain, &input, None, &changes, &melody(e));
        let mut plain = reference(e, 2, &[]);
        let untouched = run_reference(plain.as_mut(), info.sidechain, &input, None, &[], &melody(e));
        // A meter passes the audio untouched whatever its settings (its value is its readout).
        let meter = untouched == input && want == input;
        assert!(meter || plays_samples(e.id) || want != untouched, "{}: the parameters change the sound", e.id);
        for h in &HOSTS {
            let mut p = host_plugin(h, e);
            for (id, v) in &params {
                assert!(p.set_param(&host_param(id), *v), "{} {id}", label(h, e));
            }
            let got = run_host(p.as_mut(), &input, None, &changes, &melody(e));
            assert_identical(&label(h, e), &got, &want);
            for (id, v) in &params {
                if !moving.iter().any(|m| m.id == *id) {
                    assert_eq!(p.param(&host_param(id)).map(f32::to_bits), Some(v.to_bits()), "{} {id} read back", label(h, e));
                }
            }
        }
    }
}

#[test]
fn state_reloads_into_a_new_instance_exactly() {
    let input = signal(FRAMES / 2);
    for e in &EXPORTS {
        let info = soundcraft_dsp::plugin_info(e.id).unwrap();
        // Only CleanQ and CopyQ keep anything beyond their parameters (see
        // `engine_state_reaches_cleanq_and_copyq`).
        let own = soundcraft_dsp::create(e.id).unwrap().save_state().is_some();
        assert_eq!(own, matches!(e.id, "fs_cleanq" | "fs_copyq"), "{} engine state", e.id);
        let params = spread_params(e, 0.73);
        let mut d = reference(e, 2, &params);
        let want = run_reference(d.as_mut(), info.sidechain, &input, None, &[], &melody(e));
        for h in &HOSTS {
            let mut a = host_plugin(h, e);
            for (id, v) in &params {
                a.set_param(&host_param(id), *v);
            }
            // A CLAP plug-in saves the values it has been given: let one block deliver them (a
            // DAW is processing while it saves).
            let mut silence = vec![vec![0.0f32; BLOCK]; 2];
            a.process(&mut silence, BLOCK);
            let blob = a.save_state().unwrap_or_else(|| panic!("{}: no state", label(h, e)));
            drop(a);
            let mut b = host_plugin(h, e);
            assert!(b.load_state(&blob), "{}: state refused", label(h, e));
            for (id, v) in &params {
                assert_eq!(b.param(&host_param(id)).map(f32::to_bits), Some(v.to_bits()), "{} {id} after load", label(h, e));
            }
            let got = run_host(b.as_mut(), &input, None, &[], &melody(e));
            assert_identical(&format!("{} after reload", label(h, e)), &got, &want);
        }
    }
}

/// What each plug-in with a sidechain needs set to listen to it (the rest key from it as it is).
fn keyed_params(id: &str) -> Vec<(&'static str, f32)> {
    match id {
        // External key.
        "lull" => vec![("key", 1.0)],
        "fs_shale" => vec![("scSource", 1.0)],
        // Band 1 a dynamic bell at the key's pitch, its detector on the key (B1 Key).
        "fs_cleanq" => vec![
            ("b01_on", 2.0),
            ("b01_freq", soundcraft_dsp::plugins::fs::cleanq::clean_q_dsp::freq_to_knob(382.0)),
            ("b01_dyn", 1.0),
            ("b01_thr", -20.0),
            ("b01_range", -12.0),
            ("b01_listen", 1.0),
        ],
        _ => Vec::new(),
    }
}

#[test]
fn the_sidechain_reaches_every_plugin_that_has_one() {
    let input = signal(FRAMES);
    let key = key_signal(FRAMES);
    let keyed_ids: Vec<&str> = EXPORTS.iter().filter(|e| soundcraft_dsp::plugin_info(e.id).unwrap().sidechain).map(|e| e.id).collect();
    assert_eq!(keyed_ids, ["fs_comp", "rez", "lull", "fs_cleanq", "fs_shale"]);
    for e in EXPORTS.iter().filter(|e| keyed_ids.contains(&e.id)) {
        let params = keyed_params(e.id);
        let mut d = reference(e, 2, &params);
        let keyed = run_reference(d.as_mut(), true, &input, Some(&key), &[], &melody(e));
        let mut d = reference(e, 2, &params);
        let unkeyed = run_reference(d.as_mut(), true, &input, None, &[], &melody(e));
        assert!(keyed != unkeyed, "the key changes {}'s sound", e.id);
        for h in &HOSTS {
            let mut p = host_plugin(h, e);
            for (id, v) in &params {
                assert!(p.set_param(&host_param(id), *v), "{} {id}", label(h, e));
            }
            let got = run_host(p.as_mut(), &input, Some(&key), &[], &melody(e));
            assert_identical(&format!("{} keyed", label(h, e)), &got, &keyed);
            // No key routed (the host feeds silence): as with no sidechain at all.
            let mut p = host_plugin(h, e);
            for (id, v) in &params {
                p.set_param(&host_param(id), *v);
            }
            let silent = vec![vec![0.0f32; FRAMES]; 2];
            let got = run_host(p.as_mut(), &input, Some(&silent), &[], &melody(e));
            assert_identical(&format!("{} silent key", label(h, e)), &got, &unkeyed);
        }
    }
}

/// CleanQ's ceiling and CopyQ's targets (the engine's own state, kept by the shell and saved in
/// its blob) reach the engine: a blob carrying one sounds like the engine with it loaded.
#[test]
fn engine_state_reaches_cleanq_and_copyq() {
    use soundcraft_dsp::plugins::fs::cleanq::clean_q_ceiling::flat_ceiling;
    use soundcraft_dsp::plugins::fs::cleanq::clean_q_ceiling_state::CeilingState;
    use soundcraft_dsp::plugins::fs::copyq::profile::{CopyQState, Profile};
    use soundcraft_plugin_export::core::Shared;
    let input = signal(FRAMES / 2);
    let ceiling = CeilingState { shape: flat_ceiling(-60.0), ..CeilingState::default() };
    let copy = CopyQState { targets: vec![(1.0, Profile::tilt("Bright", 3.0))], source: Some(Profile::tilt("Flat", 0.0)) };
    let cases: [(&str, Vec<(&'static str, f32)>, Vec<u8>); 2] =
        [("fs_cleanq", vec![("ceilOn", 1.0)], ceiling.write()), ("fs_copyq", vec![("follow", 0.0)], copy.write())];
    for (id, params, state) in cases {
        let e = soundcraft_plugin_export::export(id).unwrap();
        let mut d = reference_with_state(e, 2, &params, &state);
        let want = run_reference(d.as_mut(), e.info().unwrap().sidechain, &input, None, &[], &melody(e));
        let mut d = reference(e, 2, &params);
        let without = run_reference(d.as_mut(), e.info().unwrap().sidechain, &input, None, &[], &melody(e));
        assert!(want != without, "{id}: the state changes the sound");
        let shared = Shared::new(e).unwrap();
        for (p, v) in &params {
            shared.set_from_outside(shared.info.params.iter().position(|q| q.id == *p).unwrap(), *v);
        }
        shared.set_engine_state(state.clone());
        let blob = shared.save_state(&shared.engine_state());
        for h in &HOSTS {
            let mut p = host_plugin(h, e);
            assert!(p.load_state(&blob), "{}: state refused", label(h, e));
            let got = run_host(p.as_mut(), &input, None, &[], &melody(e));
            assert_identical(&format!("{} with its state", label(h, e)), &got, &want);
            // Saved again (while processing) it still carries the engine's state.
            let again = p.save_state().unwrap();
            let mut q = host_plugin(h, e);
            assert!(q.load_state(&again));
            let got = run_host(q.as_mut(), &input, None, &[], &melody(e));
            assert_identical(&format!("{} saved while running", label(h, e)), &got, &want);
        }
    }
}

/// Shale's note per hit comes out of the VST3 event output bus and the CLAP note port, at the
/// samples the engine emits them.
#[test]
fn shale_sends_its_midi_notes_to_the_host() {
    let e = soundcraft_plugin_export::export("fs_shale").unwrap();
    // Separate hits (bursts with silence between) so the gate opens and closes on each.
    let input = key_signal(FRAMES);
    let params: Vec<(&'static str, f32)> = vec![("midiOut", 1.0)];
    let mut d = reference(e, 2, &params);
    let mut want = Vec::new();
    let ftz = soundcraft_sysmem::FlushDenormals::new();
    let mut ring = soundcraft_dsp::MidiOut::new();
    let mut start = 0;
    while start < FRAMES {
        let n = BLOCK.min(FRAMES - start);
        d.set_transport(&transport());
        let mut io: Vec<Vec<f32>> = input.iter().map(|ch| ch[start..start + n].to_vec()).collect();
        d.process_with_sidechain(&mut io, n, None);
        ring.clear();
        d.midi_out(&mut ring);
        want.extend(ring.events().iter().map(|ev| (start + ev.offset as usize, ev.msg)));
        start += n;
    }
    drop(ftz);
    assert!(want.iter().filter(|(_, m)| m[0] & 0xF0 == 0x90).count() >= 4, "Shale emits a note per hit: {want:?}");
    for h in &HOSTS {
        let mut p = host_plugin(h, e);
        for (id, v) in &params {
            p.set_param(&host_param(id), *v);
        }
        let mut got = Vec::new();
        let mut start = 0;
        while start < FRAMES {
            let n = BLOCK.min(FRAMES - start);
            p.set_transport(&transport());
            let mut io: Vec<Vec<f32>> = input.iter().map(|ch| ch[start..start + n].to_vec()).collect();
            p.process(&mut io, n);
            ring.clear();
            p.midi_out(&mut ring);
            got.extend(ring.events().iter().map(|ev| (start + ev.offset as usize, ev.msg)));
            start += n;
        }
        assert_eq!(got, want, "{}", label(h, e));
    }
}

#[test]
fn latency_and_tail_match_the_engine() {
    for e in &EXPORTS {
        let d = reference(e, 2, &[]);
        for h in &HOSTS {
            let p = host_plugin(h, e);
            assert_eq!(p.latency(), d.latency(), "{} latency", label(h, e));
            if matches!(h, Host::Vst3) {
                assert_eq!(p.tail_samples(), d.tail_samples(), "{} tail", label(h, e));
            }
        }
    }
}

#[test]
fn vst3_mono_is_bit_identical_to_a_mono_engine() {
    let input = signal(FRAMES / 2);
    let mono = vec![input[0].clone()];
    for e in &EXPORTS {
        let info = soundcraft_dsp::plugin_info(e.id).unwrap();
        let mut d = reference(e, 1, &[]);
        let want = run_reference(d.as_mut(), info.sidechain, &mono, None, &[], &melody(e));
        let mut p = host_plugin(&Host::Vst3, e);
        p.prepare(RATE, BLOCK, 1);
        let got = run_host(p.as_mut(), &mono, None, &[], &melody(e));
        assert_identical(&format!("{} mono", e.id), &got, &want);
    }
}

/// The instruments that play loaded samples only (silent standalone until the editor loads one).
fn plays_samples(id: &str) -> bool {
    matches!(id, "sampler" | "multisampler")
}

/// Every instrument plays its notes (and only an instrument has a note input): the notes reach
/// it at their offsets through the VST3 event input and the CLAP note port (both hosts send
/// notes as note events), bit-identical to the engine given the same notes at the same offsets.
#[test]
fn instruments_play_their_notes_at_their_offsets() {
    let silence = vec![vec![0.0f32; FRAMES]; 2];
    let instruments: Vec<&str> = EXPORTS.iter().filter(|e| e.info().unwrap().is_instrument).map(|e| e.id).collect();
    assert_eq!(instruments, ["subtractive_synth", "fm_synth", "wavetable_synth", "sampler", "multisampler", "juke"]);
    for e in EXPORTS.iter().filter(|e| instruments.contains(&e.id) && !plays_samples(e.id)) {
        let notes = melody(e);
        let mut d = reference(e, 2, &[]);
        let want = run_reference(d.as_mut(), false, &silence, None, &[], &notes);
        // The same notes a few frames later sound different: offsets matter.
        let late: Vec<Note> = notes.iter().map(|(at, m)| (at + 5, *m)).collect();
        let mut d = reference(e, 2, &[]);
        assert!(run_reference(d.as_mut(), false, &silence, None, &[], &late) != want, "{}", e.id);
        for h in &HOSTS {
            let mut p = host_plugin(h, e);
            let got = run_host(p.as_mut(), &silence, None, &[], &notes);
            assert_identical(&format!("{} notes", label(h, e)), &got, &want);
            // The input is not heard: an instrument has no audio input.
            let mut p = host_plugin(h, e);
            let got = run_host(p.as_mut(), &signal(FRAMES), None, &[], &notes);
            assert_identical(&format!("{} ignores audio in", label(h, e)), &got, &want);
        }
    }
}

/// Controllers and pitch bend reach a synth through the CLAP note port's MIDI dialect (a VST3
/// plug-in takes them only through IMidiMapping, which the shell does not offer).
#[test]
fn clap_controllers_and_pitch_bend_reach_the_synth() {
    let e = soundcraft_plugin_export::export("subtractive_synth").unwrap();
    let silence = vec![vec![0.0f32; FRAMES / 2]; 2];
    let mut notes = vec![(100, [0x90, 57, 100]), (20_000, [0x80, 57, 0])];
    notes.extend((0..40).map(|k| (2_000 + 300 * k, [0xE0, 0, (64 + k) as u8])));
    notes.extend((0..20).map(|k| (3_000 + 500 * k, [0xB0, 1, (6 * k) as u8])));
    notes.sort_by_key(|n| n.0);
    let mut d = reference(e, 2, &[]);
    let want = run_reference(d.as_mut(), false, &silence, None, &[], &notes);
    let plain: Vec<Note> = notes.iter().filter(|(_, m)| m[0] & 0xF0 <= 0x90).copied().collect();
    let mut d = reference(e, 2, &[]);
    assert!(run_reference(d.as_mut(), false, &silence, None, &[], &plain) != want, "the bend changes the sound");
    let h = &Host::Clap;
    let mut p = host_plugin(h, e);
    let got = run_host(p.as_mut(), &silence, None, &[], &notes);
    assert_identical(&label(h, e), &got, &want);
}

/// Juke's "Out 2" .. "Out 8" are extra stereo output buses / ports: a pad sent to Out 2 comes out
/// there (and not on the main output), bit-identical to the engine's own extra output.
#[test]
fn juke_extra_outputs_are_output_buses() {
    let e = soundcraft_plugin_export::export("juke").unwrap();
    let silence = vec![vec![0.0f32; FRAMES / 2]; 2];
    let notes = melody(e);
    // Pad 1 to Out 2; pads 2 and 3 to Out 8.
    let params: Vec<(&'static str, f32)> = vec![("p1_output", 1.0), ("p2_output", 7.0), ("p3_output", 7.0)];
    let mut d = reference(e, 2, &params);
    assert_eq!(d.extra_outputs(), ["Out 2", "Out 3", "Out 4", "Out 5", "Out 6", "Out 7", "Out 8"]);
    // The reference, block by block, reading each extra output after each block.
    let mut want_main = vec![Vec::new(), Vec::new()];
    let mut want_extra = vec![vec![Vec::new(), Vec::new()]; 7];
    let frames = silence[0].len();
    let mut start = 0;
    while start < frames {
        let n = BLOCK.min(frames - start);
        d.set_transport(&transport());
        for (at, msg) in notes.iter().filter(|(at, _)| (start..start + n).contains(at)) {
            d.midi_raw(at - start, *msg);
        }
        let mut io = vec![vec![0.0f32; n]; 2];
        d.process(&mut io, n);
        for (o, i) in want_main.iter_mut().zip(&io) {
            o.extend_from_slice(i);
        }
        for (k, w) in want_extra.iter_mut().enumerate() {
            let mut buf = vec![vec![0.0f32; n]; 2];
            assert!(d.read_output(k, &mut buf, n));
            for (o, b) in w.iter_mut().zip(&buf) {
                o.extend_from_slice(b);
            }
        }
        start += n;
    }
    assert_audible("juke Out 2", &want_extra[0]);
    assert_audible("juke Out 8", &want_extra[6]);
    for h in &HOSTS {
        let mut p = host_plugin(h, e);
        assert_eq!(p.extra_outputs(), ["Out 2", "Out 3", "Out 4", "Out 5", "Out 6", "Out 7", "Out 8"], "{}", label(h, e));
        p.set_outputs_taken(0x7F);
        for (id, v) in &params {
            assert!(p.set_param(&host_param(id), *v));
        }
        let mut got_main = vec![Vec::new(), Vec::new()];
        let mut got_extra = vec![vec![Vec::new(), Vec::new()]; 7];
        let mut start = 0;
        while start < frames {
            let n = BLOCK.min(frames - start);
            p.set_transport(&transport());
            for (at, msg) in notes.iter().filter(|(at, _)| (start..start + n).contains(at)) {
                p.midi_raw(at - start, *msg);
            }
            let mut io = vec![vec![0.0f32; n]; 2];
            p.process(&mut io, n);
            for (o, i) in got_main.iter_mut().zip(&io) {
                o.extend_from_slice(i);
            }
            for (k, g) in got_extra.iter_mut().enumerate() {
                let mut buf = vec![vec![0.0f32; n]; 2];
                assert!(p.read_output(k, &mut buf, n), "{} Out {}", label(h, e), k + 2);
                for (o, b) in g.iter_mut().zip(&buf) {
                    o.extend_from_slice(b);
                }
            }
            start += n;
        }
        assert_identical(&format!("{} main", label(h, e)), &got_main, &want_main);
        for k in 0..7 {
            assert_identical(&format!("{} Out {}", label(h, e), k + 2), &got_extra[k], &want_extra[k]);
        }
    }
}
