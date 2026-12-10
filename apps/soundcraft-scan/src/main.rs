//! `freedawm-scan --format vst3|clap --out <results file> <bundle>...`: loads each bundle in
//! this process, in order, and reports its plugins (or why it would not load) to the results file
//! one JSON line at a time, then a `done` line. The app runs it over a few bundles per process
//! (`soundcraft-plugin-scan`): a plugin that crashes or hangs here only costs this process.

use soundcraft_plugin_scan::{ResultWriter, parse_helper_args};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args = match parse_helper_args(std::env::args_os().skip(1)) {
        Ok(a) => a,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::from(2);
        }
    };
    match scan(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("freedawm-scan: {}: {e}", args.out.display());
            ExitCode::FAILURE
        }
    }
}

fn scan(args: &soundcraft_plugin_scan::HelperArgs) -> std::io::Result<()> {
    // No crash dialog may wait for a click: the app stops a helper that goes quiet.
    soundcraft_vst3_host::quiet_crash_dialogs();
    // As on the app's main thread, where plug-ins are loaded and used.
    soundcraft_vst3_host::init_com_like_the_app();
    let out = std::sync::Arc::new(std::sync::Mutex::new(ResultWriter::create(&args.out)?));
    // Each step the hosts take with a plug-in is reported as it starts: a plug-in that crashes
    // this process is reported with the step it crashed in.
    let stages = std::sync::Arc::clone(&out);
    soundcraft_plugin_scan::crumbs::set_stage_sink(Some(Box::new(move |what| {
        if let Ok(mut w) = stages.try_lock() {
            let _ = w.stage(what);
        }
    })));
    // The writer is only locked to write: the steps come in while a bundle loads.
    let writer = || out.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for b in &args.bundles {
        if args.format == "clap" {
            let r = soundcraft_clap_host::load_bundle(b).map_err(|e| e.to_string());
            writer().bundle(b, r)?;
        } else {
            let r = soundcraft_vst3_host::load_bundle(b).map_err(|e| e.to_string());
            writer().bundle(b, r)?;
        }
    }
    soundcraft_plugin_scan::crumbs::set_stage_sink(None);
    writer().done()
}
