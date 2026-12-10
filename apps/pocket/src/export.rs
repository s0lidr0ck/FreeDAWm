//! Sending an idea to the desktop: a FreeDAWm session file, written with the desktop's own
//! session types and writer (`soundcraft_model::Session::to_json`, the current format version),
//! so the desktop opens it as is; and a standard MIDI file.
//!
//! The session: the idea's tempo in 4/4 at 48 kHz, and one instrument track per layer, named
//! after its preset, in its colour, with the layer's volume, mute and solo. Each track's
//! instrument is the built-in synth as the desktop's preset menu sets it (`mix.instrument`):
//! every parameter at its default, then the preset's values, then the quick-edit sliders' changes
//! (the macro knobs included), the preset's name, and its modulation patch. The layer's notes
//! are one MIDI clip from bar 1, the pattern's length (the desktop's Loop command repeats it).
//! An idea without recordings is a plain `.fdawm` file: a single file holding everything.
//!
//! An audio layer becomes a mono audio track, named after the layer, with its volume, mute and
//! solo; its take is one audio clip from bar 1, the pattern's length, its gain the take's gain.
//! The take goes in as it plays in Pocket: cut or padded to the loop and shifted by its nudge
//! round the loop's ends ([`crate::take::placed`]). A session with audio is the desktop's bundle
//! (`.fdawmz`): one zip holding `<name>.fdawm` and `Audio Files/<layer>.wav` (32-bit float, the
//! take's own rate; the desktop converts it to the session's rate on opening), the layout the
//! desktop's `session_bundle` writes ([`crate::bundle`]).

use crate::edit::Edit;
use crate::engine::preset_name;
use crate::idea::Layer;
use crate::pattern::Roll;
use soundcraft_midi::{Sequence, Smf, SmfTrack, write_smf};
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, Source, SourceId, SynthMod, TrackKind};
use std::collections::BTreeMap;

/// The takes going with an export: layer → (samples as recorded, mono, and their rate).
pub type Takes = BTreeMap<usize, (Vec<f32>, u32)>;
use soundcraft_time::{SampleRate, TempoMap};

/// The sample rate the session is made at (the desktop's default).
pub const RATE: SampleRate = SampleRate::HZ_48000;

/// A layer's instrument as the desktop stores it.
pub fn instrument(layer: &Layer) -> Option<Insert> {
    let mut edit = Edit::new(layer.synth, layer.preset)?;
    edit.restore(&layer.edits, &layer.scales);
    let mut ins = Insert::new(edit.plugin());
    for (k, v) in edit.values() {
        ins.params.insert(k.to_string(), v);
    }
    ins.preset = preset_name(layer.synth, layer.preset).unwrap_or("").chars().take(128).collect();
    if let Some(m) = edit.modulation() {
        ins.modulation = serde_json::from_value::<SynthMod>(m).unwrap_or_default();
        ins.modulation.sanitize();
    }
    Some(ins)
}

/// The notes of a layer as a sorted sequence (ticks from the clip's start).
fn sequence(layer: &Layer, length: i64) -> Sequence {
    let mut seq = Sequence { notes: layer.notes.iter().filter(|n| !n.muted && n.start < length).copied().collect(), ..Sequence::default() };
    for n in &mut seq.notes {
        n.length = n.length.min(length - n.start).max(1);
    }
    seq.sort();
    seq
}

/// The idea as a desktop session named `name` (an audio layer's track gets no clip: see
/// [`session_with`]).
pub fn session(roll: &Roll, name: &str) -> Result<Session, String> {
    session_with(roll, name, &Takes::new()).map(|(s, _)| s)
}

/// A file name for `name` inside the bundle (no path characters).
fn file_stem(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '-' } else { c }).collect();
    let s = s.trim().trim_matches('.').to_string();
    if s.is_empty() { "Audio".to_string() } else { s.chars().take(60).collect() }
}

/// The idea as a desktop session, with its audio layers' `takes` as sources; also each source's
/// file (path inside the bundle, WAV bytes).
pub fn session_with(roll: &Roll, name: &str, takes: &Takes) -> Result<(Session, Vec<(String, Vec<u8>)>), String> {
    let mut s = Session::new(name, RATE);
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    s.tempo = TempoMap::new(f64::from(roll.bpm), 4, 4).map_err(|e| e.to_string())?;
    let length = roll.length();
    let samples = s.tempo.tick_to_samples(length, RATE);
    let ticks_per_beat = crate::pattern::BEAT as f64;
    for (k, layer) in roll.layers_now().into_iter().enumerate() {
        if let Some(audio) = &layer.audio {
            let track_name = if audio.name.trim().is_empty() { "Audio".to_string() } else { audio.name.clone() };
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(&track_name));
            let mut clip = None;
            if let Some((data, rate)) = takes.get(&k).filter(|(d, r)| !d.is_empty() && *r > 0) {
                // The loop at the take's rate, the nudge applied round it.
                let secs = length as f64 / ticks_per_beat * 60.0 / f64::from(roll.bpm);
                let n = (secs * f64::from(*rate)).round().max(1.0) as usize;
                let shift = (f64::from(audio.nudge_ms) / 1000.0 * f64::from(*rate)).round() as i64;
                let placed = crate::take::placed(data, n, shift);
                let mut stem = file_stem(&track_name);
                let mut k2 = 1;
                while files.iter().any(|(p, _)| *p == format!("Audio Files/{stem}.wav")) && k2 < 100 {
                    k2 += 1;
                    stem = format!("{}_{k2:02}", file_stem(&track_name));
                }
                let path = format!("Audio Files/{stem}.wav");
                files.push((path.clone(), crate::take::wav(&placed, *rate)?));
                let id = SourceId(s.alloc());
                s.sources.push(Source {
                    id,
                    name: stem.clone(),
                    path,
                    channels: 1,
                    frames: n as u64,
                    sample_rate: *rate,
                    format: soundcraft_audio_io::FileFormat::Wav,
                    time_reference: 0,
                    unsaved: false,
                });
                let cid = s.new_clip_id();
                let mut c = Clip::audio(cid, track_name.clone(), id, 0, 0, samples.max(1));
                c.gain_db = audio.gain_db;
                clip = Some(c);
            }
            let tr = s.track_mut(t).ok_or("the track just made is gone")?;
            tr.color = layer.color;
            tr.mixer.volume_db = layer.volume_db;
            tr.mixer.mute = layer.mute;
            tr.mixer.solo = layer.solo;
            if let Some(c) = clip {
                tr.playlist_mut().ok_or("the track has no playlist")?.clips.push(c);
            }
            continue;
        }
        let ins = instrument(&layer).ok_or("a layer's synth or preset is unknown")?;
        let track_name = if ins.preset.trim().is_empty() { "Inst".to_string() } else { ins.preset.clone() };
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some(&track_name));
        let cid = s.new_clip_id();
        let clip = Clip::midi(cid, track_name.clone(), 0, samples.max(1), sequence(&layer, length));
        let tr = s.track_mut(t).ok_or("the track just made is gone")?;
        tr.color = layer.color;
        tr.instrument = Some(ins);
        tr.mixer.volume_db = layer.volume_db;
        tr.mixer.mute = layer.mute;
        tr.mixer.solo = layer.solo;
        let pl = tr.playlist_mut().ok_or("the track has no playlist")?;
        pl.clips.push(clip);
    }
    Ok((s, files))
}

/// Whether the idea has a take to send (it then goes as a bundle).
pub fn has_audio(roll: &Roll) -> bool {
    roll.layers.iter().any(|l| l.audio.as_ref().is_some_and(|a| a.take.is_some()))
}

/// The idea as a desktop session bundle (`.fdawmz`) holding its `takes`.
pub fn bundle(roll: &Roll, name: &str, takes: &Takes) -> Result<Vec<u8>, String> {
    let (s, mut files) = session_with(roll, name, takes)?;
    let text = s.to_json().map_err(|e| e.to_string())?;
    let mut entries = vec![(format!("{}.{}", file_stem(name), soundcraft_model::SESSION_EXTENSION), text.into_bytes())];
    entries.append(&mut files);
    crate::bundle::zip_stored(&entries).ok_or_else(|| "the recordings are too large for one file".to_string())
}

/// The idea as the text of a `.fdawm` session file.
pub fn session_file(roll: &Roll, name: &str) -> Result<String, String> {
    session(roll, name)?.to_json().map_err(|e| e.to_string())
}

/// The idea as a standard MIDI file (format 1, 960 ticks a beat): a track per layer, named after
/// its preset, with the tempo and 4/4.
pub fn midi_file(roll: &Roll) -> Result<Vec<u8>, String> {
    let length = roll.length();
    let tracks = roll
        .layers_now()
        .iter()
        .filter(|l| !l.is_audio())
        .map(|l| SmfTrack { name: preset_name(l.synth, l.preset).unwrap_or("Layer").to_string(), sequence: sequence(l, length) })
        .collect();
    let smf = Smf { format: 1, tracks, tempos: vec![(0, f64::from(roll.bpm))], meters: vec![(0, 4, 4)], ..Smf::default() };
    write_smf(&smf).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::note;

    fn idea() -> Roll {
        let mut r = Roll::default();
        r.bpm = 97.0;
        r.set_sound(0, 1, 3);
        r.notes = vec![note(60, 0, 480, 100), note(64, 960, 9999, 90)];
        r.layers[0].volume_db = -4.5;
        r.layers[0].edits.insert("cutoff".into(), 3000.0);
        r.layers[0].edits.insert("macro1".into(), 77.0);
        r
    }

    #[test]
    fn an_audio_layer_is_an_audio_track_with_its_take_placed() {
        let mut r = idea();
        let a = r.add_audio_layer().unwrap();
        let t = crate::idea::Take { id: "tk1".into(), frames: 4, rate: 44_100, peak: 0.5 };
        r.add_takes(a, vec![t]);
        r.set_audio(a, 10.0, -2.0);
        r.set_mix(a, -6.0, false, true);
        assert!(has_audio(&r));
        // A plain session (no audio data) still has the track, without a clip.
        let plain = session(&r, "x").unwrap();
        let tr = plain.tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap();
        assert!(tr.playlists[tr.active_playlist].clips.is_empty());
        let data: Vec<f32> = (0..1000).map(|i| i as f32 / 1000.0).collect();
        let takes = Takes::from([(a, (data.clone(), 44_100))]);
        let (s, files) = session_with(&r, "x", &takes).unwrap();
        let s = Session::from_json(&s.to_json().unwrap()).unwrap();
        let tr = s.tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap();
        assert_eq!((tr.name.as_str(), tr.format, tr.mixer.volume_db, tr.mixer.solo), ("Audio 1", ChannelFormat::Mono, -6.0, true));
        let clip = &tr.playlists[tr.active_playlist].clips[0];
        assert_eq!((clip.start, clip.length, clip.gain_db), (0, s.tempo.tick_to_samples(r.length(), RATE), -2.0));
        let soundcraft_model::ClipContent::Audio { source, offset } = clip.content else { panic!("an audio clip") };
        assert_eq!(offset, 0);
        let src = s.sources.iter().find(|x| x.id == source).unwrap();
        // The loop (2 bars at 97 bpm) at 44.1 kHz, the take moved 10 ms (441 samples) later.
        let n = (8.0 * 60.0 / 97.0 * 44_100.0f64).round() as usize;
        assert_eq!((src.sample_rate, src.channels, src.frames as usize, src.path.as_str()), (44_100, 1, n, "Audio Files/Audio 1.wav"));
        assert_eq!(files[0].0, src.path);
        let (_, buf) = soundcraft_audio_io::decode(&files[0].1, Some("wav")).unwrap();
        assert_eq!(buf.channels[0], crate::take::placed(&data, n, 441));
        assert_eq!(buf.channels[0][441], 0.0, "the take's first sample, 10 ms in");
        assert!(bundle(&r, "x", &takes).unwrap().starts_with(b"PK"));
        assert_eq!(midi_file(&r).map(|m| m.len()), midi_file(&idea()).map(|m| m.len()), "no MIDI track for audio");
    }

    #[test]
    fn the_session_reads_back_with_the_desktops_reader() {
        let r = idea();
        let text = session_file(&r, "Pocket idea").unwrap();
        let s = Session::from_json(&text).unwrap();
        assert_eq!(s.format_version, Session::FORMAT_VERSION);
        assert_eq!(s.tempo.tempo_at_tick(0), 97.0);
        assert_eq!((s.tempo.meter_at_tick(0).numerator, s.tempo.meter_at_tick(0).denominator), (4, 4));
        assert_eq!(s.tracks.len(), 1);
        let t = &s.tracks[0];
        assert_eq!(t.kind, TrackKind::Instrument);
        let preset = preset_name(1, 3).unwrap();
        assert_eq!(t.name, preset);
        assert_eq!((t.mixer.volume_db, t.color), (-4.5, r.layers[0].color));
        let ins = t.instrument.as_ref().unwrap();
        assert_eq!((ins.plugin.as_str(), ins.preset.as_str()), ("wavetable_synth", preset));
        assert_eq!(ins.params["cutoff"], 3000.0);
        assert_eq!(ins.params["macro1"], 77.0);
        let info = soundcraft_dsp::plugin_info("wavetable_synth").unwrap();
        assert_eq!(ins.params.len(), info.params.len(), "every parameter, as the desktop writes it");
        let clip = &t.playlists[t.active_playlist].clips[0];
        let soundcraft_model::ClipContent::Midi { sequence } = &clip.content else { panic!("a MIDI clip") };
        assert_eq!(sequence.notes.len(), 2);
        assert_eq!(sequence.notes[1].end(), r.length(), "cut at the pattern's end");
        assert_eq!(clip.length, s.tempo.tick_to_samples(r.length(), RATE));
    }

    #[test]
    fn the_preset_s_patch_and_name_go_with_it() {
        // A preset with macros: its patch is written, as the desktop's preset menu writes it.
        let (synth, preset) = (0..3)
            .flat_map(|s| (0..crate::engine::preset_count(s)).map(move |p| (s, p)))
            .find(|(s, p)| {
                Edit::new(*s, *p).unwrap().modulation().and_then(|m| serde_json::from_value::<SynthMod>(m).ok()).is_some_and(|m| !m.is_empty())
            })
            .unwrap();
        let mut r = Roll::default();
        r.set_sound(0, synth, preset);
        let ins = instrument(&r.layers[0]).unwrap();
        let m = Edit::new(synth, preset).unwrap().modulation().unwrap();
        let mut want: SynthMod = serde_json::from_value(m.clone()).unwrap_or_else(|e| panic!("{e}: {m}"));
        want.sanitize();
        assert_eq!(ins.modulation, want);
        assert!(!ins.modulation.is_empty());
    }

    #[test]
    fn the_midi_file_reads_back() {
        let r = idea();
        let bytes = midi_file(&r).unwrap();
        let smf = soundcraft_midi::read_smf(&bytes).unwrap();
        assert_eq!(smf.tracks.len(), 1);
        assert_eq!(smf.tracks[0].sequence.notes.len(), 2);
        assert!((smf.tempos[0].1 - 97.0).abs() < 0.01);
    }
}
