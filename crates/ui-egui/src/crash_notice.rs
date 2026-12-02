//! After a native crash (see `soundcraft_sysmem::crash`): what the next launch says about it, Help
//! › Open Log Folder, the plug-in browser's "crashed last time" mark, and, when the user asks
//! for it, sessions opened without the plug-in that was busy when it happened.
//!
//! Nothing is disabled on its own: the plug-in stays listed and usable. Only when the user picks
//! "Open Sessions Without …" in the notice are that plug-in's tracks made inactive in the
//! sessions they open or recover in this run (Track › Make Inactive frees a track's plug-ins; the
//! user makes them active again the same way once they want it back).

use crate::SoundApp;
use crate::theme::bold;
use egui::{Align2, vec2};
use serde_json::{Value, json};
use soundcraft_model::Session;

/// The plug-in the previous run's crash is attributed to (its id and name), when it is.
pub fn crashed_last_time(app: &SoundApp) -> Option<(String, String)> {
    app.services.crash.as_ref()?.suspect().map(|(id, name)| (id.to_string(), name.to_string()))
}

/// What the browser's mark says when hovered.
pub fn crashed_hover(name: &str) -> String {
    format!(
        "FreeDAWm closed unexpectedly last time while {name} was in use. It is not disabled; if it happens again, send the log (Help › Open Log Folder)."
    )
}

/// Help › Open Log Folder: the folder of `freedawm.log` in the file manager.
pub fn open_log_folder(app: &mut SoundApp) -> Result<Value, String> {
    let dir = app.services.log_dir.clone().ok_or_else(|| "This run keeps no log file".to_string())?;
    open_folder(&dir)?;
    Ok(json!({"opened": dir.display().to_string()}))
}

/// Whether Help › Open Log Folder can run, with the reason when not.
pub fn log_folder_available(app: &SoundApp) -> Result<(), String> {
    if app.services.log_dir.is_some() { Ok(()) } else { Err("This run keeps no log file (no settings folder)".into()) }
}

fn open_folder(dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program).arg(dir).spawn().map(|_| ()).map_err(|e| format!("{program}: {e}"))
}

/// Makes the tracks that use a quarantined plug-in (as insert or instrument) inactive in a
/// session being opened, before any of its plug-ins is made. Returns the names of the tracks.
pub fn quarantine(session: &mut Session, plugins: &[(String, String)]) -> Vec<String> {
    let mut hit = Vec::new();
    if plugins.is_empty() {
        return hit;
    }
    let held = |id: &str| plugins.iter().any(|(p, _)| p == id);
    for t in session.tracks.iter_mut().filter(|t| !t.inactive) {
        let uses = t.mixer.inserts.iter().any(|i| held(&i.plugin)) || t.instrument.as_ref().is_some_and(|i| held(&i.plugin));
        if uses {
            t.inactive = true;
            hit.push(t.name.clone());
        }
    }
    hit
}

/// The status line after [`quarantine`] made `tracks` inactive.
pub fn quarantine_status(app: &SoundApp, tracks: &[String]) -> Option<String> {
    let (_, name) = app.quarantine.first()?;
    (!tracks.is_empty()).then(|| {
        format!(
            "{} track(s) using {name} were made inactive because it crashed FreeDAWm last time ({}). Make them active again with Track › Make Inactive.",
            tracks.len(),
            tracks.join(", ")
        )
    })
}

/// The notice the launch after a crash shows, until dismissed.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    if !app.crash_notice_open {
        return;
    }
    let Some(marker) = app.services.crash.clone() else {
        app.crash_notice_open = false;
        return;
    };
    let suspect = crashed_last_time(app);
    let mut open = true;
    let mut dismiss = false;
    egui::Window::new(egui::RichText::new("FreeDAWm Closed Unexpectedly").font(bold(13.0)))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -140.0))
        .show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(marker.summary());
            if !marker.code.is_empty() {
                let at = if marker.module.is_empty() { String::new() } else { format!(" in {}", marker.module_name()) };
                ui.label(egui::RichText::new(format!("{} ({}){at}", marker.kind, marker.code)).small());
            }
            ui.add_space(4.0);
            ui.label(egui::RichText::new("To report it, send freedawm.1.log from the log folder (the log of the run that closed).").small());
            ui.separator();
            ui.horizontal(|ui| {
                let can = log_folder_available(app);
                let b = ui.add_enabled(can.is_ok(), egui::Button::new("Open Log Folder"));
                let b = match &can {
                    Ok(()) => b,
                    Err(why) => b.on_disabled_hover_text(why.as_str()),
                };
                if b.clicked()
                    && let Err(e) = open_log_folder(app)
                {
                    app.ui.status = e;
                }
                if let Some((id, name)) = &suspect {
                    let on = app.quarantine.iter().any(|(p, _)| p == id);
                    let label = format!("Open Sessions Without {name}");
                    let tip = format!(
                        "Sessions you open or recover from now on (until FreeDAWm quits) have {name}'s tracks made inactive, so it is not loaded. Nothing else changes; make them active again with Track › Make Inactive."
                    );
                    if ui.selectable_label(on, label).on_hover_text(tip).clicked() {
                        if on {
                            app.quarantine.retain(|(p, _)| p != id);
                        } else {
                            app.quarantine.push((id.clone(), name.clone()));
                        }
                    }
                }
                if ui.button("Dismiss").clicked() {
                    dismiss = true;
                }
            });
        });
    if !open || dismiss {
        app.crash_notice_open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarantine_makes_only_the_tracks_using_the_plugin_inactive() {
        let mut s = Session::default();
        use soundcraft_model::{ChannelFormat, Insert, Track, TrackId, TrackKind};
        let mut a = Track::new(TrackId(1), "Chords", TrackKind::Instrument, ChannelFormat::Stereo, [1, 2, 3]);
        a.instrument = Some(Insert::new("vst3:AB"));
        let mut b = Track::new(TrackId(2), "Vox", TrackKind::Audio, ChannelFormat::Mono, [1, 2, 3]);
        b.mixer.inserts.push(Insert::new("eq_7band"));
        s.tracks = vec![a, b];
        assert!(quarantine(&mut s, &[]).is_empty());
        assert_eq!(quarantine(&mut s, &[("vst3:AB".into(), "Scaler 3".into())]), vec!["Chords".to_string()]);
        assert!(s.tracks[0].inactive && !s.tracks[1].inactive);
        assert!(quarantine(&mut s, &[("vst3:AB".into(), "Scaler 3".into())]).is_empty(), "already inactive");
    }
}
