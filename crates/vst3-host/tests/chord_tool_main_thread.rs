//! A chord tool's click on the process main thread (`harness = false`: the standard harness
//! never runs tests there). The editor handle talks to the plug-in's controller from the main
//! thread only, as VST3 asks (`IEditController` is a UI-thread interface): on macOS and Windows
//! its `set_param` and `idle` do nothing on any other thread, so this cannot be a harness test
//! (on Linux, where no editor windows are hosted, every thread counts as the main one).
//!
//! What a chord tool (Scaler, say) does on a click, from inside the host's own call into its
//! controller (the host's editor handle setting a value, under the host's editor lock): it
//! re-enters the host with begin/perform/endEdit, a host message with every kind of attribute
//! for its processor, an attribute list, the optional handler interfaces, interfaces the host
//! does not offer (asked with garbage in the out variable: the host must write null, else the
//! fixture ends the process), and `restartComponent` with every flag. The host survives it,
//! reports the plug-in's own edit, delivers the message, and the processor's notes come out on
//! its event output (the host gives it output event and parameter lists) on the next block.
//! Every click is the calling thread's last plug-in activity for the crash handler.

mod common;

use soundcraft_dsp::Plugin;

fn main() {
    let dir = common::fixture_dir();
    let id = soundcraft_vst3_host::scan_paths(&[dir.to_path_buf()]).into_iter().find(|d| d.name == "Fixture Chords").expect("fixture").id;
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id).expect("instantiate");
    assert!(p.info().is_instrument);
    let ids: Vec<&str> = p.info().params.iter().map(|q| q.id).collect();
    assert_eq!(ids, vec!["1", "2"]);
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    let _ = ed.idle();
    for click in 1..=3u8 {
        // The click (the chord tool's GUI changing its own Chord, which reaches the controller
        // the same way).
        ed.set_param("1", f32::from(click));
        let edits = ed.idle();
        let octave = edits.iter().find(|(k, _)| k == "2").map(|(_, v)| *v);
        assert_eq!(octave, Some((1.0 + f32::from(click) / 6.0).round()), "the plug-in's own edit is reported: {edits:?}");
        let mut io = vec![vec![0.0f32; 64]; 2];
        p.process(&mut io, 64);
        assert_eq!(io[0][10], 3.0 * f32::from(click), "the chord's three notes went out on the event output");
    }
    // The thread that drove the clicks was last busy with this plug-in (what a crash right
    // now would report).
    let last = soundcraft_sysmem::crash::activities().into_iter().find(|(mine, _)| *mine).expect("a note on this thread");
    let [nid, name, label, _what] = soundcraft_sysmem::crash::activity_fields(&last.1);
    assert_eq!((nid, name), (id.as_str(), "Fixture Chords"), "{last:?}");
    assert_eq!(label, "Fixture Chords (SoundCraft tests 1.2.3, VST3)");
    // Torn down cleanly after all that.
    drop(ed);
    drop(p);
    println!("chord_tool_main_thread: ok");
}
