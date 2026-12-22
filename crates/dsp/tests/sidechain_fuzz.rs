//! Hostile keys: every plug-in with a sidechain input stays finite whatever its key and main input
//! carry (white noise, full-scale squares, DC, impulses, silence then a loud burst) at any
//! parameter values, extremes included; and with no key at all, as hosts leave it unconnected.
//! clap-validator found `fs_comp` putting out NaN with a white-noise key (its 33609 lane, keyed or
//! looking ahead, asked for so much gain reduction that the gain underflowed to zero and its diode
//! bridge solver divided by it); this sweeps every keyed plug-in the same way.

use soundcraft_dsp::{ParamInfo, Unit, create, plugins};

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const SIGNALS: &[&str] = &["noise", "loud noise", "square", "dc", "-dc", "impulses", "silence then loud", "silence"];

fn signal(kind: &str, len: usize, rng: &mut Rng) -> Vec<f32> {
    match kind {
        "noise" => (0..len).map(|_| rng.unit() * 2.0 - 1.0).collect(),
        "loud noise" => (0..len).map(|_| (rng.unit() * 2.0 - 1.0) * 8.0).collect(),
        "square" => (0..len).map(|i| if (i / 37) % 2 == 0 { 1.0 } else { -1.0 }).collect(),
        "dc" => vec![1.0; len],
        "-dc" => vec![-1.0; len],
        "impulses" => (0..len).map(|i| if i % 1000 == 0 { 1.0 } else { 0.0 }).collect(),
        "silence then loud" => (0..len).map(|i| if i < len / 2 { 0.0 } else { (rng.unit() * 2.0 - 1.0) * 4.0 }).collect(),
        _ => vec![0.0; len],
    }
}

/// A value for `p`: its extremes a third of the time, otherwise anywhere in range.
fn value(p: &ParamInfo, rng: &mut Rng) -> f32 {
    let v = match rng.below(6) {
        0 => p.min,
        1 => p.max,
        _ => p.min + (p.max - p.min) * rng.unit(),
    };
    match p.unit {
        Unit::Toggle | Unit::Choice => v.round(),
        _ => v,
    }
}

/// Runs `trials` random settings and signals through `id`; returns a description of each failure.
fn fuzz(id: &str, trials: usize, seed: u64) -> Vec<String> {
    let info = plugins().iter().copied().find(|i| i.id == id).unwrap_or_else(|| panic!("{id} is registered"));
    assert!(info.sidechain, "{id} takes a key");
    let mut rng = Rng(seed);
    let mut failures = Vec::new();
    for trial in 0..trials {
        let sr = if rng.below(2) == 0 { 48_000.0 } else { 44_100.0 };
        let block = [1usize, 64, 333, 512][rng.below(4)];
        let mut p = create(id).unwrap();
        p.prepare(sr, 512, 2);
        let settings: Vec<(&str, f32)> = info.params.iter().map(|param| (param.id, value(param, &mut rng))).collect();
        for (pid, v) in &settings {
            p.set_param(pid, *v);
        }
        let len = 12_000;
        let (mk, kk) = (SIGNALS[rng.below(SIGNALS.len())], SIGNALS[rng.below(SIGNALS.len())]);
        let main = signal(mk, len, &mut rng);
        let key = signal(kk, len, &mut rng);
        let mut io = [main.clone(), main];
        let key = [key.clone(), key];
        let keyed = rng.below(5) != 0;
        let mut pos = 0;
        let mut bad = None;
        while pos < len {
            let n = block.min(len - pos);
            // a parameter jump mid-stream, as an automation lane makes
            if pos >= len / 3 && pos < len / 3 + n {
                let param = &info.params[rng.below(info.params.len())];
                p.set_param(param.id, value(param, &mut rng));
            }
            let mut buf = vec![io[0][pos..pos + n].to_vec(), io[1][pos..pos + n].to_vec()];
            let kb = vec![key[0][pos..pos + n].to_vec(), key[1][pos..pos + n].to_vec()];
            p.process_with_sidechain(&mut buf, n, if keyed { Some(&kb) } else { None });
            if bad.is_none() {
                bad = buf.iter().flatten().position(|v| !v.is_finite()).map(|i| pos + i % n);
            }
            io[0][pos..pos + n].copy_from_slice(&buf[0]);
            io[1][pos..pos + n].copy_from_slice(&buf[1]);
            pos += n;
        }
        if let Some(at) = bad {
            let kk = if keyed { kk } else { "none" };
            failures.push(format!("{id} trial {trial}: main {mk}, key {kk}, sr {sr}, block {block}, first non-finite at {at}, params {settings:?}"));
        }
    }
    failures
}

fn check(id: &str, trials: usize, seed: u64) {
    let failures = fuzz(id, trials, seed);
    assert!(failures.is_empty(), "{} of {trials} trials went non-finite:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn fs_comp_stays_finite_with_hostile_keys() {
    check("fs_comp", 400, 0x0C0F_FEE1);
}

#[test]
fn fs_cleanq_stays_finite_with_hostile_keys() {
    check("fs_cleanq", 150, 0x0C1E_A4C1);
}

#[test]
fn rez_stays_finite_with_hostile_keys() {
    check("rez", 150, 0x0000_4E2A);
}

#[test]
fn lull_stays_finite_with_hostile_keys() {
    check("lull", 150, 0x0000_1011);
}

#[test]
fn fs_shale_stays_finite_with_hostile_keys() {
    check("fs_shale", 150, 0x05_4A1E);
}

/// The case clap-validator found, pinned down: every style on every lane, flat out (ratio and
/// amount at the top), a full-scale white-noise key or none, with and without look-ahead.
#[test]
fn fs_comp_every_style_flat_out_with_a_noise_key() {
    let info = plugins().iter().copied().find(|i| i.id == "fs_comp").unwrap();
    let styles = info.params.iter().find(|p| p.id == "style").unwrap().max as usize;
    let mut rng = Rng(0xBAD_C0DE);
    let len = 9_600;
    let noise = signal("noise", len, &mut rng);
    let main = signal("-dc", len, &mut rng);
    for style in 0..=styles {
        for lookahead in [0.0, 1.0] {
            for keyed in [true, false] {
                let mut p = create("fs_comp").unwrap();
                p.prepare(48_000.0, 512, 2);
                for param in info.params {
                    let id = param.id;
                    if id.ends_with("tyle") {
                        p.set_param(id, style as f32);
                    } else if id.ends_with("atio") || id.ends_with("mount") || id == "bOn" || id == "cOn" {
                        p.set_param(id, param.max);
                    }
                }
                p.set_param("lookahead", lookahead);
                let mut pos = 0;
                while pos < len {
                    let n = 512.min(len - pos);
                    let mut buf = vec![main[pos..pos + n].to_vec(), main[pos..pos + n].to_vec()];
                    let kb = vec![noise[pos..pos + n].to_vec(), noise[pos..pos + n].to_vec()];
                    p.process_with_sidechain(&mut buf, n, if keyed { Some(&kb) } else { None });
                    assert!(
                        buf.iter().flatten().all(|v| v.is_finite()),
                        "style {style}, look-ahead {lookahead}, keyed {keyed}: non-finite output by sample {}",
                        pos + n
                    );
                    pos += n;
                }
            }
        }
    }
}
