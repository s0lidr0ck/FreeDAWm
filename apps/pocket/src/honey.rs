//! The honeycomb keyboard: hexagonal keys in stacked banks, so the screen holds rows of large
//! keys instead of one row of tall, thin ones.
//!
//! A bank is two interlocking lines of hexagons: the naturals (C D E F G A B C …) on the lower
//! line, the sharps nestled above, each between the two naturals it lies between. Where a piano
//! has no black key (E–F, B–C) there is no hexagon, so the piano's pattern stays recognisable.
//! Each bank starts on a C one octave above the bank below; within a bank the lines are an
//! ordinary honeycomb (each line offset half a hexagon from the next), and the banks have a
//! little extra space between them ([`BANK_GAP`]) so they read as separate rows.
//!
//! - **Portrait** (the area is taller than wide): each bank is one octave and its top C (8
//!   naturals) across the width, which sets the hexagons' size; two banks, and more (up to
//!   [`MAX_BANKS`]) while the height has room for them at that size (five on a phone with the
//!   controls folded away).
//! - **Landscape** (wider than tall): two banks, the hexagons as large as the height allows (but
//!   at least an octave across), and as many naturals across as fit the width, not necessarily
//!   whole octaves: a bank starts on a C and runs as far as fits; the upper bank is the same span
//!   one octave higher, so the two overlap when a bank is longer than an octave.
//!
//! A touch plays the hexagon whose centre is nearest: in a honeycomb that is exactly the hexagon
//! under the finger, and a touch in a gap (where a sharp is missing, between banks, or beside the
//! board) goes to the nearest key, so nothing on the keyboard is dead.
//!
//! Hexagons are "pointy-top": `r` is the distance from the centre to a corner, the width √3·r,
//! the height 2·r, lines 1.5·r apart. When there is height to spare the whole board is stretched
//! upwards (up to [`MAX_STRETCH`]) and sits at the bottom of the area, near the thumbs.

use crate::keys::{Key, Layout, white_note};

/// How far the board may be stretched upwards to fill a tall area.
pub const MAX_STRETCH: f32 = 1.4;

/// Banks at most.
pub const MAX_BANKS: usize = 5;

/// Naturals across a landscape bank at most.
pub const MAX_NATURALS: usize = 36;

/// Extra space between two banks, in hexagon radii.
pub const BANK_GAP: f32 = 0.35;

const SQRT3: f32 = 1.732_050_8;

/// The height of `banks` banks (two lines each), in hexagon radii.
fn board_radii(banks: usize) -> f32 {
    2.0 + (2 * banks - 1) as f32 * 1.5 + banks.saturating_sub(1) as f32 * BANK_GAP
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

/// How the keys fill an area: naturals per bank, banks, and the hexagons' radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    pub naturals: usize,
    pub banks: usize,
    pub r: f32,
}

/// How many banks of an octave fit a portrait `width` × `height`: two, or more while one more
/// does not make the hexagons smaller.
pub fn banks_for(width: f32, height: f32) -> usize {
    let two = radius(width, height, 8, 2);
    let mut banks = 2;
    while banks < MAX_BANKS && radius(width, height, 8, banks + 1) >= two * 0.999 {
        banks += 1;
    }
    banks
}

/// The plan for a `width` × `height` area (see the module's notes).
pub fn plan(width: f32, height: f32) -> Plan {
    if width > height {
        let r = radius(width, height, 8, 2);
        let fit = (width / (SQRT3 * r) + 1e-3).floor();
        let naturals = if fit.is_finite() && fit >= 8.0 { (fit as usize).min(MAX_NATURALS) } else { 8 };
        Plan { naturals, banks: 2, r }
    } else {
        let banks = banks_for(width, height);
        Plan { naturals: 8, banks, r: radius(width, height, 8, banks) }
    }
}

/// The lowest bank's first C with no shift: middle C sits where the middle banks meet (the
/// upper bank's first C, with two).
pub fn default_base(banks: usize) -> u8 {
    let below = u8::try_from(banks / 2).unwrap_or(1).min(5);
    60 - 12 * below
}

/// The lowest bank's first C for an octave `shift`, and the shift kept (every key stays in 0–127).
pub fn base_for(banks: usize, naturals: usize, shift: i32) -> (u8, i32) {
    let base = i32::from(default_base(banks));
    let top = i32::from(white_note(0, naturals.saturating_sub(1)).unwrap_or(127));
    let span = 12 * (i32::try_from(banks).unwrap_or(2) - 1) + top;
    let lowest = -(base / 12);
    let highest = ((127 - span - base).div_euclid(12)).max(lowest);
    let kept = shift.clamp(lowest, highest);
    (u8::try_from(base + 12 * kept).unwrap_or(0), kept)
}

/// The honeycomb on a `width` × `height` area, `shift` octaves from its usual place.
pub fn layout(width: f32, height: f32, shift: i32) -> Layout {
    let width = if width.is_finite() { width.max(1.0) } else { 1.0 };
    let height = if height.is_finite() { height.max(1.0) } else { 1.0 };
    let Plan { naturals: n, banks, r } = plan(width, height);
    let (base, kept) = base_for(banks, n, shift);
    let rows = board_radii(banks);
    let r = r.max(0.25);
    let stretch = (height / (rows * r)).clamp(1.0, MAX_STRETCH);
    let x0 = (width - n as f32 * SQRT3 * r) / 2.0;
    let y0 = height - rows * r * stretch;
    let (kw, kh) = (SQRT3 * r, 2.0 * r * stretch);
    // A hexagon at (cx, cy) in radii from the board's top left.
    let hex = |note: u8, black: bool, bank: usize, cx: f32, cy: f32| Key {
        note,
        black,
        hex: true,
        bank: u8::try_from(bank).unwrap_or(0),
        x: x0 + cx * r - kw / 2.0,
        y: y0 + cy * r * stretch - kh / 2.0,
        w: kw,
        h: kh,
    };
    let mut keys = Vec::with_capacity(banks * (2 * n - 1));
    let lines = 2 * banks;
    // Line k counted from the bottom (0 the lowest bank's naturals, 1 its sharps, …), as the
    // centre's distance from the board's top in radii.
    let line = |k: usize| 1.0 + (lines - 1 - k) as f32 * 1.5 + (banks - 1 - k / 2) as f32 * BANK_GAP;
    for bank in 0..banks {
        let Some(first) = u8::try_from(bank).ok().and_then(|b| base.checked_add(b.checked_mul(12)?)) else { break };
        for i in 0..n {
            let Some(note) = white_note(first, i) else { break };
            keys.push(hex(note, false, bank, (i as f32 + 0.5) * SQRT3, line(bank * 2)));
        }
        for i in 0..n - 1 {
            let Some(note) = white_note(first, i) else { break };
            if matches!(i % 7, 2 | 6) || note >= 127 {
                continue; // no sharp after E and B
            }
            keys.push(hex(note + 1, true, bank, (i + 1) as f32 * SQRT3, line(bank * 2 + 1)));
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

    /// The keyboard area of a 412x800 phone in portrait, and of a wide, flat landscape area.
    const PORTRAIT: (f32, f32) = (396.0, 600.0);
    const LANDSCAPE: (f32, f32) = (826.0, 190.0);
    /// The keys' area beside the control column on 800x330, 844x390 and 915x412 landscape screens.
    const PHONES_LANDSCAPE: [(f32, f32); 3] = [(590.0, 318.0), (630.0, 378.0), (700.0, 400.0)];

    #[test]
    fn portrait_has_one_octave_banks_stacked_up_the_screen() {
        let l = layout(PORTRAIT.0, PORTRAIT.1, 0);
        assert_eq!(l.whites, 8);
        assert_eq!(plan(PORTRAIT.0, PORTRAIT.1).banks, 5);
        assert_eq!(l.keys().len(), 5 * 13, "5 x (8 naturals + 5 sharps)");
        assert_eq!(l.range(), (36, 96), "C1 to C6 (desktop names)");
        let mut want: Vec<u8> = (0..5u8).flat_map(|b| 36 + 12 * b..=48 + 12 * b).collect();
        want.sort_unstable();
        assert_eq!(sorted(&l), want, "every note once per bank, the Cs at the junctions on both");
        assert_eq!(l.keys().iter().filter(|k| k.black).count(), 25);
        assert!(l.keys().iter().all(|k| k.hex));
        // Banks go up the screen, sharps above their naturals.
        let k = |n: u8| l.keys().iter().find(|k| k.note == n).copied().unwrap();
        let y = |n: u8| centre(&k(n)).1;
        assert!(y(36) > y(37), "lowest naturals below their sharps");
        assert!(y(37) > y(50), "sharps below the next bank's naturals");
        assert!(y(50) > y(49), "that bank's naturals below its sharps");
        assert_eq!((k(36).bank, k(37).bank, k(50).bank, k(83).bank), (0, 0, 1, 3));
        // A little more room between banks than between lines inside one.
        let inside = y(36) - y(37);
        let between = y(37) - y(50);
        assert!((between - inside * (1.5 + BANK_GAP) / 1.5).abs() < 1e-3, "{inside} {between}");
    }

    #[test]
    fn hexagons_interlock_as_a_honeycomb() {
        let l = layout(PORTRAIT.0, PORTRAIT.1, 0);
        let k = |n: u8| l.keys().iter().find(|k| k.note == n).copied().unwrap();
        let (c, cs, d) = (centre(&k(36)), centre(&k(37)), centre(&k(38)));
        let w = k(36).w;
        assert!((d.0 - c.0 - w).abs() < 1e-3, "naturals side by side");
        assert!((cs.0 - (c.0 + d.0) / 2.0).abs() < 1e-3, "C# between C and D");
        assert!((c.1 - cs.1 - 0.75 * k(36).h).abs() < 1e-3, "lines three quarters of a hexagon apart");
        assert!(w >= 49.0, "an eighth of the width: {w}");
    }

    #[test]
    fn every_hexagon_centre_plays_its_own_note() {
        let mut areas = vec![PORTRAIT, LANDSCAPE, (1280.0, 500.0), (320.0, 300.0), (372.0, 640.0)];
        areas.extend(PHONES_LANDSCAPE);
        for (w, h) in areas {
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
        for (w, h) in [PORTRAIT, PHONES_LANDSCAPE[0]] {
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
    }

    #[test]
    fn where_a_sharp_is_missing_the_neighbours_take_the_touch() {
        let l = layout(PORTRAIT.0, PORTRAIT.1, 0);
        let k = |n: u8, black: bool| l.keys().iter().find(|k| k.note == n && k.black == black).copied().unwrap();
        // Between E2 and F2, on the sharps' line: no E#.
        let (e, f, cs) = (centre(&k(40, false)), centre(&k(41, false)), centre(&k(37, true)));
        let gap = ((e.0 + f.0) / 2.0, cs.1);
        let got = l.note_at(gap.0, gap.1).unwrap();
        assert!([39, 40, 41, 42, 52, 53].contains(&got), "{got}");
        // Right between the E and F naturals: one of them.
        assert!(matches!(l.note_at(gap.0 - 0.5, e.1), Some(40)));
        assert!(matches!(l.note_at(gap.0 + 0.5, e.1), Some(41)));
    }

    #[test]
    fn sliding_along_the_naturals_plays_a_scale() {
        let l = layout(PORTRAIT.0, PORTRAIT.1, 0);
        let y = centre(l.keys().iter().find(|k| k.note == 36).unwrap()).1;
        let mut seen = Vec::new();
        for x in 0..PORTRAIT.0 as i32 {
            if let Some(n) = l.note_at(x as f32 + 0.5, y)
                && seen.last() != Some(&n)
            {
                seen.push(n);
            }
        }
        assert_eq!(seen, vec![36, 38, 40, 41, 43, 45, 47, 48]);
    }

    #[test]
    fn landscape_keys_are_sized_by_the_height_and_larger_than_portrait() {
        let portrait = layout(PORTRAIT.0, PORTRAIT.1, 0).keys()[0].w;
        for (w, h) in PHONES_LANDSCAPE {
            let l = layout(w, h, 0);
            let p = plan(w, h);
            assert_eq!(p.banks, 2, "{w}x{h}");
            assert!(l.whites >= 8, "{w}x{h}: at least an octave and its C");
            let hw = l.keys()[0].w;
            assert!(hw > portrait * 1.4, "{w}x{h}: {hw} against portrait {portrait}");
            assert!(l.whites as f32 * hw <= w + 1e-3, "{w}x{h}: fits the width");
            let top = l.keys().iter().map(|k| k.y).fold(f32::MAX, f32::min);
            assert!(top < 1.0, "{w}x{h}: the whole height is used");
        }
    }

    #[test]
    fn a_flat_wide_area_runs_past_the_octave_and_the_upper_bank_is_an_octave_up() {
        let l = layout(LANDSCAPE.0, LANDSCAPE.1, 0);
        assert_eq!(l.whites, 17, "as many naturals as fit, not whole octaves");
        assert_eq!(l.range(), (48, 88), "lower C2 to E4, upper C3 to E5");
        assert_eq!(l.keys().len(), 2 * (17 + 12));
        // Every key of the lower bank has its octave straight above it.
        for k in l.keys().iter().filter(|k| k.bank == 0) {
            let up = l.keys().iter().find(|u| u.bank == 1 && u.note == k.note + 12).unwrap();
            assert!((up.x - k.x).abs() < 1e-3, "{k:?}");
        }
    }

    #[test]
    fn a_tall_portrait_area_gets_more_banks_not_bigger_gaps() {
        let l = layout(372.0, 640.0, 0);
        assert_eq!(banks_for(372.0, 640.0), 5);
        assert_eq!(l.keys().len(), 5 * 13);
        assert_eq!(l.range(), (36, 96), "C1 to C6");
        assert_eq!(banks_for(372.0, 300.0), 3, "a squarer area: three");
        let w4 = layout(372.0, 900.0, 0).keys()[0].w;
        assert!((l.keys()[0].w - w4).abs() < 1e-3, "the width sets the size, not the height");
        assert_eq!(plan(LANDSCAPE.0, LANDSCAPE.1).banks, 2, "landscape: two");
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
    fn octave_buttons_move_every_bank_within_midi() {
        assert_eq!(base_for(2, 8, 0), (48, 0));
        assert_eq!(base_for(2, 8, 1), (60, 1));
        assert_eq!(base_for(2, 8, -9), (0, -4));
        assert_eq!(base_for(2, 8, 9), (96, 4), "96..120 fits, 108..132 would not");
        assert_eq!(base_for(4, 8, 0), (36, 0), "four banks: C1 to C5");
        assert_eq!(base_for(4, 8, 9), (72, 3), "72..120");
        assert_eq!(base_for(2, 17, 0), (48, 0));
        assert_eq!(base_for(2, 17, 9), (84, 3), "84..124");
        assert_eq!(base_for(5, 8, 9), (60, 2), "60..120");
        let l = layout(PORTRAIT.0, PORTRAIT.1, 1);
        assert_eq!((l.range(), l.shift), ((48, 108), 1));
        let l = layout(PORTRAIT.0, PORTRAIT.1, 50);
        assert!(l.range().1 <= 127 && l.shift == 2);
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
