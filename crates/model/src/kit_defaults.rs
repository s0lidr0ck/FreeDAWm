//! Juke's default kit: its pads' names and families, shared by the engine (new kits) and the
//! instrument windows (a pad without its own layout entry).

use crate::{DrumFamily, Insert, KitLayout, KitPad};

/// The default kit's pads: names and families, in pad order (the notes and voices are the
/// plugin's parameter defaults: General MIDI drums).
pub const DEFAULT_PADS: [(&str, DrumFamily); 16] = [
    ("Kick", DrumFamily::Kick),
    ("Rim", DrumFamily::Percussion),
    ("Snare", DrumFamily::Snare),
    ("Clap", DrumFamily::Clap),
    ("Closed hat", DrumFamily::Hat),
    ("Pedal hat", DrumFamily::Hat),
    ("Open hat", DrumFamily::Hat),
    ("Low tom", DrumFamily::Tom),
    ("Mid tom", DrumFamily::Tom),
    ("High tom", DrumFamily::Tom),
    ("Crash", DrumFamily::Cymbal),
    ("Ride", DrumFamily::Cymbal),
    ("Tambourine", DrumFamily::Percussion),
    ("Cowbell", DrumFamily::Percussion),
    ("Shaker", DrumFamily::Percussion),
    ("Clave", DrumFamily::Percussion),
];

/// The default kit's layout.
pub fn default_layout() -> KitLayout {
    KitLayout { name: "Porch Light".into(), pads: DEFAULT_PADS.iter().map(|(n, f)| KitPad { name: (*n).into(), family: *f }).collect() }
}

/// A pad's layout entry as shown: the kit's own, else the default's.
pub fn pad_layout(ins: &Insert, pad: usize) -> KitPad {
    ins.kit.as_ref().and_then(|k| k.pads.get(pad)).cloned().unwrap_or_else(|| {
        let (name, family) = DEFAULT_PADS.get(pad).copied().unwrap_or(("Pad", DrumFamily::Percussion));
        KitPad { name: name.into(), family }
    })
}
