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
        "fs_dist" | "fs_amp" | "fs_sat" | "fs_tape" => Category::Harmonic,
        "fs_comp" | "fs_twine" | "fs_transient" | "fs_swale" | "fs_sift" => Category::Dynamics,
        "fs_filter" | "fs_manners" | "fs_vint" => Category::Eq,
        "fs_reverb" | "fs_chamber" => Category::Reverb,
        "fs_mod" => Category::Modulation,
        "fs_pitch" => Category::PitchShift,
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
        assert!(!d.is_instrument);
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
        let want = run_reference(d.as_mut(), info.sidechain, &input, None, &[]);
        assert_audible(e.id, &want);
        for h in &HOSTS {
            let mut p = host_plugin(h, e);
            let got = run_host(p.as_mut(), &input, None, &[]);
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
        let want = run_reference(d.as_mut(), info.sidechain, &input, None, &changes);
        let mut plain = reference(e, 2, &[]);
        let untouched = run_reference(plain.as_mut(), info.sidechain, &input, None, &[]);
        assert!(want != untouched, "{}: the parameters change the sound", e.id);
        for h in &HOSTS {
            let mut p = host_plugin(h, e);
            for (id, v) in &params {
                assert!(p.set_param(&host_param(id), *v), "{} {id}", label(h, e));
            }
            let got = run_host(p.as_mut(), &input, None, &changes);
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
        // The engines keep nothing beyond their parameters, so the shell's blob is all of it.
        assert!(soundcraft_dsp::create(e.id).unwrap().save_state().is_none(), "{} has engine state", e.id);
        let params = spread_params(e, 0.73);
        let mut d = reference(e, 2, &params);
        let want = run_reference(d.as_mut(), info.sidechain, &input, None, &[]);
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
            let got = run_host(b.as_mut(), &input, None, &[]);
            assert_identical(&format!("{} after reload", label(h, e)), &got, &want);
        }
    }
}

#[test]
fn the_sidechain_reaches_comp() {
    let input = signal(FRAMES);
    let key = key_signal(FRAMES);
    for e in EXPORTS.iter().filter(|e| soundcraft_dsp::plugin_info(e.id).unwrap().sidechain) {
        assert_eq!(e.id, "fs_comp");
        let mut d = reference(e, 2, &[]);
        let keyed = run_reference(d.as_mut(), true, &input, Some(&key), &[]);
        let mut d = reference(e, 2, &[]);
        let unkeyed = run_reference(d.as_mut(), true, &input, None, &[]);
        assert!(keyed != unkeyed, "the key changes Comp's sound");
        for h in &HOSTS {
            let mut p = host_plugin(h, e);
            let got = run_host(p.as_mut(), &input, Some(&key), &[]);
            assert_identical(&format!("{} keyed", label(h, e)), &got, &keyed);
        }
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
        let want = run_reference(d.as_mut(), info.sidechain, &mono, None, &[]);
        let mut p = host_plugin(&Host::Vst3, e);
        p.prepare(RATE, BLOCK, 1);
        let got = run_host(p.as_mut(), &mono, None, &[]);
        assert_identical(&format!("{} mono", e.id), &got, &want);
    }
}
