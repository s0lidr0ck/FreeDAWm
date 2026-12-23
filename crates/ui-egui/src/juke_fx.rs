//! Juke's effect slots: drawn in `soundcraft_editors::juke_fx`; a filled slot opens the effect's
//! full editor in a window of its own (its parameter window when it has no full editor).

pub use soundcraft_editors::juke_fx::*;

use soundcraft_model::{ModuleId, TrackId};

/// Opens kit effect `module`'s editor on track `tid`: its full editor, else its parameter window.
pub fn open(app: &mut crate::SoundApp, tid: TrackId, module: ModuleId) {
    let plugin = app.engine.session().track(tid).and_then(|t| t.module(module)).map(|i| i.plugin.clone()).unwrap_or_default();
    if crate::editors::has_wide(&plugin) {
        app.ui.full_editors.retain(|k| *k != (tid, module));
        app.ui.full_editors.push((tid, module));
        app.module_focus = Some((tid, soundcraft_mix::SlotKey::Module(module)));
    } else {
        crate::chain_view::show_parameters(app, tid, soundcraft_mix::SlotKey::Module(module));
    }
}
