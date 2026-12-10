//! The Windows crash handler's OS calls (see `crash`): an unhandled-exception filter that writes
//! a report without allocating, then hands the exception on. Elsewhere: nothing.

#[cfg(not(windows))]
pub(crate) fn install(_log_file: &std::path::Path, _marker: &std::path::Path) -> Result<bool, String> {
    Ok(false)
}

#[cfg(not(windows))]
pub(crate) fn reassert() {}

#[cfg(not(windows))]
pub(crate) fn installed() -> bool {
    false
}

#[cfg(windows)]
pub(crate) use win::{install, installed, reassert};

#[cfg(windows)]
mod win {
    use crate::crash::{Fixed, Report, each_activity, write_log, write_marker};
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use windows_sys::Win32::Foundation::{HMODULE, LocalFree};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, RtlCaptureStackBackTrace, SetUnhandledExceptionFilter,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadStackLimits, GetThreadDescription};

    /// The log file, opened for appending at install (the report must not open files).
    static LOG: OnceLock<File> = OnceLock::new();
    /// The marker file, opened (and emptied) at install.
    static MARKER: OnceLock<File> = OnceLock::new();
    /// The filter that was in place before ours (a plug-in's, say), as an address; 0: none.
    static PREVIOUS: AtomicUsize = AtomicUsize::new(0);
    /// Set while a report is being written: a second fault (in another thread, or in the report
    /// itself) goes straight on.
    static BUSY: AtomicBool = AtomicBool::new(false);

    type Filter = unsafe extern "system" fn(*const EXCEPTION_POINTERS) -> i32;

    fn ours() -> usize {
        filter as Filter as usize
    }

    pub(crate) fn install(log_file: &Path, marker: &Path) -> Result<bool, String> {
        let log = File::options().append(true).create(true).open(log_file).map_err(|e| format!("{}: {e}", log_file.display()))?;
        let m = File::create(marker).map_err(|e| format!("{}: {e}", marker.display()))?;
        let _ = LOG.set(log);
        let _ = MARKER.set(m);
        reassert();
        Ok(true)
    }

    pub(crate) fn installed() -> bool {
        LOG.get().is_some()
    }

    pub(crate) fn reassert() {
        if !installed() {
            return;
        }
        // SAFETY: `filter` is a function of this binary with the signature Windows expects; it
        // lives as long as the process.
        let before = unsafe { SetUnhandledExceptionFilter(Some(filter)) };
        if let Some(prev) = before {
            let p = prev as usize;
            if p != ours() {
                PREVIOUS.store(p, Ordering::Release);
            }
        }
    }

    /// Hands the exception to the filter that was there before ours, else to Windows.
    ///
    /// SAFETY contract: `info` is the pointer Windows gave our filter.
    unsafe fn pass_on(info: *const EXCEPTION_POINTERS) -> i32 {
        let p = PREVIOUS.load(Ordering::Acquire);
        if p == 0 || p == ours() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        // SAFETY: `p` was stored from a non-null `LPTOP_LEVEL_EXCEPTION_FILTER` Windows gave us,
        // so it is a function of that type (in a module that is never unloaded: plug-in binaries
        // stay mapped for the process's life).
        let prev: Filter = unsafe { std::mem::transmute::<usize, Filter>(p) };
        // SAFETY: the same exception information, handed on unchanged.
        unsafe { prev(info) }
    }

    /// UTF-16 to UTF-8 into `out` (lossy, cut when full); the bytes written.
    fn utf16_to(units: &[u16], out: &mut [u8]) -> usize {
        let mut w = Fixed::new(out);
        for c in char::decode_utf16(units.iter().copied()) {
            let _ = std::fmt::Write::write_char(&mut w, c.unwrap_or('\u{FFFD}'));
        }
        w.bytes().len()
    }

    /// How many return addresses the report lists (a runaway recursion shows its cycle well
    /// within these).
    const FRAMES: usize = 48;

    /// Appends how much of its stack the faulting thread had used and the calls that led to the
    /// fault, innermost first, each as module+offset (no symbols: the build's map resolves ours,
    /// and a plug-in's own frames name the plug-in). Allocates nothing.
    ///
    /// SAFETY contract: `info` is the pointer Windows gave our filter, or null.
    unsafe fn write_stack(mut log: &File, info: *const EXCEPTION_POINTERS) {
        let mut line = [0u8; 600];
        let (mut low, mut high) = (0usize, 0usize);
        // SAFETY: both are writable; the call only fills them in for the current thread.
        unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
        // SAFETY: as the contract says; the context record is valid for the call when present.
        let sp = unsafe { info.as_ref() }.and_then(|i| unsafe { i.ContextRecord.as_ref() }).map(stack_pointer).unwrap_or(0);
        if high > low && sp >= low && sp <= high {
            let mut w = Fixed::new(&mut line);
            let _ = std::fmt::Write::write_fmt(
                &mut w,
                format_args!("  stack: {} KB used of {} KB\n", high.saturating_sub(sp) / 1024, high.saturating_sub(low) / 1024),
            );
            let _ = log.write_all(w.bytes());
        }
        let mut frames = [std::ptr::null_mut::<core::ffi::c_void>(); FRAMES];
        // SAFETY: `frames` is writable for FRAMES entries; no hash is asked for.
        let n = usize::from(unsafe { RtlCaptureStackBackTrace(0, FRAMES as u32, frames.as_mut_ptr(), std::ptr::null_mut()) });
        let _ = log.write_all(b"  calls leading here, innermost first (the first few are the crash report itself):\n");
        let mut wide = [0u16; 520];
        let mut path = [0u8; 1040];
        for (i, f) in frames.iter().take(n).enumerate() {
            let addr = *f as usize;
            let mut module: HMODULE = std::ptr::null_mut();
            // SAFETY: as in `filter`: an address looked up without taking a reference.
            let found = unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    addr as *const u16,
                    &mut module,
                )
            } != 0;
            let mut len = 0;
            if found && !module.is_null() {
                // SAFETY: a module handle from the call above; `wide` is writable for its length.
                let got = unsafe { GetModuleFileNameW(module, wide.as_mut_ptr(), wide.len() as u32) } as usize;
                len = utf16_to(wide.get(..got.min(wide.len())).unwrap_or(&[]), &mut path);
            }
            let full = std::str::from_utf8(path.get(..len).unwrap_or(&[])).unwrap_or("");
            let name = full.rsplit(['\\', '/']).next().unwrap_or(full);
            let mut w = Fixed::new(&mut line);
            let _ = if name.is_empty() {
                std::fmt::Write::write_fmt(&mut w, format_args!("    {i:>2}  {addr:#018X}\n"))
            } else {
                std::fmt::Write::write_fmt(&mut w, format_args!("    {i:>2}  {name}+{:#X}\n", addr.wrapping_sub(module as usize)))
            };
            let _ = log.write_all(w.bytes());
        }
        let _ = log.sync_data();
    }

    #[cfg(target_arch = "x86_64")]
    fn stack_pointer(c: &windows_sys::Win32::System::Diagnostics::Debug::CONTEXT) -> usize {
        c.Rsp as usize
    }

    #[cfg(target_arch = "aarch64")]
    fn stack_pointer(c: &windows_sys::Win32::System::Diagnostics::Debug::CONTEXT) -> usize {
        c.Sp as usize
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    fn stack_pointer(_c: &windows_sys::Win32::System::Diagnostics::Debug::CONTEXT) -> usize {
        0
    }

    /// The unhandled-exception filter: writes the report and the marker, then lets the
    /// exception go on (the previous filter, else Windows Error Reporting). Allocates nothing
    /// until the thread's name, read last.
    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        if BUSY.swap(true, Ordering::AcqRel) {
            // SAFETY: Windows's pointer, handed on.
            return unsafe { pass_on(info) };
        }
        // SAFETY: Windows passes a valid EXCEPTION_POINTERS (or we treat null as "no record").
        let record = unsafe { info.as_ref() }.and_then(|i| {
            // SAFETY: as above, its record pointer is valid for the call.
            unsafe { i.ExceptionRecord.as_ref() }
        });
        let (code, address, access) = match record {
            Some(r) => {
                let code = r.ExceptionCode as u32;
                let access = (code == 0xC000_0005 && r.NumberParameters >= 2).then(|| (r.ExceptionInformation[0], r.ExceptionInformation[1]));
                (code, r.ExceptionAddress as usize, access)
            }
            None => (0, 0, None),
        };
        // The module holding the faulting address, and its base.
        let mut module: HMODULE = std::ptr::null_mut();
        // SAFETY: with FROM_ADDRESS the "name" is an address inside the module; UNCHANGED_REFCOUNT
        // takes no reference; `module` is writable.
        let found = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                address as *const u16,
                &mut module,
            )
        } != 0;
        let mut wide = [0u16; 1024];
        let mut path = [0u8; 2048];
        let mut path_len = 0;
        if found && !module.is_null() {
            // SAFETY: a module handle from the call above; `wide` is writable for its length.
            let n = unsafe { GetModuleFileNameW(module, wide.as_mut_ptr(), wide.len() as u32) } as usize;
            path_len = utf16_to(wide.get(..n.min(wide.len())).unwrap_or(&[]), &mut path);
        }
        let path_str = std::str::from_utf8(path.get(..path_len).unwrap_or(&[])).unwrap_or("");
        let module_info = (found && !module.is_null() && !path_str.is_empty()).then_some((path_str, module as usize));
        // The faulting thread's last plug-in activity, else the most recent one.
        let mut act = [0u8; crate::crash::ACTIVITY_BYTES];
        let mut act_len = 0;
        let mut act_mine = false;
        each_activity(|mine, bytes| {
            if (act_len == 0 || (mine && !act_mine))
                && let Some(dst) = act.get_mut(..bytes.len())
            {
                dst.copy_from_slice(bytes);
                act_len = bytes.len();
                act_mine = mine;
            }
        });
        let activity = (act_len > 0).then(|| (act.get(..act_len).unwrap_or(&[]), act_mine));
        // First without the thread's name (reading it may allocate in a damaged heap).
        let mut text = [0u8; 4096];
        let mut w = Fixed::new(&mut text);
        let _ = write_log(&mut w, &Report { code, address, access, module: module_info, thread: "(reading its name)", activity });
        if let Some(mut log) = LOG.get() {
            let _ = log.write_all(w.bytes());
            let _ = log.sync_data();
        }
        let mut name_buf = [0u8; 256];
        let mut name_len = 0;
        let mut desc: windows_sys::core::PWSTR = std::ptr::null_mut();
        // SAFETY: the current thread's pseudo handle; `desc` receives a LocalAlloc'd string we free.
        if unsafe { GetThreadDescription(GetCurrentThread(), &mut desc) } >= 0 && !desc.is_null() {
            let mut n = 0usize;
            // SAFETY: a NUL-terminated wide string from Windows; read up to its terminator (capped).
            while n < 256 && unsafe { *desc.add(n) } != 0 {
                n += 1;
            }
            // SAFETY: `n` units were just read from it.
            let units = unsafe { std::slice::from_raw_parts(desc, n) };
            name_len = utf16_to(units, &mut name_buf);
            // SAFETY: the string Windows allocated for us, freed once.
            unsafe { LocalFree(desc.cast()) };
        }
        let name = std::str::from_utf8(name_buf.get(..name_len).unwrap_or(&[])).unwrap_or("");
        let thread = if name.is_empty() { "(unnamed)" } else { name };
        if let Some(mut log) = LOG.get() {
            let mut line = [0u8; 400];
            let mut w = Fixed::new(&mut line);
            let _ = std::fmt::Write::write_fmt(&mut w, format_args!("  the faulting thread is \"{thread}\"; Windows ends FreeDAWm now\n"));
            let _ = log.write_all(w.bytes());
            let _ = log.sync_data();
        }
        if let Some(mut m) = MARKER.get() {
            let mut text = [0u8; 4096];
            let mut w = Fixed::new(&mut text);
            let _ = write_marker(&mut w, &Report { code, address, access, module: module_info, thread, activity });
            let _ = m.write_all(w.bytes());
            let _ = m.sync_data();
        }
        // Last, after the report and the marker are safely written: on a stack overflow there
        // is little stack left for this.
        if let Some(log) = LOG.get() {
            // SAFETY: Windows's pointer (null handled inside); only read.
            unsafe { write_stack(log, info) };
        }
        // SAFETY: Windows's pointer, handed on.
        unsafe { pass_on(info) }
    }
}
