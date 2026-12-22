//! The CLAP module: `clap_entry`, a plug-in factory with one descriptor per export, and the
//! plug-in object with the params, state, audio-ports, latency, tail and render extensions.
//!
//! Threads, as the CLAP spec assigns them: `activate`/`deactivate`, state and parameter info run
//! on the main thread, `process`/`reset`/`start_processing` on the audio thread, and
//! `params.flush` on the audio thread while active and the main thread otherwise. The audio-side
//! [`Engine`] sits in an `UnsafeCell` that only the audio-thread calls (and `activate`/
//! `deactivate`, which the host never runs alongside them) touch; everything else goes through
//! the atomics of [`Shared`]. Every exported function catches panics.

#![allow(unsafe_code)]

use crate::core::{Engine, MAX_BLOCK, Shared};
use crate::{Export, VENDOR, VERSION};
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_VALUE,
    CLAP_EVENT_TRANSPORT, CLAP_TRANSPORT_HAS_BEATS_TIMELINE, CLAP_TRANSPORT_HAS_SECONDS_TIMELINE, CLAP_TRANSPORT_HAS_TEMPO,
    CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_PLAYING, CLAP_TRANSPORT_IS_RECORDING, clap_event_header, clap_event_midi, clap_event_note,
    clap_event_param_value, clap_event_transport, clap_input_events, clap_output_events,
};
use clap_sys::ext::audio_ports::{CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, CLAP_PORT_STEREO, clap_audio_port_info, clap_plugin_audio_ports};
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_plugin_latency};
use clap_sys::ext::note_ports::{CLAP_EXT_NOTE_PORTS, CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI, clap_note_port_info, clap_plugin_note_ports};
use clap_sys::ext::params::{
    CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_BYPASS, CLAP_PARAM_IS_ENUM, CLAP_PARAM_IS_STEPPED, CLAP_PARAM_RESCAN_TEXT,
    CLAP_PARAM_RESCAN_VALUES, clap_host_params, clap_param_info, clap_plugin_params,
};
use clap_sys::ext::render::{CLAP_EXT_RENDER, CLAP_RENDER_OFFLINE, clap_plugin_render, clap_plugin_render_mode};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_plugin_state};
use clap_sys::ext::tail::{CLAP_EXT_TAIL, clap_plugin_tail};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR};
use clap_sys::host::clap_host;
use clap_sys::id::{CLAP_INVALID_ID, clap_id};
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::{CLAP_PROCESS_CONTINUE, CLAP_PROCESS_ERROR, clap_process, clap_process_status};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;
use soundcraft_dsp::{Transport, Unit};
use std::cell::UnsafeCell;
use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

/// Runs `f`, turning a panic into `fallback` (a panic never unwinds into the host).
fn guard<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

// ---- descriptors ---------------------------------------------------------------------------

/// One export's descriptor and the C strings it points into (they live as long as the module).
struct Descriptor {
    export: &'static Export,
    desc: clap_plugin_descriptor,
    _strings: Vec<CString>,
    _features: Vec<*const c_char>,
}

/// The pointers in a descriptor point into its own heap strings, never written after it is made.
struct Descriptors(Vec<Descriptor>);
// SAFETY: the descriptors are built once and only read afterwards; the pointers they hold point
// into strings owned by the same never-dropped value.
unsafe impl Sync for Descriptors {}
// SAFETY: as above.
unsafe impl Send for Descriptors {}

fn cstring(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

fn descriptors() -> &'static [Descriptor] {
    static DESCRIPTORS: OnceLock<Descriptors> = OnceLock::new();
    &DESCRIPTORS
        .get_or_init(|| {
            Descriptors(
                crate::exports()
                    .iter()
                    .map(|e| {
                        let strings = vec![
                            cstring(&crate::ids::clap_id(e.id)),
                            cstring(e.name),
                            cstring(VENDOR),
                            cstring(crate::URL),
                            cstring(VERSION),
                            cstring(e.description),
                            cstring(""),
                        ];
                        let mut features: Vec<*const c_char> =
                            e.clap_features.iter().filter_map(|f| CStr::from_bytes_with_nul(f.as_bytes()).ok()).map(CStr::as_ptr).collect();
                        features.push(std::ptr::null());
                        let p = |i: usize| strings.get(i).map_or(std::ptr::null(), |s| s.as_ptr());
                        let desc = clap_plugin_descriptor {
                            clap_version: CLAP_VERSION,
                            id: p(0),
                            name: p(1),
                            vendor: p(2),
                            url: p(3),
                            manual_url: p(6),
                            support_url: p(6),
                            version: p(4),
                            description: p(5),
                            features: features.as_ptr(),
                        };
                        Descriptor { export: e, desc, _strings: strings, _features: features }
                    })
                    .collect(),
            )
        })
        .0
}

// ---- entry and factory ---------------------------------------------------------------------

unsafe extern "C" fn entry_init(_path: *const c_char) -> bool {
    guard(false, || !descriptors().is_empty())
}

unsafe extern "C" fn entry_deinit() {}

unsafe extern "C" fn entry_get_factory(id: *const c_char) -> *const c_void {
    guard(std::ptr::null(), || {
        if id.is_null() {
            return std::ptr::null();
        }
        // SAFETY: the host passes a NUL-terminated factory id.
        let id = unsafe { CStr::from_ptr(id) };
        if id == CLAP_PLUGIN_FACTORY_ID { (&raw const FACTORY).cast() } else { std::ptr::null() }
    })
}

/// The CLAP module's entry point (the one symbol every host looks up).
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static clap_entry: clap_plugin_entry =
    clap_plugin_entry { clap_version: CLAP_VERSION, init: Some(entry_init), deinit: Some(entry_deinit), get_factory: Some(entry_get_factory) };

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(factory_count),
    get_plugin_descriptor: Some(factory_descriptor),
    create_plugin: Some(factory_create),
};

unsafe extern "C" fn factory_count(_f: *const clap_plugin_factory) -> u32 {
    guard(0, || u32::try_from(descriptors().len()).unwrap_or(0))
}

unsafe extern "C" fn factory_descriptor(_f: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor {
    guard(std::ptr::null(), || descriptors().get(index as usize).map_or(std::ptr::null(), |d| &raw const d.desc))
}

unsafe extern "C" fn factory_create(_f: *const clap_plugin_factory, host: *const clap_host, id: *const c_char) -> *const clap_plugin {
    guard(std::ptr::null(), || {
        if id.is_null() || host.is_null() {
            return std::ptr::null();
        }
        // SAFETY: the host passes a NUL-terminated plug-in id.
        let id = unsafe { CStr::from_ptr(id) };
        let Some(d) = descriptors().iter().find(|d| {
            // SAFETY: our own NUL-terminated id.
            !d.desc.id.is_null() && unsafe { CStr::from_ptr(d.desc.id) } == id
        }) else {
            return std::ptr::null();
        };
        let Some(shared) = Shared::new(d.export) else { return std::ptr::null() };
        let raw = Box::into_raw(Box::new(Instance {
            plugin: clap_plugin {
                desc: &raw const d.desc,
                plugin_data: std::ptr::null_mut(),
                init: Some(plugin_init),
                destroy: Some(plugin_destroy),
                activate: Some(plugin_activate),
                deactivate: Some(plugin_deactivate),
                start_processing: Some(plugin_start_processing),
                stop_processing: Some(plugin_stop_processing),
                reset: Some(plugin_reset),
                process: Some(plugin_process),
                get_extension: Some(plugin_get_extension),
                on_main_thread: Some(plugin_on_main_thread),
            },
            host,
            engine: UnsafeCell::new(Engine::new(Arc::clone(&shared))),
            shared,
            offline: AtomicBool::new(false),
            reported_latency: AtomicU32::new(0),
            restart_requested: AtomicBool::new(false),
        }));
        // SAFETY: `raw` is the live instance just made; `plugin_data` points back at it.
        unsafe { (*raw).plugin.plugin_data = raw.cast() };
        // SAFETY: as above; `plugin` is its first field.
        unsafe { &raw const (*raw).plugin }
    })
}

// ---- the plug-in object --------------------------------------------------------------------

#[repr(C)]
struct Instance {
    plugin: clap_plugin,
    host: *const clap_host,
    shared: Arc<Shared>,
    /// Audio-thread state (see the module docs).
    engine: UnsafeCell<Engine>,
    offline: AtomicBool,
    /// The latency the host last read.
    reported_latency: AtomicU32,
    restart_requested: AtomicBool,
}

/// The instance behind a `clap_plugin` pointer.
///
/// # Safety
/// `p` is null or a plug-in this module made and has not destroyed.
unsafe fn inst<'a>(p: *const clap_plugin) -> Option<&'a Instance> {
    // SAFETY: the caller's contract; `plugin_data` points at the instance.
    let p = unsafe { p.as_ref() }?;
    // SAFETY: as above.
    unsafe { p.plugin_data.cast::<Instance>().cast_const().as_ref() }
}

impl Instance {
    /// The audio-side engine.
    ///
    /// # Safety
    /// Only from the audio-thread calls, `activate`/`deactivate`, or (inactive) the main thread:
    /// the host never runs two of those at once.
    #[allow(clippy::mut_from_ref)]
    unsafe fn engine(&self) -> &mut Engine {
        // SAFETY: the caller's contract.
        unsafe { &mut *self.engine.get() }
    }

    /// Asks the host to restart the plug-in (thread-safe) so it reads the new latency.
    fn request_restart(&self) {
        if self.restart_requested.swap(true, Ordering::AcqRel) {
            return;
        }
        // SAFETY: the host outlives its plug-ins; `request_restart` is thread-safe.
        if let Some(f) = unsafe { self.host.as_ref() }.and_then(|h| h.request_restart) {
            // SAFETY: as above.
            unsafe { f(self.host) };
        }
    }

    /// Tells the host every parameter value changed (main thread: after a state load).
    fn rescan_values(&self) {
        // SAFETY: the host outlives its plug-ins; `get_extension` is callable from the main thread.
        let Some(get) = unsafe { self.host.as_ref() }.and_then(|h| h.get_extension) else { return };
        // SAFETY: as above; the id is a NUL-terminated constant.
        let ext = unsafe { get(self.host, CLAP_EXT_PARAMS.as_ptr()) }.cast::<clap_host_params>();
        // SAFETY: the host's params extension (or null), valid as long as the host.
        if let Some(rescan) = unsafe { ext.as_ref() }.and_then(|e| e.rescan) {
            // SAFETY: main thread, as the extension requires.
            unsafe { rescan(self.host, CLAP_PARAM_RESCAN_VALUES | CLAP_PARAM_RESCAN_TEXT) };
        }
    }
}

unsafe extern "C" fn plugin_init(_p: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy(p: *const clap_plugin) {
    guard((), || {
        // SAFETY: a plug-in we made.
        if let Some(i) = unsafe { inst(p) } {
            let raw = std::ptr::from_ref(i).cast_mut();
            // SAFETY: made with `Box::into_raw`; the host destroys it once.
            drop(unsafe { Box::from_raw(raw) });
        }
    });
}

unsafe extern "C" fn plugin_activate(p: *const clap_plugin, sample_rate: f64, _min: u32, max: u32) -> bool {
    // SAFETY: a plug-in we made.
    let Some(i) = (unsafe { inst(p) }) else { return false };
    // SAFETY: `activate` runs on the main thread with no audio-thread call (CLAP spec).
    let engine = unsafe { i.engine() };
    let ok = guard(false, || {
        engine.set_offline(i.offline.load(Ordering::Acquire));
        let max = (max as usize).clamp(1, MAX_BLOCK);
        // A CLAP host hands over a buffer for every output port: each extra output is taken.
        for k in 0..i.shared.extra_outputs().len() {
            i.shared.set_output_taken(k, true);
        }
        if !engine.activate(sample_rate, max, 2) {
            return false;
        }
        i.reported_latency.store(i.shared.latency(), Ordering::Release);
        i.restart_requested.store(false, Ordering::Release);
        true
    });
    if !ok {
        engine.poison();
    }
    ok
}

unsafe extern "C" fn plugin_deactivate(p: *const clap_plugin) {
    guard((), || {
        // SAFETY: a plug-in we made; `deactivate` runs with no audio-thread call.
        if let Some(i) = unsafe { inst(p) } {
            unsafe { i.engine() }.deactivate();
        }
    });
}

unsafe extern "C" fn plugin_start_processing(_p: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn plugin_stop_processing(_p: *const clap_plugin) {}

unsafe extern "C" fn plugin_reset(p: *const clap_plugin) {
    guard((), || {
        // SAFETY: a plug-in we made; `reset` is an audio-thread call.
        if let Some(i) = unsafe { inst(p) } {
            unsafe { i.engine() }.reset();
        }
    });
}

unsafe extern "C" fn plugin_on_main_thread(_p: *const clap_plugin) {}

/// The host's transport event as FreeDAWm's transport.
fn transport_of(t: &clap_event_transport) -> Transport {
    let tempo = if t.flags & CLAP_TRANSPORT_HAS_TEMPO != 0 && t.tempo.is_finite() && t.tempo > 0.0 { t.tempo } else { 120.0 };
    let (num, den) = if t.flags & CLAP_TRANSPORT_HAS_TIME_SIGNATURE != 0 && t.tsig_num > 0 && t.tsig_denom > 0 {
        (u32::from(t.tsig_num), u32::from(t.tsig_denom))
    } else {
        (4, 4)
    };
    let beats = t.flags & CLAP_TRANSPORT_HAS_BEATS_TIMELINE != 0;
    let quarters = if beats { t.song_pos_beats as f64 / CLAP_BEATTIME_FACTOR as f64 } else { 0.0 };
    let bar_start = if beats { t.bar_start as f64 / CLAP_BEATTIME_FACTOR as f64 } else { 0.0 };
    let seconds = if t.flags & CLAP_TRANSPORT_HAS_SECONDS_TIMELINE != 0 { t.song_pos_seconds as f64 / CLAP_SECTIME_FACTOR as f64 } else { 0.0 };
    Transport {
        playing: t.flags & CLAP_TRANSPORT_IS_PLAYING != 0,
        recording: t.flags & CLAP_TRANSPORT_IS_RECORDING != 0,
        tempo,
        numerator: num,
        denominator: den,
        samples: 0,
        seconds,
        quarters,
        bar_start,
        bar: i64::from(t.bar_number),
    }
}

/// Queues the parameter changes of an input event list (and the transport it carries).
///
/// # Safety
/// `events` is null or a live host event list.
unsafe fn read_events(shared: &Shared, engine: &mut Engine, events: *const clap_input_events) {
    // SAFETY: the caller's contract.
    let Some(list) = (unsafe { events.as_ref() }) else { return };
    let (Some(size), Some(get)) = (list.size, list.get) else { return };
    // SAFETY: a live list.
    let n = unsafe { size(events) }.min(65_536);
    for k in 0..n {
        // SAFETY: index below the size.
        let h: *const clap_event_header = unsafe { get(events, k) };
        // SAFETY: an event header the host gave (or null).
        let Some(head) = (unsafe { h.as_ref() }) else { continue };
        if head.space_id != CLAP_CORE_EVENT_SPACE_ID {
            continue;
        }
        if head.type_ == CLAP_EVENT_PARAM_VALUE && head.size as usize >= std::mem::size_of::<clap_event_param_value>() {
            // SAFETY: the header says it is a parameter-value event of that size.
            let e = unsafe { &*h.cast::<clap_event_param_value>() };
            if let Some(index) = shared.index_of(e.param_id) {
                engine.queue_change(head.time, index, e.value as f32);
            }
        } else if head.type_ == CLAP_EVENT_TRANSPORT && head.size as usize >= std::mem::size_of::<clap_event_transport>() {
            // SAFETY: the header says it is a transport event of that size.
            let t = unsafe { &*h.cast::<clap_event_transport>() };
            engine.set_transport(&transport_of(t));
        } else if !shared.info.is_instrument {
            // Notes only reach an instrument.
        } else if (head.type_ == CLAP_EVENT_NOTE_ON || head.type_ == CLAP_EVENT_NOTE_OFF || head.type_ == CLAP_EVENT_NOTE_CHOKE)
            && head.size as usize >= std::mem::size_of::<clap_event_note>()
        {
            // SAFETY: the header says it is a note event of that size.
            let e = unsafe { &*h.cast::<clap_event_note>() };
            // A key or channel of -1 (a wildcard) has no MIDI note: skipped.
            let (Ok(key), Ok(ch)) = (u8::try_from(e.key), u8::try_from(e.channel)) else { continue };
            if key > 127 || e.port_index > 0 {
                continue;
            }
            let vel = if e.velocity.is_finite() { (e.velocity.clamp(0.0, 1.0) * 127.0).round() as u8 } else { 0 };
            let msg = match head.type_ {
                // Velocity 0 would be a note off in MIDI: the softest note instead.
                CLAP_EVENT_NOTE_ON => [0x90 | (ch & 0x0F), key, vel.max(1)],
                CLAP_EVENT_NOTE_OFF => [0x80 | (ch & 0x0F), key, vel],
                _ => [0x80 | (ch & 0x0F), key, 0],
            };
            engine.queue_midi(head.time, msg);
        } else if head.type_ == CLAP_EVENT_MIDI && head.size as usize >= std::mem::size_of::<clap_event_midi>() {
            // SAFETY: the header says it is a MIDI event of that size.
            let e = unsafe { &*h.cast::<clap_event_midi>() };
            if e.port_index == 0 && (0x80..0xF0).contains(&e.data[0]) {
                engine.queue_midi(head.time, e.data);
            }
        }
    }
}

/// Pushes the MIDI the engine emitted in its last run (`start` frames into the host block) to the
/// host: notes as CLAP note events, anything else as a MIDI event.
///
/// # Safety
/// `events` is null or a live host output event list.
unsafe fn send_midi(events: *const clap_output_events, engine: &Engine, start: usize) {
    // SAFETY: the caller's contract.
    let Some(push) = (unsafe { events.as_ref() }).and_then(|l| l.try_push) else { return };
    for e in engine.midi_out() {
        let time = u32::try_from(start.saturating_add(e.offset as usize)).unwrap_or(u32::MAX);
        let [status, d1, d2] = e.msg;
        let head = |type_: u16, size: usize| clap_event_header { size: size as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: 0 };
        match status & 0xF0 {
            0x80 | 0x90 => {
                let on = status & 0xF0 == 0x90 && d2 > 0;
                let note = clap_event_note {
                    header: head(if on { CLAP_EVENT_NOTE_ON } else { CLAP_EVENT_NOTE_OFF }, std::mem::size_of::<clap_event_note>()),
                    note_id: -1,
                    port_index: 0,
                    channel: i16::from(status & 0x0F),
                    key: i16::from(d1 & 0x7F),
                    velocity: f64::from(d2 & 0x7F) / 127.0,
                };
                // SAFETY: a live list; the event is a local the host copies.
                unsafe { push(events, &raw const note.header) };
            }
            _ => {
                let midi = clap_event_midi { header: head(CLAP_EVENT_MIDI, std::mem::size_of::<clap_event_midi>()), port_index: 0, data: e.msg };
                // SAFETY: as above.
                unsafe { push(events, &raw const midi.header) };
            }
        }
    }
}

/// Channel `c` of a host buffer (the last one for a higher `c`), or null.
///
/// # Safety
/// `b` is null or a valid buffer with `channel_count` 32-bit channel pointers (or null data).
unsafe fn channel(b: *const clap_audio_buffer, c: usize) -> *mut f32 {
    // SAFETY: the caller's contract.
    let Some(b) = (unsafe { b.as_ref() }) else { return std::ptr::null_mut() };
    let n = b.channel_count as usize;
    if n == 0 || b.data32.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: index below `channel_count`.
    unsafe { b.data32.add(c.min(n - 1)).read() }
}

unsafe extern "C" fn plugin_process(p: *const clap_plugin, process: *const clap_process) -> clap_process_status {
    // SAFETY: a plug-in we made.
    let Some(i) = (unsafe { inst(p) }) else { return CLAP_PROCESS_ERROR };
    // SAFETY: the host's process data (or null).
    let Some(pr) = (unsafe { process.as_ref() }) else { return CLAP_PROCESS_ERROR };
    // SAFETY: `process` is an audio-thread call.
    let engine = unsafe { i.engine() };
    let frames = pr.frames_count as usize;
    let out = if pr.audio_outputs_count > 0 { pr.audio_outputs.cast_const() } else { std::ptr::null() };
    // SAFETY: the host's output buffer (or null).
    let out_ch = unsafe { out.as_ref() }.map_or(0, |b| b.channel_count as usize);
    let r = guard(false, || {
        // SAFETY: the host's transport (or null).
        if let Some(t) = unsafe { pr.transport.as_ref() } {
            engine.set_transport(&transport_of(t));
        }
        // SAFETY: the host's input events.
        unsafe { read_events(&i.shared, engine, pr.in_events) };
        let instrument = i.shared.info.is_instrument;
        let main_in = if pr.audio_inputs_count > 0 && !instrument { pr.audio_inputs } else { std::ptr::null() };
        let key_port = usize::from(!instrument);
        let key_in = if pr.audio_inputs_count as usize > key_port && i.shared.info.sidechain && !pr.audio_inputs.is_null() {
            // SAFETY: more than `key_port` input buffers.
            unsafe { pr.audio_inputs.add(key_port) }
        } else {
            std::ptr::null()
        };
        let extra_outs = (pr.audio_outputs_count as usize).saturating_sub(1).min(i.shared.extra_outputs().len());
        // SAFETY: the host's sidechain buffer (or null).
        let has_key = !unsafe { channel(key_in, 0) }.is_null();
        let ch = engine.channels();
        let mb = engine.max_block().max(1);
        if frames == 0 {
            engine.run(0, false, true);
        }
        let mut start = 0;
        while start < frames {
            let n = (frames - start).min(mb);
            for c in 0..ch {
                // SAFETY: the host's input buffer, `frames` samples per channel.
                let src = unsafe { channel(main_in, c) };
                if let Some(dst) = engine.input_mut(c).and_then(|s| s.get_mut(..n)) {
                    if src.is_null() {
                        dst.fill(0.0);
                    } else {
                        // SAFETY: `start + n` <= `frames` samples of a host channel.
                        dst.copy_from_slice(unsafe { std::slice::from_raw_parts(src.add(start), n) });
                    }
                }
                if has_key {
                    // SAFETY: the host's sidechain buffer, `frames` samples per channel.
                    let k = unsafe { channel(key_in, c) };
                    if let (Some(dst), false) = (engine.key_mut(c).and_then(|s| s.get_mut(..n)), k.is_null()) {
                        // SAFETY: as above.
                        dst.copy_from_slice(unsafe { std::slice::from_raw_parts(k.add(start), n) });
                    }
                }
            }
            engine.run(n, has_key, start + n >= frames);
            if i.shared.info.midi_out {
                // SAFETY: the host's output event list (or null), live for this call.
                unsafe { send_midi(pr.out_events, engine, start) };
            }
            for c in 0..out_ch {
                // SAFETY: the host's output buffer.
                let dst = unsafe { channel(out, c) };
                if let (Some(src), false) = (engine.output(c.min(ch.saturating_sub(1))).and_then(|s| s.get(..n)), dst.is_null()) {
                    // SAFETY: `start + n` <= `frames` samples, written after reading the input.
                    unsafe { std::slice::from_raw_parts_mut(dst.add(start), n) }.copy_from_slice(src);
                }
            }
            for k in 0..extra_outs {
                // SAFETY: more than `k + 1` output buffers.
                let port = unsafe { pr.audio_outputs.add(k + 1) }.cast_const();
                // SAFETY: the host's buffer.
                let port_ch = unsafe { port.as_ref() }.map_or(0, |b| b.channel_count as usize);
                for c in 0..port_ch.min(2) {
                    // SAFETY: the host's buffer, `frames` samples per channel.
                    let dst = unsafe { channel(port, c) };
                    if let (Some(src), false) = (engine.extra_output(k, c).and_then(|s| s.get(..n)), dst.is_null()) {
                        // SAFETY: `start + n` <= `frames` samples of a host channel.
                        unsafe { std::slice::from_raw_parts_mut(dst.add(start), n) }.copy_from_slice(src);
                    }
                }
            }
            start += n;
        }
        true
    });
    if !r {
        engine.poison();
        for c in 0..out_ch {
            // SAFETY: the host's output buffer.
            let dst = unsafe { channel(out, c) };
            if !dst.is_null() {
                // SAFETY: `frames` samples of a host channel.
                unsafe { std::slice::from_raw_parts_mut(dst, frames) }.fill(0.0);
            }
        }
        return CLAP_PROCESS_ERROR;
    }
    if i.shared.latency() != i.reported_latency.load(Ordering::Acquire) {
        i.request_restart();
    }
    CLAP_PROCESS_CONTINUE
}

unsafe extern "C" fn plugin_get_extension(_p: *const clap_plugin, id: *const c_char) -> *const c_void {
    guard(std::ptr::null(), || {
        if id.is_null() {
            return std::ptr::null();
        }
        // SAFETY: the host passes a NUL-terminated extension id.
        let id = unsafe { CStr::from_ptr(id) };
        if id == CLAP_EXT_PARAMS {
            (&raw const PARAMS).cast()
        } else if id == CLAP_EXT_STATE {
            (&raw const STATE).cast()
        } else if id == CLAP_EXT_AUDIO_PORTS {
            (&raw const AUDIO_PORTS).cast()
        } else if id == CLAP_EXT_LATENCY {
            (&raw const LATENCY).cast()
        } else if id == CLAP_EXT_TAIL {
            (&raw const TAIL).cast()
        } else if id == CLAP_EXT_RENDER {
            (&raw const RENDER).cast()
        } else if id == CLAP_EXT_NOTE_PORTS {
            (&raw const NOTE_PORTS).cast()
        } else {
            std::ptr::null()
        }
    })
}

// ---- params --------------------------------------------------------------------------------

static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_get_info),
    get_value: Some(params_get_value),
    value_to_text: Some(params_value_to_text),
    text_to_value: Some(params_text_to_value),
    flush: Some(params_flush),
};

fn put_c8(dst: &mut [c_char], s: &str) {
    let n = s.len().min(dst.len().saturating_sub(1));
    for (d, b) in dst.iter_mut().zip(s.bytes().take(n)) {
        *d = b as c_char;
    }
    if let Some(z) = dst.get_mut(n) {
        *z = 0;
    }
}

unsafe extern "C" fn params_count(p: *const clap_plugin) -> u32 {
    guard(0, || {
        // SAFETY: a plug-in we made.
        unsafe { inst(p) }.map_or(0, |i| u32::try_from(i.shared.count()).unwrap_or(0))
    })
}

unsafe extern "C" fn params_get_info(p: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    guard(false, || {
        // SAFETY: a plug-in we made; the host's writable info (or null).
        let (Some(i), Some(info)) = (unsafe { inst(p) }, unsafe { info.as_mut() }) else { return false };
        let idx = index as usize;
        let (Some(pi), Some(id)) = (i.shared.param(idx), i.shared.id_at(idx)) else { return false };
        let mut flags = CLAP_PARAM_IS_AUTOMATABLE;
        match pi.unit {
            Unit::Toggle => flags |= CLAP_PARAM_IS_STEPPED,
            Unit::Choice => flags |= CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM,
            _ => {}
        }
        if i.shared.bypass_index() == Some(idx) {
            flags |= CLAP_PARAM_IS_BYPASS;
        }
        info.id = id;
        info.flags = flags;
        info.cookie = std::ptr::null_mut();
        put_c8(&mut info.name, pi.name);
        put_c8(&mut info.module, pi.group);
        info.min_value = f64::from(pi.min);
        info.max_value = f64::from(pi.max);
        info.default_value = f64::from(pi.default);
        true
    })
}

unsafe extern "C" fn params_get_value(p: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    guard(false, || {
        // SAFETY: a plug-in we made.
        let Some(i) = (unsafe { inst(p) }) else { return false };
        let Some(idx) = i.shared.index_of(id) else { return false };
        if out.is_null() {
            return false;
        }
        // SAFETY: the host's writable out-value.
        unsafe { out.write(f64::from(i.shared.value(idx))) };
        true
    })
}

unsafe extern "C" fn params_value_to_text(p: *const clap_plugin, id: clap_id, value: f64, buf: *mut c_char, cap: u32) -> bool {
    guard(false, || {
        // SAFETY: a plug-in we made.
        let Some(i) = (unsafe { inst(p) }) else { return false };
        let Some(idx) = i.shared.index_of(id) else { return false };
        if buf.is_null() || cap == 0 {
            return false;
        }
        let text = i.shared.text(idx, value as f32);
        // SAFETY: the host's buffer of `cap` bytes.
        put_c8(unsafe { std::slice::from_raw_parts_mut(buf, cap as usize) }, &text);
        true
    })
}

unsafe extern "C" fn params_text_to_value(p: *const clap_plugin, id: clap_id, text: *const c_char, out: *mut f64) -> bool {
    guard(false, || {
        // SAFETY: a plug-in we made.
        let Some(i) = (unsafe { inst(p) }) else { return false };
        let Some(idx) = i.shared.index_of(id) else { return false };
        if text.is_null() || out.is_null() {
            return false;
        }
        // SAFETY: a NUL-terminated string from the host.
        let s = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        let Some(v) = i.shared.parse(idx, &s) else { return false };
        // SAFETY: the host's writable out-value.
        unsafe { out.write(f64::from(v)) };
        true
    })
}

unsafe extern "C" fn params_flush(p: *const clap_plugin, events: *const clap_input_events, _out: *const clap_output_events) {
    guard((), || {
        // SAFETY: a plug-in we made.
        let Some(i) = (unsafe { inst(p) }) else { return };
        if i.shared.is_active() {
            // SAFETY: while active, `flush` is an audio-thread call, never alongside `process`.
            let engine = unsafe { i.engine() };
            // SAFETY: the host's events.
            unsafe { read_events(&i.shared, engine, events) };
            engine.run(0, false, true);
        } else {
            // Inactive: straight into the shared values; the engine takes them on activation.
            // SAFETY: the host's event list (or null).
            let Some(list) = (unsafe { events.as_ref() }) else { return };
            let (Some(size), Some(get)) = (list.size, list.get) else { return };
            // SAFETY: a live list.
            for k in 0..unsafe { size(events) }.min(65_536) {
                // SAFETY: index below the size.
                let h = unsafe { get(events, k) };
                // SAFETY: an event header (or null).
                let Some(head) = (unsafe { h.as_ref() }) else { continue };
                if head.space_id == CLAP_CORE_EVENT_SPACE_ID
                    && head.type_ == CLAP_EVENT_PARAM_VALUE
                    && head.size as usize >= std::mem::size_of::<clap_event_param_value>()
                {
                    // SAFETY: a parameter-value event of that size.
                    let e = unsafe { &*h.cast::<clap_event_param_value>() };
                    if let Some(idx) = i.shared.index_of(e.param_id) {
                        i.shared.set_from_outside(idx, e.value as f32);
                    }
                }
            }
        }
    });
}

// ---- state ---------------------------------------------------------------------------------

static STATE: clap_plugin_state = clap_plugin_state { save: Some(state_save), load: Some(state_load) };

unsafe extern "C" fn state_save(p: *const clap_plugin, stream: *const clap_ostream) -> bool {
    guard(false, || {
        // SAFETY: a plug-in we made; the host's stream (or null).
        let (Some(i), Some(s)) = (unsafe { inst(p) }, unsafe { stream.as_ref() }) else { return false };
        let Some(write) = s.write else { return false };
        let blob = i.shared.save_state(&i.shared.engine_state());
        let mut at = 0usize;
        while at < blob.len() {
            let rest = blob.get(at..).unwrap_or(&[]);
            // SAFETY: a live stream; `rest` is readable.
            let w = unsafe { write(stream, rest.as_ptr().cast(), rest.len() as u64) };
            if w <= 0 {
                return false;
            }
            at += usize::try_from(w).unwrap_or(rest.len()).min(rest.len());
        }
        true
    })
}

unsafe extern "C" fn state_load(p: *const clap_plugin, stream: *const clap_istream) -> bool {
    guard(false, || {
        // SAFETY: a plug-in we made; the host's stream (or null).
        let (Some(i), Some(s)) = (unsafe { inst(p) }, unsafe { stream.as_ref() }) else { return false };
        let Some(read) = s.read else { return false };
        let mut data = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            // SAFETY: a live stream; `chunk` is writable.
            let r = unsafe { read(stream, chunk.as_mut_ptr().cast(), chunk.len() as u64) };
            if r <= 0 {
                break;
            }
            let n = usize::try_from(r).unwrap_or(0).min(chunk.len());
            data.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
            if data.len() > (16 << 20) {
                return false;
            }
        }
        if i.shared.load_state(&data).is_none() {
            return false;
        }
        i.rescan_values();
        true
    })
}

// ---- audio ports, latency, tail, render ----------------------------------------------------

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(ports_count), get: Some(ports_get) };

unsafe extern "C" fn ports_count(p: *const clap_plugin, is_input: bool) -> u32 {
    guard(0, || {
        // SAFETY: a plug-in we made.
        let Some(i) = (unsafe { inst(p) }) else { return 0 };
        let n = if is_input {
            usize::from(!i.shared.info.is_instrument) + usize::from(i.shared.info.sidechain)
        } else {
            1 + i.shared.extra_outputs().len()
        };
        u32::try_from(n).unwrap_or(0)
    })
}

unsafe extern "C" fn ports_get(p: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool {
    guard(false, || {
        // SAFETY: a plug-in we made; the host's writable info (or null).
        let (Some(i), Some(info)) = (unsafe { inst(p) }, unsafe { info.as_mut() }) else { return false };
        let instrument = i.shared.info.is_instrument;
        let key_port = u32::from(!instrument);
        let extra = index.checked_sub(1).and_then(|k| i.shared.extra_outputs().get(k as usize));
        let (id, name, flags, pair) = match (is_input, index) {
            (true, 0) if !instrument => (0, "Input", CLAP_AUDIO_PORT_IS_MAIN, 1),
            (true, k) if k == key_port && i.shared.info.sidechain => (2, "Sidechain", 0, CLAP_INVALID_ID),
            (false, 0) => (1, "Output", CLAP_AUDIO_PORT_IS_MAIN, if instrument { CLAP_INVALID_ID } else { 0 }),
            // An instrument's extra outputs: ids 3 and up.
            (false, k) if extra.is_some() => (2 + k, extra.map_or("", String::as_str), 0, CLAP_INVALID_ID),
            _ => return false,
        };
        info.id = id;
        put_c8(&mut info.name, name);
        info.flags = flags;
        info.channel_count = 2;
        info.port_type = CLAP_PORT_STEREO.as_ptr();
        info.in_place_pair = pair;
        true
    })
}

static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_ports_count), get: Some(note_ports_get) };

/// An instrument's note input, Shale's MIDI out: one note port each.
unsafe extern "C" fn note_ports_count(p: *const clap_plugin, is_input: bool) -> u32 {
    guard(0, || {
        // SAFETY: a plug-in we made.
        let Some(i) = (unsafe { inst(p) }) else { return 0 };
        u32::from(if is_input { i.shared.info.is_instrument } else { i.shared.info.midi_out })
    })
}

unsafe extern "C" fn note_ports_get(p: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_note_port_info) -> bool {
    guard(false, || {
        // SAFETY: a plug-in we made; the host's writable info (or null).
        let (Some(i), Some(info)) = (unsafe { inst(p) }, unsafe { info.as_mut() }) else { return false };
        let has = if is_input { i.shared.info.is_instrument } else { i.shared.info.midi_out };
        if index != 0 || !has {
            return false;
        }
        info.id = 0;
        info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
        info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        put_c8(&mut info.name, if is_input { "MIDI In" } else { "MIDI Out" });
        true
    })
}

static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency_get) };

unsafe extern "C" fn latency_get(p: *const clap_plugin) -> u32 {
    guard(0, || {
        // SAFETY: a plug-in we made.
        let Some(i) = (unsafe { inst(p) }) else { return 0 };
        let l = i.shared.latency();
        i.reported_latency.store(l, Ordering::Release);
        l
    })
}

static TAIL: clap_plugin_tail = clap_plugin_tail { get: Some(tail_get) };

unsafe extern "C" fn tail_get(p: *const clap_plugin) -> u32 {
    guard(0, || {
        // SAFETY: a plug-in we made.
        unsafe { inst(p) }.map_or(0, |i| i.shared.tail())
    })
}

static RENDER: clap_plugin_render = clap_plugin_render { has_hard_realtime_requirement: Some(render_hard_realtime), set: Some(render_set) };

unsafe extern "C" fn render_hard_realtime(_p: *const clap_plugin) -> bool {
    false
}

/// Offline rendering takes effect at the next activation (the engines read it in `prepare`).
unsafe extern "C" fn render_set(p: *const clap_plugin, mode: clap_plugin_render_mode) -> bool {
    guard(false, || {
        // SAFETY: a plug-in we made.
        let Some(i) = (unsafe { inst(p) }) else { return false };
        i.offline.store(mode == CLAP_RENDER_OFFLINE, Ordering::Release);
        true
    })
}
