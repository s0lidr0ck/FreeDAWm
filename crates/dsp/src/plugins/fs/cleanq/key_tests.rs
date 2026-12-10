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

    // With a key routed and every band's Key Off (the default), the render is the same again,
    // bit for bit with the unkeyed one.
    let key = vec![noise(96_000, 0.9, 5), noise(96_000, 0.9, 6)];
    for ((name, mut s), want) in reference_setups().into_iter().zip(&got) {
        let mut io = swelling(96_000);
        run_keyed(&mut s, &mut io, 512, true, Some(&key));
        assert_eq!(&fingerprint(&io), want, "{name}: a key changes nothing while every band listens to itself");
    }
}

fn tone(len: usize, hz: f32, amp: f32) -> Vec<f32> {
    (0..len).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / SR).sin()).collect()
}

/// `len` samples of silence with a burst of `hz` (`burst` samples long) at each of `at`.
fn bursts(len: usize, hz: f32, amp: f32, burst: usize, at: &[usize]) -> Vec<f32> {
    let mut v = vec![0.0f32; len];
    for &a in at {
        for (k, s) in v.iter_mut().skip(a).take(burst).enumerate() {
            *s = amp * (std::f32::consts::TAU * hz * k as f32 / SR).sin();
        }
    }
    v
}

/// RMS of `x[from..to]`.
fn rms(x: &[f32], from: usize, to: usize) -> f32 {
    let s = &x[from..to.min(x.len())];
    (s.iter().map(|v| v * v).sum::<f32>() / s.len().max(1) as f32).sqrt()
}

/// Band 1: a dynamic bell at `hz` with no static gain, pulled down by up to 12 dB when its
/// detector goes over -20 dB, listening to `listen`, in `place`.
fn keyed_band(hz: f64, listen: f32, place: i32) -> CleanQ {
    let mut s = CleanQ::new();
    s.prepare(SR, 512, 2);
    s.set_param("b01_on", 2.0);
    s.set_param("b01_type", q::TYPE_BELL as f32);
    s.set_param("b01_place", place as f32);
    s.set_param("b01_freq", q::freq_to_knob(hz));
    s.set_param("b01_gain", q::gain_to_knob(0.0));
    s.set_param("b01_dyn", 1.0);
    s.set_param("b01_thr", -20.0);
    s.set_param("b01_range", -12.0);
    s.set_param("b01_listen", listen);
    s
}

#[test]
fn cleanq_takes_a_key_and_every_band_listens_to_itself_by_default() {
    assert!(CLEANQ_INFO.sidechain, "the host offers a key source");
    let s = CleanQ::new();
    for slot in 0..q::NUM_BANDS {
        assert_eq!(s.param(CLEANQ_PARAMS[listen_param(slot)].id), Some(LISTEN_SELF));
    }
    // Factory presets say nothing about it: every band's Key stays Off.
    for (name, json) in factory_presets("fs_cleanq") {
        let p = FsPreset::parse(json, &CLEANQ_INFO).expect("parses");
        assert!(p.values.keys().all(|k| !k.ends_with("_listen")), "{name}");
    }
}

/// Bands with Key Off do not hear the key at all: no key, an absent key and a loud key all render
/// the same, bit for bit.
#[test]
fn bands_on_self_ignore_the_key() {
    let key = vec![noise(48_000, 0.9, 5), noise(48_000, 0.9, 6)];
    let mut outs = Vec::new();
    for (keyed, k) in [(false, None), (true, None), (true, Some(key.as_slice()))] {
        let mut s = CleanQ::new();
        s.prepare(SR, 512, 2);
        dynamic_bands(&mut s);
        let mut io = swelling(48_000);
        run_keyed(&mut s, &mut io, 512, keyed, k);
        outs.push(io);
    }
    assert_eq!(outs[0], outs[1]);
    assert_eq!(outs[0], outs[2]);
}

/// "Dip the bass at 60 Hz only when the kick hits": the band pulls the bass's 60 Hz down while
/// the kick plays and lets it back up between hits; with Key Off the same band pulls it down all
/// the time (the bass is always over the threshold).
#[test]
fn a_band_on_key_dips_only_while_the_key_plays() {
    let len = 48_000;
    let bass = tone(len, 60.0, 0.3);
    let kick = bursts(len, 60.0, 0.9, 4_800, &[12_000, 36_000]);
    let key = vec![kick.clone(), kick];
    let steady = rms(&bass, 0, len);

    let mut s = keyed_band(60.0, LISTEN_KEY, q::PLACE_STEREO);
    let mut io = vec![bass.clone(), bass.clone()];
    run_keyed(&mut s, &mut io, 512, true, Some(&key));
    let during = rms(&io[0], 14_000, 16_000);
    let between = rms(&io[0], 28_000, 34_000);
    assert!(during < steady * 0.5, "the kick pulls the bass down: {during} vs {steady}");
    assert!((between / steady - 1.0).abs() < 0.05, "and lets it back up between hits: {between} vs {steady}");

    let mut own = keyed_band(60.0, LISTEN_SELF, q::PLACE_STEREO);
    let mut io = vec![bass.clone(), bass.clone()];
    run_keyed(&mut own, &mut io, 512, true, Some(&key));
    assert!(rms(&io[0], 28_000, 34_000) < steady * 0.5, "with Key Off the bass pulls itself down");

    // The detector filter is the band's own: a key with no energy near 60 Hz does nothing.
    let hat = bursts(len, 8_000.0, 0.9, 4_800, &[12_000, 36_000]);
    let mut s = keyed_band(60.0, LISTEN_KEY, q::PLACE_STEREO);
    let mut io = vec![bass.clone(), bass.clone()];
    run_keyed(&mut s, &mut io, 512, true, Some(&[hat.clone(), hat]));
    assert!((rms(&io[0], 14_000, 16_000) / steady - 1.0).abs() < 0.05, "a hi-hat key leaves the 60 Hz alone");
}

/// No key routed: a band with Key On does nothing dynamic. It renders exactly as the same band with
/// its dynamics off (its static setting), shows no movement, and never falls back to the track.
#[test]
fn a_band_on_key_without_a_key_stays_static() {
    let len = 24_000;
    let bass = tone(len, 60.0, 0.3);
    let mut stat = keyed_band(60.0, LISTEN_KEY, q::PLACE_STEREO);
    stat.set_param("b01_dyn", 0.0);
    stat.set_param("b01_gain", q::gain_to_knob(3.0));
    let mut want = vec![bass.clone(), bass.clone()];
    run_keyed(&mut stat, &mut want, 512, false, None);
    for keyed in [false, true] {
        let mut s = keyed_band(60.0, LISTEN_KEY, q::PLACE_STEREO);
        s.set_param("b01_gain", q::gain_to_knob(3.0));
        let mut io = vec![bass.clone(), bass.clone()];
        run_keyed(&mut s, &mut io, 512, keyed, None);
        assert_eq!(io, want, "keyed {keyed}");
        assert_eq!(s.dyn_offset_db(0), 0.0);
        assert_eq!(s.analysis().map(|a| a.live.get(LIVE_DYN.start)), Some(0.0));
    }
    // A key that does not cover the block is no key either.
    let mut s = keyed_band(60.0, LISTEN_KEY, q::PLACE_STEREO);
    s.set_param("b01_gain", q::gain_to_knob(3.0));
    let short = vec![vec![0.9f32; 10], vec![0.9f32; 10]];
    let mut io = vec![bass[..512].to_vec(), bass[..512].to_vec()];
    s.process_with_sidechain(&mut io, 512, Some(&short));
    assert_eq!(io[0], want[0][..512]);
}

/// First sample from `from` at which the tone has dipped below half its level (64-sample RMS
/// windows, every 16 samples), if any.
fn dip_at(x: &[f32], from: usize, steady: f32) -> Option<usize> {
    (from..x.len().saturating_sub(64)).step_by(16).find(|&i| rms(x, i, i + 64) < steady * 0.5)
}

/// The key stays aligned with the audio it controls in each latency mode CleanQ has (the
/// dynamic ceiling off: none; on: its frame, 2048 at 48 kHz, 4096 at 96 kHz; CleanQ has no
/// linear-phase mode): with a click on the key and a tone on the track, the dip lands on the
/// click, as late in the output as the plug-in's reported latency and no earlier.
#[test]
fn the_dip_lands_on_the_click_in_every_latency_mode() {
    for (sr, ceiling) in [(48_000.0f32, false), (48_000.0, true), (96_000.0, false), (96_000.0, true)] {
        let len = sr as usize;
        let at = len / 2;
        let tone_at = |hz: f32, amp: f32| -> Vec<f32> { (0..len).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / sr).sin()).collect() };
        let track = tone_at(1000.0, 0.3);
        // The click: 2 ms of the band's frequency, loud.
        let mut click = vec![0.0f32; len];
        for (k, v) in click.iter_mut().skip(at).take((sr * 0.002) as usize).enumerate() {
            *v = 0.9 * (std::f32::consts::TAU * 1000.0 * k as f32 / sr).sin();
        }
        let mut s = keyed_band(1000.0, LISTEN_KEY, q::PLACE_STEREO);
        s.set_param("b01_range", -24.0);
        s.set_param("b01_thr", -50.0);
        s.set_param("dynAttack", 0.0);
        s.set_param("ceilOn", if ceiling { 1.0 } else { 0.0 });
        s.prepare(sr, 512, 2);
        let mut io = vec![track.clone(), track.clone()];
        run_keyed(&mut s, &mut io, 512, true, Some(&[click.clone(), click]));
        let lat = s.latency();
        let want_lat = match (ceiling, sr > 50_000.0) {
            (false, _) => 0,
            (true, false) => 2048,
            (true, true) => 4096,
        };
        assert_eq!(lat, want_lat, "sr {sr}, ceiling {ceiling}");
        let steady = rms(&track, 0, len);
        let dip = dip_at(&io[0], lat + len / 8, steady).unwrap_or(usize::MAX);
        let ms = (sr / 1000.0) as usize;
        assert!(dip >= at + lat, "sr {sr}, ceiling {ceiling}: the dip at {dip} comes before the click at {}", at + lat);
        assert!(dip <= at + lat + 4 * ms, "sr {sr}, ceiling {ceiling}: the dip at {dip} is late for the click at {}", at + lat);
    }
}

/// Mono and stereo keys, read in the band's place as Comp reads them in its channel mode: a
/// mono key (the host's single buffer, or the same on both sides) moves Stereo, Left, Right and
/// Mid bands and leaves a Side band alone (a mono key has no side); a key on the left only
/// moves a Left band and not a Right one.
#[test]
fn mono_and_stereo_keys_follow_the_band_place() {
    let len = 24_000;
    let bass = tone(len, 60.0, 0.3);
    let kick = bursts(len, 60.0, 0.9, 12_000, &[6_000]);
    let silent = vec![0.0f32; len];
    let steady = rms(&bass, 0, len);
    let moved = |place: i32, key: &[Vec<f32>]| {
        let mut s = keyed_band(60.0, LISTEN_KEY, place);
        let mut io = vec![bass.clone(), bass.clone()];
        run_keyed(&mut s, &mut io, 512, true, Some(key));
        // The band's channel: Right is processed on the right, the others show on the left.
        let ch = usize::from(place == q::PLACE_RIGHT);
        rms(&io[ch], 12_000, 16_000) < steady * 0.6
    };
    let mono = vec![kick.clone()];
    let both = vec![kick.clone(), kick.clone()];
    let left = vec![kick.clone(), silent];
    for place in [q::PLACE_STEREO, q::PLACE_LEFT, q::PLACE_RIGHT, q::PLACE_MID] {
        assert!(moved(place, &mono), "mono key, place {place}");
        assert!(moved(place, &both), "mono source on both sides, place {place}");
    }
    assert!(!moved(q::PLACE_SIDE, &mono), "a mono key has no side");
    assert!(moved(q::PLACE_LEFT, &left));
    assert!(!moved(q::PLACE_RIGHT, &left));
    assert!(moved(q::PLACE_STEREO, &left), "Stereo hears the louder side");
}

/// The keyed path allocates nothing: the engine and the ceiling's buffers, and the host's, keep
/// their addresses across blocks with a key, without one, and with the switches flipping; a
/// non-finite key is silence.
#[test]
fn the_keyed_path_does_not_allocate_and_stays_finite() {
    let mut s = CleanQ::new();
    s.prepare(SR, 256, 2);
    dynamic_bands(&mut s);
    s.set_param("ceilOn", 1.0);
    let engine_ptr: *const CleanQDsp = &*s.dsp;
    let ceil_bufs = s.dyn_ceil.buffer_fingerprint();
    let mut io = vec![tone(256, 220.0, 0.7), tone(256, 3000.0, 0.7)];
    let key = vec![noise(256, 0.9, 1), vec![f32::NAN; 256]];
    let ptrs: Vec<(*const f32, usize)> = io.iter().map(|c| (c.as_ptr(), c.capacity())).collect();
    for blk in 0..1000 {
        for slot in 0..q::NUM_BANDS {
            s.set_param(CLEANQ_PARAMS[listen_param(slot)].id, ((blk / 10 + slot) % 2) as f32);
        }
        let k = if blk % 3 == 0 { None } else { Some(key.as_slice()) };
        s.process_with_sidechain(&mut io, 256, k);
        assert!(io.iter().flatten().all(|v| v.is_finite()), "block {blk}");
    }
    assert_eq!(engine_ptr, &*s.dsp as *const CleanQDsp);
    assert_eq!(ceil_bufs, s.dyn_ceil.buffer_fingerprint());
    assert_eq!(ptrs, io.iter().map(|c| (c.as_ptr(), c.capacity())).collect::<Vec<_>>());
}
