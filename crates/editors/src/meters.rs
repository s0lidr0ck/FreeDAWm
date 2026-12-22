//! What an editor is shown of the engine's meters: its module's live values and analysis.

use soundcraft_dsp::analysis::Analysis;
use soundcraft_model::ModuleId;
use std::sync::Arc;

/// Live values of one chain module for the last block (the app copies them from the mixer's
/// strip meter; a plug-in wrapper fills one for its own module).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModuleMeter {
    pub module: ModuleId,
    /// Linear maximum over the block and all channels, before the module.
    pub in_peak: f32,
    /// The same, after the module.
    pub out_peak: f32,
    /// Gain reduction, dB (non-negative).
    pub gr_db: f32,
    /// Engine-specific live values (`Plugin::readouts`); NaN: no reading.
    pub readouts: [f32; 8],
}

/// The meters an editor reads: one entry per module it may be shown for, and the sample streams
/// (analysis rings) of those whose plugin has any.
#[derive(Debug, Clone, Default)]
pub struct Meters {
    pub modules: Vec<ModuleMeter>,
    pub analysis: Vec<(ModuleId, Arc<Analysis>)>,
}
