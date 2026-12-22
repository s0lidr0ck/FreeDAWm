//! The chain's analysis streams, as an editor finds its module's.

use crate::meters::Meters;
use crate::module_graphs::{GraphKind, Streams, module_streams};
use egui::{Id, Ui};
use soundcraft_model::{Insert, TrackId};

/// The streams of `ins` (Transient's columns, Sift's and Manners' timelines...) from `meters`,
/// kept in egui memory per track and module; `None` when its graph has none or nothing is measured.
pub fn streams_for(ui: &Ui, track: TrackId, ins: &Insert, kind: GraphKind, meters: Option<&Meters>) -> Option<std::sync::Arc<Streams>> {
    if !crate::module_graphs::uses_streams(kind) {
        return None;
    }
    let a = meters?.analysis.iter().find(|(m, _)| *m == ins.id).map(|(_, a)| a)?;
    Some(module_streams(ui.ctx(), Id::new(("module-streams", track.0, ins.id.0)), a, kind))
}

/// A module meter's live values for the graphs (non-finite levels read as 0).
pub fn live_values(m: &crate::meters::ModuleMeter) -> crate::module_graphs::LiveValues {
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    crate::module_graphs::LiveValues { in_peak: finite(m.in_peak), out_peak: finite(m.out_peak), gr_db: finite(m.gr_db), readouts: m.readouts }
}
