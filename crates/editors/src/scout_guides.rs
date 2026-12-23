//! Scout's EQ guides as the CleanQ editor draws them: where each goes on a graph, its colour and
//! chip text. The guides are data the host's session carries (a plug-in host has none); the
//! app's `scout::guides` reads them from an answer and draws the strip overlay.

use crate::theme::is_light;
use egui::{Color32, Rect};
use soundcraft_model::Guide;

/// The guide frequency range, Hz, and the gain range, dB (as the package's rules tell Claude).
pub const HZ: (f32, f32) = (20.0, 20_000.0);
pub const GAIN_DB: f32 = 30.0;

/// One colour per guide, so a row in the panel and its region on the graph read as one thing.
/// The CleanQ editor's `GuideList::colourFor` (MCOLORS in the original).
pub const COLOURS: [Color32; 8] = [
    Color32::from_rgb(0xFF, 0xD1, 0x66),
    Color32::from_rgb(0xFF, 0x8A, 0x5C),
    Color32::from_rgb(0x7B, 0xE0, 0xB0),
    Color32::from_rgb(0xC9, 0xA2, 0xFF),
    Color32::from_rgb(0xFF, 0x7A, 0xB6),
    Color32::from_rgb(0x7F, 0xD8, 0xFF),
    Color32::from_rgb(0xFF, 0xB3, 0x47),
    Color32::from_rgb(0xB8, 0xFF, 0x7A),
];

/// Guide `index`'s colour (0-based, among one answer's EQ guides). In the light theme the pastel
/// is deepened so it still reads on a pale graph.
pub fn colour_for(index: usize) -> Color32 {
    let c = COLOURS[index % COLOURS.len()];
    if is_light() { Color32::from_rgb((c.r() as f32 * 0.62) as u8, (c.g() as f32 * 0.62) as u8, (c.b() as f32 * 0.62) as u8) } else { c }
}

/// A guide that can be drawn: finite, ordered, inside the audio band.
pub fn drawable(g: &Guide) -> Option<(f32, f32, f32, f32, &str)> {
    match g {
        Guide::Eq { lo_hz, hi_hz, gain_lo_db, gain_hi_db, label, .. } => {
            let ok = [*lo_hz, *hi_hz, *gain_lo_db, *gain_hi_db].iter().all(|x| x.is_finite()) && *lo_hz >= HZ.0 && *hi_hz <= HZ.1 && lo_hz < hi_hz;
            ok.then_some((*lo_hz, *hi_hz, gain_lo_db.min(*gain_hi_db), gain_lo_db.max(*gain_hi_db), label.as_str()))
        }
        Guide::Module { .. } => None,
    }
}

/// Where each EQ guide of `guides` (one answer's list) goes on a graph `rect`: its index in
/// `guides`, its lo..hi column (the full height), its colour and its chip text "N  label". N
/// numbers the answer's EQ guides from 1 in order, across every track, exactly as the panel
/// numbers them ([`eq_number`]). Guides that can't be drawn are skipped but keep their number.
pub fn guide_rects(guides: &[Guide], rect: Rect, freq_to_x: impl Fn(Rect, f32) -> f32) -> Vec<(usize, Rect, Color32, String)> {
    let mut out = Vec::new();
    for (i, g) in guides.iter().enumerate() {
        let Some(n) = eq_number(guides, i) else { continue };
        let Some((lo, hi, _, _, label)) = drawable(g) else { continue };
        let (x0, x1) = (freq_to_x(rect, lo), freq_to_x(rect, hi));
        if !(x0.is_finite() && x1.is_finite()) {
            continue;
        }
        let x0 = x0.clamp(rect.left(), rect.right());
        let x1 = x1.clamp(x0, rect.right());
        let col = Rect::from_x_y_ranges(x0..=x1.max((x0 + 2.0).min(rect.right())), rect.y_range());
        let text = if label.is_empty() { format!("{}  {}", n + 1, hz_text(lo, hi)) } else { format!("{}  {label}", n + 1) };
        out.push((i, col, colour_for(n), text));
    }
    out
}

/// Guide `i`'s number among the answer's EQ guides (0-based), or `None` for a module guide. The
/// panel's swatches and the graph's chips both use it, so they always agree.
pub fn eq_number(guides: &[Guide], i: usize) -> Option<usize> {
    matches!(guides.get(i), Some(Guide::Eq { .. })).then(|| guides.iter().take(i).filter(|g| matches!(g, Guide::Eq { .. })).count())
}

pub fn hz(f: f32) -> String {
    if f >= 1000.0 { format!("{}k", (f / 100.0).round() / 10.0) } else { format!("{}", f.round()) }
}

/// "2.5k–4k Hz".
pub fn hz_text(lo: f32, hi: f32) -> String {
    format!("{}–{} Hz", hz(lo), hz(hi))
}

/// The guides of the answer whose guides are shown.
pub fn shown(s: &soundcraft_model::Session) -> &[Guide] {
    s.scout.guides_shown.and_then(|id| s.scout.turns.iter().find(|t| t.id == id)).map_or(&[], |t| t.guides.as_slice())
}
