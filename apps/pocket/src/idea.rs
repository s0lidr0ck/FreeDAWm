//! An idea: what Pocket keeps and sends to the desktop. One pattern length and tempo, and its
//! layers, each a sound (a synth, a factory preset and the quick-edit slider values over it) and
//! its own notes, with a volume, mute and solo, and a colour from the desktop's track palette so
//! a layer looks like the track it becomes.

use serde::{Deserialize, Serialize};
use soundcraft_midi::Note;
use std::collections::BTreeMap;

/// Layers an idea holds at most.
pub const MAX_LAYERS: usize = 8;

/// The quietest and loudest a layer's volume goes, dB (the desktop's fader runs further down).
pub const MIN_DB: f32 = -60.0;
pub const MAX_DB: f32 = 6.0;

/// A take's nudge at most, either way, in milliseconds.
pub const MAX_NUDGE_MS: f32 = 500.0;
/// A take's gain range, dB.
pub const TAKE_MIN_DB: f32 = -24.0;
pub const TAKE_MAX_DB: f32 = 12.0;
/// Takes an audio layer keeps: the one it plays and alternates to pick from.
pub const MAX_TAKES: usize = 8;

/// One recorded take: its audio is kept on the phone (OPFS or IndexedDB) under `id`, mono,
/// 32-bit float, `frames` long at `rate`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Take {
    pub id: String,
    pub frames: u64,
    pub rate: u32,
    /// Its loudest sample (to show a quiet or clipped take).
    #[serde(default)]
    pub peak: f32,
}

impl Take {
    /// Whether it is usable: an id the storage can name, and a length and rate in reason.
    pub fn sane(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= 40
            && self.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && (8_000..=384_000).contains(&self.rate)
            && self.frames > 0
            && self.frames <= u64::from(self.rate) * 600
            && self.peak.is_finite()
    }
}

/// What makes a layer an audio layer: its name, the take it plays (looped with the pattern),
/// alternates (newest first), and the take's nudge and gain (neither changes the stored audio).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Audio {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub take: Option<Take>,
    #[serde(default)]
    pub alternates: Vec<Take>,
    /// Later (+) or earlier (−) than recorded, in ms: for headphones or Bluetooth, whose delay
    /// cannot be measured.
    #[serde(default)]
    pub nudge_ms: f32,
    #[serde(default)]
    pub gain_db: f32,
}

impl Audio {
    pub fn sanitize(&mut self) {
        self.name = self.name.chars().filter(|c| !c.is_control()).take(60).collect();
        self.nudge_ms = if self.nudge_ms.is_finite() { self.nudge_ms.clamp(-MAX_NUDGE_MS, MAX_NUDGE_MS) } else { 0.0 };
        self.gain_db = if self.gain_db.is_finite() { self.gain_db.clamp(TAKE_MIN_DB, TAKE_MAX_DB) } else { 0.0 };
        if self.take.as_ref().is_some_and(|t| !t.sane()) {
            self.take = None;
        }
        self.alternates.retain(Take::sane);
        self.alternates.truncate(MAX_TAKES - 1);
    }

    /// A new recording's passes (oldest first): the last becomes the take; the others and the
    /// take it had go to the alternates, newest first, at most [`MAX_TAKES`] in all. Returns the
    /// takes no longer kept (their audio can be freed).
    pub fn add_takes(&mut self, passes: Vec<Take>) -> Vec<Take> {
        let mut passes: Vec<Take> = passes.into_iter().filter(Take::sane).collect();
        let Some(newest) = passes.pop() else { return Vec::new() };
        let mut alts: Vec<Take> = passes.into_iter().rev().collect();
        alts.extend(self.take.take());
        alts.append(&mut self.alternates);
        let dropped = if alts.len() > MAX_TAKES - 1 { alts.split_off(MAX_TAKES - 1) } else { Vec::new() };
        self.take = Some(newest);
        self.alternates = alts;
        dropped
    }

    /// Plays alternate `k` instead; the take it played becomes an alternate in its place.
    pub fn choose(&mut self, k: usize) -> bool {
        if k >= self.alternates.len() {
            return false;
        }
        match self.take.take() {
            Some(old) => self.take = Some(std::mem::replace(&mut self.alternates[k], old)),
            None => self.take = Some(self.alternates.remove(k)),
        }
        true
    }

    /// Every take id it holds.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.take.iter().chain(&self.alternates).map(|t| t.id.as_str())
    }
}

/// One layer of an idea.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    /// The synth (0 Burley, 1 Cicada, 2 Steeple) and its factory preset.
    pub synth: usize,
    pub preset: usize,
    /// The quick-edit sliders' changes from the preset: parameter id → value.
    #[serde(default)]
    pub edits: BTreeMap<String, f32>,
    /// The scaled sliders' positions (Steeple's Brightness, Attack, Release): control → 0–1.
    #[serde(default)]
    pub scales: BTreeMap<String, f32>,
    #[serde(default)]
    pub volume_db: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default = "first_colour")]
    pub color: [u8; 3],
    /// The layer's notes (the roll keeps the selected layer's own copy while it is edited).
    #[serde(default)]
    pub notes: Vec<Note>,
    /// Set for an audio layer (its synth, preset and notes are then unused).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<Audio>,
}

fn first_colour() -> [u8; 3] {
    soundcraft_model::palette::most_distinct(&[])
}

impl Layer {
    /// A layer playing `synth`'s `preset`, coloured apart from `taken` (as the desktop colours a
    /// new track).
    pub fn new(synth: usize, preset: usize, taken: &[[u8; 3]]) -> Layer {
        Layer {
            synth,
            preset,
            edits: BTreeMap::new(),
            scales: BTreeMap::new(),
            volume_db: 0.0,
            mute: false,
            solo: false,
            color: soundcraft_model::palette::most_distinct(taken),
            notes: Vec::new(),
            audio: None,
        }
    }

    /// An audio layer named `name`, with no take yet.
    pub fn new_audio(name: &str, taken: &[[u8; 3]]) -> Layer {
        let mut l = Layer::new(0, 0, taken);
        l.audio = Some(Audio { name: name.to_string(), ..Audio::default() });
        l
    }

    pub fn is_audio(&self) -> bool {
        self.audio.is_some()
    }

    /// Whether the layer is heard: not muted, and soloed when any layer is.
    pub fn audible(&self, any_solo: bool) -> bool {
        !self.mute && (!any_solo || self.solo)
    }

    /// Keeps the numbers usable (hostile storage).
    pub fn sanitize(&mut self) {
        self.volume_db = if self.volume_db.is_finite() { self.volume_db.clamp(MIN_DB, MAX_DB) } else { 0.0 };
        self.edits.retain(|_, v| v.is_finite());
        self.scales.retain(|_, v| v.is_finite());
        for v in self.scales.values_mut() {
            *v = v.clamp(0.0, 1.0);
        }
        self.notes.retain(|n| n.pitch <= 127 && n.length > 0 && n.start >= 0);
        if let Some(a) = &mut self.audio {
            a.sanitize();
            self.notes.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_come_from_the_desktops_palette_and_differ() {
        let a = Layer::new(0, 0, &[]);
        let b = Layer::new(1, 0, &[a.color]);
        assert_ne!(a.color, b.color);
        let palette: Vec<[u8; 3]> =
            soundcraft_model::palette::GRID.iter().flatten().copied().chain(soundcraft_model::TRACK_COLORS.iter().copied()).collect();
        assert!(palette.contains(&a.color) && palette.contains(&b.color));
    }

    #[test]
    fn solo_and_mute_decide_who_is_heard() {
        let mut l = Layer::new(0, 0, &[]);
        assert!(l.audible(false));
        assert!(!l.audible(true), "another layer is soloed");
        l.solo = true;
        assert!(l.audible(true));
        l.mute = true;
        assert!(!l.audible(true), "mute wins");
    }

    fn take(id: &str) -> Take {
        Take { id: id.into(), frames: 96_000, rate: 48_000, peak: 0.5 }
    }

    #[test]
    fn a_recording_s_last_pass_plays_and_the_rest_are_alternates() {
        let mut a = Audio::default();
        assert!(a.add_takes(vec![take("a1"), take("a2"), take("a3")]).is_empty());
        assert_eq!(a.take.as_ref().unwrap().id, "a3");
        assert_eq!(a.alternates.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a2", "a1"]);
        // A second recording: the take it played is kept as an alternate, never lost.
        assert!(a.add_takes(vec![take("b1")]).is_empty());
        assert_eq!(a.ids().collect::<Vec<_>>(), ["b1", "a3", "a2", "a1"]);
        // At most eight in all: the oldest go, and are reported for freeing.
        let dropped = a.add_takes((1..=6).map(|k| take(&format!("c{k}"))).collect());
        assert_eq!(a.ids().count(), MAX_TAKES);
        assert_eq!(dropped.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a2", "a1"]);
        // Nothing usable recorded: nothing changes.
        assert!(a.add_takes(vec![]).is_empty());
        assert_eq!(a.take.as_ref().unwrap().id, "c6");
        assert!(a.choose(0));
        assert_eq!((a.take.as_ref().unwrap().id.as_str(), a.alternates[0].id.as_str()), ("c5", "c6"));
        assert!(!a.choose(99));
    }

    #[test]
    fn stored_audio_layers_are_kept_sane() {
        let mut l: Layer = serde_json::from_str(
            r#"{"synth":0,"preset":0,
                "audio":{"name":"Vox","nudge_ms":9999,"gain_db":-1e9,"take":{"id":"../x","frames":10,"rate":48000},
                "alternates":[{"id":"ok1","frames":10,"rate":48000},{"id":"bad","frames":10,"rate":5}]}}"#,
        )
        .unwrap();
        l.notes.push(crate::pattern::note(60, 0, 10, 100));
        l.sanitize();
        let a = l.audio.as_ref().unwrap();
        assert_eq!((a.nudge_ms, a.gain_db), (MAX_NUDGE_MS, TAKE_MIN_DB));
        assert!(a.take.is_none(), "an id that is not a plain name is refused");
        assert_eq!(a.alternates.len(), 1);
        assert!(l.notes.is_empty(), "an audio layer has no notes");
    }

    #[test]
    fn stored_layers_are_kept_sane() {
        let mut l: Layer = serde_json::from_str(r#"{"synth":1,"preset":3,"volume_db":1e9,"scales":{"x":7},"edits":{"cutoff":1000}}"#).unwrap();
        l.sanitize();
        assert_eq!((l.synth, l.preset, l.volume_db), (1, 3, MAX_DB));
        assert_eq!(l.scales["x"], 1.0);
        assert_eq!(l.edits["cutoff"], 1000.0);
    }
}
