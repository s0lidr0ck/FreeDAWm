//! A single-plug-in file (`FreeDAWm Comp`, built with `FREEDAWM_PLUGIN_EXPORT=fs_comp` as
//! `cargo xtask plugins` builds it) exposes only Comp, under the same ids as the all-in-one
//! bundle, and sounds the same; and it lives in one process with the bundle (another binary of
//! the same code) without the two getting in each other's way.

mod common;

use common::*;
use soundcraft_dsp::Plugin;
use soundcraft_plugin_export::export;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Builds the crate's cdylib exposing only `fs_comp` in a separate target folder.
fn build_single() -> PathBuf {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("plugin-export-single-target");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let st = Command::new(cargo)
        .args(["build", "--quiet", "--lib", "-p", "soundcraft-plugin-export", "--manifest-path"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .env("FREEDAWM_PLUGIN_EXPORT", "fs_comp")
        .env_remove("RUSTFLAGS")
        .status()
        .expect("run cargo");
    assert!(st.success(), "building the single-plug-in binary failed");
    target.join("debug").join(lib_name())
}

#[test]
fn a_single_plugin_file_exposes_only_its_plugin_and_shares_a_process_with_the_bundle() {
    let comp = export("fs_comp").unwrap();
    let delay = export("fs_delay").unwrap();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));

    let (v, c) = install(&build_single(), &tmp.join(format!("plugin-export-single-{}", std::process::id())), "FreeDAWm Comp");
    assert_eq!(soundcraft_vst3_host::add_search_dir(&v), 1, "one VST3 class in FreeDAWm Comp.vst3");
    assert_eq!(soundcraft_clap_host::add_search_dir(&c), 1, "one CLAP descriptor in FreeDAWm Comp.clap");
    let found = soundcraft_vst3_host::scan_paths(std::slice::from_ref(&v));
    assert_eq!(found.iter().map(|d| (d.id.as_str(), d.name.as_str())).collect::<Vec<_>>(), vec![(vst3_id(comp).as_str(), "FreeDAWm Comp")]);
    let found = soundcraft_clap_host::scan_paths(std::slice::from_ref(&c));
    assert_eq!(found.iter().map(|d| (d.id.as_str(), d.name.as_str())).collect::<Vec<_>>(), vec![(clap_id(comp).as_str(), "FreeDAWm Comp")]);

    let input = signal(FRAMES / 2);
    let key = key_signal(FRAMES / 2);
    let mut d = reference(comp, 2, &[]);
    let want = run_reference(d.as_mut(), true, &input, Some(&key), &[], &[]);
    // The single-file Comps run the first part, stay alive while the bundle loads, then run the
    // rest: the output must be the engine's, uninterrupted.
    let cut = 47 * BLOCK;
    let half = |s: &[Vec<f32>], r: std::ops::Range<usize>| s.iter().map(|ch| ch[r.clone()].to_vec()).collect::<Vec<_>>();
    let (in_a, in_b, key_a, key_b) = (half(&input, 0..cut), half(&input, cut..input[0].len()), half(&key, 0..cut), half(&key, cut..key[0].len()));
    let mut single: Vec<(&str, Box<dyn Plugin>, Vec<Vec<f32>>)> = Vec::new();
    for (name, p) in [("VST3", soundcraft_vst3_host::create(&vst3_id(comp))), ("CLAP", soundcraft_clap_host::create(&clap_id(comp)))] {
        let mut p = p.unwrap_or_else(|| panic!("{name}: Comp does not instantiate from its own file"));
        p.prepare(RATE, BLOCK, 2);
        let a = run_host(p.as_mut(), &in_a, Some(&key_a), &[], &[]);
        single.push((name, p, a));
    }

    // The bundle in the same process: a second binary with the same code and symbols.
    let (bv, bc) = install(&built_binary(), &tmp.join(format!("plugin-export-both-{}", std::process::id())), "FreeDAWm FireStation");
    assert_eq!(soundcraft_vst3_host::add_search_dir(&bv), soundcraft_plugin_export::EXPORTS.len());
    assert_eq!(soundcraft_clap_host::add_search_dir(&bc), soundcraft_plugin_export::EXPORTS.len());
    let mut d = reference(delay, 2, &[]);
    let want_delay = run_reference(d.as_mut(), false, &input, None, &[], &[]);
    for (name, p) in [("VST3", soundcraft_vst3_host::create(&vst3_id(delay))), ("CLAP", soundcraft_clap_host::create(&clap_id(delay)))] {
        let mut p = p.unwrap_or_else(|| panic!("{name}: Delay does not instantiate from the bundle"));
        p.prepare(RATE, BLOCK, 2);
        assert_identical(&format!("bundle {name} Delay beside the single Comp"), &run_host(p.as_mut(), &input, None, &[], &[]), &want_delay);
    }
    for (name, mut p, mut got) in single {
        let b = run_host(p.as_mut(), &in_b, Some(&key_b), &[], &[]);
        for (g, x) in got.iter_mut().zip(b) {
            g.extend(x);
        }
        assert_identical(&format!("single {name} keyed, across the bundle's load"), &got, &want);
    }
    let loaded = soundcraft_vst3_host::loaded_paths();
    let has = |dir: &Path| loaded.iter().any(|p| p.starts_with(dir));
    assert!(has(&v) && has(&bv), "both VST3 binaries are loaded: {loaded:?}");
}
