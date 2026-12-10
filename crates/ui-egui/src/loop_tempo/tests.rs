use super::*;
use egui::{Modifiers, PointerButton, Pos2, Shape, vec2};
use egui_kittest::Harness;

/// A WAV of clicks at `bpm` (an accent every fourth), `beats` long, written for import.
fn clicks(name: &str, bpm: f64, beats: usize) -> String {
    let sr = 48_000usize;
    let beat = (sr as f64 * 60.0 / bpm).round() as usize;
    let positions: Vec<usize> = (0..beats).map(|k| k * beat + 2_000).collect();
    let audio = soundcraft_dsp::beat::click_track((beats + 1) * beat, &positions, sr as f32, 4);
    let buf = soundcraft_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![audio] };
    let bytes = soundcraft_audio_io::encode(&buf, &soundcraft_audio_io::EncodeOptions::default()).unwrap_or_default();
    let dir = std::env::temp_dir().join(format!("loop-bar-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(name);
    let _ = std::fs::write(&path, bytes);
    path.to_string_lossy().into_owned()
}

/// The app with Imported Loops Follow Tempo and Key off, at 120 BPM, in a harness.
fn harness() -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("options.loops_follow", &json!({"value": false})).unwrap_or_default();
    engine.execute("event.tempo", &json!({"bpm": 120.0, "at": 0})).unwrap_or_default();
    let app = SoundApp::new(engine, None, crate::Services::default());
    let shots = std::env::var_os("SOUNDCRAFT_LOOP_BAR_PROOF_DIR").is_some();
    let builder = Harness::builder().with_size(vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0);
    let builder = if shots { builder.wgpu() } else { builder };
    let mut h = builder.build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

/// A picture for a reviewer, when `SOUNDCRAFT_LOOP_BAR_PROOF_DIR` is set.
fn proof(h: &mut Harness<SoundApp>, name: &str) {
    if let Some(dir) = std::env::var_os("SOUNDCRAFT_LOOP_BAR_PROOF_DIR").map(std::path::PathBuf::from) {
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(img) = h.render() {
            let _ = img.save(dir.join(format!("{name}.png")));
        }
    }
}

fn import(h: &mut Harness<SoundApp>, path: &str) {
    let r = h.state_mut().run("file.import_audio", json!({"path": path, "at": 0}));
    assert!(r.is_ok(), "{r:?}");
}

fn texts(h: &Harness<SoundApp>) -> Vec<String> {
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect()
}

fn at_text(h: &Harness<SoundApp>, want: &str) -> Option<Pos2> {
    h.output().shapes.iter().find_map(|c| match &c.shape {
        Shape::Text(t) if t.galley.job.text == want => Some(t.visual_bounding_rect().center()),
        _ => None,
    })
}

fn click(h: &mut Harness<SoundApp>, want: &str) {
    let Some(pos) = at_text(h, want) else { panic!("no {want:?} on screen: {:?}", texts(h)) };
    for pressed in [None, Some(true), Some(false)] {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            h.input_mut().events.push(egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        h.step();
    }
    h.run_steps(2);
}

fn bar_clips(h: &Harness<SoundApp>) -> Vec<ClipId> {
    h.state().loop_bar.as_ref().map(|b| b.clips.clone()).unwrap_or_default()
}

fn headline_shown(h: &Harness<SoundApp>) -> Option<String> {
    texts(h).into_iter().find(|t| t.starts_with("Loop: ") || t.starts_with("Loops (") || t == "Loops: mixed tempos")
}

fn steps(h: &Harness<SoundApp>) -> usize {
    h.state().engine.undo_history().len()
}

fn no_focus(h: &Harness<SoundApp>) -> bool {
    h.ctx.memory(|m| m.focused()).is_none()
}

/// A short loop that says no tempo, with the preference off: its tempo is detected and the bar
/// offers it; nothing is stretched until asked. The buttons never take keyboard focus.
#[test]
fn a_detected_short_loop_offers_the_bar_with_the_preference_off() {
    let mut h = harness();
    import(&mut h, &clicks("Groove.wav", 100.0, 16));
    h.run_steps(3);
    let line = headline_shown(&h).unwrap_or_default();
    assert!(line.starts_with("Loop: ") && line.ends_with(" BPM (detected)"), "{line:?}: {:?}", texts(&h));
    for want in ["Follow session tempo", "½", "×2", "Dismiss"] {
        assert!(at_text(&h, want).is_some(), "{want}: {:?}", texts(&h));
    }
    assert!(texts(&h).iter().any(|t| t.starts_with("Set session to ")), "{:?}", texts(&h));
    proof(&mut h, "loop-bar-single");
    let c = bar_clips(&h)[0];
    let bpm = recorded_tempo(h.state().engine.session(), c).unwrap_or(0.0);
    assert!((bpm - 100.0).abs() < 1.5, "{bpm}");
    let len = h.state().engine.session().find_clip(c).map_or(0, |x| x.1.length);

    // ×2 then ½: the recorded tempo and the words follow, one undo step each, the bar stays.
    let n = steps(&h);
    click(&mut h, "×2");
    assert_eq!(recorded_tempo(h.state().engine.session(), c), Some((bpm * 20.0).round() / 10.0));
    assert_eq!(steps(&h), n + 1, "one undo step");
    assert_eq!(headline_shown(&h), Some(format!("Loop: {:.1} BPM (detected)", bpm * 2.0)));
    click(&mut h, "½");
    assert_eq!(recorded_tempo(h.state().engine.session(), c), Some(bpm));
    assert_eq!(steps(&h), n + 2);
    assert_eq!(h.state().engine.session().find_clip(c).map_or(0, |x| x.1.length), len, "nothing stretched");
    assert!(h.state().loop_bar.is_some());
    assert!(no_focus(&h), "the bar's buttons take no keyboard focus");

    // Follow: one step, the loop stretched to 120 with its pitch kept, the bar gone.
    click(&mut h, "Follow session tempo");
    assert_eq!(steps(&h), n + 3, "one undo step");
    assert!(h.state().loop_bar.is_none() && headline_shown(&h).is_none());
    let after = h.state().engine.session().find_clip(c).map_or(0, |x| x.1.length);
    let want = len as f64 * bpm / 120.0;
    assert!((after as f64 - want).abs() < 64.0, "{after} vs {want}");
    assert!(no_focus(&h));
}

/// Set session: the session tempo from bar 1 becomes the loop's, one undo step, the bar goes.
/// Dismiss closes it with nothing changed; undoing the import takes the bar away.
#[test]
fn set_session_and_dismiss() {
    let mut h = harness();
    import(&mut h, &clicks("Groove.wav", 100.0, 16));
    h.run_steps(3);
    let c = bar_clips(&h)[0];
    let bpm = recorded_tempo(h.state().engine.session(), c).unwrap_or(0.0);
    let n = steps(&h);
    click(&mut h, &format!("Set session to {bpm:.1}"));
    assert_eq!(steps(&h), n + 1, "one undo step");
    assert_eq!(h.state().engine.session().tempo.tempo_at_tick(0), bpm);
    assert!(h.state().loop_bar.is_none());

    import(&mut h, &clicks("Other.wav", 90.0, 16));
    h.run_steps(3);
    assert!(h.state().loop_bar.is_some());
    let n = steps(&h);
    click(&mut h, "Dismiss");
    assert!(h.state().loop_bar.is_none());
    assert_eq!(steps(&h), n, "Dismiss changes nothing");

    import(&mut h, &clicks("Third.wav", 90.0, 16));
    h.run_steps(3);
    assert!(h.state().loop_bar.is_some());
    h.state_mut().engine.undo();
    h.run_steps(3);
    assert!(h.state().loop_bar.is_none(), "the clips are gone: so is the bar");
}

/// The Set session tooltip says what else it touches when the session has other clips.
#[test]
fn set_session_warns_about_other_clips() {
    let mut h = harness();
    import(&mut h, &clicks("Groove.wav", 100.0, 16));
    let c = bar_clips(&h)[0];
    let s = h.state().engine.session();
    assert!(set_tip(s, &[c], 100.0).starts_with("Sets the session tempo from bar 1"));
    import(&mut h, &clicks("Other.wav", 90.0, 16));
    let s = h.state().engine.session();
    let tip = set_tip(s, &[c], 100.0);
    assert!(tip.starts_with("Changes the session tempo from bar 1") && tip.contains("not stretched unless they follow tempo"), "{tip}");
}

/// No bar for a file over 30 s, nor for a sine that has no beat to find.
#[test]
fn no_bar_for_a_long_file_or_none_found() {
    let mut h = harness();
    import(&mut h, &clicks("Song.wav", 100.0, 52));
    h.run_steps(3);
    assert!(h.state().loop_bar.is_none() && headline_shown(&h).is_none(), "{:?}", texts(&h));
    let tone: Vec<f32> = (0..96_000).map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin() * 0.5).collect();
    let buf = soundcraft_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
    let bytes = soundcraft_audio_io::encode(&buf, &soundcraft_audio_io::EncodeOptions::default()).unwrap_or_default();
    let path = std::env::temp_dir().join(format!("loop-bar-{}-tone.wav", std::process::id()));
    let _ = std::fs::write(&path, bytes);
    import(&mut h, &path.to_string_lossy());
    h.run_steps(3);
    assert!(h.state().loop_bar.is_none());
}

/// Two loops dropped at once share one bar; their tempos differ, so it says so and offers
/// only Follow (each from its own tempo) and Dismiss. A later import replaces the bar.
#[test]
fn loops_dropped_together_share_one_bar() {
    let mut h = harness();
    let (a, b) = (clicks("A.wav", 100.0, 16), clicks("B.wav", 90.0, 16));
    // The same frame, as the app imports a drop of several files.
    import(&mut h, &a);
    import(&mut h, &b);
    h.run_steps(3);
    let both = bar_clips(&h);
    assert_eq!(both.len(), 2, "one bar for both");
    assert_eq!(headline_shown(&h).as_deref(), Some("Loops: mixed tempos"));
    assert!(at_text(&h, "Follow session tempo").is_some() && at_text(&h, "Dismiss").is_some());
    assert!(!texts(&h).iter().any(|t| t.starts_with("Set session") || t == "½" || t == "×2"), "{:?}", texts(&h));
    proof(&mut h, "loop-bar-mixed");
    let s = h.state().engine.session();
    let lens: Vec<(i64, f64)> = both.iter().filter_map(|c| Some((s.find_clip(*c)?.1.length, recorded_tempo(s, *c)?))).collect();
    assert_eq!(lens.len(), 2);
    let n = steps(&h);
    click(&mut h, "Follow session tempo");
    assert_eq!(steps(&h), n + 1, "one undo step for both");
    let s = h.state().engine.session();
    for (c, (len, bpm)) in both.iter().zip(&lens) {
        let after = s.find_clip(*c).map_or(0, |x| x.1.length) as f64;
        let want = *len as f64 * bpm / 120.0;
        assert!((after - want).abs() < 64.0, "each from its own tempo: {after} vs {want}");
    }
    assert!(h.state().loop_bar.is_none());

    // A later import replaces a bar rather than joining it.
    import(&mut h, &a);
    h.run_steps(3);
    let first = bar_clips(&h);
    import(&mut h, &b);
    h.run_steps(3);
    assert_eq!(bar_clips(&h).len(), 1);
    assert_ne!(bar_clips(&h), first);
}
