//! The WebAssembly exports the page and the audio worklet call (wasm32 only). Plain numbers in
//! and out, no glue library: the same module is instantiated twice, once on the page (keyboard
//! layout, preset names) and once in the audio thread (the sound). Each instance has its own
//! memory, so the state here is per instance.
//!
//! The only `unsafe` in this crate is the `no_mangle` attribute that gives each export its name.
//! Pointers handed out point into this instance's own buffers; the JavaScript side reads them
//! right after the call, before calling in again.

use crate::browse;
use crate::edit::{Change, Edit};
use crate::engine::{self, Engine};
use crate::keys::{self, Layout, Mode};
use crate::pattern::{self, Roll};
use std::cell::RefCell;

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    /// The page's load-test synth.
    static BENCH: RefCell<Option<Engine>> = const { RefCell::new(None) };
    static LAYOUT: RefCell<Option<Layout>> = const { RefCell::new(None) };
    /// The last text asked for (UTF-8), read with `text_ptr`.
    static TEXT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// The keys of the last `layout`: x, y, w, h, note, black (1/0) per key.
    static KEYS: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    /// Text the page hands in (a search, a name), written through `input_buf`.
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// The browser's favourites, one byte per preset (1: starred), written through `fav_buf`.
    static FAVS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// The browser's presets (the synth `browse_open` was given).
    static BROWSE: RefCell<Vec<browse::Entry>> = const { RefCell::new(Vec::new()) };
    /// The browser's last filtered list (preset indices), read with `list_ptr`.
    static LIST: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    /// The quick edit of the loaded preset.
    static EDIT: RefCell<Option<Edit>> = const { RefCell::new(None) };
    /// The last parameter changes: index, value per change, read with `changes_ptr`.
    static CHANGES: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    /// The pattern and the piano roll (the page's instance).
    static ROLL: RefCell<Option<Roll>> = const { RefCell::new(None) };
    /// The roll's notes for drawing and for the audio thread: start, length, pitch, velocity.
    static NOTES: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
    /// Tap-tempo times, seconds.
    static TAPS: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
    /// The other layers' notes for the roll to draw: start, length, pitch, layer each.
    static OTHERS: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
    /// Samples handed in or out (a take, a block of microphone input, a calibration recording),
    /// written and read through `audio_buf`.
    static AUDIO: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    /// The recording being cut into passes (the page's instance), and the passes it gave.
    static MIC: RefCell<Option<crate::take::Recorder>> = const { RefCell::new(None) };
    static PASSES: RefCell<Vec<Vec<f32>>> = const { RefCell::new(Vec::new()) };
    /// The takes going with the next bundle: layer → samples and rate.
    static EXPORT_TAKES: RefCell<crate::export::Takes> = const { RefCell::new(std::collections::BTreeMap::new()) };
    /// A file made for the page to hand on (the MIDI export), read with `bytes_ptr`.
    static BYTES: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn set_text(s: &str) -> u32 {
    TEXT.with(|t| {
        let Ok(mut t) = t.try_borrow_mut() else { return 0 };
        t.clear();
        t.extend_from_slice(s.as_bytes());
        u32::try_from(t.len()).unwrap_or(0)
    })
}

fn with_engine<R>(none: R, f: impl FnOnce(&mut Engine) -> R) -> R {
    ENGINE.with(|e| match e.try_borrow_mut() {
        Ok(mut e) => match e.as_mut() {
            Some(e) => f(e),
            None => none,
        },
        Err(_) => none,
    })
}

/// The most samples handed in at once (ten minutes at 48 kHz).
const MAX_AUDIO: usize = 48_000 * 600;

fn with_audio<R>(none: R, f: impl FnOnce(&mut Vec<f32>) -> R) -> R {
    AUDIO.with(|a| match a.try_borrow_mut() {
        Ok(mut a) => f(&mut a),
        Err(_) => none,
    })
}

/// The first `n` samples handed in through `audio_buf`.
fn audio_in(n: u32) -> Vec<f32> {
    with_audio(Vec::new(), |a| a.get(..idx(n).min(a.len())).map(<[f32]>::to_vec).unwrap_or_default())
}

fn set_bytes(bytes: Vec<u8>) -> u32 {
    let n = bytes.len();
    BYTES.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            *b = bytes;
        }
    });
    u32::try_from(n).unwrap_or(0)
}

fn idx(v: u32) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

fn note(v: u32) -> Option<u8> {
    u8::try_from(v).ok().filter(|n| *n <= 127)
}

// --- text -------------------------------------------------------------------------------------

/// Where the last text is (its length was the call's result).
#[unsafe(no_mangle)]
pub extern "C" fn text_ptr() -> *const u8 {
    TEXT.with(|t| t.try_borrow().map_or(std::ptr::null(), |t| t.as_ptr()))
}

/// The crate's version, as text.
#[unsafe(no_mangle)]
pub extern "C" fn version() -> u32 {
    set_text(env!("CARGO_PKG_VERSION"))
}

// --- synths and presets -----------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn synth_count() -> u32 {
    u32::try_from(engine::SYNTHS.len()).unwrap_or(0)
}

/// Synth `synth`'s name, as text (length 0: none).
#[unsafe(no_mangle)]
pub extern "C" fn synth_name(synth: u32) -> u32 {
    set_text(engine::SYNTHS.get(idx(synth)).map_or("", |(_, n)| n))
}

#[unsafe(no_mangle)]
pub extern "C" fn preset_count(synth: u32) -> u32 {
    u32::try_from(engine::preset_count(idx(synth))).unwrap_or(0)
}

/// A factory preset's name, as text (length 0: none).
#[unsafe(no_mangle)]
pub extern "C" fn preset_name(synth: u32, preset: u32) -> u32 {
    set_text(engine::preset_name(idx(synth), idx(preset)).unwrap_or(""))
}

/// The preset `delta` steps on from `preset`, going round.
#[unsafe(no_mangle)]
pub extern "C" fn preset_step(synth: u32, preset: u32, delta: i32) -> u32 {
    let n = engine::preset_count(idx(synth));
    u32::try_from(engine::step(idx(preset), n, i64::from(delta))).unwrap_or(0)
}

// --- sound (the audio worklet's instance) -----------------------------------------------------

/// Makes the synth: 1 on success, 0 if it cannot be made.
#[unsafe(no_mangle)]
pub extern "C" fn init(rate: f32, synth: u32, preset: u32) -> u32 {
    let Some(e) = Engine::new(rate, idx(synth), idx(preset)) else { return 0 };
    ENGINE.with(|slot| match slot.try_borrow_mut() {
        Ok(mut slot) => {
            *slot = Some(e);
            1
        }
        Err(_) => 0,
    })
}

/// Switches synth and preset: 1 on success.
#[unsafe(no_mangle)]
pub extern "C" fn load(synth: u32, preset: u32) -> u32 {
    with_engine(0, |e| u32::from(e.load(idx(synth), idx(preset))))
}

#[unsafe(no_mangle)]
pub extern "C" fn note_on(n: u32, velocity: u32) {
    if let Some(n) = note(n) {
        let v = u8::try_from(velocity.min(127)).unwrap_or(engine::VELOCITY);
        with_engine((), |e| e.note_on(n, v));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn note_off(n: u32) {
    if let Some(n) = note(n) {
        with_engine((), |e| e.note_off(n));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn all_off() {
    with_engine((), Engine::all_off);
}

/// Renders one block of `engine::BLOCK` frames; returns where it is: left then right (null when
/// there is no synth).
#[unsafe(no_mangle)]
pub extern "C" fn process() -> *const f32 {
    with_engine(std::ptr::null(), |e| e.render().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn take_peak() -> f32 {
    with_engine(0.0, Engine::take_peak)
}

#[unsafe(no_mangle)]
pub extern "C" fn take_reduction_db() -> f32 {
    with_engine(0.0, Engine::take_reduction_db)
}

// --- the load test (the page's instance) ------------------------------------------------------

/// Makes a second synth for the load test, holding [`engine::BENCH_CHORD`]: 1 on success. The
/// page then times `bench_run` with its own clock (the audio thread has none fine enough).
#[unsafe(no_mangle)]
pub extern "C" fn bench_prepare(rate: f32, synth: u32, preset: u32) -> u32 {
    let Some(mut e) = Engine::new(rate, idx(synth), idx(preset)) else { return 0 };
    for n in engine::BENCH_CHORD {
        e.note_on(n, engine::VELOCITY);
    }
    BENCH.with(|slot| match slot.try_borrow_mut() {
        Ok(mut slot) => {
            *slot = Some(e);
            1
        }
        Err(_) => 0,
    })
}

/// Renders `blocks` blocks on the load-test synth.
#[unsafe(no_mangle)]
pub extern "C" fn bench_run(blocks: u32) {
    BENCH.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut()
            && let Some(e) = slot.as_mut()
        {
            for _ in 0..blocks {
                e.render();
            }
        }
    });
}

/// Drops the load-test synth.
#[unsafe(no_mangle)]
pub extern "C" fn bench_done() {
    BENCH.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut() {
            *slot = None;
        }
    });
}

// --- keyboard (the page's instance) -----------------------------------------------------------

/// Lays the keyboard out on `width` × `height` CSS pixels: `mode` 0 the honeycomb, 1 the piano,
/// `shift` octaves from its usual place. Returns the number of keys; read them with `keys_ptr`,
/// 6 numbers each: x, y, w, h (the bounding box), note, kind (0 white key, 1 black key,
/// 2 natural hexagon, 3 sharp hexagon, plus 4 × the hexagon's bank counted from the bottom).
/// `layout_shift` is the shift kept.
#[unsafe(no_mangle)]
pub extern "C" fn layout(width: f32, height: f32, shift: i32, mode: u32) -> u32 {
    let l = keys::layout(Mode::from_code(mode), width, height, shift);
    let n = l.keys().len();
    KEYS.with(|k| {
        if let Ok(mut k) = k.try_borrow_mut() {
            k.clear();
            for key in l.keys() {
                let kind = f32::from(u8::from(key.black) + 2 * u8::from(key.hex) + 4 * key.bank.min(60));
                k.extend_from_slice(&[key.x, key.y, key.w, key.h, f32::from(key.note), kind]);
            }
        }
    });
    LAYOUT.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut() {
            *s = Some(l);
        }
    });
    u32::try_from(n).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn keys_ptr() -> *const f32 {
    KEYS.with(|k| k.try_borrow().map_or(std::ptr::null(), |k| k.as_ptr()))
}

/// The octave shift the last layout kept (the one asked for, or the nearest that keeps every key
/// inside MIDI's range).
#[unsafe(no_mangle)]
pub extern "C" fn layout_shift() -> i32 {
    LAYOUT.with(|s| s.try_borrow().ok().and_then(|s| s.as_ref().map(|l| l.shift)).unwrap_or(0))
}

/// The octave shift a layout of `mode` on `width` × `height` would keep for `shift`.
#[unsafe(no_mangle)]
pub extern "C" fn clamp_shift(width: f32, height: f32, shift: i32, mode: u32) -> i32 {
    keys::layout(Mode::from_code(mode), width, height, shift).shift
}

/// The note under (`x`, `y`) on the last layout, or −1.
#[unsafe(no_mangle)]
pub extern "C" fn note_at(x: f32, y: f32) -> i32 {
    LAYOUT.with(|s| s.try_borrow().ok().and_then(|s| s.as_ref().and_then(|l| l.note_at(x, y))).map_or(-1, i32::from))
}

/// The last layout's range as text, e.g. "C2–C4".
#[unsafe(no_mangle)]
pub extern "C" fn range_name() -> u32 {
    let range = LAYOUT.with(|s| s.try_borrow().ok().and_then(|s| s.as_ref().map(Layout::range)));
    match range {
        Some((lo, hi)) => set_text(&format!("{}\u{2013}{}", keys::note_name(lo), keys::note_name(hi))),
        None => set_text(""),
    }
}

// --- handing text in (the page's instance) ----------------------------------------------------

/// Room for `len` bytes of text from the page; it writes them there, then calls the export that
/// reads them.
#[unsafe(no_mangle)]
pub extern "C" fn input_buf(len: u32) -> *mut u8 {
    INPUT.with(|t| match t.try_borrow_mut() {
        Ok(mut t) => {
            t.clear();
            t.resize(idx(len).min(MAX_INPUT), 0);
            t.as_mut_ptr()
        }
        Err(_) => std::ptr::null_mut(),
    })
}

/// The most text the page hands in at once (a pattern of many notes as JSON).
pub const MAX_INPUT: usize = 1 << 20;

fn input_text() -> String {
    INPUT.with(|t| t.try_borrow().map(|t| String::from_utf8_lossy(&t).into_owned()).unwrap_or_default())
}

// --- the preset browser (the page's instance) -------------------------------------------------

/// Reads synth `synth`'s presets for the browser; returns how many.
#[unsafe(no_mangle)]
pub extern "C" fn browse_open(synth: u32) -> u32 {
    let e = browse::entries(idx(synth));
    let n = e.len();
    BROWSE.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            *b = e;
        }
    });
    u32::try_from(n).unwrap_or(0)
}

/// Preset `i`'s `field` as text: 0 name, 1 group, 2 tier, 3 description.
#[unsafe(no_mangle)]
pub extern "C" fn entry_text(i: u32, field: u32) -> u32 {
    let text = BROWSE.with(|b| {
        b.try_borrow().ok().and_then(|b| {
            b.get(idx(i)).map(|e| match field {
                0 => e.name.clone(),
                1 => e.group.clone(),
                2 => e.tier.clone(),
                _ => e.desc.clone(),
            })
        })
    });
    set_text(&text.unwrap_or_default())
}

#[unsafe(no_mangle)]
pub extern "C" fn group_count() -> u32 {
    BROWSE.with(|b| b.try_borrow().map(|b| u32::try_from(browse::groups(&b).len()).unwrap_or(0)).unwrap_or(0))
}

/// Group `g`'s name, as text.
#[unsafe(no_mangle)]
pub extern "C" fn group_name(g: u32) -> u32 {
    let name = BROWSE.with(|b| b.try_borrow().ok().and_then(|b| browse::groups(&b).get(idx(g)).cloned()));
    set_text(&name.unwrap_or_default())
}

/// Room for one favourite flag per preset (1: starred).
#[unsafe(no_mangle)]
pub extern "C" fn fav_buf(len: u32) -> *mut u8 {
    FAVS.with(|f| match f.try_borrow_mut() {
        Ok(mut f) => {
            f.clear();
            f.resize(idx(len).min(4096), 0);
            f.as_mut_ptr()
        }
        Err(_) => std::ptr::null_mut(),
    })
}

/// The presets in `scope` (−1 all, −2 favourites, else a group) matching the search the page put
/// in `input_buf`; returns how many (read them with `list_ptr`).
#[unsafe(no_mangle)]
pub extern "C" fn browse_filter(scope: i32) -> u32 {
    let query = input_text();
    let favs: Vec<u8> = FAVS.with(|f| f.try_borrow().map(|f| f.clone()).unwrap_or_default());
    let list = BROWSE.with(|b| {
        b.try_borrow()
            .map(|b| browse::filter(&b, browse::Scope::from_code(scope), &query, |i| favs.get(i).is_some_and(|x| *x != 0)))
            .unwrap_or_default()
    });
    let n = list.len();
    LIST.with(|l| {
        if let Ok(mut l) = l.try_borrow_mut() {
            *l = list.into_iter().filter_map(|i| u32::try_from(i).ok()).collect();
        }
    });
    u32::try_from(n).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn list_ptr() -> *const u32 {
    LIST.with(|l| l.try_borrow().map_or(std::ptr::null(), |l| l.as_ptr()))
}

/// The preset `delta` steps on from `current` within the last filtered list, or −1 when it is
/// empty.
#[unsafe(no_mangle)]
pub extern "C" fn list_step(current: u32, delta: i32) -> i32 {
    LIST.with(|l| {
        l.try_borrow()
            .ok()
            .and_then(|l| {
                let list: Vec<usize> = l.iter().map(|i| idx(*i)).collect();
                browse::step_in(&list, idx(current), i64::from(delta))
            })
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(-1)
    })
}

// --- quick edit (the page's instance; changes go to the audio thread) -------------------------

fn put_changes(changes: Vec<Change>) -> u32 {
    let n = changes.len();
    CHANGES.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            c.clear();
            for (i, v) in changes {
                c.extend_from_slice(&[i as f32, v]);
            }
        }
    });
    u32::try_from(n).unwrap_or(0)
}

fn with_edit<R>(none: R, f: impl FnOnce(&mut Edit) -> R) -> R {
    EDIT.with(|e| match e.try_borrow_mut() {
        Ok(mut e) => match e.as_mut() {
            Some(e) => f(e),
            None => none,
        },
        Err(_) => none,
    })
}

/// Opens the quick edit of synth `synth`'s preset `preset`; returns how many controls it has.
#[unsafe(no_mangle)]
pub extern "C" fn edit_open(synth: u32, preset: u32) -> u32 {
    let e = Edit::new(idx(synth), idx(preset));
    let n = e.as_ref().map_or(0, |e| e.controls().len());
    EDIT.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut() {
            *slot = e;
        }
    });
    u32::try_from(n).unwrap_or(0)
}

/// Control `c`'s `field` as text: 0 its label, 1 its value, 2 its key, 3 "macro" for a macro.
#[unsafe(no_mangle)]
pub extern "C" fn control_text(c: u32, field: u32) -> u32 {
    let t = with_edit(String::new(), |e| {
        let Some(ctl) = e.controls().get(idx(c)) else { return String::new() };
        match field {
            0 => ctl.label.clone(),
            1 => e.text(idx(c)),
            2 => ctl.key.clone(),
            _ => {
                if ctl.key.starts_with("macro") {
                    "macro".into()
                } else {
                    String::new()
                }
            }
        }
    });
    set_text(&t)
}

/// Control `c`'s slider position, 0–1.
#[unsafe(no_mangle)]
pub extern "C" fn control_pos(c: u32) -> f32 {
    with_edit(0.0, |e| e.position(idx(c)))
}

/// Moves control `c` to `pos`; returns how many parameters changed (read them with
/// `changes_ptr`: index, value each).
#[unsafe(no_mangle)]
pub extern "C" fn control_set(c: u32, pos: f32) -> u32 {
    put_changes(with_edit(Vec::new(), |e| e.set(idx(c), pos)))
}

/// Control `c` back to the preset's value; returns how many parameters changed.
#[unsafe(no_mangle)]
pub extern "C" fn control_reset(c: u32) -> u32 {
    put_changes(with_edit(Vec::new(), |e| e.reset(idx(c))))
}

#[unsafe(no_mangle)]
pub extern "C" fn changes_ptr() -> *const f32 {
    CHANGES.with(|c| c.try_borrow().map_or(std::ptr::null(), |c| c.as_ptr()))
}

/// The edited sound as desktop-format preset JSON, named with the text in `input_buf`.
#[unsafe(no_mangle)]
pub extern "C" fn edit_json() -> u32 {
    let name = input_text();
    let json = with_edit(String::new(), |e| e.preset_json(&name));
    set_text(&json)
}

/// Sets parameter `index` of layer `layer`'s synth, if it is still synth `synth`: 1 if set.
#[unsafe(no_mangle)]
pub extern "C" fn set_param(layer: u32, synth: u32, index: u32, value: f32) -> u32 {
    with_engine(0, |e| u32::from(e.layer_synth(idx(layer)) == Some(idx(synth)) && e.set_layer_param(idx(layer), idx(index), value)))
}

// --- the pattern's player (the audio thread's instance) ---------------------------------------

/// Room for `n` pattern notes (5 numbers each: start, length, pitch, velocity, layer); the page
/// writes them there, then calls `seq_load`. Never more than the player was made for.
#[unsafe(no_mangle)]
pub extern "C" fn seq_stage(n: u32) -> *mut f64 {
    with_engine(std::ptr::null_mut(), |e| {
        e.seq.stage(idx(n));
        e.seq.staging.as_mut_ptr()
    })
}

/// Takes the staged notes as the pattern, `length` ticks long.
#[unsafe(no_mangle)]
pub extern "C" fn seq_load(length: f64) {
    with_engine((), |e| e.seq.load_staged(if length.is_finite() { length as i64 } else { 0 }));
}

#[unsafe(no_mangle)]
pub extern "C" fn seq_tempo(bpm: f32) {
    with_engine((), |e| e.seq.set_tempo(bpm));
}

/// Plays the pattern from its start (1: after a bar of count-in).
#[unsafe(no_mangle)]
pub extern "C" fn seq_play(count_in: u32) {
    with_engine((), |e| e.play(count_in != 0));
}

#[unsafe(no_mangle)]
pub extern "C" fn seq_stop() {
    with_engine((), Engine::stop);
}

#[unsafe(no_mangle)]
pub extern "C" fn seq_click(on: u32) {
    with_engine((), |e| e.seq.click = on != 0);
}

/// Records the keys into the pattern (1) or not (0); `delay` is the output's delay in seconds.
#[unsafe(no_mangle)]
pub extern "C" fn seq_record(on: u32, delay: f64) {
    with_engine((), |e| {
        e.seq.recording = on != 0;
        e.seq.rec_delay = if delay.is_finite() { delay.clamp(0.0, 1.0) } else { 0.0 };
    });
}

/// Where the next block starts, in ticks (below 0 while counting in).
#[unsafe(no_mangle)]
pub extern "C" fn seq_pos() -> f64 {
    with_engine(0.0, |e| e.seq.pos())
}

#[unsafe(no_mangle)]
pub extern "C" fn seq_playing() -> u32 {
    with_engine(0, |e| u32::from(e.seq.playing))
}

/// How many recorded notes wait for the page.
#[unsafe(no_mangle)]
pub extern "C" fn rec_count() -> u32 {
    with_engine(0, |e| u32::try_from(e.seq.recorded().len()).unwrap_or(0))
}

/// Recorded note `i`'s `field`: 0 pitch, 1 start, 2 length, 3 velocity, 4 layer.
#[unsafe(no_mangle)]
pub extern "C" fn rec_get(i: u32, field: u32) -> f64 {
    with_engine(0.0, |e| {
        e.seq.recorded().get(idx(i)).map_or(0.0, |&(p, s, l, v, layer)| match field {
            0 => f64::from(p),
            1 => s as f64,
            2 => l as f64,
            3 => f64::from(v),
            _ => f64::from(layer),
        })
    })
}

// --- layers (the audio thread's instance) -----------------------------------------------------

/// Adds a layer playing `synth`'s `preset`; its index, or −1. Makes the synth (allocates).
#[unsafe(no_mangle)]
pub extern "C" fn layer_add(synth: u32, preset: u32) -> i32 {
    with_engine(-1, |e| e.add_layer(idx(synth), idx(preset)).and_then(|i| i32::try_from(i).ok()).unwrap_or(-1))
}

#[unsafe(no_mangle)]
pub extern "C" fn layer_remove(layer: u32) -> u32 {
    with_engine(0, |e| u32::from(e.remove_layer(idx(layer))))
}

#[unsafe(no_mangle)]
pub extern "C" fn layer_count() -> u32 {
    with_engine(0, |e| u32::try_from(e.layer_count()).unwrap_or(0))
}

/// Selects the layer the keys play and record into.
#[unsafe(no_mangle)]
pub extern "C" fn layer_select(layer: u32) {
    with_engine((), |e| e.select(idx(layer)));
}

/// Layer `layer`'s volume (dB), mute and solo.
#[unsafe(no_mangle)]
pub extern "C" fn layer_mix(layer: u32, db: f32, mute: u32, solo: u32) {
    with_engine((), |e| {
        e.set_gain_db(idx(layer), db);
        e.set_mute(idx(layer), mute != 0);
        e.set_solo(idx(layer), solo != 0);
    });
}

/// Switches layer `layer`'s synth and preset at once: 1 on success.
#[unsafe(no_mangle)]
pub extern "C" fn load_layer(layer: u32, synth: u32, preset: u32) -> u32 {
    with_engine(0, |e| u32::from(e.load_layer(idx(layer), idx(synth), idx(preset))))
}

#[unsafe(no_mangle)]
pub extern "C" fn rec_clear() {
    with_engine((), |e| e.seq.clear_recorded());
}

// --- the pattern and the piano roll (the page's instance) -------------------------------------

fn with_roll<R>(f: impl FnOnce(&mut Roll) -> R) -> Option<R> {
    ROLL.with(|r| {
        let mut r = r.try_borrow_mut().ok()?;
        Some(f(r.get_or_insert_with(Roll::default)))
    })
}

/// Restores the idea from the JSON the page put in `input_buf`: 1 if it read, 2 if it was a
/// pattern stored before ideas had layers (its one layer then wants the page's synth and preset),
/// 0 if it did not read.
#[unsafe(no_mangle)]
pub extern "C" fn roll_load() -> u32 {
    let json = input_text();
    with_roll(|r| match (r.load_json(&json), r.migrated) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2,
    })
    .unwrap_or(0)
}

/// Starts a new idea: one layer playing `synth`'s `preset`, no notes, the roll's view kept.
#[unsafe(no_mangle)]
pub extern "C" fn roll_new(synth: u32, preset: u32) {
    with_roll(|r| {
        let view = r.view;
        *r = Roll::default();
        r.view = view;
        r.set_sound(0, idx(synth), idx(preset));
    });
}

/// How many layers the idea has, and which is selected.
#[unsafe(no_mangle)]
pub extern "C" fn roll_layer_count() -> u32 {
    with_roll(|r| u32::try_from(r.layers.len()).unwrap_or(0)).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_current() -> u32 {
    with_roll(|r| u32::try_from(r.current).unwrap_or(0)).unwrap_or(0)
}

/// Layer `i`'s `field`: 0 synth, 1 preset, 2 volume (dB), 3 mute, 4 solo, 5/6/7 its colour's red,
/// green, blue, 8 how many notes it has.
#[unsafe(no_mangle)]
pub extern "C" fn roll_layer_get(i: u32, field: u32) -> f64 {
    with_roll(|r| {
        let notes = if idx(i) == r.current { r.notes.len() } else { r.layers.get(idx(i)).map_or(0, |l| l.notes.len()) };
        r.layers.get(idx(i)).map_or(0.0, |l| match field {
            0 => l.synth as f64,
            1 => l.preset as f64,
            2 => f64::from(l.volume_db),
            3 => f64::from(u8::from(l.mute)),
            4 => f64::from(u8::from(l.solo)),
            5 => f64::from(l.color[0]),
            6 => f64::from(l.color[1]),
            7 => f64::from(l.color[2]),
            9 => f64::from(u8::from(l.is_audio())),
            10 => l.audio.as_ref().map_or(0.0, |a| f64::from(a.nudge_ms)),
            11 => l.audio.as_ref().map_or(0.0, |a| f64::from(a.gain_db)),
            12 => l.audio.as_ref().and_then(|a| a.take.as_ref()).map_or(0.0, |t| t.frames as f64),
            13 => l.audio.as_ref().map_or(0.0, |a| a.alternates.len() as f64),
            14 => l.audio.as_ref().and_then(|a| a.take.as_ref()).map_or(0.0, |t| f64::from(t.rate)),
            _ => notes as f64,
        })
    })
    .unwrap_or(0.0)
}

/// Gives layer `i` `synth`'s `preset` (its slider changes are dropped).
#[unsafe(no_mangle)]
pub extern "C" fn roll_layer_sound(i: u32, synth: u32, preset: u32) {
    with_roll(|r| r.set_sound(idx(i), idx(synth), idx(preset)));
}

/// Keeps the quick edit's slider changes with the selected layer.
#[unsafe(no_mangle)]
pub extern "C" fn edit_store() {
    let stored = with_edit(None, |e| Some(e.stored()));
    if let Some((edits, scales)) = stored {
        with_roll(|r| {
            let cur = r.current;
            if let Some(l) = r.layers.get_mut(cur) {
                l.edits = edits;
                l.scales = scales;
            }
        });
    }
}

/// Puts the selected layer's stored slider changes into the quick edit; returns how many
/// parameters differ from the preset (read them with `changes_ptr`: send them to the synth).
#[unsafe(no_mangle)]
pub extern "C" fn edit_restore() -> u32 {
    let stored = with_roll(|r| r.layer().map(|l| (l.edits.clone(), l.scales.clone()))).flatten();
    let Some((edits, scales)) = stored else { return put_changes(Vec::new()) };
    put_changes(with_edit(Vec::new(), |e| e.restore(&edits, &scales)))
}

/// The idea as a FreeDAWm session file named with the text in `input_buf`, as text (empty if it
/// could not be made).
#[unsafe(no_mangle)]
pub extern "C" fn export_session() -> u32 {
    let name = input_text();
    let text = with_roll(|r| crate::export::session_file(r, &name).unwrap_or_default()).unwrap_or_default();
    set_text(&text)
}

/// The idea as a standard MIDI file; returns its size (read it with `bytes_ptr`).
#[unsafe(no_mangle)]
pub extern "C" fn export_midi() -> u32 {
    let bytes = with_roll(|r| crate::export::midi_file(r).unwrap_or_default()).unwrap_or_default();
    let n = bytes.len();
    BYTES.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            *b = bytes;
        }
    });
    u32::try_from(n).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn bytes_ptr() -> *const u8 {
    BYTES.with(|b| b.try_borrow().map_or(std::ptr::null(), |b| b.as_ptr()))
}

/// The pattern as JSON (the desktop's note format), as text.
#[unsafe(no_mangle)]
pub extern "C" fn roll_json() -> u32 {
    set_text(&with_roll(|r| r.to_json()).unwrap_or_default())
}

/// The notes now, for drawing and for the audio thread; returns how many (read with
/// `roll_notes_ptr`, 4 numbers each).
#[unsafe(no_mangle)]
pub extern "C" fn roll_notes() -> u32 {
    let raw = with_roll(|r| r.raw()).unwrap_or_default();
    let n = raw.len() / 4;
    NOTES.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            *b = raw;
        }
    });
    u32::try_from(n).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_notes_ptr() -> *const f64 {
    NOTES.with(|b| b.try_borrow().map_or(std::ptr::null(), |b| b.as_ptr()))
}

/// A setting or a piece of the view: 0 bars, 1 bpm, 2 grid, 3 snap, 4 selected (−1 none),
/// 5 length in ticks, 6 x_tick, 7 ticks per px, 8 top pitch, 9 row px, 10 can undo, 11 can redo,
/// 12 notes.
#[unsafe(no_mangle)]
pub extern "C" fn roll_get(field: u32) -> f64 {
    with_roll(|r| match field {
        0 => f64::from(r.bars),
        1 => f64::from(r.bpm),
        2 => r.grid as f64,
        3 => f64::from(u8::from(r.snap)),
        4 => r.selected.map_or(-1.0, |i| i as f64),
        5 => r.length() as f64,
        6 => r.view.x_tick,
        7 => r.view.tpp,
        8 => f64::from(r.view.top),
        9 => f64::from(r.view.row),
        10 => f64::from(u8::from(r.can_undo())),
        11 => f64::from(u8::from(r.can_redo())),
        _ => r.notes.len() as f64,
    })
    .unwrap_or(0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_resize(width: f32, height: f32) {
    with_roll(|r| r.resize(width, height));
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_fit(centre: i32) {
    with_roll(|r| r.fit(u8::try_from(centre).ok().filter(|c| *c <= 127)));
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_scroll(dx: f32, dy: f32) {
    with_roll(|r| r.scroll(dx, dy));
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_zoom(factor: f32, x: f32, fy: f32, y: f32) {
    with_roll(|r| r.zoom(factor, x, fy, y));
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_follow(tick: f64) {
    with_roll(|r| r.follow(tick));
}

/// What is under (`x`, `y`): 0 nothing, 1 + 2i note i's body, 2 + 2i its right edge.
#[unsafe(no_mangle)]
pub extern "C" fn roll_hit(x: f32, y: f32) -> i32 {
    with_roll(|r| r.hit(x, y).code()).unwrap_or(0)
}

/// The pitch row under `y`, or −1.
#[unsafe(no_mangle)]
pub extern "C" fn roll_pitch_at(y: f32) -> i32 {
    with_roll(|r| r.view.pitch_at(y).map_or(-1, i32::from)).unwrap_or(-1)
}

/// A tap on an empty place: adds a note there; returns its index or −1.
#[unsafe(no_mangle)]
pub extern "C" fn roll_add(x: f32, y: f32) -> i32 {
    with_roll(|r| r.add_at(x, y).and_then(|i| i32::try_from(i).ok()).unwrap_or(-1)).unwrap_or(-1)
}

/// Selects note `i` (−1: none).
#[unsafe(no_mangle)]
pub extern "C" fn roll_select(i: i32) {
    with_roll(|r| r.select(usize::try_from(i).ok()));
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_begin(i: u32) {
    with_roll(|r| r.begin(idx(i)));
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_end() {
    with_roll(Roll::end);
}

/// Drags note `i` by (`dx`, `dy`) px from the gesture's start; returns its pitch now (or −1).
#[unsafe(no_mangle)]
pub extern "C" fn roll_move(i: u32, dx: f32, dy: f32) -> i32 {
    with_roll(|r| r.drag_move(idx(i), dx, dy).map_or(-1, i32::from)).unwrap_or(-1)
}

/// Drags note `i`'s right edge to `x`.
#[unsafe(no_mangle)]
pub extern "C" fn roll_edge(i: u32, x: f32) {
    with_roll(|r| r.drag_edge(idx(i), x));
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_delete(i: u32) -> u32 {
    with_roll(|r| u32::from(r.delete(idx(i)))).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_velocity(i: u32, velocity: u32) {
    with_roll(|r| r.set_velocity(idx(i), u8::try_from(velocity.min(127)).unwrap_or(100)));
}

/// Note `i`'s pitch (or −1).
#[unsafe(no_mangle)]
pub extern "C" fn roll_note_pitch(i: u32) -> i32 {
    with_roll(|r| r.notes.get(idx(i)).map_or(-1, |n| i32::from(n.pitch))).unwrap_or(-1)
}

/// Note `i`'s velocity (or 0).
#[unsafe(no_mangle)]
pub extern "C" fn roll_note_velocity(i: u32) -> u32 {
    with_roll(|r| r.notes.get(idx(i)).map_or(0, |n| u32::from(n.velocity))).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_clear() {
    with_roll(Roll::clear);
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_undo() -> u32 {
    with_roll(|r| u32::from(r.undo())).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_redo() -> u32 {
    with_roll(|r| u32::from(r.redo())).unwrap_or(0)
}

/// Sets the pattern's length in bars (1, 2, 4 or 8): 1 if it changed.
#[unsafe(no_mangle)]
pub extern "C" fn roll_bars(bars: u32) -> u32 {
    with_roll(|r| u32::from(r.set_bars(bars))).unwrap_or(0)
}

/// Sets the grid (ticks: one of the offered sizes).
#[unsafe(no_mangle)]
pub extern "C" fn roll_grid(ticks: u32) {
    with_roll(|r| {
        if let Some((t, _)) = pattern::GRIDS.iter().find(|(t, _)| *t == i64::from(ticks)) {
            r.grid = *t;
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_snap(on: u32) {
    with_roll(|r| r.snap = on != 0);
}

/// Sets the tempo; returns it as kept (40–240).
#[unsafe(no_mangle)]
pub extern "C" fn roll_bpm(bpm: f32) -> f32 {
    with_roll(|r| {
        r.bpm = pattern::clamp_bpm(bpm);
        r.bpm
    })
    .unwrap_or(120.0)
}

/// A tap of the tempo button at `now` seconds: the tempo from the last taps (also set), or 0.
#[unsafe(no_mangle)]
pub extern "C" fn tap(now: f64) -> f32 {
    let bpm = TAPS.with(|t| {
        let mut t = t.try_borrow_mut().ok()?;
        t.push(now);
        if t.len() > 8 {
            t.remove(0);
        }
        pattern::tap_tempo(&t)
    });
    match bpm {
        Some(b) => roll_bpm(b),
        None => 0.0,
    }
}

/// A note recorded from the keys: pitch, start and length (ticks), velocity, quantized to the
/// grid when `quantize` is 1. 1 if added.
#[unsafe(no_mangle)]
pub extern "C" fn roll_recorded(pitch: u32, start: f64, length: f64, velocity: u32, quantize: u32) -> u32 {
    let (Some(p), true, true) = (note(pitch), start.is_finite(), length.is_finite()) else { return 0 };
    let v = u8::try_from(velocity.min(127)).unwrap_or(100);
    with_roll(|r| u32::from(r.add_recorded(p, start as i64, length as i64, v, quantize != 0))).unwrap_or(0)
}

/// A note heard but not recorded (the roll's audition).
#[unsafe(no_mangle)]
pub extern "C" fn preview_on(n: u32, velocity: u32) {
    if let Some(n) = note(n) {
        let v = u8::try_from(velocity.min(127)).unwrap_or(engine::VELOCITY);
        with_engine((), |e| e.preview_on(n, v));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn preview_off(n: u32) {
    if let Some(n) = note(n) {
        with_engine((), |e| e.preview_off(n));
    }
}

/// Note `n`'s name as Pocket shows it everywhere ([`keys::note_name`]), as text.
#[unsafe(no_mangle)]
pub extern "C" fn note_label(n: u32) -> u32 {
    set_text(&note(n).map(keys::note_name).unwrap_or_default())
}

/// Lets go of the notes the keys hold on the selected layer (a preset change, fingers lost).
#[unsafe(no_mangle)]
pub extern "C" fn keys_off() {
    with_engine((), Engine::keys_off);
}

// --- the idea's layers (the page's instance) ----------------------------------------------------

/// Every layer's notes for the audio thread; returns how many (read with `roll_notes_ptr`, 5
/// numbers each: start, length, pitch, velocity, layer).
#[unsafe(no_mangle)]
pub extern "C" fn roll_all() -> u32 {
    let raw = with_roll(|r| r.all_raw()).unwrap_or_default();
    let n = raw.len() / 5;
    NOTES.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            *b = raw;
        }
    });
    u32::try_from(n).unwrap_or(0)
}

/// The other layers' notes; returns how many (read with `roll_others_ptr`, 4 numbers each:
/// start, length, pitch, layer).
#[unsafe(no_mangle)]
pub extern "C" fn roll_others() -> u32 {
    let raw = with_roll(|r| r.others()).unwrap_or_default();
    let n = raw.len() / 4;
    OTHERS.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            *b = raw;
        }
    });
    u32::try_from(n).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_others_ptr() -> *const f64 {
    OTHERS.with(|b| b.try_borrow().map_or(std::ptr::null(), |b| b.as_ptr()))
}

/// Selects layer `i` for the roll, the keys and the quick edit: 1 if it changed.
#[unsafe(no_mangle)]
pub extern "C" fn roll_layer_select(i: u32) -> u32 {
    with_roll(|r| u32::from(r.select_layer(idx(i)))).unwrap_or(0)
}

/// Adds a layer playing `synth`'s `preset`; its index or −1.
#[unsafe(no_mangle)]
pub extern "C" fn roll_layer_add(synth: u32, preset: u32) -> i32 {
    with_roll(|r| r.add_layer(idx(synth), idx(preset)).and_then(|i| i32::try_from(i).ok()).unwrap_or(-1)).unwrap_or(-1)
}

/// Adds a copy of layer `i`; its index or −1.
#[unsafe(no_mangle)]
pub extern "C" fn roll_layer_dup(i: u32) -> i32 {
    with_roll(|r| r.duplicate_layer(idx(i)).and_then(|i| i32::try_from(i).ok()).unwrap_or(-1)).unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_layer_remove(i: u32) -> u32 {
    with_roll(|r| u32::from(r.remove_layer(idx(i)))).unwrap_or(0)
}

/// Layer `i`'s volume (dB), mute and solo.
#[unsafe(no_mangle)]
pub extern "C" fn roll_layer_mix(i: u32, db: f32, mute: u32, solo: u32) {
    with_roll(|r| r.set_mix(idx(i), db, mute != 0, solo != 0));
}

/// A note recorded from the keys into layer `layer` (see `roll_recorded`). 1 if added.
#[unsafe(no_mangle)]
pub extern "C" fn roll_recorded_to(layer: u32, pitch: u32, start: f64, length: f64, velocity: u32, quantize: u32) -> u32 {
    let (Some(p), true, true) = (note(pitch), start.is_finite(), length.is_finite()) else { return 0 };
    let v = u8::try_from(velocity.min(127)).unwrap_or(100);
    with_roll(|r| u32::from(r.add_recorded_to(idx(layer), p, start as i64, length as i64, v, quantize != 0))).unwrap_or(0)
}

/// Opens the quick edit on layer `i`'s sound with its stored changes; returns how many parameters
/// differ from its preset (read them with `changes_ptr`: send them to that layer's synth).
#[unsafe(no_mangle)]
pub extern "C" fn edit_layer(i: u32) -> u32 {
    let layer = with_roll(|r| r.layers_now().get(idx(i)).cloned()).flatten();
    let Some(l) = layer else { return put_changes(Vec::new()) };
    let mut e = Edit::new(l.synth, l.preset);
    let changes = e.as_mut().map(|e| e.restore(&l.edits, &l.scales)).unwrap_or_default();
    EDIT.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut() {
            *slot = e;
        }
    });
    put_changes(changes)
}

// --- recording from the microphone ------------------------------------------------------------

/// Room for `n` samples (at most ten minutes at 48 kHz): the page writes a take or a block of
/// input there, or reads a result. Allocates.
#[unsafe(no_mangle)]
pub extern "C" fn audio_buf(n: u32) -> *mut f32 {
    with_audio(std::ptr::null_mut(), |a| {
        a.clear();
        a.resize(idx(n).min(MAX_AUDIO), 0.0);
        a.as_mut_ptr()
    })
}

/// Where the samples in `audio_buf` are now (after a call that replaced them).
#[unsafe(no_mangle)]
pub extern "C" fn audio_ptr() -> *mut f32 {
    with_audio(std::ptr::null_mut(), |a| a.as_mut_ptr())
}

/// Where the page writes the next block's microphone input (the audio thread's instance).
#[unsafe(no_mangle)]
pub extern "C" fn input_ptr() -> *mut f32 {
    with_engine(std::ptr::null_mut(), |e| e.input_mut().as_mut_ptr())
}

/// Adds an audio layer; its index, or −1.
#[unsafe(no_mangle)]
pub extern "C" fn layer_add_audio() -> i32 {
    with_engine(-1, |e| e.add_audio_layer().and_then(|i| i32::try_from(i).ok()).unwrap_or(-1))
}

/// Turns layer `layer` into an audio layer: 1 if done.
#[unsafe(no_mangle)]
pub extern "C" fn layer_audio(layer: u32) -> u32 {
    with_engine(0, |e| u32::from(e.make_audio(idx(layer))))
}

/// Turns layer `layer` into a synth layer playing `synth`'s `preset`: 1 if done.
#[unsafe(no_mangle)]
pub extern "C" fn layer_make_synth(layer: u32, synth: u32, preset: u32) -> u32 {
    with_engine(0, |e| u32::from(e.make_synth(idx(layer), idx(synth), idx(preset))))
}

/// Gives audio layer `layer` the samples in `audio_buf` as its take (moved, not copied): 1 if done.
#[unsafe(no_mangle)]
pub extern "C" fn take_set(layer: u32) -> u32 {
    let take = with_audio(Vec::new(), std::mem::take);
    with_engine(0, |e| u32::from(e.set_take(idx(layer), take)))
}

/// Audio layer `layer` plays `samples` later than recorded (earlier when negative).
#[unsafe(no_mangle)]
pub extern "C" fn take_shift(layer: u32, samples: f64) {
    let s = if samples.is_finite() { samples.round().clamp(-1e9, 1e9) as i64 } else { 0 };
    with_engine((), |e| e.set_shift(idx(layer), s));
}

#[unsafe(no_mangle)]
pub extern "C" fn take_len(layer: u32) -> u32 {
    with_engine(0, |e| u32::try_from(e.take_len(idx(layer))).unwrap_or(0))
}

/// Passes the microphone through at `gain` (0: off).
#[unsafe(no_mangle)]
pub extern "C" fn monitor(gain: f32) {
    with_engine((), |e| e.set_monitor(gain));
}

/// The audio thread's sample clock (at the next block).
#[unsafe(no_mangle)]
pub extern "C" fn clock() -> f64 {
    with_engine(0.0, |e| e.clock())
}

/// The clock of the pattern's musical zero, as of the last Play.
#[unsafe(no_mangle)]
pub extern "C" fn seq_zero() -> f64 {
    with_engine(0.0, |e| e.zero())
}

/// Plays the calibration bursts; returns the clock of the first.
#[unsafe(no_mangle)]
pub extern "C" fn cal_start() -> f64 {
    with_engine(-1.0, Engine::calibrate)
}

#[unsafe(no_mangle)]
pub extern "C" fn cal_busy() -> u32 {
    with_engine(0, |e| u32::from(e.calibrating()))
}

/// The round trip in samples from a calibration recording (`n` samples in `audio_buf`, the first
/// at clock `rec_start`; the first burst at clock `first`): −1 too short, −2 not heard,
/// −3 unclear.
#[unsafe(no_mangle)]
pub extern "C" fn cal_measure(rate: f32, rec_start: f64, first: f64, n: u32) -> f64 {
    use crate::take::CalError;
    let rec = audio_in(n);
    match crate::take::round_trip(&rec, rec_start, first, rate) {
        Ok(r) => r.samples as f64,
        Err(CalError::TooShort) => -1.0,
        Err(CalError::NotHeard) => -2.0,
        Err(CalError::Unclear) => -3.0,
    }
}

/// Starts cutting a recording into passes: musical zero at clock `zero`, the round trip
/// `latency` samples, the loop `n` samples; keeps at most `max_passes` passes and
/// `max_samples` samples. 1 if started.
#[unsafe(no_mangle)]
pub extern "C" fn mic_begin(zero: f64, latency: f64, n: f64, max_passes: u32, max_samples: u32) -> u32 {
    let r = crate::take::Recorder::new(zero, latency, n, idx(max_passes), idx(max_samples));
    let ok = r.is_some();
    MIC.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            *m = r;
        }
    });
    u32::from(ok)
}

/// One block of input (`n` samples in `audio_buf`, the first stamped `clock`); returns the whole
/// passes so far.
#[unsafe(no_mangle)]
pub extern "C" fn mic_push(clock: f64, n: u32) -> u32 {
    let data = audio_in(n);
    MIC.with(|m| match m.try_borrow_mut() {
        Ok(mut m) => m.as_mut().map_or(0, |r| {
            r.push(clock, &data);
            u32::try_from(r.passes()).unwrap_or(0)
        }),
        Err(_) => 0,
    })
}

/// Ends the recording; returns how many whole passes it gave (read each with `mic_pass_len` and
/// `mic_pass_ptr`).
#[unsafe(no_mangle)]
pub extern "C" fn mic_end() -> u32 {
    let passes = MIC.with(|m| m.try_borrow_mut().ok().and_then(|mut m| m.take()).map(crate::take::Recorder::finish).unwrap_or_default());
    let n = passes.len();
    PASSES.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            *p = passes;
        }
    });
    u32::try_from(n).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn mic_pass_len(k: u32) -> u32 {
    PASSES.with(|p| p.try_borrow().ok().and_then(|p| p.get(idx(k)).map(Vec::len)).and_then(|n| u32::try_from(n).ok()).unwrap_or(0))
}

#[unsafe(no_mangle)]
pub extern "C" fn mic_pass_ptr(k: u32) -> *const f32 {
    PASSES.with(|p| p.try_borrow().ok().and_then(|p| p.get(idx(k)).map(|v| v.as_ptr())).unwrap_or(std::ptr::null()))
}

/// Resamples the `n` samples in `audio_buf` from `from` to `to` Hz, in place; returns the new
/// length.
#[unsafe(no_mangle)]
pub extern "C" fn audio_resample(from: u32, to: u32, n: u32) -> u32 {
    let data = audio_in(n);
    let out = crate::take::resample(&data, from, to);
    let len = out.len().min(MAX_AUDIO);
    with_audio(0, |a| {
        *a = out;
        a.truncate(len);
        u32::try_from(len).unwrap_or(0)
    })
}

/// The loudest of the `n` samples in `audio_buf`.
#[unsafe(no_mangle)]
pub extern "C" fn audio_peak(n: u32) -> f32 {
    with_audio(0.0, |a| crate::take::peak(a.get(..idx(n).min(a.len())).unwrap_or_default()))
}

// --- audio layers (the page's instance) ---------------------------------------------------------

/// Adds an audio layer; its index or −1.
#[unsafe(no_mangle)]
pub extern "C" fn roll_layer_add_audio() -> i32 {
    with_roll(|r| r.add_audio_layer().and_then(|i| i32::try_from(i).ok()).unwrap_or(-1)).unwrap_or(-1)
}

/// Audio layer `i`'s name, take, alternates, nudge and gain as JSON text (empty: not an audio
/// layer).
#[unsafe(no_mangle)]
pub extern "C" fn roll_audio_json(i: u32) -> u32 {
    let json = with_roll(|r| r.audio(idx(i)).and_then(|a| serde_json::to_string(a).ok())).flatten().unwrap_or_default();
    set_text(&json)
}

/// Audio layer `i`'s nudge (ms) and take gain (dB): 1 if set.
#[unsafe(no_mangle)]
pub extern "C" fn roll_audio_set(i: u32, nudge_ms: f32, gain_db: f32) -> u32 {
    with_roll(|r| u32::from(r.set_audio(idx(i), nudge_ms, gain_db))).unwrap_or(0)
}

/// Renames audio layer `i` to the text in `input_buf`: 1 if done.
#[unsafe(no_mangle)]
pub extern "C" fn roll_audio_rename(i: u32) -> u32 {
    let name = input_text();
    with_roll(|r| u32::from(r.rename_audio(idx(i), &name))).unwrap_or(0)
}

/// A recording's passes for audio layer `i` (a JSON array of takes in `input_buf`, oldest
/// first). Returns, as JSON text, the ids of takes no longer kept (their audio can go).
#[unsafe(no_mangle)]
pub extern "C" fn roll_takes_add(i: u32) -> u32 {
    let takes: Vec<crate::idea::Take> = serde_json::from_str(&input_text()).unwrap_or_default();
    let dropped = with_roll(|r| r.add_takes(idx(i), takes)).unwrap_or_default();
    set_text(&serde_json::to_string(&dropped.iter().map(|t| t.id.as_str()).collect::<Vec<_>>()).unwrap_or_default())
}

/// Audio layer `i` plays its alternate `k`: 1 if done.
#[unsafe(no_mangle)]
pub extern "C" fn roll_take_choose(i: u32, k: u32) -> u32 {
    with_roll(|r| u32::from(r.choose_take(idx(i), idx(k)))).unwrap_or(0)
}

/// Every take the idea holds, as a JSON array of ids.
#[unsafe(no_mangle)]
pub extern "C" fn roll_take_ids() -> u32 {
    set_text(&serde_json::to_string(&with_roll(|r| r.take_ids()).unwrap_or_default()).unwrap_or_default())
}

/// Whether the idea has a take (it then goes to the desktop as a bundle).
#[unsafe(no_mangle)]
pub extern "C" fn export_has_audio() -> u32 {
    with_roll(|r| u32::from(crate::export::has_audio(r))).unwrap_or(0)
}

/// Forgets the takes handed in for a bundle.
#[unsafe(no_mangle)]
pub extern "C" fn export_clear() {
    EXPORT_TAKES.with(|t| {
        if let Ok(mut t) = t.try_borrow_mut() {
            t.clear();
        }
    });
}

/// Layer `layer`'s take for the bundle: the `n` samples in `audio_buf`, at `rate`.
#[unsafe(no_mangle)]
pub extern "C" fn export_take(layer: u32, rate: u32, n: u32) {
    let data = audio_in(n);
    EXPORT_TAKES.with(|t| {
        if let Ok(mut t) = t.try_borrow_mut() {
            t.insert(idx(layer), (data, rate));
        }
    });
}

/// The idea as a session bundle (`.fdawmz`) named with the text in `input_buf`, with the takes
/// handed in; returns its size (read it with `bytes_ptr`), 0 if it could not be made.
#[unsafe(no_mangle)]
pub extern "C" fn export_bundle() -> u32 {
    let name = input_text();
    let bytes = EXPORT_TAKES.with(|t| {
        let t = t.try_borrow().ok()?;
        with_roll(|r| crate::export::bundle(r, &name, &t).ok()).flatten()
    });
    set_bytes(bytes.unwrap_or_default())
}
