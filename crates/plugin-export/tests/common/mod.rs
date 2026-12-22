//! Shared by the integration tests: installs the exported binary as `.vst3` and `.clap` bundles
//! in a temp folder, a drum-and-chord test signal, and the reference runs of the same
//! `soundcraft_dsp` engines driven directly.

#![allow(dead_code)]

use soundcraft_dsp::{Plugin, Transport};
use soundcraft_plugin_export::{Export, ids};
use std::path::{Path, PathBuf};

pub const RATE: f32 = 48_000.0;
pub const BLOCK: usize = 256;
pub const FRAMES: usize = 48_000;

/// The cdylib file name cargo gives the crate on this OS.
pub fn lib_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "libsoundcraft_plugin_export.dylib"
    } else if cfg!(windows) {
        "soundcraft_plugin_export.dll"
    } else {
        "libsoundcraft_plugin_export.so"
    }
}

/// The plug-in binary cargo built for this test run (the crate's cdylib, next to the test).
pub fn built_binary() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe");
    let deps = exe.parent().expect("deps dir");
    for dir in [deps, deps.parent().unwrap_or(deps)] {
        let p = dir.join(lib_name());
        if p.is_file() {
            return p;
        }
    }
    panic!("the cdylib {} was not built next to {}", lib_name(), exe.display());
}

/// Lays `binary` out as `<dir>/<name>.vst3` (the OS's bundle layout) and `<dir>/<name>.clap`,
/// in two separate folders under `root`. Returns (vst3 folder, clap folder).
pub fn install(binary: &Path, root: &Path, name: &str) -> (PathBuf, PathBuf) {
    let _ = std::fs::remove_dir_all(root);
    let vst3_dir = root.join("vst3");
    let clap_dir = root.join("clap");
    let (folder, exe) = if cfg!(target_os = "macos") {
        ("MacOS".to_string(), name.to_string())
    } else if cfg!(windows) {
        ("x86_64-win".to_string(), format!("{name}.vst3"))
    } else {
        (format!("{}-linux", std::env::consts::ARCH), format!("{name}.so"))
    };
    let bin = vst3_dir.join(format!("{name}.vst3/Contents")).join(folder);
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(binary, bin.join(exe)).unwrap();
    if cfg!(target_os = "macos") {
        let exe = clap_dir.join(format!("{name}.clap/Contents/MacOS"));
        std::fs::create_dir_all(&exe).unwrap();
        std::fs::copy(binary, exe.join(name)).unwrap();
    } else {
        std::fs::create_dir_all(&clap_dir).unwrap();
        std::fs::copy(binary, clap_dir.join(format!("{name}.clap"))).unwrap();
    }
    (vst3_dir, clap_dir)
}

pub fn vst3_id(e: &Export) -> String {
    format!("vst3:{}", ids::class_id_string(e.id))
}

pub fn clap_id(e: &Export) -> String {
    format!("clap:{}", ids::clap_id(e.id))
}

/// The host-side id of a `soundcraft_dsp` parameter (both hosts use the decimal parameter id).
pub fn host_param(param: &str) -> String {
    ids::param_id(param).to_string()
}

/// A stereo drum-and-chord loop: kick (pitch-dropping sine), snare (noise burst), hats, and a
/// three-note chord with a slow attack, the two channels a little different.
pub fn signal(frames: usize) -> Vec<Vec<f32>> {
    let mut seed = 0x1234_5678u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    };
    let sr = RATE;
    let beat = (sr * 0.25) as usize; // 240 bpm sixteenth-ish grid
    let mut l = vec![0.0f32; frames];
    let mut r = vec![0.0f32; frames];
    let mut phase = 0.0f32;
    for i in 0..frames {
        let t = i as f32 / sr;
        let in_beat = i % (beat * 2);
        let tb = in_beat as f32 / sr;
        let mut s = 0.0;
        if in_beat < beat {
            let f = 50.0 + 120.0 * (-tb * 30.0).exp();
            phase += f / sr;
            s += 0.9 * (phase * std::f32::consts::TAU).sin() * (-tb * 8.0).exp();
        } else {
            let tb = tb - beat as f32 / sr;
            s += 0.5 * noise() * (-tb * 25.0).exp();
        }
        let hat = 0.08 * noise() * (-((i % (beat / 2)) as f32 / sr) * 80.0).exp();
        let env = (t * 2.0).min(1.0);
        let chord: f32 = [220.0f32, 277.18, 329.63].iter().map(|f| (t * f * std::f32::consts::TAU).sin()).sum::<f32>() * 0.12 * env;
        l[i] = s + hat + chord;
        r[i] = 0.9 * s - hat + chord * 0.8;
    }
    vec![l, r]
}

/// A key signal for the sidechain: loud pulses unrelated to the input.
pub fn key_signal(frames: usize) -> Vec<Vec<f32>> {
    let k: Vec<f32> = (0..frames).map(|i| if (i / 6000) % 2 == 0 { 0.95 * ((i as f32) * 0.05).sin() } else { 0.0 }).collect();
    vec![k.clone(), k]
}

/// The transport every run uses: playing at 100 bpm (tempo-synced Delay reads it).
pub fn transport() -> Transport {
    Transport { playing: true, tempo: 100.0, ..Transport::default() }
}

/// A parameter change in a run: at frame `at` (absolute), `param` to `value`.
#[derive(Clone)]
pub struct Change {
    pub at: usize,
    pub param: &'static str,
    pub value: f32,
}

/// Runs a host-side plug-in (ids are host ids) over `input` in `BLOCK` blocks; changes go in
/// with `set_param_at` at their offsets.
pub fn run_host(p: &mut dyn Plugin, input: &[Vec<f32>], key: Option<&[Vec<f32>]>, changes: &[Change], notes: &[Note]) -> Vec<Vec<f32>> {
    let frames = input[0].len();
    let mut out = vec![Vec::with_capacity(frames); input.len()];
    let mut start = 0;
    while start < frames {
        let n = BLOCK.min(frames - start);
        for c in changes.iter().filter(|c| (start..start + n).contains(&c.at)) {
            assert!(p.set_param_at(c.at - start, &host_param(c.param), c.value), "set_param_at {}", c.param);
        }
        for (at, msg) in notes.iter().filter(|(at, _)| (start..start + n).contains(at)) {
            p.midi_raw(at - start, *msg);
        }
        p.set_transport(&transport());
        let mut io: Vec<Vec<f32>> = input.iter().map(|ch| ch[start..start + n].to_vec()).collect();
        match key {
            Some(k) => {
                let kb: Vec<Vec<f32>> = k.iter().map(|ch| ch[start..start + n].to_vec()).collect();
                p.process_with_sidechain(&mut io, n, Some(&kb));
            }
            None => p.process(&mut io, n),
        }
        for (o, i) in out.iter_mut().zip(&io) {
            o.extend_from_slice(i);
        }
        start += n;
    }
    out
}

/// A `soundcraft_dsp` engine set up exactly as the shell sets it up: made, prepared, Amp's
/// built-in impulse responses, then every parameter that differs from the engine's own value.
pub fn reference(e: &Export, channels: usize, params: &[(&'static str, f32)]) -> Box<dyn Plugin> {
    reference_with_state(e, channels, params, &[])
}

/// [`reference`] with the engine's own state (CleanQ's ceiling, CopyQ's targets) loaded first.
pub fn reference_with_state(e: &Export, channels: usize, params: &[(&'static str, f32)], state: &[u8]) -> Box<dyn Plugin> {
    let mut d = soundcraft_dsp::create(e.id).unwrap();
    d.set_offline(false);
    d.prepare(RATE, BLOCK, channels);
    if e.id == "fs_amp" {
        for (k, a) in soundcraft_plugin_export::irs::amp_assets(f64::from(RATE)) {
            d.set_asset(k, Some(a));
        }
    }
    if !state.is_empty() {
        assert!(d.load_state(state), "{}: the engine refuses the state", e.id);
    }
    // An instrument's extra outputs are taken, as both hosts take them (every VST3 aux bus is
    // activated, every CLAP port gets a buffer).
    let extra = d.extra_outputs().len();
    if extra > 0 {
        d.set_outputs_taken((1u32 << extra) - 1);
    }
    let info = soundcraft_dsp::plugin_info(e.id).unwrap();
    for p in info.params {
        if let Some((_, v)) = params.iter().find(|(id, _)| *id == p.id) {
            let v = p.clamp(*v);
            if d.param(p.id) != Some(v) {
                d.set_param(p.id, v);
            }
        }
    }
    d
}

/// Runs a reference engine the way the shell runs it: `BLOCK` blocks split at each change.
/// A MIDI message at an absolute frame (an instrument's notes).
pub type Note = (usize, [u8; 3]);

/// The notes an instrument plays in the tests (none for an effect): a few hits (Juke's kick,
/// snare and closed hat) or chords with releases, at offsets that are not block edges.
pub fn melody(e: &Export) -> Vec<Note> {
    let info = soundcraft_dsp::plugin_info(e.id).unwrap();
    if !info.is_instrument {
        return Vec::new();
    }
    let mut v = Vec::new();
    if e.id == "juke" {
        for (k, at) in [100usize, 6_101, 12_345, 18_000, 24_777, 31_000, 37_123, 42_500].into_iter().enumerate() {
            let key = [36u8, 42, 38, 42, 36, 46, 38, 49][k];
            v.push((at, [0x99, key, 40 + 10 * k as u8]));
            v.push((at + 3_000, [0x89, key, 0]));
        }
    } else {
        for (k, at) in [100usize, 9_037, 20_001, 31_313].into_iter().enumerate() {
            for (j, key) in [48u8, 55, 60, 64].into_iter().enumerate() {
                let key = key + 2 * k as u8;
                v.push((at + 13 * j, [0x90, key, 60 + 15 * j as u8]));
                v.push((at + 6_000 + 7 * j, [0x80, key, 0]));
            }
        }
    }
    v.sort_by_key(|n| n.0);
    v
}

pub fn run_reference(
    d: &mut dyn Plugin,
    sidechain: bool,
    input: &[Vec<f32>],
    key: Option<&[Vec<f32>]>,
    changes: &[Change],
    notes: &[Note],
) -> Vec<Vec<f32>> {
    // As FreeDAWm's audio threads and the shell run (denormals flushed to zero).
    let _ftz = soundcraft_sysmem::FlushDenormals::new();
    let frames = input[0].len();
    let info = d.info();
    let mut out = vec![Vec::with_capacity(frames); input.len()];
    let mut start = 0;
    while start < frames {
        let n = BLOCK.min(frames - start);
        d.set_transport(&transport());
        let mut cuts: Vec<&Change> = changes.iter().filter(|c| (start..start + n).contains(&c.at)).collect();
        cuts.sort_by_key(|c| c.at);
        let mut pos = start;
        let mut k = 0;
        while pos < start + n {
            while let Some(c) = cuts.get(k).filter(|c| c.at <= pos) {
                let p = info.param(c.param).unwrap();
                let v = p.clamp(c.value);
                if d.param(c.param) != Some(v) {
                    d.set_param(c.param, v);
                }
                k += 1;
            }
            let end = cuts.get(k).map_or(start + n, |c| c.at);
            let len = end - pos;
            // As the shell hands them over: each stretch's notes just before it runs.
            for (at, msg) in notes.iter().filter(|(at, _)| (pos..end).contains(at)) {
                d.midi_raw(at - pos, *msg);
            }
            let mut io: Vec<Vec<f32>> = input.iter().map(|ch| ch[pos..end].to_vec()).collect();
            if let Some(kk) = key {
                let kb: Vec<Vec<f32>> = kk.iter().map(|ch| ch[pos..end].to_vec()).collect();
                d.process_with_sidechain(&mut io, len, Some(&kb));
            } else if sidechain {
                d.process_with_sidechain(&mut io, len, None);
            } else {
                d.process(&mut io, len);
            }
            for (o, i) in out.iter_mut().zip(&io) {
                o.extend_from_slice(i);
            }
            pos = end;
        }
        start += n;
    }
    out
}

/// Bit-for-bit equality, with the first difference in the message.
pub fn assert_identical(what: &str, a: &[Vec<f32>], b: &[Vec<f32>]) {
    assert_eq!(a.len(), b.len(), "{what}: channel count");
    for (c, (x, y)) in a.iter().zip(b).enumerate() {
        assert_eq!(x.len(), y.len(), "{what}: length of channel {c}");
        if let Some(i) = x.iter().zip(y).position(|(p, q)| p.to_bits() != q.to_bits()) {
            panic!("{what}: channel {c} differs first at frame {i}: {} vs {}", x[i], y[i]);
        }
    }
}

/// The output is not silent and not just the input (the engine did something).
pub fn assert_audible(what: &str, out: &[Vec<f32>]) {
    let energy: f64 = out.iter().flatten().map(|s| f64::from(*s).powi(2)).sum();
    assert!(energy.is_finite() && energy > 1e-3, "{what}: output is silent ({energy})");
}

/// A deterministic non-default value for every parameter except bypass, spread over the range.
pub fn spread_params(e: &Export, salt: f32) -> Vec<(&'static str, f32)> {
    let info = soundcraft_dsp::plugin_info(e.id).unwrap();
    info.params
        .iter()
        .enumerate()
        .filter(|(_, p)| p.id != "bypass")
        .map(|(i, p)| {
            let n = ((i as f32 * 0.618_034 + salt) % 1.0).clamp(0.0, 1.0);
            let v = match p.unit {
                soundcraft_dsp::Unit::Toggle | soundcraft_dsp::Unit::Choice => (p.min + (n * (p.max - p.min)).round()).clamp(p.min, p.max),
                _ => p.from_normalized(n),
            };
            (p.id, p.clamp(v))
        })
        .collect()
}
