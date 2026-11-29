//! The pattern's player, in the audio thread: every block it works out which notes start and end
//! inside the block and at which sample, so timing is sample-accurate whatever the page is doing.
//! It loops the pattern (every note still sounding is let go at the loop's end), follows tempo
//! changes from the next block, plays a click on the beats (and a bar of count-in before
//! recording), and records notes played on the keys while it runs. Every note belongs to a layer
//! (up to [`crate::idea::MAX_LAYERS`]); its events say which, so each layer's synth gets its own.
//!
//! Nothing here allocates once made: the notes, the sounding notes and the recorded notes live in
//! storage sized when the player is made.

use crate::pattern::{BAR, BEAT, MAX_NOTES, MIN_LENGTH, clamp_bpm};

/// Notes sounding at once from the pattern, at most.
const MAX_ACTIVE: usize = 256;
/// Events in one block, at most.
const MAX_EVENTS: usize = 512;
/// Recorded notes waiting for the page, at most.
const MAX_RECORDED: usize = 256;
/// Numbers per staged note: start, length, pitch, velocity, layer.
pub const STRIDE: usize = 5;

/// Something the player wants done at a sample of the block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Let go of `pitch` on `layer` (sorted before note-ons at the same sample).
    Off {
        at: usize,
        layer: u8,
        pitch: u8,
    },
    On {
        at: usize,
        layer: u8,
        pitch: u8,
        velocity: u8,
    },
    /// A click; `accent` on a bar's first beat.
    Click {
        at: usize,
        accent: bool,
    },
}

impl Event {
    fn at(&self) -> usize {
        match *self {
            Event::Off { at, .. } | Event::On { at, .. } | Event::Click { at, .. } => at,
        }
    }
    fn order(&self) -> u8 {
        match self {
            Event::Off { .. } => 0,
            Event::Click { .. } => 1,
            Event::On { .. } => 2,
        }
    }
}

/// A pattern note as the player keeps it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PNote {
    start: i64,
    end: i64,
    pitch: u8,
    velocity: u8,
    layer: u8,
}

/// A note being recorded (key down, not up yet).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Open {
    start: i64,
    velocity: u8,
    layer: u8,
}

pub struct Sequencer {
    rate: f64,
    notes: Vec<PNote>,
    /// The raw numbers the page hands in ([`STRIDE`] each: start, length, pitch, velocity, layer).
    pub staging: Vec<f64>,
    length: i64,
    bpm: f64,
    pub playing: bool,
    /// Where the next block starts, in ticks: from 0 to the pattern's length; below 0 while
    /// counting in.
    pos: f64,
    /// Pattern notes sounding: layer, pitch, and the tick (on `pos`'s scale) where they end.
    active: Vec<(u8, u8, f64)>,
    events: Vec<Event>,
    pub click: bool,
    pub recording: bool,
    /// How much earlier than heard the keys' notes are written, in seconds (the output's delay:
    /// the player plays to what they hear).
    pub rec_delay: f64,
    open: [Option<Open>; 128],
    recorded: Vec<(u8, i64, i64, u8, u8)>,
    /// The layer the keys play (and record into).
    pub key_layer: u8,
}

impl Sequencer {
    pub fn new(rate: f32) -> Sequencer {
        let rate = if rate.is_finite() && rate > 0.0 { f64::from(rate) } else { 48_000.0 };
        Sequencer {
            rate,
            notes: Vec::with_capacity(MAX_NOTES),
            staging: Vec::with_capacity(MAX_NOTES * STRIDE),
            length: 2 * BAR,
            bpm: 120.0,
            playing: false,
            pos: 0.0,
            active: Vec::with_capacity(MAX_ACTIVE),
            events: Vec::with_capacity(MAX_EVENTS),
            click: false,
            recording: false,
            rec_delay: 0.0,
            open: [None; 128],
            recorded: Vec::with_capacity(MAX_RECORDED),
            key_layer: 0,
        }
    }

    /// Ticks per sample at the tempo.
    fn tps(&self) -> f64 {
        self.bpm * BEAT as f64 / 60.0 / self.rate
    }

    /// Ticks per sample at the tempo (the audio layers find their place in the take with it).
    pub fn ticks_per_sample(&self) -> f64 {
        self.tps()
    }

    pub fn pos(&self) -> f64 {
        self.pos
    }

    pub fn length(&self) -> i64 {
        self.length
    }

    pub fn set_tempo(&mut self, bpm: f32) {
        self.bpm = f64::from(clamp_bpm(bpm));
    }

    /// Room in [`Sequencer::staging`] for `n` notes (never more than it was made for); returns
    /// how many fit.
    pub fn stage(&mut self, n: usize) -> usize {
        let n = n.min(MAX_NOTES);
        self.staging.clear();
        self.staging.resize(n * STRIDE, 0.0);
        n
    }

    /// Takes the staged notes as the pattern, `length` ticks long. Notes sounding carry on to
    /// their end (or the loop's end); no allocation.
    pub fn load_staged(&mut self, length: i64) {
        self.length = length.clamp(BEAT, 64 * BAR);
        self.notes.clear();
        for c in self.staging.chunks_exact(STRIDE) {
            let (start, len, pitch, vel, layer) = (c[0], c[1], c[2], c[3], c[4]);
            if !(start.is_finite() && len.is_finite() && (0.0..=127.0).contains(&pitch) && (0.0..64.0).contains(&layer)) {
                continue;
            }
            let start = start as i64;
            if start < 0 || start >= self.length || self.notes.len() >= MAX_NOTES {
                continue;
            }
            let end = (start + (len as i64).max(1)).min(self.length);
            self.notes.push(PNote { start, end, pitch: pitch as u8, velocity: vel.clamp(1.0, 127.0) as u8, layer: layer as u8 });
        }
        if self.pos >= self.length as f64 {
            self.pos = self.pos.rem_euclid(self.length as f64);
        }
    }

    /// Starts from the pattern's beginning; with `count_in`, a bar of clicks first.
    pub fn play(&mut self, count_in: bool) {
        self.pos = if count_in { -(BAR as f64) } else { 0.0 };
        self.playing = true;
    }

    /// Stops: every sounding note is let go (`off(layer, pitch)`), notes being recorded are
    /// written.
    pub fn stop(&mut self, mut off: impl FnMut(u8, u8)) {
        for (l, p, _) in self.active.drain(..) {
            off(l, p);
        }
        self.finish_recording();
        self.playing = false;
        self.pos = 0.0;
    }

    /// Forgets the sounding notes without letting go of them (the synth was replaced: it has none).
    pub fn forget_sounding(&mut self) {
        self.active.clear();
    }

    /// [`Sequencer::forget_sounding`] for one layer (its synth was replaced, or it was muted).
    pub fn forget_layer(&mut self, layer: u8) {
        self.active.retain(|a| a.0 != layer);
    }

    /// After layer `layer` was removed: its sounding notes are forgotten and the layers above it
    /// move down one.
    pub fn layer_removed(&mut self, layer: u8) {
        self.forget_layer(layer);
        for a in &mut self.active {
            if a.0 > layer {
                a.0 -= 1;
            }
        }
        for o in self.open.iter_mut() {
            if o.is_some_and(|o| o.layer == layer) {
                *o = None;
            } else if let Some(o) = o.as_mut()
                && o.layer > layer
            {
                o.layer -= 1;
            }
        }
    }

    fn push(&mut self, e: Event) {
        if self.events.len() < MAX_EVENTS {
            self.events.push(e);
        }
    }

    /// Works out the next block of `frames` samples; returns its events in time order.
    ///
    /// Sample `i` of the block is at tick `pos + i × ticks-per-sample`; an event at tick `e`
    /// happens on the first sample at or after it, so the block takes the events in
    /// (its sample −1's tick, its last sample's tick], and the next block carries on exactly
    /// where it stops, whatever the block size.
    pub fn block(&mut self, frames: usize) -> &[Event] {
        self.events.clear();
        if !self.playing || frames == 0 {
            return &self.events;
        }
        let tps = self.tps();
        let len = self.length as f64;
        if self.pos >= len {
            self.pos = self.pos.rem_euclid(len);
        }
        let start = self.pos;
        let (a, b) = (start - tps, start + (frames - 1) as f64 * tps);
        // A hair of slack against rounding: blocks meet exactly, so an event is in one or the other.
        let eps = tps * 1e-6;
        let (a, b) = (a + eps, b + eps);
        let at = |t: f64| ((((t - start) / tps) - 1e-6).ceil().max(0.0) as usize).min(frames - 1);
        let beat = BEAT as f64;
        // The count-in's clicks (below tick 0).
        if a < 0.0 {
            let mut k = (a / beat).floor() + 1.0;
            while k * beat <= b && k * beat < 0.0 {
                let accent = ((k * beat) as i64).rem_euclid(BAR) == 0;
                self.push(Event::Click { at: at(k * beat), accent });
                k += 1.0;
            }
        }
        // Each pass of the loop the block reaches.
        let mut base = if a < 0.0 { 0.0 } else { (a / len).floor() * len };
        let mut guard = 0;
        while base <= b && guard < 64 {
            guard += 1;
            if self.click {
                let mut k = 0.0;
                while k * beat < len {
                    let t = base + k * beat;
                    if t > a && t <= b {
                        let accent = ((k * beat) as i64).rem_euclid(BAR) == 0;
                        self.push(Event::Click { at: at(t), accent });
                    }
                    k += 1.0;
                }
            }
            for i in 0..self.notes.len() {
                let n = self.notes[i];
                let t = base + n.start as f64;
                if t > a && t <= b {
                    self.push(Event::On { at: at(t), layer: n.layer, pitch: n.pitch, velocity: n.velocity });
                    if self.active.len() < MAX_ACTIVE {
                        // At least a sample long, so its note-off never comes before its note-on.
                        self.active.push((n.layer, n.pitch, (base + n.end as f64).max(t + tps)));
                    }
                }
            }
            base += len;
        }
        // Note ends in the block (a note ends by its loop's end at the latest).
        let mut k = 0;
        while k < self.active.len() {
            let (l, p, e) = self.active[k];
            if e <= b {
                self.active.swap_remove(k);
                self.push(Event::Off { at: at(e), layer: l, pitch: p });
            } else {
                k += 1;
            }
        }
        // On to the next block, back inside the loop.
        let mut next = start + frames as f64 * tps;
        if next >= len {
            let wrap = (next / len).floor() * len;
            next -= wrap;
            for a in &mut self.active {
                a.2 -= wrap;
            }
        }
        self.pos = next;
        // Time order; at one sample, note-offs before clicks before note-ons (stable, in place).
        self.events.sort_by_key(|e| (e.at(), e.order()));
        &self.events
    }

    /// Where a key pressed now lands in the pattern: the block's position less the output's
    /// delay, inside the loop. `None` while stopped or counting in.
    fn rec_tick(&self) -> Option<i64> {
        if !(self.playing && self.recording) || self.pos < 0.0 {
            return None;
        }
        let t = self.pos - self.rec_delay * self.bpm * BEAT as f64 / 60.0;
        Some((t.round() as i64).rem_euclid(self.length.max(1)))
    }

    /// A key went down: start recording it into the keys' layer (when recording).
    pub fn key_down(&mut self, pitch: u8, velocity: u8) {
        let layer = self.key_layer;
        if let (Some(t), Some(slot)) = (self.rec_tick(), self.open.get_mut(usize::from(pitch))) {
            *slot = Some(Open { start: t, velocity, layer });
        }
    }

    /// A key came up: the note it was recording is written.
    pub fn key_up(&mut self, pitch: u8) {
        let now = self.rec_tick();
        let Some(o) = self.open.get_mut(usize::from(pitch)).and_then(Option::take) else { return };
        let len = match now {
            Some(t) => (t - o.start).rem_euclid(self.length.max(1)),
            None => MIN_LENGTH,
        };
        if self.recorded.len() < MAX_RECORDED {
            self.recorded.push((pitch, o.start, len.max(MIN_LENGTH), o.velocity, o.layer));
        }
    }

    fn finish_recording(&mut self) {
        for p in 0..128u8 {
            if self.open[usize::from(p)].is_some() {
                self.key_up(p);
            }
        }
    }

    /// Notes recorded since the last call: pitch, start, length, velocity, layer each.
    pub fn recorded(&self) -> &[(u8, i64, i64, u8, u8)] {
        &self.recorded
    }

    pub fn clear_recorded(&mut self) {
        self.recorded.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;

    /// A player at 48 kHz (120 bpm: a beat of 960 ticks is 24 000 samples, 25 samples a tick).
    fn seq(notes: &[(i64, i64, u8)], bars: i64) -> Sequencer {
        let mut s = Sequencer::new(RATE);
        let n = s.stage(notes.len());
        for (k, (start, len, pitch)) in notes.iter().take(n).enumerate() {
            s.staging[k * STRIDE..k * STRIDE + STRIDE].copy_from_slice(&[*start as f64, *len as f64, f64::from(*pitch), 100.0, 0.0]);
        }
        s.load_staged(bars * BAR);
        s
    }

    /// Runs `blocks` blocks of `frames`; returns (absolute sample, event).
    fn run(s: &mut Sequencer, blocks: usize, frames: usize) -> Vec<(usize, Event)> {
        let mut out = Vec::new();
        for b in 0..blocks {
            for e in s.block(frames) {
                out.push((b * frames + e.at(), *e));
            }
        }
        out
    }

    fn ons(ev: &[(usize, Event)]) -> Vec<(usize, u8)> {
        ev.iter().filter_map(|(t, e)| if let Event::On { pitch, .. } = e { Some((*t, *pitch)) } else { None }).collect()
    }
    fn offs(ev: &[(usize, Event)]) -> Vec<(usize, u8)> {
        ev.iter().filter_map(|(t, e)| if let Event::Off { pitch, .. } = e { Some((*t, *pitch)) } else { None }).collect()
    }

    #[test]
    fn notes_land_on_their_samples() {
        // Beat 2 (tick 960) at 120 bpm, 48 kHz: sample 24 000; a 1/16 later (240 ticks): 6 000 more.
        let mut s = seq(&[(960, 240, 60), (0, 480, 64)], 1);
        s.play(false);
        let ev = run(&mut s, 400, 128);
        assert_eq!(ons(&ev)[..2], [(0, 64), (24_000, 60)]);
        assert_eq!(offs(&ev)[..2], [(12_000, 64), (30_000, 60)]);
    }

    #[test]
    fn the_loop_wraps_on_the_right_sample_and_lets_go_at_its_end() {
        // One bar = 96 000 samples. A note held past the end is let go at the loop's end.
        let mut s = seq(&[(0, 240, 60), (3600, 9999, 67)], 1);
        s.play(false);
        let ev = run(&mut s, 1600, 128); // 204 800 samples: two passes and a bit
        let starts: Vec<usize> = ons(&ev).iter().filter(|(_, p)| *p == 60).map(|(t, _)| *t).collect();
        assert_eq!(starts, vec![0, 96_000, 192_000]);
        let g_offs: Vec<usize> = offs(&ev).iter().filter(|(_, p)| *p == 67).map(|(t, _)| *t).collect();
        assert_eq!(g_offs, vec![96_000, 192_000], "at the loop's end");
        assert_eq!(ons(&ev).iter().filter(|(_, p)| *p == 67).map(|(t, _)| *t).collect::<Vec<_>>(), vec![90_000, 186_000]);
    }

    #[test]
    fn odd_block_sizes_and_rates_keep_the_timing() {
        for frames in [1usize, 37, 128, 1000] {
            let mut s = seq(&[(960, 240, 60)], 1);
            s.play(false);
            let ev = run(&mut s, 200_000 / frames + 1, frames);
            assert_eq!(ons(&ev)[0].0, 24_000, "{frames}");
            assert_eq!(ons(&ev)[1].0, 120_000, "{frames}");
        }
    }

    #[test]
    fn a_tempo_change_mid_play_takes_effect_from_the_next_block() {
        let mut s = seq(&[(0, 100, 60), (1920, 100, 62)], 1);
        s.play(false);
        let mut ev = run(&mut s, 375, 128); // 48 000 samples: tick 1920 reached exactly at the end
        assert_eq!(ons(&ev).len(), 1);
        s.set_tempo(60.0); // half speed: from here a tick is 50 samples
        let more = run(&mut s, 2000, 128);
        ev.extend(more.into_iter().map(|(t, e)| (t + 48_000, e)));
        assert_eq!(ons(&ev)[1], (48_000, 62), "the note at the boundary plays at once");
        // The next loop start: the rest of the bar (1920 ticks) at 50 samples a tick.
        assert_eq!(ons(&ev)[2], (48_000 + 96_000, 60));
    }

    #[test]
    fn stop_and_synth_switch_leave_nothing_stuck() {
        let mut s = seq(&[(0, 3000, 60), (0, 3000, 64)], 1);
        s.play(false);
        run(&mut s, 10, 128);
        let mut off = Vec::new();
        s.stop(|_, p| off.push(p));
        off.sort_unstable();
        assert_eq!(off, vec![60, 64]);
        assert!(!s.playing && s.block(128).is_empty());
        s.play(false);
        run(&mut s, 10, 128);
        s.forget_sounding();
        let ev = run(&mut s, 2000, 128);
        assert!(offs(&ev).iter().all(|(t, _)| *t >= 95_000), "no note-off for the replaced synth's notes before the loop end");
    }

    #[test]
    fn clicks_on_the_beats_and_a_bar_of_count_in() {
        let mut s = seq(&[(0, 240, 60)], 1);
        s.play(true);
        let ev = run(&mut s, 1500, 128); // 192 000 samples: count-in bar + one bar
        let clicks: Vec<(usize, bool)> =
            ev.iter().filter_map(|(t, e)| if let Event::Click { accent, .. } = e { Some((*t, *accent)) } else { None }).collect();
        assert_eq!(clicks[..4], [(0, true), (24_000, false), (48_000, false), (72_000, false)], "the count-in");
        assert_eq!(ons(&ev)[0], (96_000, 60), "the pattern after it");
        assert_eq!(clicks.len(), 4, "click off: only the count-in clicks");
        let mut s = seq(&[], 1);
        s.click = true;
        s.play(false);
        let ev = run(&mut s, 1500, 128);
        let n = ev.iter().filter(|(_, e)| matches!(e, Event::Click { .. })).count();
        assert_eq!(n, 8, "two bars of beats");
    }

    #[test]
    fn note_offs_come_before_note_ons_on_the_same_sample() {
        let mut s = seq(&[(0, 960, 60), (960, 960, 60)], 1);
        s.play(false);
        let ev = run(&mut s, 400, 128);
        let at_beat: Vec<&Event> = ev.iter().filter(|(t, _)| *t == 24_000).map(|(_, e)| e).collect();
        assert!(matches!(at_beat[..], [Event::Off { .. }, Event::On { .. }]), "{at_beat:?}");
    }

    #[test]
    fn recording_writes_keys_into_the_pattern_with_the_delay_taken_off() {
        let mut s = seq(&[], 1);
        s.recording = true;
        s.play(true);
        s.key_down(60, 90); // counting in: not recorded
        s.key_up(60);
        assert!(s.recorded().is_empty());
        run(&mut s, 750, 128); // the count-in bar
        run(&mut s, 375, 128); // half a bar more: tick 1920
        s.rec_delay = 0.05; // 50 ms = 96 ticks at 120 bpm
        s.key_down(64, 80);
        run(&mut s, 375, 128); // another 1920 ticks
        s.key_up(64);
        assert_eq!(s.recorded(), &[(64, 1824, 1920, 80, 0)]);
        s.clear_recorded();
        // A key held across the loop's end, then stop: written with a wrapped length.
        run(&mut s, 375, 128);
        s.key_down(67, 100);
        run(&mut s, 750, 128);
        s.stop(|_, _| {});
        assert_eq!(s.recorded().len(), 1);
        assert_eq!(s.recorded()[0].0, 67);
    }

    #[test]
    fn hostile_pattern_numbers_are_dropped() {
        let mut s = Sequencer::new(f32::NAN);
        let n = s.stage(5);
        s.staging[..25].copy_from_slice(&[
            f64::NAN,
            10.0,
            60.0,
            100.0,
            0.0, // no start
            -5.0,
            10.0,
            60.0,
            100.0,
            0.0, // before the start
            0.0,
            10.0,
            300.0,
            100.0,
            0.0, // no such pitch
            0.0,
            10.0,
            60.0,
            100.0,
            99.0, // no such layer
            0.0,
            10.0,
            60.0,
            100.0,
            2.0, // fine
        ]);
        assert_eq!(n, 5);
        s.load_staged(BAR);
        assert_eq!(s.notes.len(), 1);
        assert_eq!(s.notes[0].layer, 2);
        assert_eq!(s.stage(1_000_000), MAX_NOTES);
    }

    #[test]
    fn each_layer_gets_its_own_notes_and_stop_lets_go_of_each() {
        let mut s = Sequencer::new(RATE);
        s.stage(2);
        s.staging.copy_from_slice(&[0.0, 3000.0, 60.0, 100.0, 0.0, 0.0, 3000.0, 60.0, 90.0, 3.0]);
        s.load_staged(BAR);
        s.play(false);
        let ev: Vec<Event> = s.block(128).to_vec();
        assert!(ev.contains(&Event::On { at: 0, layer: 0, pitch: 60, velocity: 100 }));
        assert!(ev.contains(&Event::On { at: 0, layer: 3, pitch: 60, velocity: 90 }));
        let mut off = Vec::new();
        s.stop(|l, p| off.push((l, p)));
        off.sort_unstable();
        assert_eq!(off, vec![(0, 60), (3, 60)]);
        // Removing layer 1 moves layer 3's notes down to 2.
        s.play(false);
        s.block(128);
        s.layer_removed(1);
        let mut off = Vec::new();
        s.stop(|l, p| off.push((l, p)));
        off.sort_unstable();
        assert_eq!(off, vec![(0, 60), (2, 60)]);
    }

    #[test]
    fn keys_record_into_their_layer() {
        let mut s = Sequencer::new(RATE);
        s.recording = true;
        s.key_layer = 4;
        s.play(false);
        s.block(128);
        s.key_down(62, 70);
        s.block(128);
        s.key_up(62);
        assert_eq!(s.recorded()[0].4, 4);
    }
}
