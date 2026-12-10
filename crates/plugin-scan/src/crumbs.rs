//! Breadcrumbs of hosted plug-in activity, shared by the VST3 and CLAP hosts.
//!
//! A plug-in that crashes the process natively (an access violation) leaves no panic and no log
//! line behind. So the hosts log each lifecycle step of every plug-in they host, at info level,
//! with its name, vendor, version, format and path ([`Tag::step`]: module load, instance create,
//! initialize, bus setup, state load, activate, editor open/attach/resize/close, restart
//! requests, deactivate, destroy), and the first time per instance each kind of host callback
//! comes in ([`Tag::first`]: the first `performEdit`, the first message made, the first output
//! event …). Every one of these, and a few frequent events that are not logged (an editor mouse
//! click, a `process` call: [`Tag::note`]), also becomes the calling thread's *last plug-in
//! activity* (`soundcraft_sysmem::crash::note_activity`), which the native crash handler writes
//! to the log and to the crash marker.
//!
//! Noting never blocks, allocates or panics, so the audio thread notes too. Logging from the
//! audio thread (a first output event) goes through the app's logger, which defers such records
//! (see the app's `logging`).
//!
//! In the scanner helper ([`set_stage_sink`]) each step is also reported to the app, so a
//! plug-in that crashes the scanner is reported with the step it crashed in.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

/// A kind of host callback whose first occurrence per instance is logged (one bit each).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    bit: u8,
    what: &'static str,
}

impl Kind {
    pub const fn new(bit: u8, what: &'static str) -> Kind {
        Kind { bit: if bit < 64 { bit } else { 63 }, what }
    }
    pub fn what(&self) -> &'static str {
        self.what
    }
}

/// One hosted plug-in instance (or module, before its classes are known) as the breadcrumbs name
/// it.
#[derive(Debug)]
pub struct Tag {
    id: String,
    name: String,
    /// "Scaler 3 (Scaler Music 3.2.1, VST3)".
    label: String,
    path: PathBuf,
    /// The [`Kind`]s seen so far.
    seen: AtomicU64,
}

impl Tag {
    /// A plug-in of `format` ("VST3", "CLAP") with the scan's id, name, vendor and version, from
    /// the file at `path`.
    pub fn new(format: &str, id: &str, name: &str, vendor: &str, version: &str, path: &Path) -> Arc<Tag> {
        let name = if name.is_empty() {
            path.file_stem().map_or_else(|| "plug-in".to_string(), |s| s.to_string_lossy().into_owned())
        } else {
            name.to_string()
        };
        let details: Vec<&str> = [vendor, version].into_iter().filter(|s| !s.is_empty()).collect();
        let label = if details.is_empty() { format!("{name} ({format})") } else { format!("{name} ({}, {format})", details.join(" ")) };
        Arc::new(Tag { id: id.to_string(), name, label, path: path.to_path_buf(), seen: AtomicU64::new(0) })
    }

    /// A plug-in binary being loaded, before its classes are read.
    pub fn module(format: &str, path: &Path) -> Arc<Tag> {
        Tag::new(format, "", "", "", "", path)
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn label(&self) -> &str {
        &self.label
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A lifecycle step: logged at info, and the calling thread's last plug-in activity.
    pub fn step(&self, what: &str) {
        self.note(what);
        if self.id.is_empty() {
            log::info!("plug-in {}: {what} [{}]", self.label, self.path.display());
        } else {
            log::info!("plug-in {}: {what} [{} at {}]", self.label, self.id, self.path.display());
        }
        stage(what);
    }

    /// A host callback of `kind`: the calling thread's last plug-in activity, logged the first
    /// time per instance. Returns whether this was the first. Never blocks; allocates only to
    /// log the first one.
    pub fn first(&self, kind: Kind) -> bool {
        self.note(kind.what);
        let bit = 1u64 << kind.bit;
        let first = self.seen.fetch_or(bit, Ordering::Relaxed) & bit == 0;
        if first {
            log::info!("plug-in {}: first {} [{}]", self.label, kind.what, self.id);
        }
        first
    }

    /// The calling thread's last plug-in activity is `what` with this plug-in (not logged).
    /// Never blocks, allocates or panics.
    pub fn note(&self, what: &str) {
        soundcraft_sysmem::crash::note_activity(&[&self.id, &self.name, &self.label, what]);
    }
}

type StageSink = Box<dyn Fn(&str) + Send + Sync>;

fn sink() -> &'static RwLock<Option<StageSink>> {
    static S: RwLock<Option<StageSink>> = RwLock::new(None);
    &S
}

/// Reports every [`Tag::step`] to `f` too (the scanner helper writes them to its results file,
/// so a crash is reported with the step it happened in); `None` stops.
pub fn set_stage_sink(f: Option<StageSink>) {
    *sink().write().unwrap_or_else(PoisonError::into_inner) = f;
}

/// Hands `what` to the stage sink, when one is set.
pub fn stage(what: &str) {
    if let Ok(g) = sink().try_read()
        && let Some(f) = g.as_ref()
    {
        f(what);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const EDIT: Kind = Kind::new(0, "performEdit");
    const MSG: Kind = Kind::new(1, "message made");

    #[test]
    fn a_tag_names_the_plugin_and_logs_each_kind_once() {
        let t = Tag::new("VST3", "vst3:AB", "Scaler 3", "Scaler Music", "3.2.1", Path::new("/p/Scaler 3.vst3"));
        assert_eq!(t.label(), "Scaler 3 (Scaler Music 3.2.1, VST3)");
        assert!(t.first(EDIT));
        assert!(!t.first(EDIT), "the second is not logged");
        assert!(t.first(MSG));
        let mine = soundcraft_sysmem::crash::activities().into_iter().find(|(m, _)| *m).expect("noted");
        assert_eq!(
            soundcraft_sysmem::crash::activity_fields(&mine.1),
            ["vst3:AB", "Scaler 3", "Scaler 3 (Scaler Music 3.2.1, VST3)", "message made"]
        );
        let m = Tag::module("CLAP", Path::new("/p/Thing.clap"));
        assert_eq!(m.label(), "Thing (CLAP)");
        assert_eq!(Tag::new("CLAP", "clap:x", "X", "", "1.0", Path::new("x")).label(), "X (1.0, CLAP)");
        assert_eq!(Kind::new(200, "x").bit, 63, "a bit past the mask is capped");
    }

    #[test]
    fn steps_reach_the_stage_sink() {
        static GOT: Mutex<Vec<String>> = Mutex::new(Vec::new());
        set_stage_sink(Some(Box::new(|s| GOT.lock().unwrap().push(s.to_string()))));
        Tag::module("VST3", Path::new("/p/M.vst3")).step("module entry");
        set_stage_sink(None);
        Tag::module("VST3", Path::new("/p/M.vst3")).step("after");
        let got = GOT.lock().unwrap().clone();
        assert!(got.contains(&"module entry".to_string()) && !got.contains(&"after".to_string()), "{got:?}");
    }
}
