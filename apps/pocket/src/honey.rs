//! The honeycomb keyboard: hexagonal keys in two stacked banks, so the screen holds two rows of
//! large keys instead of one row of tall, thin ones.
//!
//! A bank is one or two octaves drawn as two interlocking lines of hexagons: the naturals
//! (C D E F G A B … C) on the lower line, the sharps nestled above, each between the two naturals
//! it lies between. Where a piano has no black key (E–F, B–C) there is no hexagon, so the
//! piano's pattern stays recognisable. Each bank continues where the one below ends (one octave
//! higher with one-octave banks, two with two-octave banks); the C at a junction is on both. Seen
//! as one grid the lines (lower naturals, lower sharps, upper naturals, upper sharps, …) are an
//! ordinary honeycomb: each line is offset half a hexagon from the next.
//!
//! There are two banks, and more (up to [`MAX_BANKS`]) when the area is so tall that extra banks
//! cost nothing in size (a phone in portrait with the readout folded): the width already limits
//! the hexagons there, and empty screen helps nobody.
//!
//! A touch plays the hexagon whose centre is nearest: in a honeycomb that is exactly the hexagon
//! under the finger, and a touch in a gap (where a sharp is missing, or beside the board) goes to
//! the nearest key, so nothing on the keyboard is dead.
//!
//! Hexagons are "pointy-top": `r` is the distance from the centre to a corner, the width √3·r,
//! the height 2·r, lines 1.5·r apart. When there is height to spare the whole board is stretched
//! upwards (up to [`MAX_STRETCH`]) and sits at the bottom of the area, near the thumbs.

use crate::keys::{Key, Layout, white_note};

/// A hexagon width that counts as large: about 11 mm on a phone (Android Chrome draws 160 CSS
/// pixels to the inch).
pub const MIN_HEX: f32 = 69.0;

/// How far the board may be stretched upwards to fill a tall area.
pub const MAX_STRETCH: f32 = 1.4;

const SQRT3: f32 = 1.732_050_8;

/// Banks at most.
pub const MAX_BANKS: usize = 4;

/// The height of `banks` banks (two lines each), in hexagon radii: 2 + (lines − 1) × 1.5.
fn board_radii(banks: usize) -> f32 {
    2.0 + (2 * banks - 1) as f32 * 1.5
}

/// Where the hexagons are, to find the nearest one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Grid {
    width: f32,
    height: f32,
    r: f32,
    stretch: f32,
}

impl Grid {
    /// The key whose centre is nearest (`x`, `y`), measured in the unstretched honeycomb so the
    /// regions are the hexagons themselves; `None` outside the keyboard's area.
    pub(crate) fn nearest(&self, keys: &[Key], x: f32, y: f32) -> Option<u8> {
        if !(x >= 0.0 && x < self.width && y >= 0.0 && y < self.height) {
            return None;
        }
        let (sx, sy) = (self.r, self.r * self.stretch);
        let mut best: Option<(f32, u8)> = None;
        for k in keys {
            let dx = (x - (k.x + k.w / 2.0)) / sx;
            let dy = (y - (k.y + k.h / 2.0)) / sy;
            let d = dx * dx + dy * dy;
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, k.note));
            }
        }
        best.map(|(_, n)| n)
    }
}

/// The hexagon radius that fits `naturals` naturals across `width` and `banks` banks in `height`.
fn radius(width: f32, height: f32, naturals: usize, banks: usize) -> f32 {
    (width / (naturals as f32 * SQRT3)).min(height / board_radii(banks))
}

/// Naturals per bank, counting the top C: 15 (two octaves) when that keeps the hexagons as large
/// as with 8 (the height limits them anyway, as in landscape) or at least [`MIN_HEX`] wide;
/// otherwise 8 (one octave).
pub fn naturals_for(width: f32, height: f32) -> usize {
    let (one, two) = (radius(width, height, 8, 2), radius(width, height, 15, 2));
    if two >= one * 0.97 || two * SQRT3 >= MIN_HEX { 15 } else { 8 }
}

/// How many banks `naturals` naturals per bank get on `width` × `height`: two, or more while one
/// more does not make the hexagons smaller.
pub fn banks_for(width: f32, height: f32, naturals: usize) -> usize {
    let two = radius(width, height, naturals, 2);
    let mut banks = 2;
    while banks < MAX_BANKS && radius(width, height, naturals, banks + 1) >= two * 0.999 {
        banks += 1;
    }
    banks
}

/// The lowest bank's first C with no shift: middle C sits where the middle banks meet (where the
/// two banks meet, with two).
pub fn default_base(octaves_per_bank: u8, banks: usize) -> u8 {
    let below = u8::try_from(banks / 2).unwrap_or(1);
    60u8.saturating_sub(12u8.saturating_mul(octaves_per_bank).saturating_mul(below))
}

/// The lowest bank's first C for an octave `shift`, and the shift kept (every key stays in 0–127).
pub fn base_for(octaves_per_bank: u8, banks: usize, shift: i32) -> (u8, i32) {
    let base = i32::from(default_base(octaves_per_bank, banks));
    let span = 12 * i32::from(octaves_per_bank) * i32::try_from(banks).unwrap_or(2);
    let lowest = -(base / 12);
    let highest = ((127 - span - base).div_euclid(12)).max(lowest);
    let kept = shift.clamp(lowest, highest);
    (u8::try_from(base + 12 * kept).unwrap_or(0), kept)
}

/// The honeycomb on a `width` × `height` area, `shift` octaves from its usual place.
pub fn layout(width: f32, height: f32, shift: i32) -> Layout {
    let width = if width.is_finite() { width.max(1.0) } else { 1.0 };
    let height = if height.is_finite() { height.max(1.0) } else { 1.0 };
    let n = naturals_for(width, height);
    let octaves = u8::try_from((n - 1) / 7).unwrap_or(1);
    let banks = banks_for(width, height, n);
    let (base, kept) = base_for(octaves, banks, shift);
    let rows = board_radii(banks);
    let r = radius(width, height, n, banks).max(0.25);
    let stretch = (height / (rows * r)).clamp(1.0, MAX_STRETCH);
    let x0 = (width - n as f32 * SQRT3 * r) / 2.0;
    let y0 = height - rows * r * stretch;
    let (kw, kh) = (SQRT3 * r, 2.0 * r * stretch);
    // A hexagon at (cx, cy) in radii from the board's top left.
    let hex = |note: u8, black: bool, cx: f32, cy: f32| Key {
        note,
        black,
        hex: true,
        x: x0 + cx * r - kw / 2.0,
        y: y0 + cy * r * stretch - kh / 2.0,
        w: kw,
        h: kh,
    };
    let mut keys = Vec::with_capacity(banks * (2 * n - 1));
    let lines = 2 * banks;
    // Line k counted from the bottom (0 the lowest bank's naturals, 1 its sharps, …), as the
    // centre's distance from the board's top in radii.
    let line = |k: usize| 1.0 + (lines - 1 - k) as f32 * 1.5;
    for bank in 0..banks {
        let Some(first) = u8::try_from(bank).ok().and_then(|b| base.checked_add(b.checked_mul(12 * octaves)?)) else { break };
        for i in 0..n {
            let Some(note) = white_note(first, i) else { break };
            keys.push(hex(note, false, (i as f32 + 0.5) * SQRT3, line(bank * 2)));
        }
        for i in 0..n - 1 {
            let Some(note) = white_note(first, i) else { break };
            if matches!(i % 7, 2 | 6) || note >= 127 {
                continue; // no sharp after E and B
            }
            keys.push(hex(note + 1, true, (i + 1) as f32 * SQRT3, line(bank * 2 + 1)));
        }
    }
    Layout { base, whites: n, shift: kept, keys, grid: Some(Grid { width, height, r, stretch }) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{Mode, layout as any_layout};

    fn centre(k: &Key) -> (f32, f32) {
        (k.x + k.w / 2.0, k.y + k.h / 2.0)
    }

    fn sorted(l: &Layout) -> Vec<u8> {
        let mut v: Vec<u8> = l.keys().iter().map(|k| k.note).collect();
        v.sort_unstable();
        v
    }

    /// The keyboard area of a 390x844 phone in portrait with the readout open (room for two
    /// banks), and of an 844x390 one in landscape.
    const PORTRAIT: (f32, f32) = (372.0, 200.0);
    const LANDSCAPE: (f32, f32) = (826.0, 190.0);

    #[test]
    fn portrait_has_two_one_octave_banks_around_middle_c() {
        let l = layout(PORTRAIT.0, PORTRAIT.1, 0);
        assert_eq!(l.whites, 8);
        assert_eq!(l.keys().len(), 26, "2 x (8 naturals + 5 sharps)");
        assert_eq!(l.range(), (48, 72), "C3 to C5");
        let mut want: Vec<u8> = (48..=60).chain(60..=72).collect();
        want.sort_unstable();
        assert_eq!(sorted(&l), want, "every note once per bank, C4 on both");
        assert_eq!(l.keys().iter().filter(|k| k.black).count(), 10);
        assert!(l.keys().iter().all(|k| k.hex));
        // The upper bank is above the lower one, its sharps above its naturals.
        let y = |n: u8| centre(l.keys().iter().find(|k| k.note == n).unwrap()).1;
        assert!(y(48) > y(49), "lower naturals below lower sharps");
        assert!(y(49) > y(62), "lower sharps below upper naturals");
        assert!(y(62) > y(61), "upper naturals below upper sharps");
    }

    #[test]
    fn hexagons_interlock_as_a_honeycomb() {
        let l = layout(PORTRAIT.0, PORTRAIT.1, 0);
        let k = |n: u8| l.keys().iter().find(|k| k.note == n).copied().unwrap();
        let (c, cs, d) = (centre(&k(48)), centre(&k(49)), centre(&k(50)));
        let w = k(48).w;
        assert!((d.0 - c.0 - w).abs() < 1e-3, "naturals side by side");
        assert!((cs.0 - (c.0 + d.0) / 2.0).abs() < 1e-3, "C# between C and D");
        assert!((c.1 - cs.1 - 0.75 * k(48).h).abs() < 1e-3, "lines three quarters of a hexagon apart");
        // Every key is at least as wide as the old piano's white keys.
        assert!(w >= 46.0, "{w}");
    }

    #[test]
    fn every_hexagon_centre_plays_its_own_note() {
        for (w, h) in [PORTRAIT, LANDSCAPE, (1280.0, 500.0), (320.0, 300.0)] {
            let l = layout(w, h, 0);
            for k in l.keys() {
                let (x, y) = centre(k);
                assert_eq!(l.note_at(x, y), Some(k.note), "{w}x{h}: {k:?}");
                // A little off centre too (within the hexagon's inner circle).
                assert_eq!(l.note_at(x + k.w * 0.3, y), Some(k.note));
                assert_eq!(l.note_at(x, y - k.h * 0.3), Some(k.note));
            }
        }
    }

    #[test]
    fn no_dead_gaps_on_the_keyboard() {
        let (w, h) = PORTRAIT;
        let l = layout(w, h, 0);
        let mut x = 0.5;
        while x < w {
            let mut y = 0.5;
            while y < h {
                assert!(l.note_at(x, y).is_some(), "{x},{y}");
                y += 3.0;
            }
            x += 3.0;
        }
        assert_eq!(l.note_at(-1.0, 10.0), None);
        assert_eq!(l.note_at(10.0, h), None);
        assert_eq!(l.note_at(f32::NAN, 10.0), None);
    }

    #[test]
    fn where_a_sharp_is_missing_the_neighbours_take_the_touch() {
        let l = layout(PORTRAIT.0, PORTRAIT.1, 0);
        let k = |n: u8, black: bool| l.keys().iter().find(|k| k.note == n && k.black == black).copied().unwrap();
        // Between E3 and F3, on the sharps' line: no E#.
        let (e, f, cs) = (centre(&k(52, false)), centre(&k(53, false)), centre(&k(49, true)));
        let gap = ((e.0 + f.0) / 2.0, cs.1);
        let got = l.note_at(gap.0, gap.1).unwrap();
        assert!([51, 52, 53, 54, 64, 65].contains(&got), "{got}");
        // Right between the E and F naturals: one of them.
        assert!(matches!(l.note_at(gap.0 - 0.5, e.1), Some(52)));
        assert!(matches!(l.note_at(gap.0 + 0.5, e.1), Some(53)));
    }

    #[test]
    fn sliding_along_the_naturals_plays_a_scale() {
        let l = layout(PORTRAIT.0, PORTRAIT.1, 0);
        let y = centre(l.keys().iter().find(|k| k.note == 48).unwrap()).1;
        let mut seen = Vec::new();
        for x in 0..PORTRAIT.0 as i32 {
            if let Some(n) = l.note_at(x as f32 + 0.5, y)
                && seen.last() != Some(&n)
            {
                seen.push(n);
            }
        }
        assert_eq!(seen, vec![48, 50, 52, 53, 55, 57, 59, 60]);
    }

    #[test]
    fn landscape_banks_span_two_octaves_when_the_hexagons_stay_as_large() {
        let l = layout(LANDSCAPE.0, LANDSCAPE.1, 0);
        assert_eq!(l.whites, 15, "the height limits the size: two octaves cost nothing");
        assert_eq!(l.range(), (36, 84), "C2 to C6, middle C where the banks meet");
        assert_eq!(l.keys().len(), 2 * (15 + 10));
        // A tall landscape area (a tablet): one octave keeps the hexagons large.
        assert_eq!(naturals_for(826.0, 600.0), 8);
        // Wide enough for two octaves of large hexagons.
        assert_eq!(naturals_for(15.0 * 70.0, 600.0), 15);
    }

    #[test]
    fn a_tall_portrait_area_gets_more_banks_not_bigger_gaps() {
        let l = layout(372.0, 640.0, 0);
        assert_eq!(banks_for(372.0, 640.0, 8), 4);
        assert_eq!(l.keys().len(), 4 * 13);
        assert_eq!(l.range(), (36, 84), "C2 to C6");
        let w2 = layout(PORTRAIT.0, PORTRAIT.1, 0).keys()[0].w;
        assert!((l.keys()[0].w - w2).abs() < 1e-3, "the same size as with two banks");
        assert_eq!(banks_for(LANDSCAPE.0, LANDSCAPE.1, 15), 2, "landscape: the height limits it to two");
        for k in l.keys() {
            let (x, y) = centre(k);
            assert_eq!(l.note_at(x, y), Some(k.note));
        }
    }

    #[test]
    fn a_tall_area_stretches_the_board_up_to_a_limit_and_keeps_it_at_the_bottom() {
        let (w, h) = (372.0, 900.0);
        let l = layout(w, h, 0);
        let k = &l.keys()[0];
        assert!((k.h / k.w - 2.0 / SQRT3 * MAX_STRETCH).abs() < 1e-3, "stretched to the limit");
        let bottom = l.keys().iter().map(|k| k.y + k.h).fold(0.0, f32::max);
        assert!((bottom - h).abs() < 1e-3, "at the bottom");
        let top = l.keys().iter().map(|k| k.y).fold(f32::MAX, f32::min);
        assert!(top > 100.0, "room left above");
    }

    #[test]
    fn octave_buttons_move_both_banks_within_midi() {
        assert_eq!(base_for(1, 2, 0), (48, 0));
        assert_eq!(base_for(1, 2, 1), (60, 1));
        assert_eq!(base_for(1, 2, -9), (0, -4));
        assert_eq!(base_for(1, 2, 9), (96, 4), "96..120 fits, 108..132 would not");
        assert_eq!(base_for(2, 2, 0), (36, 0));
        assert_eq!(base_for(2, 2, 9), (72, 3), "72..120");
        assert_eq!(base_for(1, 4, 0), (36, 0), "four banks: C2 to C6");
        assert_eq!(base_for(1, 4, 9), (72, 3), "72..120");
        let l = layout(PORTRAIT.0, PORTRAIT.1, 1);
        assert_eq!((l.range(), l.shift), ((60, 84), 1));
        let l = layout(PORTRAIT.0, PORTRAIT.1, 50);
        assert!(l.range().1 <= 127 && l.shift == 4);
    }

    #[test]
    fn hostile_sizes_do_not_break_it() {
        for (w, h) in [(0.0, 0.0), (f32::NAN, 10.0), (f32::INFINITY, f32::NEG_INFINITY), (-5.0, 3.0), (1e9, 1e9)] {
            let l = layout(w, h, 0);
            assert!(!l.keys().is_empty());
            assert!(l.keys().iter().all(|k| k.x.is_finite() && k.y.is_finite() && k.w > 0.0 && k.h > 0.0));
            let _ = l.note_at(0.5, 0.5);
        }
    }

    #[test]
    fn the_mode_picks_the_layout() {
        let h = any_layout(Mode::Honeycomb, PORTRAIT.0, PORTRAIT.1, 0);
        let p = any_layout(Mode::Piano, PORTRAIT.0, PORTRAIT.1, 0);
        assert!(h.keys().iter().all(|k| k.hex));
        assert!(p.keys().iter().all(|k| !k.hex));
        assert_eq!(p.range(), (60, 72));
        assert_eq!(any_layout(Mode::Piano, PORTRAIT.0, PORTRAIT.1, 3).shift, 3);
        assert_eq!(Mode::from_code(0), Mode::Honeycomb);
        assert_eq!(Mode::from_code(1), Mode::Piano);
    }
}
