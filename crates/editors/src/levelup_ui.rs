//! LevelUp's rules the editor and the strip share: the loudness history, the readings' text, and
//! the pair status line. The app's `levelup_ui` adds the strip graph, Learn's follow-ups and the
//! drawer on top.

use crate::module_graphs::LiveValues;
use egui::Id;
use soundcraft_dsp::plugins::fs::levelup::{LEVELUP_PARAMS, level_up_dsp as d};
use soundcraft_model::{Insert, Session, TrackId};
use std::sync::Arc;

/// Points kept: thirty seconds at the editor's one point per 100 ms (`history.assign (300)`).
pub const HISTORY_LEN: usize = 300;
/// Seconds between two points.
pub const HISTORY_TICK: f64 = 0.1;
/// The span the scope shows, seconds.
pub const HISTORY_SPAN: f64 = HISTORY_LEN as f64 * HISTORY_TICK;
/// The loudness history of one LevelUp: short-term in (the editor's scope) and out, a fixed ring
/// filled in place (no allocation once made).
#[derive(Debug, Clone)]
pub struct LevelUpHistory {
    time: [f64; HISTORY_LEN],
    lufs_in: [f32; HISTORY_LEN],
    lufs_out: [f32; HISTORY_LEN],
    head: usize,
    len: usize,
    next: f64,
    /// The UI pass this was last brought up to date in, plus one (0: never).
    pass: u64,
}

impl Default for LevelUpHistory {
    fn default() -> Self {
        LevelUpHistory {
            time: [0.0; HISTORY_LEN],
            lufs_in: [-100.0; HISTORY_LEN],
            lufs_out: [-100.0; HISTORY_LEN],
            head: 0,
            len: 0,
            next: 0.0,
            pass: 0,
        }
    }
}

impl LevelUpHistory {
    /// Takes the readouts at UI time `now` as one point when one is due. No reading adds nothing;
    /// after a pause longer than the span, or a clock that went back, the ring starts again.
    pub fn feed(&mut self, now: f64, live: Option<&LiveValues>) {
        let Some(r) = live.map(|l| l.readouts) else { return };
        let (i, o) = (r[0], r[2]);
        if !(i.is_finite() && o.is_finite() && now.is_finite()) {
            return;
        }
        if let Some(last) = self.newest_time()
            && (now - last > HISTORY_SPAN || now < last)
        {
            self.len = 0;
        }
        if self.len > 0 && now < self.next {
            return;
        }
        let first = self.len == 0;
        self.time[self.head] = now;
        self.lufs_in[self.head] = i;
        self.lufs_out[self.head] = o;
        self.head = (self.head + 1) % HISTORY_LEN;
        self.len = (self.len + 1).min(HISTORY_LEN);
        self.next = if first { now } else { self.next } + HISTORY_TICK;
        if self.next <= now {
            self.next = now + HISTORY_TICK;
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn slot(&self, i: usize) -> Option<usize> {
        (i < self.len).then(|| (self.head + HISTORY_LEN - self.len + i) % HISTORY_LEN)
    }

    /// Point `i`, oldest first: (time, short-term in, short-term out).
    pub fn point(&self, i: usize) -> Option<(f64, f32, f32)> {
        self.slot(i).map(|at| (self.time[at], self.lufs_in[at], self.lufs_out[at]))
    }

    pub fn newest_time(&self) -> Option<f64> {
        self.len.checked_sub(1).and_then(|i| self.point(i)).map(|p| p.0)
    }
}

/// The history of the module `key` names, brought up to date once per UI pass (shared by its
/// tile and its drawer), updated in place inside one `Arc`.
pub fn history(ctx: &egui::Context, key: Id, live: Option<&LiveValues>) -> Arc<LevelUpHistory> {
    let key = key.with("levelup-history");
    let pass = ctx.cumulative_pass_nr() + 1;
    let cur: Option<Arc<LevelUpHistory>> = ctx.data(|d| d.get_temp(key));
    if let Some(h) = cur.as_ref().filter(|h| h.pass == pass) {
        return Arc::clone(h);
    }
    ctx.data_mut(|d| d.remove_temp::<Arc<LevelUpHistory>>(key));
    let mut h = cur.unwrap_or_default();
    let now = ctx.input(|i| i.time);
    let m = Arc::make_mut(&mut h);
    m.feed(now, live);
    m.pass = pass;
    ctx.data_mut(|d| d.insert_temp(key, Arc::clone(&h)));
    h
}

/// A parameter of `ins` (its default when unset), clamped as the engine receives it.
pub fn value(ins: &Insert, index: usize) -> f32 {
    LEVELUP_PARAMS.get(index).map_or(0.0, |p| p.clamp(ins.params.get(p.id).copied().unwrap_or(p.default)))
}

pub fn index(ins: &Insert, i: usize) -> i32 {
    value(ins, i).round() as i32
}

/// `lufsText`: "--" before a reading.
pub fn lufs_text(v: f32) -> String {
    if !v.is_finite() || v <= -69.0 { "--".into() } else { format!("{v:.1}") }
}

/// `signedDb`.
pub fn signed_db(v: f32) -> String {
    format!("{}{v:.1}", if v >= 0.0 { "+" } else { "" })
}

/// A readout, `None` when it has no reading.
pub fn reading(live: Option<&LiveValues>, i: usize) -> Option<f32> {
    live.map(|l| l.readouts[i]).filter(|v| v.is_finite())
}

/// The target the leveler aims at: the followed IN's loudness on a linked OUT, else the knob's.
pub fn target_lufs(ins: &Insert, live: Option<&LiveValues>) -> f32 {
    reading(live, 7).unwrap_or_else(|| d::knob_to_target(value(ins, d::P_TARGET)))
}

/// What the host's link group says about a module's pairing (worked out from the session once
/// per document revision by [`learn_watch`], read by the graph).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PairInfo {
    /// The module is in a link group.
    pub linked: bool,
    /// Why the pairing cannot work in its group (the C++'s "Pairing unavailable"), if so.
    pub unavailable: Option<&'static str>,
    /// The pairs (0..3) that have an IN in the group, other than this module.
    pub in_pairs: Vec<i32>,
}

/// [`PairInfo`] for module `ins` on track `track` of `s`.
pub fn pair_info(s: &Session, track: TrackId, ins: &Insert) -> PairInfo {
    let Some(g) = ins.link_group else { return PairInfo::default() };
    let members: Vec<(TrackId, &Insert)> =
        s.tracks.iter().flat_map(|t| t.mixer.inserts.iter().map(move |i| (t.id, i))).filter(|(_, i)| i.link_group == Some(g)).collect();
    let unavailable = if members.iter().any(|(_, i)| i.plugin != "fs_levelup") {
        Some("the link group holds other plugins")
    } else if members.len() > soundcraft_dsp::plugins::fs::levelup::level_up_link::MAX_INSTANCES {
        Some("more than 32 modules in the link group")
    } else {
        None
    };
    let mut in_pairs: Vec<i32> = members
        .iter()
        .filter(|(t, i)| !(*t == track && i.id == ins.id) && i.plugin == "fs_levelup" && index(i, d::P_LINK) == d::LINK_IN)
        .map(|(_, i)| index(i, d::P_LINK_GROUP).clamp(0, 3))
        .collect();
    in_pairs.sort_unstable();
    in_pairs.dedup();
    PairInfo { linked: true, unavailable, in_pairs }
}

pub fn pair_name(i: i32) -> &'static str {
    soundcraft_dsp::plugins::fs::levelup::PAIRS.get(i.clamp(0, 3) as usize).copied().unwrap_or("A")
}

/// The status line (the editor's "what this instance is doing in its pair"), and whether it is a
/// warning. `pair`: the host group's view ([`pair_info`]); `None` before it is known.
pub fn status(ins: &Insert, live: Option<&LiveValues>, pair: Option<&PairInfo>) -> (String, bool) {
    let role = index(ins, d::P_LINK);
    let mine = index(ins, d::P_LINK_GROUP).clamp(0, 3);
    let name = pair_name(mine);
    if role == d::LINK_OFF {
        return ("Leveling on its own".into(), false);
    }
    let what = if role == d::LINK_IN { "IN" } else { "OUT" };
    if let Some(p) = pair {
        if !p.linked {
            return (format!("{what} of pair {name} · not in a link group: pick one under LINK"), true);
        }
        if let Some(why) = p.unavailable {
            return (format!("Pairing unavailable: {why}"), true);
        }
    }
    if role == d::LINK_IN {
        return (format!("IN of pair {name}"), false);
    }
    match reading(live, 7) {
        Some(l) => (format!("OUT of pair {name} · matching its IN at {} LUFS", lufs_text(l)), false),
        None => match pair.map(|p| p.in_pairs.as_slice()).unwrap_or(&[]) {
            others if !others.is_empty() && !others.contains(&mine) => {
                let list: Vec<&str> = others.iter().map(|i| pair_name(*i)).collect();
                (format!("No IN in pair {name} (the group's IN: pair {})", list.join(", ")), true)
            }
            _ => (format!("OUT of pair {name} · no IN found yet; using the Target knob"), true),
        },
    }
}
