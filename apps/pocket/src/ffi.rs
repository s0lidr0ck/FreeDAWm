//! The WebAssembly exports the page and the audio worklet call (wasm32 only). Plain numbers in
//! and out, no glue library: the same module is instantiated twice, once on the page (keyboard
//! layout, preset names) and once in the audio thread (the sound). Each instance has its own
//! memory, so the state here is per instance.
//!
//! The only `unsafe` in this crate is the `no_mangle` attribute that gives each export its name.
//! Pointers handed out point into this instance's own buffers; the JavaScript side reads them
//! right after the call, before calling in again.

use crate::engine::{self, Engine};
use crate::keys::{self, Layout, Mode};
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

/// The last layout's range as text, e.g. "C3–C5".
#[unsafe(no_mangle)]
pub extern "C" fn range_name() -> u32 {
    let range = LAYOUT.with(|s| s.try_borrow().ok().and_then(|s| s.as_ref().map(Layout::range)));
    match range {
        Some((lo, hi)) => set_text(&format!("{}\u{2013}{}", keys::note_name(lo), keys::note_name(hi))),
        None => set_text(""),
    }
}
