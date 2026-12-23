//! The samples the exported instruments play (Lift's sample, Pantry's notes, Juke's pads) and
//! Cicada's user wavetable, loaded from files the user picks in the plug-in's editor (or that a
//! saved state names) and handed to the engine as FreeDAWm hands them over. They go the same way
//! as Amp's impulse responses and LevelUp's reference tracks ([`crate::core::Shared::set_user_asset`]):
//!
//! - **Keys.** Lift's one sample has the key [`SAMPLE`] (handed over with `set_sample`); a
//!   Pantry note is `n{note}.v{velocity}.r{robin}` and a Juke cell `p{pad}.v{layer}.r{robin}`
//!   (each engine's own `set_asset` keys, the ones FreeDAWm's sessions use); Cicada's user table
//!   is [`soundcraft_dsp::PREPARED_ASSET_KEY`].
//! - **Off the audio and UI threads.** The editor loads files on a thread of its own
//!   ([`crate::core::Shared::load_files`]); the engine takes them between two blocks, never
//!   waiting, and the shared store keeps each one alive so the audio thread frees nothing.
//! - **Saved with the project.** Every file's path is kept by key in the state's `FDAS` section
//!   ([`encode_paths`]) and loaded again with it. A file that is gone keeps its path and plays
//!   nothing until it is back.
//!
use soundcraft_dsp::plugins::multisampler;
use soundcraft_dsp::plugins::wavetable::{import, user};
use soundcraft_dsp::{PREPARED_ASSET_KEY, SampleBuffer, SampleSource};
use std::path::Path;
use std::sync::Arc;

/// Lift's one sample (handed over with `Plugin::set_sample`).
pub const SAMPLE: &str = "sample";

/// Largest file read (as FreeDAWm's pad and sampler loads allow).
const MAX_FILE_BYTES: u64 = 1 << 30;

/// A sample as the engine holds it, with what the editor shows of it.
#[derive(Clone)]
pub struct Loaded {
    pub asset: Arc<dyn SampleSource>,
    /// The decoded audio (the editor's waveform); `None` for a wavetable.
    pub audio: Option<Arc<SampleBuffer>>,
    /// The file's name, as the editor shows it.
    pub name: String,
}

/// The audio file extensions the instruments load.
pub const AUDIO_EXTS: &[&str] = &["wav", "flac", "aif", "aiff", "mp3", "ogg"];

/// Reads and decodes the audio file at `path`.
pub fn decode(path: &str) -> Result<SampleBuffer, String> {
    let shown = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).to_string();
    let len = std::fs::metadata(path).map_err(|e| format!("{shown}: {e}"))?.len();
    if len > MAX_FILE_BYTES {
        return Err(format!("{shown}: too large"));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{shown}: {e}"))?;
    let ext = Path::new(path).extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase);
    let (_, buf) = soundcraft_audio_io::decode(&bytes, ext.as_deref()).map_err(|e| format!("{shown}: {e}"))?;
    if buf.frames() == 0 || buf.channels.is_empty() || buf.sample_rate == 0 {
        return Err(format!("{shown}: no audio"));
    }
    Ok(SampleBuffer { sample_rate: buf.sample_rate as f32, channels: buf.channels })
}

/// A user wavetable from the audio file at `path`: frames of a fixed size (the size a `clm`
/// chunk names, else guessed from the length), as FreeDAWm's Import Wavetable makes it with its
/// "fixed frames" mode. Returns the table made ready for the synth.
pub fn wavetable(path: &str) -> Result<Arc<dyn SampleSource>, String> {
    let shown = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).to_string();
    let bytes = std::fs::read(path).map_err(|e| format!("{shown}: {e}"))?;
    let clm = import::clm_frame_size(&bytes);
    drop(bytes);
    let buf = decode(path)?;
    let ch = buf.channels.len() as f32;
    let frames = buf.frames().min(60 * buf.sample_rate.max(1.0) as usize);
    let mono: Vec<f32> = (0..frames)
        .map(|i| {
            let v = buf.channels.iter().map(|c| c.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0)).sum::<f32>() / ch;
            if v.is_finite() { v } else { 0.0 }
        })
        .collect();
    let (size, _) = import::guess_frame_size(mono.len(), clm);
    let sliced = import::fixed(&mono, size);
    let audible = sliced.waves.iter().any(|w| {
        let mean = w.iter().sum::<f32>() / w.len().max(1) as f32;
        w.iter().any(|v| (v - mean).abs() > 1e-5)
    });
    if !audible {
        return Err(format!("{shown}: nothing to make a table from (silent)"));
    }
    let name = Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or("Imported");
    let table = user::UserTable::new(name, &sliced.waves).ok_or_else(|| format!("{shown}: no waves"))?;
    user::prepare(&table.encode())
}

/// Loads the file at `path` for slot `key` (decodes it, or makes a wavetable of it).
pub fn load(key: &str, path: &str) -> Result<Loaded, String> {
    let name = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).to_string();
    if key == PREPARED_ASSET_KEY {
        return Ok(Loaded { asset: wavetable(path)?, audio: None, name });
    }
    let audio = Arc::new(decode(path)?);
    let asset: Arc<dyn SampleSource> = audio.clone();
    Ok(Loaded { asset, audio: Some(audio), name })
}

/// Where Pantry puts each of `paths` (its note, velocity and take, read from the file's name as
/// FreeDAWm's Import does), given the keys it holds: `(key, path)` per file placed, and how many
/// files said no note or did not fit.
pub fn pantry_places(paths: &[String], held: &[String]) -> (Vec<(String, String)>, usize) {
    let mut taken: std::collections::BTreeSet<String> = held.iter().cloned().collect();
    let mut layers: std::collections::BTreeMap<u8, std::collections::BTreeSet<u8>> = std::collections::BTreeMap::new();
    for (n, v, _) in held.iter().filter_map(|k| multisampler::parse_sample_key(k)) {
        layers.entry(n as u8).or_default().insert(v);
    }
    let mut out = Vec::new();
    let mut left = 0;
    for p in paths {
        let stem = Path::new(p).file_stem().and_then(|n| n.to_str()).unwrap_or("");
        let Some((note, velocity, robin)) = multisampler::place_from_name(stem) else {
            left += 1;
            continue;
        };
        let of_note = layers.entry(note).or_default();
        if !of_note.contains(&velocity) && of_note.len() >= multisampler::LAYERS {
            left += 1;
            continue;
        }
        match (robin.max(1)..=multisampler::ROBINS).map(|r| multisampler::sample_key(note, velocity, r)).find(|k| !taken.contains(k)) {
            Some(key) => {
                of_note.insert(velocity);
                taken.insert(key.clone());
                out.push((key, p.clone()));
            }
            None => left += 1,
        }
    }
    (out, left)
}

/// The state's files section ([`crate::core::ASSETS_MAGIC`]) for `paths` (key, path): the
/// magic, a count, then each key and path as a long string (u32 length, at most 1 MiB).
pub fn encode_paths(paths: &[(String, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(crate::core::ASSETS_MAGIC);
    out.extend_from_slice(&u32::try_from(paths.len()).unwrap_or(0).to_le_bytes());
    for (k, p) in paths {
        for s in [k.as_bytes(), p.as_bytes()] {
            let n = s.len().min(1 << 20);
            out.extend_from_slice(&u32::try_from(n).unwrap_or(0).to_le_bytes());
            out.extend_from_slice(s.get(..n).unwrap_or(&[]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pantry_places_files_by_their_names() {
        let paths: Vec<String> =
            ["Piano C3 v95.wav", "Piano C3 v95 rr2.wav", "Piano C4 v95.wav", "noise.wav"].iter().map(|s| format!("/x/{s}")).collect();
        let (placed, left) = pantry_places(&paths, &[]);
        assert_eq!(left, 1);
        assert_eq!(placed.len(), 3);
        assert!(placed.iter().all(|(k, _)| multisampler::parse_sample_key(k).is_some()));
    }
}
