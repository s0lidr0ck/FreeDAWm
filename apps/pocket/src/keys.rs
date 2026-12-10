//! The on-screen keyboard: which keys fit the screen, where each one is, and which note a finger
//! at a point is on. Two layouts: the honeycomb ([`crate::honey`], the default) and a piano strip.
//! The page draws the shapes and asks [`Layout::note_at`] for every touch.

/// Which keyboard the page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Hexagonal keys, two banks stacked ([`crate::honey`]).
    Honeycomb,
    /// A strip of piano keys.
    Piano,
}

impl Mode {
    /// The page's number for a mode: 0 honeycomb, anything else piano.
    pub fn from_code(code: u32) -> Mode {
        if code == 0 { Mode::Honeycomb } else { Mode::Piano }
    }
}

/// The keyboard for `mode` on a `width` × `height` area, `shift` octaves from its usual place
/// (pulled back to the nearest shift that keeps every key inside MIDI's 0–127; the shift kept
/// is [`Layout::shift`]).
pub fn layout(mode: Mode, width: f32, height: f32, shift: i32) -> Layout {
    match mode {
        Mode::Honeycomb => crate::honey::layout(width, height, shift),
        Mode::Piano => {
            let whites = whites_for(width);
            let (base, kept) = base_for(whites, shift);
            let mut l = Layout::new(width, height, base, whites);
            l.shift = kept;
            l
        }
    }
}

/// The narrowest a white key is made, in CSS pixels (a fingertip is about 45).
pub const MIN_WHITE: f32 = 46.0;

/// How far down a black key reaches, as a share of the keyboard's height.
pub const BLACK_DEPTH: f32 = 0.6;

/// A black key's width, as a share of a white key's.
pub const BLACK_WIDTH: f32 = 0.62;

/// White keys' semitones above the octave's C.
const WHITE_STEPS: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];

/// One key on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Key {
    pub note: u8,
    /// A black key (piano) or a sharp (honeycomb).
    pub black: bool,
    /// A hexagon: (`x`, `y`, `w`, `h`) is its bounding box, its centre is the box's.
    pub hex: bool,
    /// Which honeycomb bank it is in, from the bottom (0 on the piano).
    pub bank: u8,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Key {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// How many white keys fit `width`: the most that keeps each at least [`MIN_WHITE`] wide and
/// still ends on a C (8 = one octave and its top C, 15 = two, 22 = three), never fewer than 8.
pub fn whites_for(width: f32) -> usize {
    let mut n = 8;
    while n + 7 <= 50 && width / (n + 7) as f32 >= MIN_WHITE {
        n += 7;
    }
    n
}

/// The C the keyboard starts on with no octave shift: middle C (60) for one octave, the C below
/// it for two or three, and so on, so the keys sit around the middle of a piano.
pub fn default_base(whites: usize) -> u8 {
    let octaves = (whites.saturating_sub(1) / 7).max(1);
    let down = (octaves / 2).min(5) as u8;
    60 - 12 * down
}

/// The note of white key `i` counted from `base`.
pub(crate) fn white_note(base: u8, i: usize) -> Option<u8> {
    let octave = u8::try_from(i / 7).ok()?;
    let step = *WHITE_STEPS.get(i % 7)?;
    base.checked_add(octave.checked_mul(12)?)?.checked_add(step).filter(|n| *n <= 127)
}

/// The keyboard's lowest note for an octave `shift` from [`default_base`], and the shift kept:
/// a shift that would take a key below note 0 or above 127 is pulled back to the last one that
/// fits.
pub fn base_for(whites: usize, shift: i32) -> (u8, i32) {
    let base = i32::from(default_base(whites));
    let span = i32::from(white_note(0, whites.saturating_sub(1)).unwrap_or(127));
    let lowest = -(base / 12);
    let highest = ((127 - span - base) / 12).max(lowest);
    let kept = shift.clamp(lowest, highest);
    (u8::try_from(base + 12 * kept).unwrap_or(0), kept)
}

/// The keys laid out on a `width` × `height` area.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub base: u8,
    pub whites: usize,
    /// The octave shift this layout was made with.
    pub shift: i32,
    pub(crate) keys: Vec<Key>,
    /// For the honeycomb: how to find the nearest hexagon.
    pub(crate) grid: Option<crate::honey::Grid>,
}

impl Layout {
    /// White keys from `base` (a C) filling `width`, black keys over them; keys past note 127
    /// are left out.
    pub fn new(width: f32, height: f32, base: u8, whites: usize) -> Layout {
        let width = if width.is_finite() { width.max(1.0) } else { 1.0 };
        let height = if height.is_finite() { height.max(1.0) } else { 1.0 };
        let whites = whites.clamp(1, 75);
        let ww = width / whites as f32;
        let mut keys = Vec::with_capacity(whites * 2);
        for i in 0..whites {
            let Some(note) = white_note(base, i) else { break };
            keys.push(Key { note, black: false, hex: false, bank: 0, x: i as f32 * ww, y: 0.0, w: ww, h: height });
        }
        let bw = ww * BLACK_WIDTH;
        for i in 0..whites.saturating_sub(1) {
            let Some(note) = white_note(base, i) else { break };
            // A black key above every white key but E and B.
            if matches!(i % 7, 2 | 6) || note >= 127 {
                continue;
            }
            keys.push(Key {
                note: note + 1,
                black: true,
                hex: false,
                bank: 0,
                x: (i + 1) as f32 * ww - bw / 2.0,
                y: 0.0,
                w: bw,
                h: height * BLACK_DEPTH,
            });
        }
        Layout { base, whites, shift: 0, keys, grid: None }
    }

    /// Every key: the white ones left to right, then the black ones.
    pub fn keys(&self) -> &[Key] {
        &self.keys
    }

    /// The note under a finger at (`x`, `y`): on the honeycomb the hexagon whose centre is
    /// nearest (no dead gaps anywhere on the keyboard); on the piano a black key where one is
    /// (they lie on top), else the white key. `None` off the keyboard.
    pub fn note_at(&self, x: f32, y: f32) -> Option<u8> {
        if let Some(g) = &self.grid {
            return g.nearest(&self.keys, x, y);
        }
        let mut black = self.keys.iter().filter(|k| k.black);
        if let Some(k) = black.find(|k| k.contains(x, y)) {
            return Some(k.note);
        }
        self.keys.iter().filter(|k| !k.black).find(|k| k.contains(x, y)).map(|k| k.note)
    }

    /// The lowest and highest notes shown.
    pub fn range(&self) -> (u8, u8) {
        let lo = self.keys.iter().map(|k| k.note).min().unwrap_or(self.base);
        let hi = self.keys.iter().map(|k| k.note).max().unwrap_or(self.base);
        (lo, hi)
    }
}

/// A note's name with its octave, as everywhere in Pocket (the keys, the roll, the range): the
/// desktop's own names, middle C (60) = "C3" ([`soundcraft_midi::note_name`]). The one place to
/// change if Pocket should ever name middle C "C4" instead.
pub fn note_name(note: u8) -> String {
    soundcraft_midi::note_name(note.min(127))
}

/// Fingers on the keyboard: how many hold each note, so a second finger on a sounding note does
/// not restart it and lifting one of two does not stop it.
#[derive(Debug, Clone)]
pub struct Held {
    count: [u8; 128],
}

impl Default for Held {
    fn default() -> Self {
        Held { count: [0; 128] }
    }
}

impl Held {
    /// A finger goes down on `note`: true when the note starts sounding (no finger held it).
    pub fn press(&mut self, note: u8) -> bool {
        let Some(c) = self.count.get_mut(usize::from(note)) else { return false };
        *c = c.saturating_add(1);
        *c == 1
    }

    /// A finger leaves `note`: true when the note stops (it was the last finger on it).
    pub fn release(&mut self, note: u8) -> bool {
        let Some(c) = self.count.get_mut(usize::from(note)) else { return false };
        if *c == 0 {
            return false;
        }
        *c -= 1;
        *c == 0
    }

    /// Whether any finger holds `note`.
    pub fn is_held(&self, note: u8) -> bool {
        self.count.get(usize::from(note)).is_some_and(|c| *c > 0)
    }

    /// Lets go of everything; calls `stop` for every note that was sounding.
    pub fn clear(&mut self, mut stop: impl FnMut(u8)) {
        for (n, c) in self.count.iter_mut().enumerate() {
            if *c > 0 {
                *c = 0;
                if let Ok(n) = u8::try_from(n) {
                    stop(n);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_widths_get_large_keys_ending_on_a_c() {
        assert_eq!(whites_for(390.0), 8, "portrait phone: one octave");
        assert_eq!(whites_for(844.0), 15, "landscape phone: two octaves");
        assert_eq!(whites_for(1280.0), 22, "tablet: three");
        assert_eq!(whites_for(200.0), 8, "never fewer than an octave");
        for w in [360.0, 390.0, 412.0, 640.0, 844.0, 915.0] {
            let n = whites_for(w);
            assert!(w / n as f32 >= MIN_WHITE || n == 8, "{w}: {n}");
            assert_eq!((n - 1) % 7, 0);
        }
    }

    #[test]
    fn an_octave_has_its_twelve_notes_and_the_top_c() {
        let l = Layout::new(390.0, 300.0, 60, 8);
        let mut notes: Vec<u8> = l.keys().iter().map(|k| k.note).collect();
        notes.sort_unstable();
        assert_eq!(notes, (60..=72).collect::<Vec<u8>>());
        assert_eq!(l.keys().iter().filter(|k| k.black).count(), 5);
        assert_eq!(l.range(), (60, 72));
    }

    #[test]
    fn touches_find_their_keys() {
        // 8 white keys of 50 px, 300 px high; black keys 31 px wide, 180 px deep.
        let l = Layout::new(400.0, 300.0, 60, 8);
        assert_eq!(l.note_at(25.0, 250.0), Some(60), "C, low on the key");
        assert_eq!(l.note_at(25.0, 50.0), Some(60), "C, high up left of C#");
        assert_eq!(l.note_at(50.0, 50.0), Some(61), "C# between C and D");
        assert_eq!(l.note_at(45.0, 250.0), Some(60), "below the black key: the white one");
        assert_eq!(l.note_at(55.0, 250.0), Some(62));
        assert_eq!(l.note_at(75.0, 250.0), Some(62), "D");
        assert_eq!(l.note_at(150.0, 50.0), Some(65), "no black key between E and F");
        assert_eq!(l.note_at(175.0, 50.0), Some(65), "F high up, left of F#");
        assert_eq!(l.note_at(200.0, 50.0), Some(66), "F#");
        assert_eq!(l.note_at(375.0, 50.0), Some(72), "top C");
        assert_eq!(l.note_at(-1.0, 50.0), None);
        assert_eq!(l.note_at(400.0, 50.0), None);
        assert_eq!(l.note_at(10.0, 300.0), None);
    }

    #[test]
    fn sliding_across_the_keys_visits_each_white_note() {
        let l = Layout::new(400.0, 300.0, 48, 8);
        let mut seen = Vec::new();
        for x in 0..400 {
            if let Some(n) = l.note_at(x as f32 + 0.5, 290.0)
                && seen.last() != Some(&n)
            {
                seen.push(n);
            }
        }
        assert_eq!(seen, vec![48, 50, 52, 53, 55, 57, 59, 60]);
    }

    #[test]
    fn octave_shift_stops_at_the_ends_of_midi() {
        assert_eq!(base_for(8, 0), (60, 0));
        assert_eq!(base_for(15, 0), (48, 0));
        assert_eq!(base_for(8, 1), (72, 1));
        assert_eq!(base_for(8, -5), (0, -5));
        assert_eq!(base_for(8, -9), (0, -5), "nothing below note 0");
        assert_eq!(base_for(8, 9), (108, 4), "108..120 fits, 120..132 would not");
        let (b, _) = base_for(15, 99);
        let l = Layout::new(844.0, 200.0, b, 15);
        assert!(l.range().1 <= 127);
        // A layout past 127 just stops.
        let l = Layout::new(400.0, 300.0, 120, 8);
        assert_eq!(l.range(), (120, 127));
    }

    #[test]
    fn hostile_sizes_do_not_break_the_layout() {
        for (w, h) in [(0.0, 0.0), (f32::NAN, 10.0), (f32::INFINITY, f32::NEG_INFINITY), (-5.0, 3.0)] {
            let l = Layout::new(w, h, 60, 8);
            assert_eq!(l.keys().len(), 13);
            let _ = l.note_at(f32::NAN, f32::NAN);
        }
    }

    #[test]
    fn note_names() {
        assert_eq!(note_name(60), "C3", "as the desktop names middle C");
        assert_eq!(note_name(61), "C#3");
        assert_eq!(note_name(0), "C-2");
        assert_eq!(note_name(127), "G8");
        assert_eq!(note_name(60), soundcraft_midi::note_name(60));
    }

    #[test]
    fn two_fingers_on_one_note_sound_it_once() {
        let mut h = Held::default();
        assert!(h.press(60));
        assert!(!h.press(60), "second finger: already sounding");
        assert!(!h.release(60), "one finger still on it");
        assert!(h.is_held(60));
        assert!(h.release(60));
        assert!(!h.release(60), "a stray release is ignored");
        assert!(h.press(64) && h.press(67));
        let mut stopped = Vec::new();
        h.clear(|n| stopped.push(n));
        assert_eq!(stopped, vec![64, 67]);
        assert!(!h.is_held(64));
        assert!(!h.press(200) && !h.release(200), "out of range");
    }
}
