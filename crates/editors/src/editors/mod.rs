//! The VST-faithful plugin editors, one module per FireStation plugin, each a translation of that
//! plugin's JUCE editor built on [`crate::editor_kit`]. The app registers each in its engine's
//! hooks file; a plug-in wrapper opens one through [`crate::editor_kit::standalone`].

pub mod amp;
pub mod autopitch;
pub mod chamber;
pub mod cleanq;
pub mod comp;
pub mod copyq;
pub mod delay;
pub mod dist;
pub mod filter;
pub mod heft;
pub mod keel;
pub mod levelup;
pub mod lull;
pub mod manners;
pub mod meters;
pub mod mod_engine;
pub mod pitch;
pub mod reverb;
pub mod rez;
pub mod sat;
pub mod shale;
pub mod sift;
pub mod sprawl;
pub mod swale;
pub mod tape;
pub mod transient;
pub mod twine;
pub mod vint;
