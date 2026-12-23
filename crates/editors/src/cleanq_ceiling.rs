//! CleanQ's ceiling as the editor needs it apart from the app: a Learn in progress (the capture
//! fed from the module's input stream) and the module's ceiling state, parsed once per change.

use crate::module_graphs::SPEC_INTERVAL;
use egui::Id;
use soundcraft_dsp::plugins::fs::cleanq::clean_q_capture::CeilingCapture;
use soundcraft_dsp::plugins::fs::cleanq::clean_q_ceiling_state::CeilingState;
use soundcraft_dsp::plugins::fs::cleanq::clean_q_dsp::FFT_SIZE;
use soundcraft_model::{Insert, ModuleId, TrackId};
use std::collections::HashMap;
use std::sync::Arc;

/// The Learns in progress, one per CleanQ (the app keeps them for every open drawer).
pub type Learns = HashMap<(TrackId, ModuleId), Learn>;

/// A Learn in progress: the capture and what it shows so far.
#[derive(Debug, Clone, Default)]
pub struct Learn {
    capture: CeilingCapture,
    /// Samples written to the input stream when last read.
    seen: usize,
    /// UI time the capture last took a frame (seconds).
    at: Option<f64>,
    buf: Vec<f32>,
    /// The capture on the ceiling grid (dB), as of the last frame.
    trace: Vec<f64>,
}

impl Learn {
    /// Takes a frame of `pre` (the module's input) when it has new samples, at most once per
    /// [`SPEC_INTERVAL`]; `tau` and `smoothing` are the state's `avgSeconds` and `smooth`.
    pub fn feed(&mut self, pre: &soundcraft_dsp::analysis::AnalysisRing, now: f64, sr: f64, tau: f64, smoothing: i32) {
        let due = self.at.is_none_or(|t| !now.is_finite() || now < t || now - t >= SPEC_INTERVAL - 1e-3);
        let w = pre.written();
        if !due || w == self.seen {
            return;
        }
        self.seen = w;
        self.at = Some(now);
        self.buf.resize(FFT_SIZE, 0.0);
        pre.latest(&mut self.buf);
        if self.capture.feed(&self.buf, now, tau) {
            self.trace = self.capture.grid(sr, smoothing);
        }
    }

    /// The capture itself (the wide editor's always-on capture reads and resets it).
    pub fn capture(&self) -> &CeilingCapture {
        &self.capture
    }

    /// Reset Capture: forget everything averaged.
    pub fn reset_capture(&mut self) {
        self.capture.reset();
        self.trace.clear();
    }

    /// Seconds averaged so far.
    pub fn seconds(&self) -> f64 {
        self.capture.averager().seconds_averaged()
    }

    /// The capture on the ceiling grid (empty: nothing yet).
    pub fn trace(&self) -> &[f64] {
        &self.trace
    }
}

/// The module's ceiling state, parsed once per change of its stored state (kept per module).
pub fn state_of(ctx: &egui::Context, track: TrackId, ins: &Insert) -> Arc<CeilingState> {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    ins.state.hash(&mut h);
    let hash = h.finish();
    let key = Id::new(("cq-ceiling-state", track.0, ins.id.0));
    if let Some((_, st)) = ctx.data(|d| d.get_temp::<(u64, Arc<CeilingState>)>(key)).filter(|(k, _)| *k == hash) {
        return st;
    }
    let st = Arc::new(ins.state_bytes().and_then(|b| CeilingState::read(&b)).unwrap_or_default());
    ctx.data_mut(|d| d.insert_temp(key, (hash, Arc::clone(&st))));
    st
}

/// Feeds a Learn in progress on this CleanQ from `analysis` (the module's streams), whatever tab
/// its drawer shows: the C++ capture runs whenever the editor is open (`refreshAnalyser` ->
/// `feedCapture`). Called by every open CleanQ drawer each frame.
pub fn feed(learns: &mut Learns, ui: &egui::Ui, track: TrackId, ins: &Insert, analysis: Option<&Arc<soundcraft_dsp::analysis::Analysis>>, sr: f32) {
    let Some(l) = learns.get_mut(&(track, ins.id)) else { return };
    let Some(a) = analysis else { return };
    let st = state_of(ui.ctx(), track, ins);
    let sr = if sr.is_finite() && sr > 0.0 { f64::from(sr) } else { 48_000.0 };
    l.feed(&a.pre, ui.input(|i| i.time), sr, st.avg_seconds, st.smoothing);
    ui.ctx().request_repaint();
}
