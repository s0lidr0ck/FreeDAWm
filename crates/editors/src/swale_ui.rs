//! Swale's envelope history and stage times, shared by its drawer graph and its editor.

use crate::module_graphs::LiveValues;
use egui::Id;
use soundcraft_dsp::plugins::fs::swale::{SWALE_PARAMS, swale_config as sc, swale_dsp as sd};
use soundcraft_model::Insert;
use std::sync::Arc;

/// Points kept: about five seconds at the editor's 30 Hz poll (`historySpan`).
pub const HISTORY_LEN: usize = 150;
/// Seconds between two points.
pub const HISTORY_TICK: f64 = 1.0 / 30.0;
/// The detector scale's floor, dB (`DY`: -80..0).
pub const DET_FLOOR_DB: f32 = -80.0;

/// The span the history shows, seconds (`historySpan` points at the poll rate: about five).
pub const HISTORY_SPAN: f64 = HISTORY_LEN as f64 * HISTORY_TICK;

/// The envelope history of one Swale module: a fixed ring of timed readings, filled in place (no
/// allocation once made). One point per reading taken, at most one per [`HISTORY_TICK`]: a late
/// frame leaves a gap the drawing bridges, never copies of one reading.
#[derive(Debug, Clone)]
pub struct SwaleHistory {
    pub time: [f64; HISTORY_LEN],
    pub env: [f32; HISTORY_LEN],
    pub det_db: [f32; HISTORY_LEN],
    pub trig: [bool; HISTORY_LEN],
    /// The slot the next point goes into.
    pub head: usize,
    pub len: usize,
    /// When the next point may be taken (UI clock, seconds).
    pub next: f64,
    /// The trigger count last seen, and a swell seen since the last point.
    pub last_trig: Option<f32>,
    pub pending: bool,
    /// The UI pass this was last brought up to date in, plus one (0: never).
    pub pass: u64,
}

impl Default for SwaleHistory {
    fn default() -> Self {
        SwaleHistory {
            time: [0.0; HISTORY_LEN],
            env: [0.0; HISTORY_LEN],
            det_db: [DET_FLOOR_DB; HISTORY_LEN],
            trig: [false; HISTORY_LEN],
            head: 0,
            len: 0,
            next: 0.0,
            last_trig: None,
            pending: false,
            pass: 0,
        }
    }
}

impl SwaleHistory {
    /// Takes the engine's readouts at UI time `now` (seconds) as one point, when one is due (the
    /// editor's 30 Hz poll). No reading (the module did not run, or a nonsense value) adds
    /// nothing; after a pause longer than the span, or a clock that went back, the ring starts
    /// again.
    pub fn feed(&mut self, now: f64, live: Option<&LiveValues>) {
        let Some(r) = live.map(|l| l.readouts) else { return };
        let (env, det, trig) = (r[2], r[3], r[4]);
        if !env.is_finite() || !now.is_finite() {
            return;
        }
        if trig.is_finite() {
            if self.last_trig.is_some_and(|t| t != trig) {
                self.pending = true;
            }
            self.last_trig = Some(trig);
        }
        if let Some(last) = self.newest_time()
            && (now - last > HISTORY_SPAN || now < last)
        {
            // A long pause (the strip was hidden) or a new clock: start again.
            self.len = 0;
        }
        if self.len > 0 && now < self.next {
            return;
        }
        // The editor's conversion (`timerCallback`): the detector in dB, -100 below 1e-5.
        let det_db = if det.is_finite() && det > 1.0e-5 { 20.0 * det.log10() } else { -100.0 };
        let first = self.len == 0;
        self.time[self.head] = now;
        self.env[self.head] = env.clamp(0.0, 1.0);
        self.det_db[self.head] = det_db;
        self.trig[self.head] = std::mem::take(&mut self.pending);
        self.head = (self.head + 1) % HISTORY_LEN;
        self.len = (self.len + 1).min(HISTORY_LEN);
        // The next poll on the 30 Hz grid; a late frame does not catch up with copies.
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

    /// Point `i`, oldest first: (envelope 0..1, detector dB, a swell started here).
    pub fn point(&self, i: usize) -> Option<(f32, f32, bool)> {
        self.slot(i).map(|at| (self.env[at], self.det_db[at], self.trig[at]))
    }

    /// When point `i` was taken (UI clock, seconds).
    pub fn time(&self, i: usize) -> Option<f64> {
        self.slot(i).map(|at| self.time[at])
    }

    /// When the newest point was taken.
    pub fn newest_time(&self) -> Option<f64> {
        self.len.checked_sub(1).and_then(|i| self.time(i))
    }

    /// Whether a swell started within `secs` before the newest point (the lamp).
    pub fn triggered_within(&self, secs: f64) -> bool {
        let Some(last) = self.newest_time() else { return false };
        (0..self.len).rev().take_while(|i| self.time(*i).is_some_and(|t| last - t <= secs)).any(|i| self.point(i).is_some_and(|p| p.2))
    }
}

/// The history of the module `key` names, brought up to date at most once per UI pass, so its
/// tile and its drawer share it. Kept in the context as one `Arc`, updated in place while nothing
/// else holds it (last frame's copies are gone), so a frame allocates nothing for it.
pub fn history(ctx: &egui::Context, key: Id, live: Option<&LiveValues>) -> Arc<SwaleHistory> {
    let key = key.with("swale-history");
    let pass = ctx.cumulative_pass_nr() + 1;
    let cur: Option<Arc<SwaleHistory>> = ctx.data(|d| d.get_temp(key));
    if let Some(h) = cur.as_ref().filter(|h| h.pass == pass) {
        return Arc::clone(h);
    }
    ctx.data_mut(|d| d.remove_temp::<Arc<SwaleHistory>>(key));
    let mut h = cur.unwrap_or_default();
    let now = ctx.input(|i| i.time);
    let m = Arc::make_mut(&mut h);
    m.feed(now, live);
    m.pass = pass;
    // (The app repaints at the meter rate while audio runs: nothing to ask for here.)
    ctx.data_mut(|d| d.insert_temp(key, Arc::clone(&h)));
    h
}

/// `stageTimes` for the module's current settings at `bpm`.
pub fn stage_times(ins: &Insert, bpm: f32) -> sc::StageTimes {
    sc::stage_times(
        index(ins, sd::P_MODE),
        bpm,
        on(ins, sd::P_ATK_SYNC),
        value(ins, sd::P_ATTACK),
        index(ins, sd::P_ATK_NOTE),
        on(ins, sd::P_HOLD_SYNC),
        value(ins, sd::P_HOLD),
        index(ins, sd::P_HOLD_NOTE),
        on(ins, sd::P_REL_SYNC),
        value(ins, sd::P_RELEASE),
        index(ins, sd::P_REL_NOTE),
        index(ins, sd::P_RATE),
    )
}

/// A parameter of `ins` (its default when unset), clamped as the engine receives it.
pub fn value(ins: &Insert, index: usize) -> f32 {
    SWALE_PARAMS.get(index).map_or(0.0, |p| p.clamp(ins.params.get(p.id).copied().unwrap_or(p.default)))
}

pub fn index(ins: &Insert, i: usize) -> i32 {
    value(ins, i).round() as i32
}

pub fn on(ins: &Insert, i: usize) -> bool {
    value(ins, i) > 0.5
}
