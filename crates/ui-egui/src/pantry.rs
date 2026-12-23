//! Pantry - Multisampler's editor: drawn in `soundcraft_editors::pantry` against an
//! `InstrumentHost` (the app here, see [`crate::instrument_host`]).

pub use soundcraft_editors::pantry::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SoundApp;
    use soundcraft_model::TrackId;

    #[test]
    fn the_head_kept_in_memory_is_the_engines() {
        assert_eq!(SAMPLER_HEAD, soundcraft_engine::spill::SAMPLER_HEAD);
    }

    #[test]
    fn an_instrument_goes_to_the_library_and_comes_back_in_another_track() {
        use serde_json::json;
        let dir = std::env::temp_dir().join(format!("sc-pantry-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = soundcraft_engine::Engine::default();
        let new = |e: &mut soundcraft_engine::Engine, plugin: &str| {
            e.execute("track.new", &json!({"kind": "instrument", "instrument": plugin})).unwrap()["tracks"][0].as_u64().unwrap()
        };
        let synth = new(&mut e, "subtractive_synth");
        let other = new(&mut e, PANTRY);
        let mut app = SoundApp::new(e, None, crate::Services::default());
        app.dialogs.dirs = crate::user_files::UserDirs::under(&dir);
        let made = app
            .run_sync("track.capture_multisample", json!({"track": synth, "low": 60, "high": 63, "step": 3, "layers": 2, "hold": 0.2, "tail": 0.4}))
            .unwrap();
        // What Save… sends: a file in the Library's Pantry folder.
        let file = app.dialogs.dirs.pantry.clone().unwrap().join("Grand.sfz");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        app.run("mix.multisample_save", json!({"track": made["track"], "path": file.to_string_lossy()})).unwrap();
        assert!(app.ui.status.starts_with("Saved Grand to the Library: 4 samples"), "{}", app.ui.status);
        // Load… lists it, and loading it fills the other track's shelves.
        let saved = crate::user_files::pantry(&app.dialogs.dirs);
        assert_eq!(saved.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Grand"]);
        app.run("mix.multisample_load", json!({"track": other, "path": saved[0].path.to_string_lossy()})).unwrap();
        assert_eq!(app.ui.status, "Loaded 4 samples of 2 notes");
        let ins = app.engine.session().track(TrackId(other)).and_then(|t| t.instrument.clone()).unwrap();
        assert_eq!(shelves(&ins).keys().copied().collect::<Vec<_>>(), [60, 63]);
        // The saved samples as loose files import by their names.
        app.run("mix.multisample_clear", json!({"track": other})).unwrap();
        app.run("mix.multisample_import", json!({"track": other, "folder": file.with_extension("").to_string_lossy()})).unwrap();
        assert_eq!(app.ui.status, "Imported 4 samples of 2 notes");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
