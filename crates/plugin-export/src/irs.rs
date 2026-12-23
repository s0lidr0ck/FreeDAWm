//! The cabinet impulse responses FireStation Amp convolves with, built into the plug-in binary.
//!
//! In FreeDAWm an Amp module has no impulse response until the user picks one (`mix.module_ir`
//! hands it over as an asset, `Plugin::set_asset`); its Cabinet switch's "IR" position falls back
//! to the built-in cabinet meanwhile. A plug-in has no such picker yet, so the binary carries one
//! bundled response per amp (from `assets/amp-irs/`, see ATTRIBUTION.md) and hands each amp its
//! own when the plug-in is activated, made ready for the host's sample rate there (off the audio
//! thread): "IR" then works in any DAW. Built in rather than read from the bundle's Resources
//! folder so the `.clap` (a single file on Windows and Linux) works the same as the `.vst3`.

use soundcraft_dsp::SampleSource;
use soundcraft_dsp::plugins::fs::amp::{IR_KEYS, ImpulseAsset, NUM_AMPS};
use std::sync::Arc;

/// The Fender cabinet: a 1971 Twin Reverb 2x12, SM57 on the cap.
const FENDER: &[u8] = include_bytes!("../../../assets/amp-irs/Fender/1971 Fender Twin Reverb 2x12 Oxford 12T6-10 - SM57 1 - Cap.wav");
/// The Marshall-style cabinet, SM57.
const MARSHALL: &[u8] = include_bytes!("../../../assets/amp-irs/Marshall/gb sm57.wav");

/// The bundled response each amp gets, in `IR_KEYS` order (Twin, JTM45, Deluxe, Super, Princeton,
/// AC30, Orange): the Fenders the Twin cabinet, the British amps the Marshall-style one.
pub const AMP_IR_NAMES: [&str; NUM_AMPS] = [
    "Fender/1971 Fender Twin Reverb 2x12 Oxford 12T6-10 - SM57 1 - Cap.wav",
    "Marshall/gb sm57.wav",
    "Fender/1971 Fender Twin Reverb 2x12 Oxford 12T6-10 - SM57 1 - Cap.wav",
    "Fender/1971 Fender Twin Reverb 2x12 Oxford 12T6-10 - SM57 1 - Cap.wav",
    "Fender/1971 Fender Twin Reverb 2x12 Oxford 12T6-10 - SM57 1 - Cap.wav",
    "Marshall/gb sm57.wav",
    "Marshall/gb sm57.wav",
];

fn bytes_of(name: &str) -> Option<&'static [u8]> {
    if name.starts_with("Fender/") {
        Some(FENDER)
    } else if name.starts_with("Marshall/") {
        Some(MARSHALL)
    } else {
        None
    }
}

/// Every amp's `(asset key, impulse response)` made ready for `rate`. Allocates (FFTs): call it
/// off the audio thread. An amp whose response cannot be made is left out (its "IR" position
/// then uses the built-in cabinet, as in FreeDAWm without a response).
pub fn amp_assets(rate: f64) -> Vec<(&'static str, Arc<dyn SampleSource>)> {
    let mut fender: Option<Arc<dyn SampleSource>> = None;
    let mut marshall: Option<Arc<dyn SampleSource>> = None;
    let mut out = Vec::new();
    for (key, name) in IR_KEYS.iter().zip(AMP_IR_NAMES) {
        let slot = if name.starts_with("Fender/") { &mut fender } else { &mut marshall };
        if slot.is_none() {
            *slot = bytes_of(name).and_then(|b| impulse(b, rate));
        }
        if let Some(a) = slot.as_ref() {
            out.push((*key, Arc::clone(a)));
        }
    }
    out
}

/// The largest impulse response file read (a few seconds of 192 kHz stereo float is under 10 MB).
const MAX_IR_FILE_BYTES: u64 = 32 << 20;

/// An impulse response file chosen by the user (any format FreeDAWm reads), its first channel
/// made ready at `rate` as the app makes it (`mix.module_ir`). Never on the audio thread.
pub fn user_impulse(path: &str, rate: f64) -> Result<Arc<dyn SampleSource>, String> {
    let p = std::path::Path::new(path);
    let len = std::fs::metadata(p).map_err(|e| format!("{path}: {e}"))?.len();
    if len > MAX_IR_FILE_BYTES {
        return Err(format!("{path}: too large for an impulse response"));
    }
    let bytes = std::fs::read(p).map_err(|e| format!("{path}: {e}"))?;
    let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    let (info, buf) = soundcraft_audio_io::decode(&bytes, ext.as_deref()).map_err(|e| format!("{path}: {e}"))?;
    let first = buf.channels.first().filter(|c| !c.is_empty()).ok_or_else(|| format!("{path}: no audio"))?;
    let ir = ImpulseAsset::new(first, f64::from(info.sample_rate), rate).map_err(|e| format!("{path}: {e}"))?;
    Ok(Arc::new(ir))
}

/// The largest reference file read (a long mix as 32-bit float WAV at 96 kHz fits).
const MAX_REFERENCE_FILE_BYTES: u64 = 2 << 30;
/// The most samples (frames x channels) a reference holds at the engine's rate: 30 minutes of
/// stereo at 96 kHz.
const MAX_REFERENCE_SAMPLES: usize = 30 * 60 * 96_000 * 2;

/// A reference track chosen by the user (LevelUp's Reference tab), made ready as the app makes it
/// (`mix.module_reference`): decoded whole, resampled to `rate`, measured. Never on the audio
/// thread.
pub fn user_reference(path: &str, rate: f64) -> Result<Arc<dyn SampleSource>, String> {
    let p = std::path::Path::new(path);
    let len = std::fs::metadata(p).map_err(|e| format!("{path}: {e}"))?.len();
    if len > MAX_REFERENCE_FILE_BYTES {
        return Err(format!("{path}: too large for a reference"));
    }
    let bytes = std::fs::read(p).map_err(|e| format!("{path}: {e}"))?;
    let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    let rate_hz = rate.round().max(1.0) as u32;
    let too_long = || format!("{path}: too long for a reference (at most 30 minutes of stereo at 96 kHz)");
    if let Ok(info) = soundcraft_audio_io::probe(&bytes, ext.as_deref()) {
        let samples = info.frames as f64 * f64::from(info.channels);
        if samples.max(samples * rate / f64::from(info.sample_rate.max(1))) > MAX_REFERENCE_SAMPLES as f64 {
            return Err(too_long());
        }
    }
    let (_, buf) = soundcraft_audio_io::decode(&bytes, ext.as_deref()).map_err(|e| format!("{path}: {e}"))?;
    drop(bytes);
    if buf.frames() == 0 || buf.channels.is_empty() {
        return Err(format!("{path}: no audio"));
    }
    let from = buf.sample_rate.max(1);
    let channels = if from == rate_hz { buf.channels } else { soundcraft_dsp::offline::resample(&buf.channels, from, rate_hz) };
    if channels.iter().map(Vec::len).sum::<usize>() > MAX_REFERENCE_SAMPLES {
        return Err(too_long());
    }
    if channels.iter().flatten().any(|v| !v.is_finite()) {
        return Err(format!("{path}: the audio holds non-finite samples"));
    }
    let r = soundcraft_dsp::plugins::fs::levelup::ReferenceAudio::new(rate_hz as f32, channels).map_err(|e| format!("{path}: {e}"))?;
    Ok(Arc::new(r))
}

/// The file `path` made ready as the engine's asset `key`: a reference track for
/// [`soundcraft_dsp::REFERENCE_KEYS`], else an impulse response.
pub fn user_asset(key: &str, path: &str, rate: f64) -> Result<Arc<dyn SampleSource>, String> {
    if soundcraft_dsp::REFERENCE_KEYS.contains(&key) { user_reference(path, rate) } else { user_impulse(path, rate) }
}

/// One bundled WAV as an [`ImpulseAsset`] at `rate`.
fn impulse(wav: &[u8], rate: f64) -> Option<Arc<dyn SampleSource>> {
    let (file_rate, ch0) = decode_wav_first_channel(wav)?;
    let a = ImpulseAsset::new(&ch0, f64::from(file_rate), rate).ok()?;
    Some(Arc::new(a))
}

/// A minimal RIFF/WAVE reader for the bundled responses: PCM 16/24/32-bit or 32-bit float
/// (plain or `WAVE_FORMAT_EXTENSIBLE`), first channel only, as `(sample rate, samples)`. `None`
/// for anything else. The input is trusted (built in) but read with checked indexing anyway.
pub fn decode_wav_first_channel(b: &[u8]) -> Option<(u32, Vec<f32>)> {
    let u16_at = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let u32_at = |i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    if b.get(0..4)? != b"RIFF" || b.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    while pos.checked_add(8)? <= b.len() {
        let id = b.get(pos..pos + 4)?;
        let len = usize::try_from(u32_at(pos + 4)?).ok()?;
        let body = pos + 8;
        let end = body.checked_add(len)?.min(b.len());
        if id == b"fmt " {
            let mut tag = u16_at(body)?;
            let channels = u16_at(body + 2)?;
            let rate = u32_at(body + 4)?;
            let bits = u16_at(body + 14)?;
            if tag == 0xFFFE {
                // WAVE_FORMAT_EXTENSIBLE: the real format is the sub-format GUID's first two bytes.
                tag = u16_at(body + 24)?;
            }
            fmt = Some((tag, channels, rate, bits));
        } else if id == b"data" {
            let (tag, channels, rate, bits) = fmt?;
            let frame = usize::from(channels).checked_mul(usize::from(bits / 8))?;
            if frame == 0 {
                return None;
            }
            let data = b.get(body..end)?;
            let samples = data
                .chunks_exact(frame)
                .map(|f| match (tag, bits) {
                    (1, 16) => f32::from(i16::from_le_bytes([f[0], f[1]])) / 32_768.0,
                    (1, 24) => (i32::from_le_bytes([0, f[0], f[1], f[2]]) >> 8) as f32 / 8_388_608.0,
                    (1, 32) => i32::from_le_bytes([f[0], f[1], f[2], f[3]]) as f32 / 2_147_483_648.0,
                    (3, 32) => f32::from_le_bytes([f[0], f[1], f[2], f[3]]),
                    _ => f32::NAN,
                })
                .collect::<Vec<f32>>();
            if samples.iter().any(|s| s.is_nan()) || samples.is_empty() {
                return None;
            }
            return Some((rate, samples));
        }
        // Chunks are padded to an even length.
        pos = end.checked_add(len % 2)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_responses_decode_like_the_app_decodes_them() {
        for wav in [FENDER, MARSHALL] {
            let (rate, ours) = decode_wav_first_channel(wav).unwrap();
            let (info, buf) = soundcraft_audio_io::decode(wav, Some("wav")).unwrap();
            assert_eq!(rate, info.sample_rate);
            assert_eq!(ours.len(), buf.channels[0].len());
            for (a, b) in ours.iter().zip(&buf.channels[0]) {
                assert!((a - b).abs() < 1e-6, "{a} vs {b}");
            }
        }
    }

    #[test]
    fn every_amp_gets_a_response_at_any_rate() {
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let a = amp_assets(rate);
            assert_eq!(a.len(), NUM_AMPS);
            assert!(a.iter().all(|(_, s)| (f64::from(s.sample_rate()) - rate).abs() < 0.5 && s.frames() > 0));
        }
    }
}
