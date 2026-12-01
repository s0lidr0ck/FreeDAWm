//! (Tests) CleanQ's dynamic bands and the sidechain key.

use super::*;
use crate::plugins::fs::{FsPreset, factory_presets};

const SR: f32 = 48_000.0;

fn noise(len: usize, amp: f32, mut seed: u32) -> Vec<f32> {
    (0..len)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            amp * ((seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0)
        })
        .collect()
}

/// A stereo programme that makes dynamic bands move: noise under a 220 Hz tone (left) and a
/// 3 kHz tone (right) whose level swells and falls one and a half times a second.
fn swelling(len: usize) -> Vec<Vec<f32>> {
    let mut io = vec![noise(len, 0.05, 11), noise(len, 0.05, 12)];
    for (c, hz) in io.iter_mut().zip([220.0f32, 3000.0]) {
        for (i, v) in c.iter_mut().enumerate() {
            let t = i as f32 / SR;
            let amp = 0.05 + 0.6 * (std::f32::consts::TAU * 1.5 * t).sin().abs();
            *v += amp * (std::f32::consts::TAU * hz * t).sin();
        }
    }
    io
}

/// Every band in use, dynamics on the bells and shelves in every place, ranges both ways.
fn dynamic_bands(s: &mut CleanQ) {
    for b in 0..q::NUM_BANDS {
        let t = format!("b{:02}_", b + 1);
        s.set_param(&format!("{t}on"), 2.0);
        s.set_param(&format!("{t}type"), (b % 3) as f32);
        s.set_param(&format!("{t}place"), (b % 5) as f32);
        s.set_param(&format!("{t}dyn"), 1.0);
        s.set_param(&format!("{t}freq"), 0.1 + 0.035 * b as f32);
        s.set_param(&format!("{t}gain"), 0.4 + 0.01 * b as f32);
        s.set_param(&format!("{t}thr"), -45.0 + b as f32);
        s.set_param(&format!("{t}range"), if b % 3 == 0 { 9.0 } else { -12.0 });
    }
}

/// `io` through `s` in blocks of `block`, with `key` (as long as `io`) as the sidechain when
/// `keyed` (None = no key routed), else through plain `process`.
fn run_keyed(s: &mut CleanQ, io: &mut [Vec<f32>], block: usize, keyed: bool, key: Option<&[Vec<f32>]>) {
    let len = io.iter().map(Vec::len).min().unwrap_or(0);
    let mut buf: Vec<Vec<f32>> = io.iter().map(|_| vec![0.0; block]).collect();
    let mut kb: Vec<Vec<f32>> = key.map_or(Vec::new(), |k| k.iter().map(|_| vec![0.0; block]).collect());
    let mut pos = 0;
    while pos < len {
        let n = block.min(len - pos);
        for (b, c) in buf.iter_mut().zip(io.iter()) {
            b[..n].copy_from_slice(&c[pos..pos + n]);
        }
        if let Some(k) = key {
            for (b, c) in kb.iter_mut().zip(k.iter()) {
                b[..n].copy_from_slice(&c[pos..pos + n]);
            }
        }
        if keyed {
            s.process_with_sidechain(&mut buf, n, key.map(|_| kb.as_slice()));
        } else {
            s.process(&mut buf, n);
        }
        for (b, c) in buf.iter().zip(io.iter_mut()) {
            c[pos..pos + n].copy_from_slice(&b[..n]);
        }
        pos += n;
    }
}

/// Every fourth 512-sample block: the RMS of each side and the first sample of each side.
fn fingerprint(io: &[Vec<f32>]) -> Vec<f32> {
    let mut out = Vec::new();
    let len = io.iter().map(Vec::len).min().unwrap_or(0);
    for start in (0..len).step_by(512 * 4) {
        let end = (start + 512).min(len);
        for c in io {
            let s = &c[start..end];
            out.push((s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt());
        }
        for c in io {
            out.push(c[start]);
        }
    }
    out
}

/// The three settings the reference was rendered with, before the key existed: every band
/// dynamic, the same with the dynamic ceiling on against a flat ceiling, and the "Vocal cleanup"
/// factory preset (dynamic bands among plain ones).
fn reference_setups() -> Vec<(&'static str, CleanQ)> {
    let mut a = CleanQ::new();
    a.prepare(SR, 512, 2);
    dynamic_bands(&mut a);

    let mut b = CleanQ::new();
    b.prepare(SR, 512, 2);
    dynamic_bands(&mut b);
    b.set_param("ceilOn", 1.0);
    let state = clean_q_ceiling_state::CeilingState { shape: clean_q_ceiling::flat_ceiling(-30.0), ..Default::default() }.write();
    assert!(b.load_state(&state));

    let mut c = CleanQ::new();
    c.prepare(SR, 512, 2);
    let (_, json) = factory_presets("fs_cleanq").iter().find(|(n, _)| *n == "Vocal cleanup").expect("preset");
    let p = FsPreset::parse(json, &CLEANQ_INFO).expect("parses");
    for (id, v) in &p.values {
        c.set_param(id, *v);
    }
    vec![("all dynamic", a), ("all dynamic, ceiling", b), ("Vocal cleanup", c)]
}

/// Existing sessions sound the same: CleanQ with dynamic bands renders as it did before the
/// key was added (the stored fingerprint was written by the code before the change), within the
/// tolerance the neighbouring reference tests use (`plugins::golden`).
#[test]
fn dynamic_bands_render_as_before_the_key() {
    let mut names = Vec::new();
    let mut got = Vec::new();
    for (name, mut s) in reference_setups() {
        let mut io = swelling(96_000);
        run_keyed(&mut s, &mut io, 512, false, None);
        assert!(io.iter().flatten().all(|v| v.is_finite()), "{name}");
        names.push(name);
        got.push(fingerprint(&io));
    }
    crate::plugins::golden::check(&names, &got, super::self_reference::REF, "src/plugins/fs/cleanq/self_reference.rs");
}
