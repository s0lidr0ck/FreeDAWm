//! What the app was doing when it crashed, for a native crash (an access violation inside a
//! hosted plug-in, say) that no Rust code sees: no panic, no log line, the process just ends.
//!
//! - **Activity notes** ([`note_activity`]): the plug-in hosts record what a plug-in was last
//!   asked to do, or last asked of the host ("Scaler 3 — editor mouse click", "… — process"),
//!   per thread, in fixed memory. Noting never blocks, never allocates and never panics, so the
//!   audio thread notes too.
//! - **The crash handler** ([`install`], Windows): on an unhandled structured exception it writes
//!   the exception code, the faulting address, the module (DLL) holding that address and the
//!   offset in it, the thread's name and the faulting thread's last activity to the log file,
//!   flushes it, writes the same to a small marker file, then lets Windows go on with its own
//!   crash handling (Windows Error Reporting). Elsewhere it does nothing.
//! - **The marker** ([`read_marker`], [`CrashMarker`]): the next launch reads it, says what
//!   happened ("FreeDAWm closed unexpectedly last time while Scaler 3's window was handling a
//!   click") and empties it.
//!
//! An activity is up to four fields separated by [`FIELD`]: the plug-in's id, its name, its
//! label (name, vendor, version and format) and what it was doing.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, TryLockError};

/// Separates an activity's fields (id, name, label, what).
pub const FIELD: char = '\u{1F}';
/// The marker's first line (and its format version).
const MAGIC: &str = "freedawm-crash 1";

/// Threads whose last activity is kept at once (the main thread, the audio thread, the mix
/// engine's workers, a plug-in's own threads). The least recently noting thread's slot is reused.
const SLOTS: usize = 16;
/// The longest activity kept (longer ones are cut at a character boundary).
pub const ACTIVITY_BYTES: usize = 480;

struct Slot {
    seq: u64,
    len: usize,
    buf: [u8; ACTIVITY_BYTES],
}

/// The thread token owning each slot (0: free).
static OWNERS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static DATA: [Mutex<Slot>; SLOTS] = [const { Mutex::new(Slot { seq: 0, len: 0, buf: [0; ACTIVITY_BYTES] }) }; SLOTS];
/// Orders the notes (a slot's `seq`: the higher, the more recent).
static SEQ: AtomicU64 = AtomicU64::new(1);
static TOKENS: AtomicU64 = AtomicU64::new(1);
/// Slots handed out so far (the first [`SLOTS`] threads get a fresh one each).
static CLAIMED: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static TOKEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// This thread's token (0 while its thread-local data is being torn down).
pub(crate) fn thread_token() -> u64 {
    TOKEN
        .try_with(|t| {
            if t.get() == 0 {
                t.set(TOKENS.fetch_add(1, Ordering::Relaxed));
            }
            t.get()
        })
        .unwrap_or(0)
}

/// The slot this thread notes into: its own, else a free one, else the least recently written.
fn slot_for(token: u64) -> usize {
    if let Some(i) = OWNERS.iter().position(|o| o.load(Ordering::Relaxed) == token) {
        return i;
    }
    let fresh = CLAIMED.fetch_add(1, Ordering::Relaxed);
    let i = if fresh < SLOTS {
        fresh
    } else {
        // Every slot is taken: the one written longest ago (a lock held elsewhere counts as recent).
        (0..SLOTS)
            .min_by_key(|&i| match DATA.get(i).map(Mutex::try_lock) {
                Some(Ok(s)) => s.seq,
                Some(Err(TryLockError::Poisoned(p))) => p.into_inner().seq,
                _ => u64::MAX,
            })
            .unwrap_or(0)
    };
    if let Some(o) = OWNERS.get(i) {
        o.store(token, Ordering::Relaxed);
    }
    i
}

/// Bytes formatted into a fixed buffer (no allocation), cut at a character boundary when full.
pub(crate) struct Fixed<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> Fixed<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        Fixed { buf, len: 0 }
    }
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn bytes(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or(&[])
    }
}

impl std::fmt::Write for Fixed<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let room = self.buf.len().saturating_sub(self.len);
        let mut n = s.len().min(room);
        while !s.is_char_boundary(n) {
            n = n.saturating_sub(1);
        }
        if let (Some(dst), Some(src)) = (self.buf.get_mut(self.len..self.len.saturating_add(n)), s.as_bytes().get(..n)) {
            dst.copy_from_slice(src);
            self.len = self.len.saturating_add(n);
        }
        Ok(())
    }
}

/// Records what this thread is doing with a plug-in: `fields` joined by [`FIELD`] (id, name,
/// label, what). Never blocks (a slot another thread holds is skipped), never allocates, never
/// panics: safe on the audio thread.
pub fn note_activity(fields: &[&str]) {
    let token = thread_token();
    if token == 0 {
        return;
    }
    let i = slot_for(token);
    let Some(m) = DATA.get(i) else { return };
    let mut slot = match m.try_lock() {
        Ok(s) => s,
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let s = &mut *slot;
    let mut w = Fixed::new(&mut s.buf);
    for (k, f) in fields.iter().enumerate() {
        if k > 0 {
            let _ = w.write_char(FIELD);
        }
        let _ = w.write_str(f);
    }
    s.len = w.len;
    s.seq = seq;
}

/// Calls `f` with every thread's last activity, most recent first: (was it this thread, the
/// activity's bytes). Never blocks (a slot being written is skipped) and allocates nothing but a
/// small array on the stack, so the crash handler uses it.
pub(crate) fn each_activity(mut f: impl FnMut(bool, &[u8])) {
    let me = TOKEN.try_with(std::cell::Cell::get).unwrap_or(0);
    let mut order = [(0u64, 0usize); SLOTS];
    for (i, o) in order.iter_mut().enumerate() {
        let seq = match DATA.get(i).map(Mutex::try_lock) {
            Some(Ok(s)) if s.len > 0 => s.seq,
            Some(Err(TryLockError::Poisoned(p))) if p.get_ref().len > 0 => p.get_ref().seq,
            _ => 0,
        };
        *o = (seq, i);
    }
    order.sort_unstable_by_key(|o| std::cmp::Reverse(o.0));
    for &(seq, i) in &order {
        if seq == 0 {
            continue;
        }
        let mine = me != 0 && OWNERS.get(i).is_some_and(|o| o.load(Ordering::Relaxed) == me);
        let Some(m) = DATA.get(i) else { continue };
        let guard = match m.try_lock() {
            Ok(s) => s,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => continue,
        };
        f(mine, guard.buf.get(..guard.len).unwrap_or(&[]));
    }
}

/// Every thread's last activity, most recent first: (was it this thread, the text).
pub fn activities() -> Vec<(bool, String)> {
    let mut out = Vec::new();
    each_activity(|mine, b| out.push((mine, String::from_utf8_lossy(b).into_owned())));
    out
}

/// One activity's fields: (id, name, label, what); missing ones empty.
pub fn activity_fields(text: &str) -> [&str; 4] {
    let mut it = text.split(FIELD);
    let mut out = [""; 4];
    for o in &mut out {
        *o = it.next().unwrap_or("");
    }
    out
}

/// A crash as the handler saw it (raw numbers and borrowed text: formatting it allocates nothing).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Report<'a> {
    pub code: u32,
    pub address: usize,
    /// For an access violation: (0 read, 1 write, 8 execute; the address it touched).
    pub access: Option<(usize, usize)>,
    /// The module holding `address` and its base address, when one does.
    pub module: Option<(&'a str, usize)>,
    pub thread: &'a str,
    /// The faulting thread's last activity, else the most recent one (and whether it is this
    /// thread's).
    pub activity: Option<(&'a [u8], bool)>,
}

/// The name of a few exception codes.
pub fn exception_name(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "access violation",
        0xC000_001D => "illegal instruction",
        0xC000_0094 => "integer division by zero",
        0xC000_00FD => "stack overflow",
        0xC000_0409 => "stack buffer overrun (fast fail)",
        0xC000_0374 => "heap corruption",
        0xC000_0096 => "privileged instruction",
        0xC000_0006 => "in-page error",
        0x8000_0003 => "breakpoint",
        0xE06D_7363 => "unhandled C++ exception",
        _ => "exception",
    }
}

/// The file name at the end of a Windows or Unix path.
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// The log lines for `r` (several lines, each ending in a newline).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn write_log(w: &mut impl std::fmt::Write, r: &Report<'_>) -> std::fmt::Result {
    write!(w, "FreeDAWm crashed: {} (code {:#010X}) at {:#018X}", exception_name(r.code), r.code, r.address)?;
    if let Some((path, base)) = r.module {
        write!(w, " in {}+{:#X}", file_name(path), r.address.wrapping_sub(base))?;
    }
    writeln!(w, " on thread {}", r.thread)?;
    if let Some((kind, at)) = r.access {
        let what = match kind {
            0 => "reading",
            1 => "writing",
            8 => "executing",
            _ => "touching",
        };
        writeln!(w, "  the code was {what} address {at:#018X}")?;
    }
    if let Some((path, base)) = r.module {
        writeln!(w, "  faulting module: {path} (loaded at {base:#018X})")?;
    } else {
        writeln!(w, "  faulting module: none known (the address is in no loaded module)")?;
    }
    match r.activity {
        Some((a, mine)) => {
            let text = std::str::from_utf8(a).unwrap_or("");
            let [_, _, label, what] = activity_fields(text);
            let whose = if mine { "on this thread" } else { "on another thread (none on this one)" };
            writeln!(w, "  last plug-in activity {whose}: {label} — {what}")?;
        }
        None => writeln!(w, "  last plug-in activity: none recorded")?,
    }
    Ok(())
}

/// The marker file's text for `r` (see [`CrashMarker::parse`]).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn write_marker(w: &mut impl std::fmt::Write, r: &Report<'_>) -> std::fmt::Result {
    writeln!(w, "{MAGIC}")?;
    writeln!(w, "code={:#010X}", r.code)?;
    writeln!(w, "kind={}", exception_name(r.code))?;
    writeln!(w, "address={:#018X}", r.address)?;
    if let Some((path, base)) = r.module {
        writeln!(w, "module={path}")?;
        writeln!(w, "offset={:#X}", r.address.wrapping_sub(base))?;
    }
    writeln!(w, "thread={}", r.thread)?;
    if let Some((a, mine)) = r.activity {
        let text = std::str::from_utf8(a).unwrap_or("");
        let [id, name, label, what] = activity_fields(text);
        writeln!(w, "plugin={id}")?;
        writeln!(w, "name={name}")?;
        writeln!(w, "label={label}")?;
        writeln!(w, "what={what}")?;
        writeln!(w, "same_thread={}", u8::from(mine))?;
    }
    Ok(())
}

/// What the previous run's crash marker says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrashMarker {
    /// The exception code, as written (`0xC0000005`).
    pub code: String,
    /// Its name ("access violation").
    pub kind: String,
    pub address: String,
    /// The module holding the faulting address (a full path), when one did.
    pub module: String,
    pub offset: String,
    pub thread: String,
    /// The plug-in last active on the faulting thread (or, when `same_thread` is false, on
    /// another one): its id (`vst3:…`, `clap:…`), name and label, and what it was doing.
    pub plugin: String,
    pub name: String,
    pub label: String,
    pub what: String,
    pub same_thread: bool,
}

impl CrashMarker {
    /// Parses a marker's text; `None` for an empty file or anything else.
    pub fn parse(text: &str) -> Option<CrashMarker> {
        let mut lines = text.lines();
        if lines.next()?.trim() != MAGIC {
            return None;
        }
        let mut m = CrashMarker::default();
        for line in lines {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim().to_string();
            match k.trim() {
                "code" => m.code = v,
                "kind" => m.kind = v,
                "address" => m.address = v,
                "module" => m.module = v,
                "offset" => m.offset = v,
                "thread" => m.thread = v,
                "plugin" => m.plugin = v,
                "name" => m.name = v,
                "label" => m.label = v,
                "what" => m.what = v,
                "same_thread" => m.same_thread = v == "1",
                _ => {}
            }
        }
        Some(m)
    }

    /// The plug-in to blame, when the crash happened on the thread it was last active on: its id
    /// and name.
    pub fn suspect(&self) -> Option<(&str, &str)> {
        (self.same_thread && !self.plugin.is_empty())
            .then_some((self.plugin.as_str(), if self.name.is_empty() { self.plugin.as_str() } else { self.name.as_str() }))
    }

    /// The faulting module's file name ("Scaler 3.vst3"), when known.
    pub fn module_name(&self) -> &str {
        file_name(&self.module)
    }

    /// One plain sentence for the next launch, ending with where the details are.
    pub fn summary(&self) -> String {
        let while_ = match self.suspect() {
            Some((_, name)) => match self.what.as_str() {
                "editor mouse click" => format!(" while {name}'s window was handling a click"),
                w if w.starts_with("editor") => format!(" while {name}'s window was open ({w})"),
                "process" => format!(" while {name} was processing audio"),
                "" => format!(" while {name} was in use"),
                w => format!(" while {name} was busy ({w})"),
            },
            None if !self.module.is_empty() => format!(" (the fault was in {})", self.module_name()),
            None => String::new(),
        };
        format!("FreeDAWm closed unexpectedly last time{while_}. Details are in the log.")
    }
}

/// Reads the marker at `path`: `None` when there is none or it is empty (a run that ended well).
pub fn read_marker(path: &Path) -> Option<CrashMarker> {
    CrashMarker::parse(&std::fs::read_to_string(path).ok()?)
}

/// Installs the crash handler (Windows): on an unhandled exception it appends a report to
/// `log_file` and writes the marker to `marker` (emptied now, after the caller has read the
/// previous run's). `Ok(false)` where there is no such handler (macOS, Linux: a signal handler is
/// not attempted).
pub fn install(log_file: &Path, marker: &Path) -> Result<bool, String> {
    crate::crash_ffi::install(log_file, marker)
}

/// Puts the crash handler back in front when something replaced it (plug-ins sometimes install
/// their own; theirs is kept and runs after ours). Cheap; call after loading plug-in code.
pub fn reassert() {
    crate::crash_ffi::reassert();
}

/// Whether the crash handler is installed in this process.
pub fn installed() -> bool {
    crate::crash_ffi::installed()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The slots are process-wide: tests that note take turns.
    static TURN: Mutex<()> = Mutex::new(());

    fn turn() -> std::sync::MutexGuard<'static, ()> {
        TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn report<'a>(activity: Option<(&'a [u8], bool)>, module: Option<(&'a str, usize)>) -> Report<'a> {
        Report { code: 0xC000_0005, address: 0x7FF8_1234_5678, access: Some((0, 0x10)), module, thread: "main", activity }
    }

    #[test]
    fn notes_are_kept_per_thread_and_read_most_recent_first() {
        let _t = turn();
        note_activity(&["vst3:AB", "Scaler 3", "Scaler 3 (Scaler Music 3.2.1, VST3)", "editor open"]);
        note_activity(&["vst3:AB", "Scaler 3", "Scaler 3 (Scaler Music 3.2.1, VST3)", "editor mouse click"]);
        std::thread::spawn(|| note_activity(&["clap:x", "Other", "Other (Me 1, CLAP)", "process"])).join().unwrap();
        let all = activities();
        let mine: Vec<&(bool, String)> = all.iter().filter(|(m, _)| *m).collect();
        assert_eq!(mine.len(), 1, "one slot per thread: {all:?}");
        assert_eq!(activity_fields(&mine[0].1), ["vst3:AB", "Scaler 3", "Scaler 3 (Scaler Music 3.2.1, VST3)", "editor mouse click"]);
        assert!(all.iter().any(|(m, t)| !m && t.ends_with("process")), "{all:?}");
    }

    #[test]
    fn a_long_note_is_cut_at_a_character_boundary() {
        let _t = turn();
        std::thread::spawn(|| {
            let long = "é".repeat(ACTIVITY_BYTES);
            note_activity(&["id", &long]);
            let all = activities();
            let (_, t) = all.iter().find(|(m, _)| *m).expect("mine");
            assert!(t.len() <= ACTIVITY_BYTES && t.starts_with("id\u{1F}é"), "{}", t.len());
            assert!(!t.contains('\u{FFFD}'), "no broken character");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn more_threads_than_slots_reuse_the_oldest() {
        let _t = turn();
        let hs: Vec<_> = (0..SLOTS + 4).map(|i| std::thread::spawn(move || note_activity(&["id", "n", "l", &format!("t{i}")]))).collect();
        for h in hs {
            h.join().unwrap();
        }
        assert!(activities().len() <= SLOTS);
    }

    #[test]
    fn the_report_and_marker_say_what_happened_and_parse_back() {
        let act = "vst3:AB\u{1F}Scaler 3\u{1F}Scaler 3 (Scaler Music 3.2.1, VST3)\u{1F}editor mouse click";
        let module = r"C:\Program Files\Common Files\VST3\Scaler Music\Scaler 3.vst3\Contents\x86_64-win\Scaler 3.vst3";
        let r = report(Some((act.as_bytes(), true)), Some((module, 0x7FF8_1230_0000)));
        let mut buf = [0u8; 2048];
        let mut w = Fixed::new(&mut buf);
        write_log(&mut w, &r).unwrap();
        let log = std::str::from_utf8(w.bytes()).unwrap();
        assert!(
            log.starts_with("FreeDAWm crashed: access violation (code 0xC0000005) at 0x00007FF812345678 in Scaler 3.vst3+0x45678 on thread main\n"),
            "{log}"
        );
        assert!(log.contains("the code was reading address 0x0000000000000010"), "{log}");
        assert!(log.contains("last plug-in activity on this thread: Scaler 3 (Scaler Music 3.2.1, VST3) — editor mouse click"), "{log}");
        let mut buf = [0u8; 2048];
        let mut w = Fixed::new(&mut buf);
        write_marker(&mut w, &r).unwrap();
        let m = CrashMarker::parse(std::str::from_utf8(w.bytes()).unwrap()).expect("parses");
        assert_eq!((m.code.as_str(), m.kind.as_str(), m.offset.as_str()), ("0xC0000005", "access violation", "0x45678"));
        assert_eq!(m.suspect(), Some(("vst3:AB", "Scaler 3")));
        assert_eq!(m.module_name(), "Scaler 3.vst3");
        assert_eq!(m.summary(), "FreeDAWm closed unexpectedly last time while Scaler 3's window was handling a click. Details are in the log.");
    }

    #[test]
    fn a_crash_on_another_thread_than_the_plugin_blames_no_plugin() {
        let act = "clap:x\u{1F}Other\u{1F}Other (Me 1, CLAP)\u{1F}process";
        let r = Report { access: None, ..report(Some((act.as_bytes(), false)), None) };
        let mut buf = [0u8; 1024];
        let mut w = Fixed::new(&mut buf);
        write_marker(&mut w, &r).unwrap();
        let m = CrashMarker::parse(std::str::from_utf8(w.bytes()).unwrap()).unwrap();
        assert_eq!(m.suspect(), None);
        assert_eq!(m.summary(), "FreeDAWm closed unexpectedly last time. Details are in the log.");
        let mut buf = [0u8; 1024];
        let mut w = Fixed::new(&mut buf);
        write_log(&mut w, &r).unwrap();
        let log = std::str::from_utf8(w.bytes()).unwrap();
        assert!(
            log.contains("faulting module: none known") && log.contains("on another thread (none on this one): Other (Me 1, CLAP) — process"),
            "{log}"
        );
        // A fault inside a module, nothing noted: the module is named.
        let m = CrashMarker { module: r"C:\x\Melodyne.vst3".into(), ..CrashMarker::default() };
        assert_eq!(m.summary(), "FreeDAWm closed unexpectedly last time (the fault was in Melodyne.vst3). Details are in the log.");
    }

    #[test]
    fn markers_of_a_clean_run_or_garbage_are_none() {
        assert_eq!(CrashMarker::parse(""), None);
        assert_eq!(CrashMarker::parse("hello\ncode=1"), None);
        let m = CrashMarker::parse("freedawm-crash 1\nwhat=process\nname=X\nplugin=clap:x\nsame_thread=1\njunk\n=\n").unwrap();
        assert_eq!(m.summary(), "FreeDAWm closed unexpectedly last time while X was processing audio. Details are in the log.");
        assert_eq!(read_marker(Path::new("/no/such/marker")), None);
        // A tiny buffer cuts the text, never panics.
        let mut buf = [0u8; 7];
        let mut w = Fixed::new(&mut buf);
        let _ = write_log(&mut w, &report(None, None));
        assert_eq!(w.bytes(), b"FreeDAW");
    }

    #[test]
    fn install_is_a_no_op_off_windows() {
        if !cfg!(windows) {
            let dir = std::env::temp_dir();
            assert_eq!(install(&dir.join("x.log"), &dir.join("x.marker")), Ok(false));
            reassert();
            assert!(!installed());
        }
    }
}
