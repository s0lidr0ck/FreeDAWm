//! File › Import › Pro Tools Session…: the menu item next to AAF, found by Search, asks for the
//! file, and the import's summary shows in the status line with the full report in the Notes tab.

use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp, menus};

const ITEM: &str = "File > Import > Pro Tools Session...";

#[test]
fn the_import_menu_offers_pro_tools_sessions_beside_aaf() {
    let extra = menus::ui_aliases();
    fn walk(nodes: &[menus::MenuNode], out: &mut Vec<String>) {
        for n in nodes {
            out.push(n.path.clone());
            walk(&n.children, out);
        }
    }
    let mut paths = Vec::new();
    walk(&menus::tree(), &mut paths);
    let at = paths.iter().position(|p| p == ITEM).unwrap_or_else(|| panic!("{ITEM} not in the menus"));
    assert_eq!(paths.get(at - 1).map(String::as_str), Some("File > Import > AAF..."), "it sits after AAF");
    assert_eq!(menus::command_for_path(ITEM, &extra).as_deref(), Some("file.import_ptx"));
    // Search finds it by "pro tools" and by "ptx"-free words of its label.
    let hits = menus::search_hits("pro tools session", &extra);
    assert!(hits.iter().any(|h| h.2 == "file.import_ptx"), "{hits:?}");
}

#[test]
fn choosing_it_asks_for_the_file_then_imports_and_reports() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    // The menu item opens the path prompt for its file.
    assert!(app.dialogs.open_for_command(&app.engine, "file.import_ptx"));
    match &app.dialogs.open {
        Some(Dialog::PathPrompt { cmd, key, .. }) => assert_eq!((cmd.as_str(), key.as_str()), ("file.import_ptx", "path")),
        _ => panic!("no path prompt"),
    }
    app.dialogs.open = None;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ptx/tests/fixtures/CR_min.ptx");
    // From the menu it opens behind the progress window, as Open and DAWproject do.
    let mut behind = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    behind.run("file.import_ptx", json!({"path": path.to_string_lossy()})).unwrap();
    assert!(behind.ui.status.starts_with("Opening CR_min"), "{}", behind.ui.status);
    // Run through: a new session named after the file, the summary in the status line.
    let v = app.run_sync("file.import_ptx", json!({"path": path.to_string_lossy()})).unwrap();
    assert!(app.ui.status.starts_with("Pro Tools CR_min.ptx: 4 tracks, 3 clips, 2 markers"), "{}", app.ui.status);
    assert_eq!(v["clips"], 3);
    let s = app.engine.session();
    assert_eq!(s.name, "CR_min");
    assert!(s.tracks.iter().any(|t| t.name == "Au_Lead"));
    assert!(s.notes.iter().any(|n| n.text.contains("Not carried: \"Au_Lead\": the automation of EQ3 7-Band")));
    // A file that is not a session says so in the status line and changes nothing.
    let n = app.engine.session().tracks.len();
    assert!(app.run_sync("file.import_ptx", json!({"path": env!("CARGO_MANIFEST_DIR").to_string() + "/Cargo.toml"})).is_err());
    assert!(!app.ui.status.is_empty());
    assert_eq!(app.engine.session().tracks.len(), n);
}

const INTO: &str = "File > Import > Pro Tools Session into Current Session...";

#[test]
fn importing_into_the_open_session_sits_next_to_it_and_is_greyed_with_a_reason_when_empty() {
    let extra = menus::ui_aliases();
    fn walk(nodes: &[menus::MenuNode], out: &mut Vec<String>) {
        for n in nodes {
            out.push(n.path.clone());
            walk(&n.children, out);
        }
    }
    let mut paths = Vec::new();
    walk(&menus::tree(), &mut paths);
    let at = paths.iter().position(|p| p == INTO).unwrap_or_else(|| panic!("{INTO} not in the menus"));
    assert_eq!(paths.get(at - 1).map(String::as_str), Some(ITEM), "it sits after the new-session import");
    assert_eq!(menus::command_for_path(INTO, &extra).as_deref(), Some("file.import_ptx_into"));

    // An empty session: greyed out, saying why.
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let why = menus::availability(&app, "file.import_ptx_into");
    assert!(matches!(&why, Err(w) if w.contains("no tracks yet")), "{why:?}");
    assert!(menus::availability(&app, "file.import_ptx").is_ok());

    // With a track: offered, it asks for the file, adds the Pro Tools tracks below and says so.
    app.run("track.new", json!({"kind": "audio", "name": "Vox"})).unwrap();
    assert!(menus::availability(&app, "file.import_ptx_into").is_ok());
    assert!(app.dialogs.open_for_command(&app.engine, "file.import_ptx_into"));
    match &app.dialogs.open {
        Some(Dialog::PathPrompt { cmd, key, .. }) => assert_eq!((cmd.as_str(), key.as_str()), ("file.import_ptx_into", "path")),
        _ => panic!("no path prompt"),
    }
    app.dialogs.open = None;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ptx/tests/fixtures/CR_min.ptx");
    app.run("file.import_ptx_into", json!({"path": path.to_string_lossy()})).unwrap();
    assert!(app.ui.status.starts_with("Pro Tools CR_min.ptx: 3 tracks, 3 clips, 2 markers"), "{}", app.ui.status);
    let names: Vec<&str> = app.engine.session().tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names.first(), Some(&"Vox"), "{names:?}");
    assert!(names.contains(&"Au_Lead"), "{names:?}");
    app.run("edit.undo", json!({})).unwrap();
    let names: Vec<&str> = app.engine.session().tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Vox"]);
}

#[test]
fn the_file_dialog_lists_the_files_each_import_reads() {
    use soundcraft_ui_egui::dialogs::open_filter;
    let lists = |purpose: &str, ext: &str| open_filter(purpose, &[]).1.iter().any(|x| x == ext);
    // AAF import lists AAF files (it used to fall through to the audio files).
    assert_eq!(open_filter("file.import_aaf", &[]).0, "AAF");
    assert!(lists("file.import_aaf", "aaf") && !lists("file.import_aaf", "wav"));
    // Both Pro Tools imports list .ptx.
    for id in ["file.import_ptx", "file.import_ptx_into"] {
        assert!(lists(id, "ptx") && !lists(id, "wav"), "{id}");
    }
    assert!(lists("file.import_musicxml", "musicxml") && lists("file.import_musicxml", "xml"));
    assert!(lists("file.import_clip_groups", "scgrp"));
    assert!(lists("file.import_dawproject", "dawproject"));
    assert!(lists("session.open", "fdawm"));
    // Import › Session Data lists session files (both extensions), not bundles or audio.
    assert_eq!(open_filter("file.import_session_data", &[]).1, ["fdawm", "scraft"]);
    // Import › Video lists the movies the reader opens (MP4 and QuickTime), not audio files.
    assert_eq!(open_filter("file.import_video", &[]).1, ["mp4", "m4v", "mov"]);
    // Audio import, and anything without a list of its own, lists the audio files.
    assert!(lists("file.import_audio", "wav") && lists("file.import_audio", "flac"));
    assert_eq!(open_filter("something.else", &["txt"]), ("Files", vec!["txt".to_string()]));
}
