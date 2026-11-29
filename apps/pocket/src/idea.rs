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
        }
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

    #[test]
    fn stored_layers_are_kept_sane() {
        let mut l: Layer = serde_json::from_str(r#"{"synth":1,"preset":3,"volume_db":1e9,"scales":{"x":7},"edits":{"cutoff":1000}}"#).unwrap();
        l.sanitize();
        assert_eq!((l.synth, l.preset, l.volume_db), (1, 3, MAX_DB));
        assert_eq!(l.scales["x"], 1.0);
        assert_eq!(l.edits["cutoff"], 1000.0);
    }
}
