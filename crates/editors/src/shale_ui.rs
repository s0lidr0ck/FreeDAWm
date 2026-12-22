//! Shale's rules the editor and the strip share: the scope history's shape, the panel's value
//! text, the Kit Link status line and the phase row's words and Line Up values. The app's
//! `shale_ui` adds the strip graph and the drawer on top.

use egui::{Id, Rect, vec2};
use soundcraft_dsp::ParamInfo;
use soundcraft_dsp::analysis::REPORT_LEN;
use soundcraft_dsp::plugins::fs::shale::{self as sh, SHALE_PARAMS, shale_align, shale_config as sc, shale_dsp as sd, shale_link};
use soundcraft_model::{Insert, Session, TrackId};
use std::collections::VecDeque;

/// Bins the strip keeps: the DSP's ten seconds.
pub const SCOPE_BINS: usize = sd::SCOPE_BINS;
/// Values per bin on the ring.
pub const SCOPE_VALUES: usize = sd::SCOPE_BIN_VALUES;
/// One bin per 4 ms (`scopeHop`): 250 a second at any rate.
pub const BINS_PER_SECOND: f32 = 250.0;
/// The spans the drawer offers (`setDisplaySeconds`), and the tile's.
pub const SPANS: [f32; 3] = [2.5, 5.0, 10.0];
pub const TILE_SPAN: f32 = 2.5;
/// The most columns a graph draws (wider rects merge more bins per column).
pub const MAX_COLS: usize = 2048;

/// The value of a parameter of `ins`, clamped (its default when unset).
pub fn value(ins: &Insert, index: usize) -> f32 {
    SHALE_PARAMS.get(index).map_or(0.0, |p| p.clamp(ins.params.get(p.id).copied().unwrap_or(p.default)))
}

/// Every value of `ins` in parameter order, for `formatParam`'s context.
pub fn context(ins: &Insert) -> sc::Context {
    let mut v = [0.0f32; sd::NUM_PARAMS];
    for (i, slot) in v.iter_mut().enumerate() {
        *slot = value(ins, i);
    }
    sc::Context::from_values(&v)
}

pub fn choice(ins: &Insert, index: usize) -> i32 {
    value(ins, index).round() as i32
}

pub fn mic_name(i: i32) -> &'static str {
    usize::try_from(i).ok().and_then(|i| sc::INSTRUMENTS.get(i)).copied().unwrap_or("?")
}

pub fn group_name(i: i32) -> &'static str {
    sc::LINK_GROUPS.get(i.clamp(0, 3) as usize).copied().unwrap_or("A")
}

/// The link strip's status (`refreshLinkStrip`), and whether it is a warning: which other mics are
/// live in this mic's group (A–D) of its link group, or why it hears nobody. The C++ reads the
/// live instances from its shared file; here the session says who is in the link group with Kit
/// Link on. `no_slot`: the module's report says it got no slot (a member past the 16).
pub fn link_status(s: &Session, track: TrackId, ins: &Insert, no_slot: bool) -> (String, bool) {
    if value(ins, sd::P_LINK) < 0.5 {
        return ("Kit Link off · this gate decides on its own".into(), false);
    }
    let Some(g) = ins.link_group else {
        return ("Kit Link on, in no link group · pick one under LINK to hear the other mics".into(), true);
    };
    let members: Vec<(TrackId, &Insert)> =
        s.tracks.iter().flat_map(|t| t.mixer.inserts.iter().map(move |i| (t.id, i))).filter(|(_, i)| i.link_group == Some(g)).collect();
    if members.iter().any(|(_, i)| i.plugin != "fs_shale") {
        return ("Kit Link unavailable · the link group holds other plugins".into(), true);
    }
    if no_slot {
        return (format!("Kit Link unavailable · all {} link slots are in use", shale_link::MAX_INSTANCES), true);
    }
    let mine = choice(ins, sd::P_LINK_GROUP).clamp(0, 3);
    let others = members.iter().filter(|(t, i)| !(*t == track && i.id == ins.id) && value(i, sd::P_LINK) > 0.5);
    let names: Vec<&str> =
        others.clone().filter(|(_, i)| choice(i, sd::P_LINK_GROUP).clamp(0, 3) == mine).map(|(_, i)| mic_name(choice(i, sd::P_INSTRUMENT))).collect();
    let elsewhere: Vec<String> = others
        .filter(|(_, i)| choice(i, sd::P_LINK_GROUP).clamp(0, 3) != mine)
        .map(|(_, i)| format!("{} is in {}", mic_name(choice(i, sd::P_INSTRUMENT)), group_name(choice(i, sd::P_LINK_GROUP))))
        .collect();
    if names.is_empty() {
        let tail = if elsewhere.is_empty() { String::new() } else { format!(" ({})", elsewhere.join(", ")) };
        (format!("Group {} · no other mic yet{tail}", group_name(mine)), true)
    } else {
        (format!("Group {} · with {}", group_name(mine), names.join(", ")), false)
    }
}

/// The phase row (`refreshAlign`): what was measured, in words, and whether Line Up has anything
/// to use. `report`: the module's `Analysis::report` (`None` before it has played). Offsets in
/// samples at `sr`, the unit a person nudges a track by.
pub fn phase_status(ins: &Insert, report: Option<[f32; REPORT_LEN]>, sr: f64) -> (String, bool) {
    let sr = if sr > 0.0 { sr } else { 48_000.0 };
    let rep = report.filter(|r| r[sh::REPORT_MARK] == sh::REPORT_VALID);
    let align_to = choice(ins, sd::P_ALIGN_TO);
    let align_on = value(ins, sd::P_ALIGN) > 0.5;
    let applied = shale_align::knob_to_offset_ms(f64::from(value(ins, sd::P_ALIGN_OFFSET))) * 0.001 * sr;
    let flip_applied = value(ins, sd::P_ALIGN_FLIP) > 0.5;
    let state = rep.map_or(sh::AL_LINK_OFF, |r| r[sh::REPORT_STATE] as i32);
    let ref_name = rep.map_or("?", |r| mic_name(r[sh::REPORT_REF] as i32));
    let hits = rep.map_or(0, |r| r[sh::REPORT_HITS].max(0.0) as usize);
    let text = match state {
        sh::AL_UNAVAILABLE => "Phase: the shared audio is unavailable".to_string(),
        sh::AL_IS_REFERENCE => "The phase reference: the other mics in this group line up to this one".to_string(),
        sh::AL_NO_REFERENCE if align_to > 0 => {
            format!("Phase: no {} with Kit Link on", sc::ALIGN_TOS.get(align_to as usize).copied().unwrap_or("?"))
        }
        sh::AL_NO_REFERENCE => "Phase: no reference · pick Align To, or Phase Reference on a mic in this group".to_string(),
        sh::AL_NO_TRANSPORT => "Phase: start the transport · it needs the host's sample positions".to_string(),
        sh::AL_LISTENING => format!("Phase: listening against {ref_name} · play some hits"),
        sh::AL_MEASURED => {
            let r = rep.unwrap_or_default();
            let measured = f64::from(r[sh::REPORT_OFFSET_MS]) * 0.001 * sr;
            let m = measured.round() as i64;
            let mut s = format!("vs {ref_name}: {}{m} smp", if m > 0 { "+" } else { "" });
            if r[sh::REPORT_POLARITY] < 0.0 {
                s.push_str(", flip");
            }
            let spread = f64::from(r[sh::REPORT_SPREAD_MS]) * 0.001 * sr;
            s.push_str(&format!(" ({hits} {}, ±{spread:.1})", if hits == 1 { "hit" } else { "hits" }));
            if align_on {
                let lined = (applied - measured).abs() < 1.5 && flip_applied == (r[sh::REPORT_POLARITY] < 0.0);
                s.push_str(if lined { " · lined up" } else { " · set by hand" });
            }
            s
        }
        _ => "Phase: switch Kit Link on to line this mic up with the others".to_string(),
    };
    (text, state == sh::AL_MEASURED && hits >= sh::LINE_UP_HITS)
}

/// Whether the phase row offers Line Up: a Phase Reference only measures when pointed at a mic.
pub fn measures(ins: &Insert) -> bool {
    value(ins, sd::P_PHASE_REF) < 0.5 || choice(ins, sd::P_ALIGN_TO) > 0
}

/// `applyAlignment`: Align Offset, Align Polarity and Align from a measured report, as
/// `mix.module_param` values; `None` when there is not enough to go on yet.
pub fn line_up_values(report: [f32; REPORT_LEN]) -> Option<[(&'static str, f32); 3]> {
    let ok = report[sh::REPORT_MARK] == sh::REPORT_VALID
        && report[sh::REPORT_STATE] as i32 == sh::AL_MEASURED
        && report[sh::REPORT_HITS] >= sh::LINE_UP_HITS as f32
        && report[sh::REPORT_OFFSET_MS].is_finite();
    ok.then(|| {
        [
            ("alignOffset", shale_align::offset_ms_to_knob(f64::from(report[sh::REPORT_OFFSET_MS])) as f32),
            ("alignFlip", if report[sh::REPORT_POLARITY] < 0.0 { 1.0 } else { 0.0 }),
            ("align", 1.0),
        ]
    })
}

/// The panel's text for a knob (`formatParam`): Length and Hold through the selected Mic's
/// table, Crossover and the detector band through the Mic while Auto Band is on.
pub fn value_text(ins: &Insert, info: &ParamInfo, v: f32) -> String {
    match SHALE_PARAMS.iter().position(|p| p.id == info.id) {
        Some(index) => sc::format_param(index, info.clamp(v), &context(ins)).unwrap_or_else(|| info.format(v)),
        None => info.format(v),
    }
}

/// `norm`: -66..0 dB across the half height (the threshold knob's own range).
pub fn norm(db: f32) -> f32 {
    if db.is_finite() { ((db + 66.0) / 66.0).clamp(0.0, 1.0) } else { 0.0 }
}

/// `toDb`.
pub fn to_db(lin: f32) -> f32 {
    20.0 * (lin.max(0.0) + 1.0e-7).log10()
}

/// The display's columns from the newest `shown` bins (fewer kept: the older ones are the C++
/// ring's empty bins), merged as `paint` does: per column the loudest peak, the most-closed gate
/// and the loudest detector, a column no bin lands in carrying its left neighbour. Written into
/// `out` (its length is the column count); no allocation.
pub fn columns(bins: &VecDeque<[f32; SCOPE_VALUES]>, shown: usize, out: &mut [[f32; SCOPE_VALUES]]) {
    let cols = out.len();
    if cols == 0 {
        return;
    }
    let empty = [0.0, 1.0, 0.0];
    out.fill(empty);
    let mut filled = [false; MAX_COLS];
    let len = bins.len();
    for i in 0..shown {
        let b = (len + i).checked_sub(shown).and_then(|k| bins.get(k)).copied().unwrap_or(empty);
        let c = ((i as f32 / shown as f32 * cols as f32) as usize).min(cols - 1);
        let col = &mut out[c];
        col[0] = col[0].max(sane(b[0]));
        col[1] = col[1].min(sane_gain(b[1]));
        col[2] = col[2].max(sane(b[2]));
        if let Some(f) = filled.get_mut(c) {
            *f = true;
        }
    }
    for c in 1..cols.min(MAX_COLS) {
        if !filled[c] {
            out[c] = out[c - 1];
        }
    }
}

pub fn sane(x: f32) -> f32 {
    if x.is_finite() { x.max(0.0) } else { 0.0 }
}

pub fn sane_gain(x: f32) -> f32 {
    if x.is_finite() { x.clamp(0.0, 1.0) } else { 1.0 }
}

/// Where the display draws: its body, the centre line and the half height (`paint`'s `mid` and
/// `half`).
pub fn geometry(rect: Rect, large: bool) -> (Rect, f32, f32) {
    let pad = if large { 4.0 } else { 2.0 };
    let body = rect.shrink(pad);
    let half = (body.height() * 0.5 - if large { 3.0 } else { 1.0 }).max(0.0);
    (body, body.center().y, half)
}

/// The drawer's span for module `module` (seconds), as the editor keeps it.
pub fn span(ctx: &egui::Context, module: Id) -> f32 {
    ctx.data(|d| d.get_temp::<f32>(module.with("shale-span"))).filter(|s| SPANS.contains(s)).unwrap_or(5.0)
}

/// The span button's rect in a drawer graph.
pub fn span_button(rect: Rect) -> Rect {
    Rect::from_min_size(rect.min + vec2(8.0, 6.0), vec2(46.0, 15.0))
}

/// `dragTo`: the threshold knob value at a pointer height (either side of the centre line).
pub fn threshold_at(y: f32, mid: f32, half: f32) -> f32 {
    if half.is_nan() || half <= 1.0 || !y.is_finite() {
        return 0.0;
    }
    ((y - mid).abs() / half).clamp(0.0, 1.0)
}
