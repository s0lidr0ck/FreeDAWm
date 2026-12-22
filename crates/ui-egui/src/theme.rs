//! Design tokens. Colours were chosen by eye to give a dark, studio-style look; they are ours.

pub use soundcraft_editors::theme::*;
#[cfg(test)]
use std::sync::atomic::Ordering;

use egui::Color32;

/// A track's header and lane backgrounds in the Edit window, tinted with its colour by `tint` (0..1).
pub fn track_backgrounds(color: [u8; 3], selected: bool, tint: f32) -> (Color32, Color32) {
    track_backgrounds_with(&Tokens::current(), color, selected, tint)
}

/// [`track_backgrounds`] with the palette `t`. The header is darkened (dark theme) or lightened
/// (light theme) only as far as its text needs: the name and the dimmer labels keep at least
/// [`crate::strip_tint::MIN_CONTRAST`] on it whatever the track's colour (a pale yellow in the
/// dark theme, a dark custom colour in the light one).
pub fn track_backgrounds_with(t: &Tokens, color: [u8; 3], selected: bool, tint: f32) -> (Color32, Color32) {
    let k = if tint.is_finite() { tint.clamp(0.0, 1.0) } else { 0.0 };
    if k <= 0.0 {
        return if selected { (t.header_selected, t.playlist_alt) } else { (t.track_header, t.playlist_bg) };
    }
    let c = rgb(color);
    let header = t.track_header.lerp_to_gamma(c, k * 0.55);
    let header = if selected { crate::widgets::shade(header, 0.1) } else { header };
    let header = crate::strip_tint::readable(t, header, &[t.text, t.text_dim], 0.0);
    let lane = if selected { t.playlist_alt } else { t.playlist_bg }.lerp_to_gamma(c, k * 0.2);
    (header, lane)
}

/// The text colour for a clip's name on its name bar of colour `bar`: near-black as always, or
/// near-white on a bar too dark for it (below 3.5:1, where white reads better: the Dark palette
/// row and dark custom colours). Every palette colour but the Dark row keeps dark text.
pub fn clip_name_ink(bar: Color32) -> Color32 {
    let dark = Color32::from_rgb(12, 12, 12);
    let light = Color32::from_rgb(245, 245, 245);
    let (kd, kl) = (crate::strip_tint::contrast(dark, bar), crate::strip_tint::contrast(light, bar));
    if kd >= 3.5 || kd >= kl { dark } else { light }
}

/// Track colours tinted for clip bodies.
pub fn clip_colors(rgb: [u8; 3], selected: bool) -> (Color32, Color32, Color32) {
    let [r, g, b] = rgb;
    let shade = |k: f32| Color32::from_rgb((f32::from(r) * k) as u8, (f32::from(g) * k) as u8, (f32::from(b) * k) as u8);
    let tint = |k: f32| {
        let t = |c: u8| (f32::from(c) + (255.0 - f32::from(c)) * k) as u8;
        Color32::from_rgb(t(r), t(g), t(b))
    };
    let bar = shade(0.9);
    if is_light() {
        // A paler body and a waveform in a deep shade of the clip's own colour.
        return if selected { (tint(0.2), bar, shade(0.22)) } else { (tint(0.45), bar, shade(0.32)) };
    }
    // A dark body and a light waveform in the clip's own colour; selection inverts them.
    if selected { (shade(0.7), bar, Color32::from_rgb(16, 16, 18)) } else { (shade(0.34), bar, tint(0.35)) }
}

/// The Station accent of a FireStation engine, as given (ARGB → opaque colour): its
/// `EngineUi::accent`, as Station gives it its tile (`Station/Source/Rig/ModuleRegistry.cpp`).
/// The one place they are kept is the UI (the DSP ports carry none).
pub fn station_accent(plugin: &str) -> Option<Color32> {
    crate::engine_ui::engine_ui(plugin).map(|u| {
        let [_, r, g, b] = u.accent.to_be_bytes();
        Color32::from_rgb(r, g, b)
    })
}

/// A module's accent on screen: its engine's Station colour (deepened on the light palette so it
/// reads on pale tiles), else the theme accent.
pub fn module_accent(plugin: &str) -> Color32 {
    match station_accent(plugin) {
        Some(c) if is_light() => c.lerp_to_gamma(Color32::BLACK, 0.38),
        Some(c) => c,
        None => Tokens::current().accent,
    }
}

/// A module's accent on screen as its engine's current model wears it (`EngineUi::model_accent`:
/// Amp's follows the amp in use, Station's `kAmpModels`); any other module's is [`module_accent`].
pub fn module_accent_for(ins: &soundcraft_model::Insert) -> Color32 {
    let model = crate::engine_ui::engine_ui(&ins.plugin).and_then(|u| u.model_accent).and_then(|f| f(ins));
    match model {
        Some(argb) => {
            let [_, r, g, b] = argb.to_be_bytes();
            let c = Color32::from_rgb(r, g, b);
            if is_light() { c.lerp_to_gamma(Color32::BLACK, 0.38) } else { c }
        }
        None => module_accent(&ins.plugin),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Services, SoundApp, UiState};
    use serde_json::json;

    #[test]
    fn module_chain_colours_are_valid_premultiplied() {
        // A channel above alpha adds light instead of blending (it shows as a glow).
        for t in [Tokens::DARK, Tokens::LIGHT] {
            for c in [t.module_tile_bg, t.module_tile_border, t.graph_bg, t.graph_grid, t.graph_line, t.graph_fill, t.gr_color] {
                let [r, g, b, a] = c.to_array();
                assert!(r <= a && g <= a && b <= a, "{c:?}");
            }
        }
    }

    #[test]
    fn test_palette_lock_is_reentrant_and_excludes_other_threads() {
        // Regression for the parallel-run flakes: the process-wide palette must be owned for a
        // whole test, re-entrant on the owning thread (so `SoundApp::new` can take it too), and
        // exclusive against other threads (so a frame cannot flip it mid-test).
        let outer = lock_test_palette();
        let inner = lock_test_palette();
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _held = lock_test_palette();
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(std::time::Duration::from_millis(100)).is_err(), "another thread must wait for the palette lock");
        drop(inner);
        drop(outer);
        drop(app);
        // Other tests compete for the lock too, and some hold it for seconds: allow for a queue.
        assert!(rx.recv_timeout(std::time::Duration::from_secs(120)).is_ok(), "the palette lock must be released when every holder drops it");
    }

    #[test]
    fn dark_is_the_default() {
        assert_eq!(ThemeMode::default(), ThemeMode::Dark);
        assert_eq!(UiState::default().theme, ThemeMode::Dark);
        // Prefs saved before the setting existed load as Dark.
        let old: UiState = serde_json::from_value(json!({"show_tracks_list": true})).unwrap_or_default();
        assert_eq!(old.theme, ThemeMode::Dark);
    }

    #[test]
    fn prefs_saved_before_track_tint_get_the_default() {
        let ui: UiState = serde_json::from_value(json!({"theme": "light"})).unwrap();
        assert!((ui.track_tint - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn modes_round_trip_through_prefs() {
        for mode in ThemeMode::ALL {
            assert_eq!(ThemeMode::parse(mode.id()), Some(mode));
            let ui = UiState { theme: mode, ..UiState::default() };
            let back: UiState = serde_json::from_value(serde_json::to_value(&ui).unwrap_or_default()).unwrap_or_default();
            assert_eq!(back.theme, mode);
        }
        assert_eq!(ThemeMode::parse(" Light "), Some(ThemeMode::Light));
        assert_eq!(ThemeMode::parse("sepia"), None);
    }

    #[test]
    fn theme_command_sets_and_reports_the_mode() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert_eq!(app.run("ui.theme", json!({})), Ok(json!({"mode": "dark"})));
        assert_eq!(app.run("ui.theme", json!({"mode": "light"})), Ok(json!({"mode": "light"})));
        assert_eq!(app.ui.theme, ThemeMode::Light);
        assert!(app.run("ui.theme", json!({"mode": "sepia"})).is_err());
        assert_eq!(app.ui.theme, ThemeMode::Light);
        assert_eq!(app.run("ui.theme", json!({"mode": "system"})), Ok(json!({"mode": "system"})));
        assert!(crate::menus::UI_COMMANDS.iter().any(|c| c.0 == "ui.theme"));
    }

    #[test]
    fn application_frames_follow_system_appearance_and_preserve_manual_palettes() {
        // Mixer rendering tests also change the process-wide custom-painted palette.
        let _palette = lock_test_palette();
        fn frame(app: &mut SoundApp, ctx: &egui::Context, system_theme: Option<egui::Theme>, light: bool) {
            let mode = app.ui.theme;
            let colors = |app: &SoundApp| {
                app.engine
                    .session()
                    .tracks
                    .iter()
                    .map(|track| {
                        (track.color, track.playlists.iter().flat_map(|playlist| &playlist.clips).map(|clip| clip.color).collect::<Vec<_>>())
                    })
                    .collect::<Vec<_>>()
            };
            let before = colors(app);
            let mut output = ctx.run_ui(egui::RawInput { system_theme, ..Default::default() }, |ui| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                let tokens = if light { Tokens::LIGHT } else { Tokens::DARK };
                assert_eq!(is_light(), light, "custom palette for {mode:?} with {system_theme:?}");
                assert_eq!(Tokens::current().panel_bg, tokens.panel_bg);
                assert_eq!(ctx.options(|options| options.theme_preference), egui::ThemePreference::System);
                for theme in [egui::Theme::Light, egui::Theme::Dark] {
                    let style = ctx.style_of(theme);
                    assert_eq!(style.visuals.dark_mode, !light);
                    assert_eq!(style.visuals.panel_fill, tokens.panel_bg);
                    assert_eq!(style.visuals.widgets.inactive.bg_fill, tokens.button);
                    assert_eq!(style.visuals.widgets.inactive.fg_stroke.color, tokens.text);
                    assert_eq!(style.spacing.button_padding, egui::vec2(6.0, 2.0));
                }
                app.ui(ui);
                assert_eq!(ui.visuals().panel_fill, tokens.panel_bg);
                assert_eq!(ui.visuals().widgets.inactive.bg_fill, tokens.button);
            });
            output.textures_delta.clear();
            assert_eq!(app.ui.theme, mode);
            assert_eq!(serde_json::to_value(&app.ui).unwrap()["theme"], mode.id());
            assert_eq!(colors(app), before, "appearance must preserve track and clip colors");
        }

        let appearances = [Some(egui::Theme::Light), Some(egui::Theme::Dark), Some(egui::Theme::Light), None];
        for initial in [Some(egui::Theme::Light), Some(egui::Theme::Dark), None] {
            let ctx = egui::Context::default();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            app.ui = serde_json::from_value(json!({"theme": "system"})).unwrap();
            frame(&mut app, &ctx, initial, initial == Some(egui::Theme::Light));
        }

        let ctx = egui::Context::default();
        let mut engine = soundcraft_engine::demo::demo_engine();
        let track = engine.session_mut().tracks.first_mut().unwrap();
        track.color = [19, 83, 147];
        track.playlists.iter_mut().flat_map(|playlist| &mut playlist.clips).next().unwrap().color = Some([211, 57, 99]);
        let mut app = SoundApp::new(engine, None, Services::default());
        for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            app.run("ui.theme", json!({"mode": mode.id()})).unwrap();
            for appearance in appearances {
                let light = mode == ThemeMode::Light || (mode == ThemeMode::System && appearance == Some(egui::Theme::Light));
                frame(&mut app, &ctx, appearance, light);
            }
            if mode != ThemeMode::System {
                let latest = if mode == ThemeMode::Light { egui::Theme::Dark } else { egui::Theme::Light };
                frame(&mut app, &ctx, Some(latest), mode == ThemeMode::Light);
                app.run("ui.theme", json!({"mode": "system"})).unwrap();
                // Resolve the current context immediately, without another OS appearance event.
                app.logic(&ctx);
                assert_eq!(is_light(), latest == egui::Theme::Light);
                assert_eq!(ctx.global_style().visuals.dark_mode, latest != egui::Theme::Light);
                frame(&mut app, &ctx, Some(latest), latest == egui::Theme::Light);
            }
        }
    }

    #[test]
    fn engines_wear_their_station_accent() {
        let _palette = lock_test_palette();
        assert_eq!(station_accent("fs_comp"), Some(Color32::from_rgb(0x79, 0xD2, 0xBE)));
        assert_eq!(station_accent("fs_cleanq"), Some(Color32::from_rgb(0x5E, 0xD1, 0xFF)));
        assert_eq!(station_accent("fs_sat"), Some(Color32::from_rgb(0xF0, 0x8C, 0xA8)));
        assert_eq!(station_accent("fs_vint"), Some(Color32::from_rgb(0xD9, 0xB2, 0x6A)));
        assert_eq!(station_accent("fs_dist"), Some(Color32::from_rgb(0xFF, 0x7A, 0x2F)));
        assert_eq!(station_accent("compressor"), None);
        // Every FireStation plugin has one.
        for p in soundcraft_dsp::plugins().iter().filter(|p| p.category == soundcraft_dsp::Category::FireStation) {
            assert!(station_accent(p.id).is_some(), "{}", p.id);
        }
        // One entry per engine, each a registered plugin (a FireStation engine, or a built-in
        // with an editor of its own: Rez, Lull, Sprawl): a single source of truth.
        let uis = crate::engine_ui::engine_uis();
        for (i, u) in uis.iter().enumerate() {
            assert!(!uis[i + 1..].iter().any(|o| o.id == u.id), "{} listed twice", u.id);
            let category = soundcraft_dsp::plugin_info(u.id).map(|p| p.category);
            assert!(
                category == Some(soundcraft_dsp::Category::FireStation)
                    || soundcraft_dsp::LISTED_STOCK.contains(&u.id)
                    || soundcraft_dsp::METER_PLUGINS.contains(&u.id),
                "{}: {category:?}",
                u.id
            );
        }
        let was = is_light();
        LIGHT_THEME.store(false, Ordering::Relaxed);
        assert_eq!(module_accent("fs_twine"), Color32::from_rgb(0xD8, 0xB2, 0x5C));
        assert_eq!(station_accent("fs_pitch"), Some(Color32::from_rgb(0x7B, 0xD4, 0xFF)));
        assert_eq!(station_accent("fs_transient"), Some(Color32::from_rgb(0xC4, 0xE8, 0x6A)));
        assert_eq!(station_accent("fs_delay"), Some(Color32::from_rgb(0xFF, 0xB4, 0x54)));
        assert_eq!(station_accent("fs_reverb"), Some(Color32::from_rgb(0x6F, 0xD3, 0xE8)));
        assert_eq!(module_accent("eq_7band"), Tokens::DARK.accent);
        LIGHT_THEME.store(true, Ordering::Relaxed);
        assert_ne!(module_accent("fs_twine"), Color32::from_rgb(0xD8, 0xB2, 0x5C), "deepened for pale tiles");
        LIGHT_THEME.store(was, Ordering::Relaxed);
    }
}
