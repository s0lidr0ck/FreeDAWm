//! The pattern and the piano roll's editing: one looping pattern of notes, the desktop's own note
//! type ([`soundcraft_midi::Note`], ticks at [`PPQ`] = 960 per beat, pitch, velocity, length), so a
//! pattern goes into a desktop session as it is. [`Roll`] is the page's copy: the notes, the
//! pattern's length and tempo, the grid, the selection, undo and redo, and the view (which part of
//! the roll the screen shows), with the mapping from a touch to a tick and a pitch, and to the
//! note (or a note's right edge) under it. The audio thread gets the notes as plain numbers and
//! plays them with [`crate::sched::Sequencer`].

use crate::idea::{Layer, MAX_LAYERS};
use soundcraft_midi::ops::{QuantizeOptions, quantize};
use soundcraft_midi::{Note, PPQ};

/// Ticks per beat.
pub const BEAT: i64 = PPQ as i64;
/// Ticks per 4/4 bar.
pub const BAR: i64 = 4 * BEAT;
/// The pattern lengths offered, in bars.
pub const BAR_CHOICES: [u32; 4] = [1, 2, 4, 8];
/// The grid sizes offered, in ticks: 1/4, 1/8, 1/16, 1/32, then the triplets 1/4T, 1/8T, 1/16T.
pub const GRIDS: [(i64, &str); 7] = [(960, "1/4"), (480, "1/8"), (240, "1/16"), (120, "1/32"), (640, "1/4T"), (320, "1/8T"), (160, "1/16T")];
/// Tempo limits, beats per minute.
pub const MIN_BPM: f32 = 40.0;
pub const MAX_BPM: f32 = 240.0;
/// Notes a pattern holds at most (the audio thread has room for this many).
pub const MAX_NOTES: usize = 4096;
/// The shortest note, in ticks (a 1/64).
pub const MIN_LENGTH: i64 = 60;
/// How far past a note's right end a touch still grabs the edge, and how far inside it, in px.
pub const EDGE_OUT: f32 = 14.0;
pub const EDGE_IN: f32 = 18.0;
/// The thinnest a pitch row is drawn, in px (pinching out), and the thickest.
pub const MIN_ROW: f32 = 10.0;
pub const MAX_ROW: f32 = 64.0;
/// How many pitch rows the roll shows when it opens or is fitted: an octave and a half.
pub const FIT_ROWS: f32 = 18.0;
/// The rows' height when fitted stays within these, px.
pub const FIT_ROW_MIN: f32 = 16.0;
pub const FIT_ROW_MAX: f32 = 48.0;

/// Keeps a tempo in range (NaN: 120).
pub fn clamp_bpm(bpm: f32) -> f32 {
    if bpm.is_finite() { bpm.clamp(MIN_BPM, MAX_BPM) } else { 120.0 }
}

/// A note made in the roll or recorded: channel 1, plays every pass, release velocity 64.
pub fn note(pitch: u8, start: i64, length: i64, velocity: u8) -> Note {
    Note {
        pitch: pitch.min(127),
        velocity: velocity.clamp(1, 127),
        release_velocity: 64,
        channel: 0,
        start,
        length: length.max(1),
        muted: false,
        probability: 100,
    }
}

/// The grid line at or before `t`.
pub fn snap_floor(t: i64, grid: i64) -> i64 {
    if grid <= 0 { t } else { t.div_euclid(grid) * grid }
}

/// The grid line nearest `t`.
pub fn snap_nearest(t: i64, grid: i64) -> i64 {
    if grid <= 0 { t } else { (t + grid / 2).div_euclid(grid) * grid }
}

/// Tap tempo: the tempo from the times of the last taps (seconds, oldest first); `None` with fewer
/// than two usable taps. Taps more than two seconds apart start again.
pub fn tap_tempo(times: &[f64]) -> Option<f32> {
    let mut gaps: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).collect();
    if let Some(cut) = gaps.iter().rposition(|g| !(0.05..=2.0).contains(g)) {
        gaps.drain(..=cut);
    }
    let gaps: Vec<f64> = gaps.into_iter().rev().take(4).collect();
    if gaps.is_empty() {
        return None;
    }
    let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
    Some(clamp_bpm((60.0 / mean) as f32))
}

/// Which part of the roll the screen shows: `x_tick` is the tick at the left edge, `tpp` ticks per
/// pixel; `top` the pitch (fractional) at the top edge, `row` pixels per semitone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub x_tick: f64,
    pub tpp: f64,
    pub top: f32,
    pub row: f32,
    pub width: f32,
    pub height: f32,
}

impl Default for View {
    fn default() -> Self {
        View { x_tick: 0.0, tpp: 10.0, top: 72.0, row: 22.0, width: 300.0, height: 300.0 }
    }
}

impl View {
    pub fn tick_at(&self, x: f32) -> f64 {
        self.x_tick + f64::from(x) * self.tpp
    }
    pub fn x_of(&self, tick: f64) -> f32 {
        ((tick - self.x_tick) / self.tpp) as f32
    }
    /// The pitch whose row holds `y` (rows run up from the bottom: higher pitches higher up).
    pub fn pitch_at(&self, y: f32) -> Option<u8> {
        let p = (self.top - y / self.row).ceil() - 1.0;
        (0.0..=127.0).contains(&p).then_some(p as u8)
    }
    /// The top of pitch `p`'s row.
    pub fn y_of(&self, p: u8) -> f32 {
        (self.top - f32::from(p) - 1.0) * self.row
    }
    /// A note's rectangle on screen: x, y, w, h.
    pub fn rect(&self, n: &Note) -> (f32, f32, f32, f32) {
        let x = self.x_of(n.start as f64);
        (x, self.y_of(n.pitch), self.x_of(n.end() as f64) - x, self.row)
    }
}

/// What a touch lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Empty,
    /// The body of note `i`.
    Note(usize),
    /// The right edge of note `i` (drag: its length).
    Edge(usize),
}

impl Hit {
    /// The page's numbers: 0 empty, 1 + 2i a note's body, 2 + 2i its edge.
    pub fn code(self) -> i32 {
        match self {
            Hit::Empty => 0,
            Hit::Note(i) => 1 + 2 * i32::try_from(i).unwrap_or(0),
            Hit::Edge(i) => 2 + 2 * i32::try_from(i).unwrap_or(0),
        }
    }
}

type Snapshot = (Vec<Note>, u32);

/// The page's pattern and piano-roll state.
#[derive(Debug, Clone)]
pub struct Roll {
    /// The selected layer's notes, as the roll edits them (the layer's own copy is brought up to
    /// date whenever the idea is stored or another layer is selected).
    pub notes: Vec<Note>,
    /// The idea's layers (at least one) and the selected one.
    pub layers: Vec<Layer>,
    pub current: usize,
    /// The last [`Roll::load_json`] read a pattern stored before ideas had layers.
    pub migrated: bool,
    pub bars: u32,
    pub bpm: f32,
    pub grid: i64,
    pub snap: bool,
    pub selected: Option<usize>,
    pub view: View,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The pattern before the gesture under way (a drag, a velocity slide), for one undo step.
    before: Option<(Snapshot, Note)>,
}

impl Default for Roll {
    fn default() -> Self {
        Roll {
            notes: Vec::new(),
            layers: vec![Layer::new(0, 0, &[])],
            current: 0,
            migrated: false,
            bars: 2,
            bpm: 120.0,
            grid: 240,
            snap: true,
            selected: None,
            view: View::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            before: None,
        }
    }
}

impl Roll {
    /// The pattern's length in ticks.
    pub fn length(&self) -> i64 {
        i64::from(self.bars) * BAR
    }

    fn snapshot(&self) -> Snapshot {
        (self.notes.clone(), self.bars)
    }

    /// Records the pattern as it is now as an undo step (before a change).
    fn checkpoint(&mut self) {
        self.undo.push(self.snapshot());
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(self.snapshot());
        (self.notes, self.bars) = s;
        self.selected = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(self.snapshot());
        (self.notes, self.bars) = s;
        self.selected = None;
        true
    }

    fn snapped(&self, t: i64, nearest: bool) -> i64 {
        match (self.snap, nearest) {
            (false, _) => t,
            (true, true) => snap_nearest(t, self.grid),
            (true, false) => snap_floor(t, self.grid),
        }
    }

    /// What is under (`x`, `y`): the right edge of a note (within [`EDGE_IN`] inside or
    /// [`EDGE_OUT`] past its end, the selected note first), else a note's body (the latest drawn
    /// on top), else nothing.
    pub fn hit(&self, x: f32, y: f32) -> Hit {
        let Some(pitch) = self.view.pitch_at(y) else { return Hit::Empty };
        let order: Vec<usize> = self.selected.into_iter().chain((0..self.notes.len()).rev().filter(|i| Some(*i) != self.selected)).collect();
        for &i in &order {
            let Some(n) = self.notes.get(i) else { continue };
            if n.pitch != pitch {
                continue;
            }
            let (nx, _, w, _) = self.view.rect(n);
            let inside = EDGE_IN.min(w / 3.0);
            if x >= nx + w - inside && x <= nx + w + EDGE_OUT {
                return Hit::Edge(i);
            }
        }
        for &i in &order {
            let Some(n) = self.notes.get(i) else { continue };
            let (nx, ny, w, h) = self.view.rect(n);
            if x >= nx && x < nx + w && y >= ny && y < ny + h {
                return Hit::Note(i);
            }
        }
        Hit::Empty
    }

    /// A tap on an empty place: a note one grid step long on the cell under the finger, selected.
    /// `None` outside the pattern or the pitch range, or when the pattern is full.
    pub fn add_at(&mut self, x: f32, y: f32) -> Option<usize> {
        let pitch = self.view.pitch_at(y)?;
        let t = self.view.tick_at(x);
        if !(0.0..self.length() as f64).contains(&t) || self.notes.len() >= MAX_NOTES {
            return None;
        }
        let start = self.snapped(t as i64, false).max(0);
        let len = self.grid.max(MIN_LENGTH).min(self.length() - start);
        self.checkpoint();
        self.notes.push(note(pitch, start, len, 100));
        self.selected = Some(self.notes.len() - 1);
        self.selected
    }

    pub fn select(&mut self, i: Option<usize>) {
        self.selected = i.filter(|i| *i < self.notes.len());
    }

    /// Starts a gesture on note `i` (a drag or a velocity slide): one undo step for all of it.
    pub fn begin(&mut self, i: usize) {
        if let Some(n) = self.notes.get(i).copied() {
            self.before = Some((self.snapshot(), n));
            self.selected = Some(i);
        }
    }

    /// Ends the gesture: an undo step if anything changed.
    pub fn end(&mut self) {
        if let Some((snap, _)) = self.before.take()
            && snap.0 != self.notes
        {
            self.undo.push(snap);
            self.redo.clear();
        }
    }

    /// Drags note `i` by (`dx`, `dy`) px from where it was when the gesture began: in time (on the
    /// grid when snapping) and pitch. Returns the note's pitch now.
    pub fn drag_move(&mut self, i: usize, dx: f32, dy: f32) -> Option<u8> {
        let (_, orig) = self.before.as_ref()?;
        let orig = *orig;
        let len = self.length();
        let start = orig.start + (f64::from(dx) * self.view.tpp).round() as i64;
        let start = self.snapped(start, true).clamp(0, (len - 1).max(0));
        let pitch = (i32::from(orig.pitch) + (-dy / self.view.row).round() as i32).clamp(0, 127) as u8;
        let n = self.notes.get_mut(i)?;
        n.start = start;
        n.pitch = pitch;
        Some(pitch)
    }

    /// Drags note `i`'s right edge to `x`: its length (at least a grid step when snapping, at most
    /// to the pattern's end).
    pub fn drag_edge(&mut self, i: usize, x: f32) -> bool {
        let pattern_end = self.length();
        let grid = self.grid;
        let snap = self.snap;
        let end = self.snapped(self.view.tick_at(x).round() as i64, true);
        let Some(n) = self.notes.get_mut(i) else { return false };
        let min = if snap { grid.max(MIN_LENGTH) } else { MIN_LENGTH };
        n.length = (end - n.start).max(min).min((pattern_end - n.start).max(MIN_LENGTH));
        true
    }

    /// Deletes note `i`.
    pub fn delete(&mut self, i: usize) -> bool {
        if i >= self.notes.len() {
            return false;
        }
        self.checkpoint();
        self.notes.remove(i);
        self.selected = None;
        true
    }

    /// Sets note `i`'s velocity (within a [`Roll::begin`]/[`Roll::end`] gesture for one undo step).
    pub fn set_velocity(&mut self, i: usize, velocity: u8) -> bool {
        let Some(n) = self.notes.get_mut(i) else { return false };
        n.velocity = velocity.clamp(1, 127);
        true
    }

    pub fn clear(&mut self) {
        if !self.notes.is_empty() {
            self.checkpoint();
            self.notes.clear();
        }
        self.selected = None;
    }

    /// Sets the pattern's length (notes past the end stay, unheard, until it grows again).
    pub fn set_bars(&mut self, bars: u32) -> bool {
        if !BAR_CHOICES.contains(&bars) || bars == self.bars {
            return false;
        }
        self.checkpoint();
        self.bars = bars;
        true
    }

    /// A note recorded from the keys: its start on the grid when `quantize` (the nearest line, as
    /// the desktop's quantize does, keeping its length), wrapped into the pattern.
    /// [`Roll::add_recorded`] into layer `layer` (the selected one, or another: the keys may
    /// have been recording into a layer since left).
    pub fn add_recorded_to(&mut self, layer: usize, pitch: u8, start: i64, length: i64, velocity: u8, quantize_it: bool) -> bool {
        if self.layers.get(layer).is_none_or(Layer::is_audio) {
            return false;
        }
        if layer == self.current {
            return self.add_recorded(pitch, start, length, velocity, quantize_it);
        }
        let len = self.length();
        let grid = self.grid;
        let Some(l) = self.layers.get_mut(layer) else { return false };
        if l.notes.len() >= MAX_NOTES || pitch > 127 {
            return false;
        }
        let mut n = [note(pitch, start.rem_euclid(len.max(1)), length.clamp(MIN_LENGTH, len.max(MIN_LENGTH)), velocity)];
        if quantize_it {
            quantize(&mut n, &QuantizeOptions { grid_ticks: grid, ..QuantizeOptions::default() });
            n[0].start = n[0].start.rem_euclid(len.max(1));
        }
        l.notes.push(n[0]);
        true
    }

    pub fn add_recorded(&mut self, pitch: u8, start: i64, length: i64, velocity: u8, quantize_it: bool) -> bool {
        if self.notes.len() >= MAX_NOTES || pitch > 127 {
            return false;
        }
        let len = self.length();
        let mut n = [note(pitch, start.rem_euclid(len.max(1)), length.clamp(MIN_LENGTH, len.max(MIN_LENGTH)), velocity)];
        if quantize_it {
            quantize(&mut n, &QuantizeOptions { grid_ticks: self.grid, ..QuantizeOptions::default() });
            n[0].start = n[0].start.rem_euclid(len.max(1));
        }
        self.checkpoint();
        self.notes.push(n[0]);
        true
    }

    /// The notes for the audio thread: start, length, pitch, velocity each.
    pub fn raw(&self) -> Vec<f64> {
        self.notes.iter().filter(|n| !n.muted).flat_map(|n| [n.start as f64, n.length as f64, f64::from(n.pitch), f64::from(n.velocity)]).collect()
    }

    /// The pattern as JSON: its length, tempo, grid and the notes in the desktop's note format.
    pub fn to_json(&self) -> String {
        let layers = self.layers_now();
        serde_json::json!({"idea": 1, "bars": self.bars, "bpm": self.bpm, "grid": self.grid, "snap": self.snap, "ppq": PPQ,
            "current": self.current, "layers": layers})
        .to_string()
    }

    /// The layers with the selected one's notes as the roll has them.
    pub fn layers_now(&self) -> Vec<Layer> {
        let mut layers = self.layers.clone();
        if let Some(l) = layers.get_mut(self.current) {
            l.notes = self.notes.clone();
        }
        layers
    }

    /// The selected layer.
    pub fn layer(&self) -> Option<&Layer> {
        self.layers.get(self.current)
    }

    /// Selects layer `i` for editing (the roll then shows and edits its notes; undo starts again).
    pub fn select_layer(&mut self, i: usize) -> bool {
        if i >= self.layers.len() || i == self.current {
            return false;
        }
        self.layers = self.layers_now();
        self.current = i;
        self.notes = self.layers[i].notes.clone();
        self.selected = None;
        self.undo.clear();
        self.redo.clear();
        true
    }

    fn colours(&self) -> Vec<[u8; 3]> {
        self.layers.iter().map(|l| l.color).collect()
    }

    /// Adds a layer playing `synth`'s `preset`, in a colour of its own; its index, or `None` when
    /// the idea has [`MAX_LAYERS`].
    pub fn add_layer(&mut self, synth: usize, preset: usize) -> Option<usize> {
        if self.layers.len() >= MAX_LAYERS {
            return None;
        }
        let l = Layer::new(synth, preset, &self.colours());
        self.layers.push(l);
        Some(self.layers.len() - 1)
    }

    /// Adds an audio layer (no take yet), named "Audio N"; its index, or `None` when the idea has
    /// [`MAX_LAYERS`].
    pub fn add_audio_layer(&mut self) -> Option<usize> {
        if self.layers.len() >= MAX_LAYERS {
            return None;
        }
        let k =
            (1..=MAX_LAYERS + 1).find(|k| !self.layers.iter().any(|l| l.audio.as_ref().is_some_and(|a| a.name == format!("Audio {k}")))).unwrap_or(1);
        let l = Layer::new_audio(&format!("Audio {k}"), &self.colours());
        self.layers.push(l);
        Some(self.layers.len() - 1)
    }

    /// Layer `i`'s audio part, if it is an audio layer.
    pub fn audio(&self, i: usize) -> Option<&crate::idea::Audio> {
        self.layers.get(i).and_then(|l| l.audio.as_ref())
    }

    fn audio_mut(&mut self, i: usize) -> Option<&mut crate::idea::Audio> {
        self.layers.get_mut(i).and_then(|l| l.audio.as_mut())
    }

    /// Audio layer `i`'s nudge (ms) and take gain (dB).
    pub fn set_audio(&mut self, i: usize, nudge_ms: f32, gain_db: f32) -> bool {
        let Some(a) = self.audio_mut(i) else { return false };
        a.nudge_ms = nudge_ms;
        a.gain_db = gain_db;
        a.sanitize();
        true
    }

    /// Renames audio layer `i` (an empty name is refused).
    pub fn rename_audio(&mut self, i: usize, name: &str) -> bool {
        let name = name.trim();
        let Some(a) = self.audio_mut(i) else { return false };
        if name.is_empty() {
            return false;
        }
        a.name = name.to_string();
        a.sanitize();
        true
    }

    /// A recording's whole passes (oldest first) for audio layer `i`; see
    /// [`crate::idea::Audio::add_takes`]. Returns the takes no longer kept.
    pub fn add_takes(&mut self, i: usize, passes: Vec<crate::idea::Take>) -> Vec<crate::idea::Take> {
        self.audio_mut(i).map(|a| a.add_takes(passes)).unwrap_or_default()
    }

    /// Audio layer `i` plays its alternate `k` instead.
    pub fn choose_take(&mut self, i: usize, k: usize) -> bool {
        self.audio_mut(i).is_some_and(|a| a.choose(k))
    }

    /// Every take this idea holds (for freeing audio nothing holds any more).
    pub fn take_ids(&self) -> Vec<String> {
        self.layers.iter().filter_map(|l| l.audio.as_ref()).flat_map(|a| a.ids().map(str::to_string)).collect()
    }

    /// Adds a copy of layer `i` (its sound, slider changes, mix and notes) in a colour of its own.
    pub fn duplicate_layer(&mut self, i: usize) -> Option<usize> {
        if self.layers.len() >= MAX_LAYERS {
            return None;
        }
        let mut l = self.layers_now().get(i)?.clone();
        l.color = soundcraft_model::palette::most_distinct(&self.colours());
        l.solo = false;
        self.layers.push(l);
        Some(self.layers.len() - 1)
    }

    /// Removes layer `i` (never the last one left); the selection moves to keep pointing at the
    /// same layer, or the one before.
    pub fn remove_layer(&mut self, i: usize) -> bool {
        if i >= self.layers.len() || self.layers.len() == 1 {
            return false;
        }
        self.layers = self.layers_now();
        self.layers.remove(i);
        if self.current > i || self.current >= self.layers.len() {
            self.current = self.current.saturating_sub(1);
        }
        self.notes = self.layers[self.current].notes.clone();
        self.selected = None;
        self.undo.clear();
        self.redo.clear();
        true
    }

    /// Layer `i`'s volume (dB), mute and solo.
    pub fn set_mix(&mut self, i: usize, volume_db: f32, mute: bool, solo: bool) -> bool {
        let Some(l) = self.layers.get_mut(i) else { return false };
        l.volume_db = volume_db;
        l.mute = mute;
        l.solo = solo;
        l.sanitize();
        true
    }

    /// Every layer's notes for the audio thread: start, length, pitch, velocity, layer each.
    pub fn all_raw(&self) -> Vec<f64> {
        self.layers_now()
            .iter()
            .enumerate()
            .flat_map(|(k, l)| {
                l.notes
                    .iter()
                    .filter(|n| !n.muted)
                    .map(move |n| [n.start as f64, n.length as f64, f64::from(n.pitch), f64::from(n.velocity), k as f64])
            })
            .flatten()
            .collect()
    }

    /// The other layers' notes, to draw faintly behind the selected one's: start, length, pitch,
    /// layer each.
    pub fn others(&self) -> Vec<f64> {
        self.layers
            .iter()
            .enumerate()
            .filter(|(k, _)| *k != self.current)
            .flat_map(|(k, l)| l.notes.iter().map(move |n| [n.start as f64, n.length as f64, f64::from(n.pitch), k as f64]))
            .flatten()
            .collect()
    }

    /// Gives layer `i` a new sound: `synth`'s `preset`, with no slider changes (loading a preset
    /// starts its quick edit afresh). Its notes stay.
    pub fn set_sound(&mut self, i: usize, synth: usize, preset: usize) -> bool {
        let Some(l) = self.layers.get_mut(i) else { return false };
        l.synth = synth;
        l.preset = preset;
        l.edits.clear();
        l.scales.clear();
        true
    }

    /// Restores [`Roll::to_json`]'s pattern (hostile input: anything unusable is left out).
    /// False, and nothing changes, if it does not read.
    pub fn load_json(&mut self, json: &str) -> bool {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return false };
        let layers: Option<Vec<Layer>> = v.get("layers").and_then(|l| serde_json::from_value(l.clone()).ok());
        let (mut layers, current, migrated) = match layers {
            Some(l) if !l.is_empty() => {
                let current = v.get("current").and_then(serde_json::Value::as_u64).map_or(0, |c| c as usize);
                (l, current, false)
            }
            Some(_) => return false,
            None => {
                // A pattern from before ideas had layers: its notes become the first layer.
                let Some(notes) = v.get("notes").and_then(|n| serde_json::from_value::<Vec<Note>>(n.clone()).ok()) else { return false };
                let mut l = Layer::new(0, 0, &[]);
                l.notes = notes;
                (vec![l], 0, true)
            }
        };
        layers.truncate(MAX_LAYERS);
        for l in &mut layers {
            l.sanitize();
            l.notes.truncate(MAX_NOTES);
        }
        let current = current.min(layers.len() - 1);
        let notes = layers[current].notes.clone();
        self.layers = layers;
        self.current = current;
        self.migrated = migrated;
        let bars =
            v.get("bars").and_then(serde_json::Value::as_u64).and_then(|b| u32::try_from(b).ok()).filter(|b| BAR_CHOICES.contains(b)).unwrap_or(2);
        self.bars = bars;
        self.bpm = clamp_bpm(v.get("bpm").and_then(serde_json::Value::as_f64).unwrap_or(120.0) as f32);
        if let Some(g) = v.get("grid").and_then(serde_json::Value::as_i64).filter(|g| GRIDS.iter().any(|(t, _)| t == g)) {
            self.grid = g;
        }
        self.snap = v.get("snap").and_then(serde_json::Value::as_bool).unwrap_or(true);
        self.notes = notes;
        self.selected = None;
        self.undo.clear();
        self.redo.clear();
        true
    }

    // --- the view ---------------------------------------------------------------------------

    /// Sets the roll's size on screen, keeping what is shown at the top left.
    pub fn resize(&mut self, width: f32, height: f32) {
        self.view.width = if width.is_finite() { width.max(1.0) } else { 1.0 };
        self.view.height = if height.is_finite() { height.max(1.0) } else { 1.0 };
        self.clamp_view();
    }

    /// Shows the whole pattern across the width and about an octave and a half
    /// ([`FIT_ROWS`]) down the height, centred on the notes, or on `centre` (the keys' own
    /// octave) when there are none, else on middle C.
    pub fn fit(&mut self, centre: Option<u8>) {
        let len = self.length() as f64;
        let row = (self.view.height / FIT_ROWS).clamp(FIT_ROW_MIN, FIT_ROW_MAX);
        let rows = self.view.height / row;
        let span =
            |ps: &mut dyn Iterator<Item = u8>| ps.fold(None, |r: Option<(u8, u8)>, p| Some(r.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p)))));
        let own = span(&mut self.notes.iter().map(|n| n.pitch));
        // The other layers' notes too, when they fit in the same view.
        let cur = self.current;
        let others = span(&mut self.layers.iter().enumerate().filter(|&(i, _)| i != cur).flat_map(|(_, l)| l.notes.iter().map(|n| n.pitch)));
        let all = match (own, others) {
            (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
            (o, None) | (None, o) => o,
        };
        let pick = match all {
            Some((lo, hi)) if f32::from(hi - lo) + 1.0 <= rows => all,
            _ => own.or(all),
        };
        let mid = match pick {
            Some((lo, hi)) => (f32::from(lo) + f32::from(hi) + 1.0) / 2.0,
            None => f32::from(centre.unwrap_or(60)) + 0.5,
        };
        let v = &mut self.view;
        v.x_tick = 0.0;
        v.tpp = (len / f64::from(v.width.max(1.0))).max(0.5);
        v.row = row;
        v.top = mid + v.height / v.row / 2.0;
        self.clamp_view();
    }

    /// Scrolls by (`dx`, `dy`) px (a finger moving right shows earlier time; down, higher pitch).
    pub fn scroll(&mut self, dx: f32, dy: f32) {
        self.view.x_tick -= f64::from(dx) * self.view.tpp;
        self.view.top += dy / self.view.row;
        self.clamp_view();
    }

    /// Zooms time by `factor` (> 1: closer) around `x`, and pitch rows by `fy` around `y`.
    pub fn zoom(&mut self, factor: f32, x: f32, fy: f32, y: f32) {
        if factor.is_finite() && factor > 0.0 {
            let t = self.view.tick_at(x);
            self.view.tpp = (self.view.tpp / f64::from(factor)).clamp(0.5, self.length() as f64 / 40.0);
            self.view.x_tick = t - f64::from(x) * self.view.tpp;
        }
        if fy.is_finite() && fy > 0.0 {
            let p = self.view.top - y / self.view.row;
            self.view.row = (self.view.row * fy).clamp(MIN_ROW, MAX_ROW);
            self.view.top = p + y / self.view.row;
        }
        self.clamp_view();
    }

    /// Scrolls so tick `t` is in view (following the playhead): a page further when it reaches
    /// the right edge, back to the start when it wrapped.
    pub fn follow(&mut self, t: f64) {
        let v = &mut self.view;
        let shown = f64::from(v.width) * v.tpp;
        if t < v.x_tick || t > v.x_tick + shown * 0.95 {
            v.x_tick = (t - shown * 0.05).max(0.0);
            self.clamp_view();
        }
    }

    fn clamp_view(&mut self) {
        let len = self.length() as f64;
        let v = &mut self.view;
        if !(v.tpp.is_finite() && v.tpp > 0.0) {
            v.tpp = 10.0;
        }
        if !(v.row.is_finite() && v.row > 0.0) {
            v.row = 22.0;
        }
        let shown = f64::from(v.width) * v.tpp;
        let max_x = (len - shown).max(0.0);
        v.x_tick = if v.x_tick.is_finite() { v.x_tick.clamp(0.0, max_x) } else { 0.0 };
        let rows = v.height / v.row;
        let max_top = 128.0;
        let min_top = rows.min(128.0);
        v.top = if v.top.is_finite() { v.top.clamp(min_top, max_top) } else { 72.0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A roll 400 px wide showing the two bars (7680 ticks: 19.2 ticks a pixel), rows 20 px with
    /// the top of B4 (71) at the top edge.
    fn roll() -> Roll {
        Roll { view: View { x_tick: 0.0, tpp: 19.2, top: 72.0, row: 20.0, width: 400.0, height: 300.0 }, ..Roll::default() }
    }

    #[test]
    fn the_notes_are_the_desktops() {
        let n = note(60, 480, 240, 100);
        assert_eq!((n.pitch, n.start, n.length, n.velocity, n.channel, n.probability, n.muted), (60, 480, 240, 100, 0, 100, false));
        assert_eq!(BEAT, 960);
        // It serialises as the desktop's MIDI clips store notes.
        let json = serde_json::to_string(&n).unwrap();
        let back: Note = serde_json::from_str(&json).unwrap();
        assert_eq!(back, n);
    }

    #[test]
    fn grid_and_snapping() {
        assert_eq!(snap_floor(250, 240), 240);
        assert_eq!(snap_floor(-1, 240), -240);
        assert_eq!(snap_nearest(359, 240), 240);
        assert_eq!(snap_nearest(360, 240), 480);
        assert_eq!(snap_nearest(170, 320), 320, "triplet eighths");
        assert_eq!(snap_floor(170, 0), 170);
        assert_eq!(GRIDS.iter().map(|g| g.0).collect::<Vec<_>>(), vec![960, 480, 240, 120, 640, 320, 160]);
    }

    #[test]
    fn touches_map_to_ticks_pitches_and_notes() {
        let mut r = roll();
        assert_eq!(r.view.pitch_at(0.0), Some(71), "the top row is B4");
        assert_eq!(r.view.pitch_at(19.9), Some(71));
        assert_eq!(r.view.pitch_at(20.0), Some(70));
        assert_eq!(r.view.tick_at(100.0), 1920.0);
        r.notes.push(note(70, 960, 960, 100)); // x 50..100, y 20..40
        assert_eq!(r.hit(60.0, 30.0), Hit::Note(0));
        assert_eq!(r.hit(95.0, 30.0), Hit::Edge(0), "inside the right end");
        assert_eq!(r.hit(110.0, 30.0), Hit::Edge(0), "just past it");
        assert_eq!(r.hit(120.0, 30.0), Hit::Empty);
        assert_eq!(r.hit(60.0, 45.0), Hit::Empty, "another row");
        assert_eq!(r.hit(40.0, 30.0), Hit::Empty, "before it");
        assert_eq!(Hit::Note(3).code(), 7);
        assert_eq!(Hit::Edge(3).code(), 8);
        assert_eq!(Hit::Empty.code(), 0);
    }

    #[test]
    fn a_tap_adds_a_grid_note_and_undo_takes_it_away() {
        let mut r = roll();
        let i = r.add_at(110.0, 30.0).unwrap(); // tick 2112 -> 1920 on the 1/16 grid
        assert_eq!(r.notes[i], note(70, 1920, 240, 100));
        assert_eq!(r.selected, Some(i));
        assert!(r.add_at(410.0 * 20.0, 30.0).is_none(), "past the pattern's end");
        r.grid = 640;
        r.add_at(10.0, 10.0).unwrap();
        assert_eq!((r.notes[1].start, r.notes[1].length), (0, 640), "triplet quarters");
        assert!(r.undo());
        assert_eq!(r.notes.len(), 1);
        assert!(r.redo());
        assert_eq!(r.notes.len(), 2);
        r.snap = false;
        r.add_at(110.0, 50.0).unwrap();
        assert_eq!(r.notes[2].start, 2112, "off the grid when snapping is off");
    }

    #[test]
    fn dragging_moves_in_time_and_pitch_as_one_undo_step() {
        let mut r = roll();
        r.notes.push(note(70, 960, 480, 100));
        r.begin(0);
        assert_eq!(r.drag_move(0, 30.0, 0.0), Some(70)); // +576 ticks -> 1536 -> nearest 1/16: 1440
        assert_eq!(r.notes[0].start, 1440);
        assert_eq!(r.drag_move(0, 30.0, -41.0), Some(72), "two rows up");
        assert_eq!(r.drag_move(0, -500.0, 0.0), Some(70), "back past the start: tick 0");
        assert_eq!(r.notes[0].start, 0);
        assert_eq!(r.drag_move(0, 0.0, 9999.0), Some(0), "pitch kept in range");
        r.end();
        assert!(r.undo());
        assert_eq!(r.notes[0], note(70, 960, 480, 100), "one step back to before the drag");
        // A gesture that changes nothing makes no undo step.
        r.begin(0);
        r.end();
        assert!(!r.undo());
    }

    #[test]
    fn dragging_the_edge_changes_the_length() {
        let mut r = roll();
        r.notes.push(note(70, 960, 480, 100));
        r.begin(0);
        assert!(r.drag_edge(0, 200.0)); // tick 3840
        assert_eq!(r.notes[0].length, 2880);
        r.drag_edge(0, 0.0);
        assert_eq!(r.notes[0].length, 240, "never shorter than a grid step");
        r.drag_edge(0, 9999.0);
        assert_eq!(r.notes[0].end(), r.length(), "never past the pattern's end");
        r.end();
        assert!(r.can_undo());
    }

    #[test]
    fn delete_velocity_clear_and_length() {
        let mut r = roll();
        r.notes.push(note(60, 0, 240, 100));
        r.notes.push(note(64, 240, 240, 100));
        r.begin(1);
        assert!(r.set_velocity(1, 200));
        assert_eq!(r.notes[1].velocity, 127);
        r.end();
        assert!(r.delete(0));
        assert_eq!(r.notes.len(), 1);
        assert!(!r.delete(5));
        assert!(r.set_bars(4) && !r.set_bars(3) && !r.set_bars(4));
        assert_eq!(r.length(), 4 * 3840);
        r.clear();
        assert!(r.notes.is_empty());
        assert!(r.undo());
        assert_eq!(r.notes.len(), 1, "clear can be undone");
    }

    #[test]
    fn recorded_notes_wrap_into_the_pattern_and_quantize_on_the_grid() {
        let mut r = roll();
        assert!(r.add_recorded(60, 1000, 300, 90, false));
        assert_eq!(r.notes[0], note(60, 1000, 300, 90));
        assert!(r.add_recorded(62, -100, 300, 90, false));
        assert_eq!(r.notes[1].start, r.length() - 100, "before the start: the end of the loop");
        assert!(r.add_recorded(64, 1000, 300, 90, true));
        assert_eq!(r.notes[2].start, 960, "nearest 1/16");
        assert!(r.add_recorded(65, 7600, 10, 90, true));
        assert_eq!(r.notes[3].start, 0, "quantized past the end: the loop's start");
        assert_eq!(r.notes[3].length, MIN_LENGTH);
    }

    #[test]
    fn the_pattern_survives_a_reload_and_hostile_json() {
        let mut r = roll();
        r.notes.push(note(60, 0, 240, 100));
        r.bpm = 97.0;
        r.set_bars(4);
        r.grid = 320;
        let json = r.to_json();
        let mut back = Roll::default();
        assert!(back.load_json(&json));
        assert_eq!((back.notes.clone(), back.bars, back.bpm, back.grid), (r.notes.clone(), 4, 97.0, 320));
        assert_eq!(back.raw(), vec![0.0, 240.0, 60.0, 100.0]);
        for bad in ["", "[]", "{\"notes\":5}", "{\"notes\":[{\"pitch\":300}]}"] {
            let mut x = Roll::default();
            assert!(!x.load_json(bad) || x.notes.is_empty(), "{bad}");
        }
        assert!(!back.migrated);
        assert_eq!(back.layers.len(), 1);
        // A pattern stored before layers: its notes become the first layer.
        let mut old = Roll::default();
        assert!(old.load_json(
            r#"{"bars":4,"bpm":90,"grid":240,"notes":[{"pitch":60,"velocity":100,"release_velocity":64,"channel":0,"start":0,"length":240}]}"#
        ));
        assert!(old.migrated);
        assert_eq!((old.layers.len(), old.notes.len(), old.bars), (1, 1, 4));
        let mut x = Roll::default();
        assert!(x.load_json("{\"bars\":3,\"bpm\":999,\"grid\":7,\"notes\":[]}"));
        assert_eq!((x.bars, x.bpm, x.grid), (2, 240.0, 240), "out-of-range settings fall back");
    }

    #[test]
    fn layers_are_selected_added_copied_and_removed() {
        let mut r = roll();
        r.notes.push(note(60, 0, 240, 100));
        assert_eq!(r.add_layer(2, 4), Some(1));
        assert_ne!(r.layers[1].color, r.layers[0].color, "a colour of its own");
        assert!(r.select_layer(1));
        assert!(r.notes.is_empty(), "the new layer's notes");
        r.notes.push(note(72, 480, 240, 90));
        assert!(r.select_layer(0));
        assert_eq!(r.notes, vec![note(60, 0, 240, 100)]);
        assert_eq!(r.layers[1].notes, vec![note(72, 480, 240, 90)], "kept when another is selected");
        let raw = r.all_raw();
        assert_eq!(raw, vec![0.0, 240.0, 60.0, 100.0, 0.0, 480.0, 240.0, 72.0, 90.0, 1.0]);
        assert_eq!(r.others(), vec![480.0, 240.0, 72.0, 1.0]);
        assert_eq!(r.duplicate_layer(1), Some(2));
        assert_eq!(r.layers[2].notes, r.layers[1].notes);
        assert!(r.set_mix(2, -9.0, true, false));
        assert!(r.select_layer(2));
        assert!(r.remove_layer(0));
        assert_eq!((r.current, r.layers.len()), (1, 2), "still the same layer");
        assert!(r.layers[1].mute);
        for _ in 0..10 {
            r.add_layer(0, 0);
        }
        assert_eq!(r.layers.len(), MAX_LAYERS);
        assert!(r.add_layer(0, 0).is_none() && r.duplicate_layer(0).is_none());
        while r.layers.len() > 1 {
            assert!(r.remove_layer(r.layers.len() - 1));
        }
        assert!(!r.remove_layer(0), "never the last one");
        // A note recorded into a layer that is not selected goes there.
        r.add_layer(1, 0);
        assert!(r.add_recorded_to(1, 64, 250, 300, 100, true));
        assert_eq!(r.layers[1].notes[0].start, 240);
        // And the idea keeps its layers through the stored form.
        let mut back = Roll::default();
        assert!(back.load_json(&r.to_json()));
        assert_eq!(back.layers_now(), r.layers_now());
    }

    #[test]
    fn tap_tempo_averages_the_last_taps() {
        assert_eq!(tap_tempo(&[0.0]), None);
        assert_eq!(tap_tempo(&[0.0, 0.5, 1.0, 1.5]), Some(120.0));
        assert_eq!(tap_tempo(&[0.0, 5.0, 5.6, 6.2]), Some(100.0), "a long pause starts again");
        assert_eq!(tap_tempo(&[0.0, 0.1, 0.2]), Some(240.0), "kept in range");
    }

    #[test]
    fn audio_layers_hold_takes_and_no_notes() {
        let mut r = roll();
        let a = r.add_audio_layer().unwrap();
        let b = r.add_audio_layer().unwrap();
        assert_eq!((r.audio(a).unwrap().name.as_str(), r.audio(b).unwrap().name.as_str()), ("Audio 1", "Audio 2"));
        assert!(!r.add_recorded_to(a, 60, 0, 100, 100, false), "the keys record no notes into an audio layer");
        let t = |id: &str| crate::idea::Take { id: id.into(), frames: 10, rate: 48_000, peak: 0.1 };
        assert!(r.add_takes(a, vec![t("p1"), t("p2")]).is_empty());
        assert!(r.set_audio(a, 12.5, -3.0));
        assert!(r.rename_audio(a, "  Vox "));
        assert!(!r.rename_audio(a, " "));
        assert!(!r.set_audio(0, 1.0, 1.0), "a synth layer has no take");
        // Kept through the idea's JSON.
        let mut back = roll();
        assert!(back.load_json(&r.to_json()));
        let au = back.audio(a).unwrap();
        assert_eq!((au.name.as_str(), au.nudge_ms, au.gain_db), ("Vox", 12.5, -3.0));
        assert_eq!(au.take.as_ref().unwrap().id, "p2");
        assert_eq!(back.take_ids(), ["p2", "p1"]);
        assert!(back.choose_take(a, 0));
        assert_eq!(back.audio(a).unwrap().take.as_ref().unwrap().id, "p1");
        // A copy shares its takes (the audio is freed only when nothing holds it).
        let c = back.duplicate_layer(a).unwrap();
        assert_eq!(back.audio(c).unwrap().take.as_ref().unwrap().id, "p1");
        assert!(back.all_raw().is_empty());
    }

    #[test]
    fn fit_zoom_scroll_and_follow() {
        let mut r = roll();
        r.notes.push(note(60, 0, 240, 100));
        r.notes.push(note(67, 960, 240, 100));
        r.fit(None);
        assert_eq!(r.view.x_tick, 0.0);
        assert!((r.view.tpp * 400.0 - r.length() as f64).abs() < 1e-6, "the pattern across the width");
        let lo = r.view.pitch_at(r.view.height - 1.0).unwrap();
        let hi = r.view.pitch_at(0.0).unwrap();
        assert!(lo <= 58 && hi >= 69 && hi - lo <= 19, "an octave and a half around the notes: {lo}..{hi}");
        assert!((r.view.row - 300.0 / FIT_ROWS).abs() < 1e-3);
        // An empty pattern opens around the keys' octave.
        let mut e = roll();
        e.fit(Some(40));
        let (lo, hi) = (e.view.pitch_at(e.view.height - 1.0).unwrap(), e.view.pitch_at(0.0).unwrap());
        assert!(lo <= 40 && hi >= 40 && (39..=41).contains(&((lo + hi) / 2)), "{lo}..{hi}");
        // A short roll keeps rows finger-sized: fewer of them show.
        let mut s = roll();
        s.resize(400.0, 120.0);
        s.fit(None);
        assert_eq!(s.view.row, FIT_ROW_MIN);
        r.zoom(2.0, 200.0, 1.0, 0.0);
        assert!((r.view.tick_at(200.0) - 3840.0).abs() < 1e-6, "zoomed around the fingers");
        // The other layers' notes are framed too when they fit; else the selected layer's.
        let mut m = roll();
        m.notes.push(note(48, 0, 240, 100));
        assert_eq!(m.add_layer(0, 0), Some(1));
        assert!(m.select_layer(1));
        m.notes.push(note(60, 0, 240, 100));
        m.fit(None);
        let mid = |r: &Roll| (r.view.pitch_at(0.0).unwrap() + r.view.pitch_at(r.view.height - 1.0).unwrap()) / 2;
        assert!((53..=55).contains(&mid(&m)), "both layers: {}", mid(&m));
        m.layers[0].notes.push(note(100, 0, 240, 100));
        m.fit(None);
        assert!((59..=61).contains(&mid(&m)), "too far apart: the selected layer's: {}", mid(&m));
        r.scroll(-100.0, 0.0);
        assert!(r.view.x_tick > 0.0);
        r.scroll(1e9, 0.0);
        assert_eq!(r.view.x_tick, 0.0, "not before the start");
        r.scroll(-1e9, 0.0);
        assert!(r.view.x_tick + 400.0 * r.view.tpp <= r.length() as f64 + 1e-6, "not past the end");
        r.follow(10.0);
        assert!(r.view.x_tick <= 10.0);
        r.zoom(f32::NAN, 0.0, 100.0, 0.0);
        assert_eq!(r.view.row, MAX_ROW);
    }
}
