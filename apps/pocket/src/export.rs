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
//! It is a plain `.fdawm` file: a single file holding everything, as no audio goes with it (the
//! `.fdawmz` bundle exists for sessions with audio files).

use crate::edit::Edit;
use crate::engine::preset_name;
use crate::idea::Layer;
use crate::pattern::Roll;
use soundcraft_midi::{Sequence, Smf, SmfTrack, write_smf};
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, SynthMod, TrackKind};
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

/// The idea as a desktop session named `name`.
pub fn session(roll: &Roll, name: &str) -> Result<Session, String> {
    let mut s = Session::new(name, RATE);
    s.tempo = TempoMap::new(f64::from(roll.bpm), 4, 4).map_err(|e| e.to_string())?;
    let length = roll.length();
    let samples = s.tempo.tick_to_samples(length, RATE);
    for layer in roll.layers_now() {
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
    Ok(s)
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
