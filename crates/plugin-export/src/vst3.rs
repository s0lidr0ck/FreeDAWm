//! The VST3 module: `GetPluginFactory` and one single-component audio effect class per export.
//!
//! The interfaces are written out here by hand from the VST3 SDK's documented ABI (MIT since
//! 2025; no SDK file is used or copied): COM-style objects whose first field is a pointer to a
//! table of `extern "system"` functions, interface ids as `INLINE_UID` lays them out, results as
//! the SDK's `tresult` values for the platform.
//!
//! **Single component.** Each instance is one object that is the audio processor
//! (`IComponent` + `IAudioProcessor`) and the edit controller (`IEditController`) at once, as the
//! SDK's `SingleComponentEffect` is. There is no editor to run in another process, so the split
//! model's messaging (and keeping two parameter copies in step) would buy nothing; hosts ask the
//! component for `IEditController` first (FreeDAWm's own host does too). Not `kDistributable`.
//!
//! Threads: the processing calls (`setupProcessing`, `setActive`, `process`) reach the
//! audio-side [`Engine`] through an `UnsafeCell`, which the VST3 threading contract keeps from
//! running at the same time; the controller calls (any thread) touch only the atomics of
//! [`Shared`]. A state loaded while processing is picked up before the next block. Every
//! exported function catches panics: none unwinds into the host.

#![allow(unsafe_code)]

use crate::core::{Engine, MAX_BLOCK, Shared};
use crate::{Export, VENDOR, VERSION};
use soundcraft_dsp::Transport;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void};
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

type TResult = i32;
type Tuid = [u8; 16];
type ParamId = u32;
type Speaker = u64;

#[cfg(windows)]
mod results {
    pub const OK: i32 = 0;
    pub const FALSE: i32 = 1;
    pub const NO_INTERFACE: i32 = 0x8000_4002_u32 as i32;
    pub const INVALID_ARGUMENT: i32 = 0x8007_0057_u32 as i32;
    pub const NOT_IMPLEMENTED: i32 = 0x8000_4001_u32 as i32;
}
#[cfg(not(windows))]
mod results {
    pub const OK: i32 = 0;
    pub const FALSE: i32 = 1;
    pub const NO_INTERFACE: i32 = -1;
    pub const INVALID_ARGUMENT: i32 = 2;
    pub const NOT_IMPLEMENTED: i32 = 3;
}
use results::*;

/// `INLINE_UID(a, b, c, d)` in memory (COM GUID order on Windows).
const fn uid(a: u32, b: u32, c: u32, d: u32) -> Tuid {
    let (a, b, c, d) = (a.to_be_bytes(), b.to_be_bytes(), c.to_be_bytes(), d.to_be_bytes());
    if cfg!(windows) {
        [a[3], a[2], a[1], a[0], b[1], b[0], b[3], b[2], c[0], c[1], c[2], c[3], d[0], d[1], d[2], d[3]]
    } else {
        [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3], c[0], c[1], c[2], c[3], d[0], d[1], d[2], d[3]]
    }
}

const FUNKNOWN_IID: Tuid = uid(0x0000_0000, 0x0000_0000, 0xC000_0000, 0x0000_0046);
const IPLUGINBASE_IID: Tuid = uid(0x2288_8DDB, 0x156E_45AE, 0x8358_B348, 0x0819_0625);
const IPLUGINFACTORY_IID: Tuid = uid(0x7A4D_811C, 0x5211_4A1F, 0xAED9_D2EE, 0x0B43_BF9F);
const IPLUGINFACTORY2_IID: Tuid = uid(0x0007_B650, 0xF24B_4C0B, 0xA464_EDB9, 0xF00B_2ABB);
const IPLUGINFACTORY3_IID: Tuid = uid(0x4555_A2AB, 0xC123_4E57, 0x9B12_2910, 0x3687_8931);
const ICOMPONENT_IID: Tuid = uid(0xE831_FF31, 0xF2D5_4301, 0x928E_BBEE, 0x2569_7802);
const IAUDIOPROCESSOR_IID: Tuid = uid(0x4204_3F99, 0xB7DA_453C, 0xA569_E79D, 0x9AAE_C33D);
const IEDITCONTROLLER_IID: Tuid = uid(0xDCD7_BBE3, 0x7742_448D, 0xA874_AACC, 0x979C_759E);
const IPROCESSCONTEXTREQUIREMENTS_IID: Tuid = uid(0x2A65_4303, 0xEF76_4E3D, 0x95B5_FE83, 0x730E_F6D0);

// Media types, bus directions and types, flags (ivstcomponent.h, ivstaudioprocessor.h).
const MEDIA_AUDIO: i32 = 0;
const MEDIA_EVENT: i32 = 1;
const DIR_INPUT: i32 = 0;
const DIR_OUTPUT: i32 = 1;
const BUS_MAIN: i32 = 0;
const BUS_AUX: i32 = 1;
const BUS_DEFAULT_ACTIVE: u32 = 1;
const SPEAKER_MONO: Speaker = 1 << 19;
const SPEAKER_STEREO: Speaker = 0b11;
const SAMPLE32: i32 = 0;
const MODE_OFFLINE: i32 = 2;
const PARAM_CAN_AUTOMATE: i32 = 1;
const PARAM_IS_LIST: i32 = 1 << 3;
const PARAM_IS_BYPASS: i32 = 1 << 16;
const RESTART_LATENCY_CHANGED: i32 = 1 << 3;
// ProcessContext state flags and the context requirements.
const CTX_PLAYING: u32 = 1 << 1;
const CTX_RECORDING: u32 = 1 << 3;
const CTX_PROJECT_TIME_MUSIC_VALID: u32 = 1 << 9;
const CTX_TEMPO_VALID: u32 = 1 << 10;
const CTX_BAR_POSITION_VALID: u32 = 1 << 11;
const CTX_TIME_SIG_VALID: u32 = 1 << 13;
const NEED_PROJECT_TIME_MUSIC: u32 = 1 << 2;
const NEED_BAR_POSITION_MUSIC: u32 = 1 << 3;
const NEED_TEMPO: u32 = 1 << 6;
const NEED_TIME_SIGNATURE: u32 = 1 << 7;
const NEED_TRANSPORT_STATE: u32 = 1 << 10;
const MANY_INSTANCES: i32 = 0x7FFF_FFFF;
const FACTORY_UNICODE: i32 = 16;
const SDK_VERSION: &str = crate::VST3_SDK_VERSION;
const AUDIO_MODULE_CLASS: &str = "Audio Module Class";

// ---- plain data (repr(C) as the SDK declares it; natural alignment on 64-bit targets) ------

#[repr(C)]
struct PFactoryInfo {
    vendor: [c_char; 64],
    url: [c_char; 256],
    email: [c_char; 128],
    flags: i32,
}

#[repr(C)]
struct PClassInfo {
    cid: Tuid,
    cardinality: i32,
    category: [c_char; 32],
    name: [c_char; 64],
}

#[repr(C)]
struct PClassInfo2 {
    cid: Tuid,
    cardinality: i32,
    category: [c_char; 32],
    name: [c_char; 64],
    class_flags: u32,
    sub_categories: [c_char; 128],
    vendor: [c_char; 64],
    version: [c_char; 64],
    sdk_version: [c_char; 64],
}

#[repr(C)]
struct PClassInfoW {
    cid: Tuid,
    cardinality: i32,
    category: [c_char; 32],
    name: [u16; 64],
    class_flags: u32,
    sub_categories: [c_char; 128],
    vendor: [u16; 64],
    version: [u16; 64],
    sdk_version: [u16; 64],
}

#[repr(C)]
struct BusInfo {
    media_type: i32,
    direction: i32,
    channel_count: i32,
    name: [u16; 128],
    bus_type: i32,
    flags: u32,
}

#[repr(C)]
struct ParameterInfo {
    id: ParamId,
    title: [u16; 128],
    short_title: [u16; 128],
    units: [u16; 128],
    step_count: i32,
    default_normalized_value: f64,
    unit_id: i32,
    flags: i32,
}

#[repr(C)]
struct ProcessSetup {
    process_mode: i32,
    symbolic_sample_size: i32,
    max_samples_per_block: i32,
    sample_rate: f64,
}

#[repr(C)]
struct AudioBusBuffers {
    num_channels: i32,
    silence_flags: u64,
    /// `channelBuffers32` (a union with `channelBuffers64`; 32-bit only here).
    buffers: *mut *mut f32,
}

#[repr(C)]
struct Chord {
    key_note: u8,
    root_note: u8,
    chord_mask: i16,
}

#[repr(C)]
struct FrameRate {
    frames_per_second: u32,
    flags: u32,
}

#[repr(C)]
struct ProcessContext {
    state: u32,
    sample_rate: f64,
    project_time_samples: i64,
    system_time: i64,
    continous_time_samples: i64,
    project_time_music: f64,
    bar_position_music: f64,
    cycle_start_music: f64,
    cycle_end_music: f64,
    tempo: f64,
    time_sig_numerator: i32,
    time_sig_denominator: i32,
    chord: Chord,
    smpte_offset_subframes: i32,
    frame_rate: FrameRate,
    samples_to_next_clock: i32,
}

#[repr(C)]
struct ProcessData {
    process_mode: i32,
    symbolic_sample_size: i32,
    num_samples: i32,
    num_inputs: i32,
    num_outputs: i32,
    inputs: *mut AudioBusBuffers,
    outputs: *mut AudioBusBuffers,
    input_parameter_changes: *mut c_void,
    output_parameter_changes: *mut c_void,
    input_events: *mut c_void,
    output_events: *mut c_void,
    process_context: *mut ProcessContext,
}

/// `Event` (`ivstevents.h`): a note or other event at a sample offset in the block.
#[repr(C)]
#[derive(Clone, Copy)]
struct Event {
    bus_index: i32,
    sample_offset: i32,
    ppq_position: f64,
    flags: u16,
    event_type: u16,
    data: EventData,
}

#[repr(C)]
#[derive(Clone, Copy)]
union EventData {
    note_on: NoteOnEvent,
    note_off: NoteOffEvent,
    poly_pressure: PolyPressureEvent,
    midi_cc: LegacyMidiCcOutEvent,
    /// The union's size and alignment (its largest members hold a pointer).
    raw: [u64; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NoteOnEvent {
    channel: i16,
    pitch: i16,
    tuning: f32,
    velocity: f32,
    length: i32,
    note_id: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NoteOffEvent {
    channel: i16,
    pitch: i16,
    velocity: f32,
    note_id: i32,
    tuning: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PolyPressureEvent {
    channel: i16,
    pitch: i16,
    pressure: f32,
    note_id: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LegacyMidiCcOutEvent {
    control_number: u8,
    channel: i8,
    value: i8,
    value2: i8,
}

const EVENT_NOTE_ON: u16 = 0;
const EVENT_NOTE_OFF: u16 = 1;
const EVENT_POLY_PRESSURE: u16 = 3;
const EVENT_LEGACY_MIDI_CC_OUT: u16 = 65535;
const EVENT_IS_LIVE: u16 = 1;
/// `LegacyMIDICCOutEvent` control numbers past the 128 controllers.
const CC_AFTERTOUCH: u8 = 128;
const CC_PITCH_BEND: u8 = 129;

impl Event {
    /// The event as a MIDI 1.0 channel message (`None` for kinds MIDI has none for).
    fn to_midi(self) -> Option<[u8; 3]> {
        let seven = |v: f32| if v.is_finite() { (v.clamp(0.0, 1.0) * 127.0).round() as u8 } else { 0 };
        let ch = |c: i16| u8::try_from(c).unwrap_or(0) & 0x0F;
        let key = |p: i16| u8::try_from(p).ok().filter(|p| *p < 128);
        // SAFETY: the union member read is the one the event's type names (plain data).
        unsafe {
            match self.event_type {
                EVENT_NOTE_ON => {
                    let n = self.data.note_on;
                    // Velocity 0 would be a note off in MIDI: the softest note instead.
                    Some([0x90 | ch(n.channel), key(n.pitch)?, seven(n.velocity).max(1)])
                }
                EVENT_NOTE_OFF => {
                    let n = self.data.note_off;
                    Some([0x80 | ch(n.channel), key(n.pitch)?, seven(n.velocity)])
                }
                EVENT_POLY_PRESSURE => {
                    let n = self.data.poly_pressure;
                    Some([0xA0 | ch(n.channel), key(n.pitch)?, seven(n.pressure)])
                }
                EVENT_LEGACY_MIDI_CC_OUT => {
                    let c = self.data.midi_cc;
                    let chan = (c.channel as u8) & 0x0F;
                    let (v1, v2) = ((c.value as u8) & 0x7F, (c.value2 as u8) & 0x7F);
                    match c.control_number {
                        n @ 0..=127 => Some([0xB0 | chan, n, v1]),
                        CC_AFTERTOUCH => Some([0xD0 | chan, v1, 0]),
                        CC_PITCH_BEND => Some([0xE0 | chan, v1, v2]),
                        _ => None,
                    }
                }
                _ => None,
            }
        }
    }

    /// A MIDI 1.0 channel message as a VST3 event (notes as note events, controllers, channel
    /// pressure and pitch bend as legacy MIDI CC events); `None` for others.
    fn from_midi(offset: i32, msg: [u8; 3]) -> Option<Event> {
        let [status, d1, d2] = msg;
        let ch = i16::from(status & 0x0F);
        let unit = |v: u8| f32::from(v & 0x7F) / 127.0;
        let (event_type, data) = match status & 0xF0 {
            0x90 if d2 > 0 => (
                EVENT_NOTE_ON,
                EventData {
                    note_on: NoteOnEvent { channel: ch, pitch: i16::from(d1 & 0x7F), tuning: 0.0, velocity: unit(d2), length: 0, note_id: -1 },
                },
            ),
            0x80 | 0x90 => (
                EVENT_NOTE_OFF,
                EventData { note_off: NoteOffEvent { channel: ch, pitch: i16::from(d1 & 0x7F), velocity: unit(d2), note_id: -1, tuning: 0.0 } },
            ),
            0xA0 => (
                EVENT_POLY_PRESSURE,
                EventData { poly_pressure: PolyPressureEvent { channel: ch, pitch: i16::from(d1 & 0x7F), pressure: unit(d2), note_id: -1 } },
            ),
            0xB0 | 0xD0 | 0xE0 => {
                let (control_number, value, value2) = match status & 0xF0 {
                    0xB0 => (d1 & 0x7F, d2 & 0x7F, 0),
                    0xD0 => (CC_AFTERTOUCH, d1 & 0x7F, 0),
                    _ => (CC_PITCH_BEND, d1 & 0x7F, d2 & 0x7F),
                };
                let cc = LegacyMidiCcOutEvent { control_number, channel: (status & 0x0F) as i8, value: value as i8, value2: value2 as i8 };
                (EVENT_LEGACY_MIDI_CC_OUT, EventData { midi_cc: cc })
            }
            _ => return None,
        };
        Some(Event { bus_index: 0, sample_offset: offset, ppq_position: 0.0, flags: EVENT_IS_LIVE, event_type, data })
    }
}

// ---- host interfaces we call ---------------------------------------------------------------

#[repr(C)]
struct IEventListVtbl {
    unknown: FUnknownVtbl,
    get_event_count: unsafe extern "system" fn(*mut c_void) -> i32,
    get_event: unsafe extern "system" fn(*mut c_void, i32, *mut Event) -> TResult,
    add_event: unsafe extern "system" fn(*mut c_void, *mut Event) -> TResult,
}

#[repr(C)]
struct FUnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Tuid, *mut *mut c_void) -> TResult,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct IBStreamVtbl {
    unknown: FUnknownVtbl,
    read: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut i32) -> TResult,
    write: unsafe extern "system" fn(*mut c_void, *const c_void, i32, *mut i32) -> TResult,
    seek: unsafe extern "system" fn(*mut c_void, i64, i32, *mut i64) -> TResult,
    tell: unsafe extern "system" fn(*mut c_void, *mut i64) -> TResult,
}

#[repr(C)]
struct IParameterChangesVtbl {
    unknown: FUnknownVtbl,
    get_parameter_count: unsafe extern "system" fn(*mut c_void) -> i32,
    get_parameter_data: unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void,
    add_parameter_data: unsafe extern "system" fn(*mut c_void, *const ParamId, *mut i32) -> *mut c_void,
}

#[repr(C)]
struct IParamValueQueueVtbl {
    unknown: FUnknownVtbl,
    get_parameter_id: unsafe extern "system" fn(*mut c_void) -> ParamId,
    get_point_count: unsafe extern "system" fn(*mut c_void) -> i32,
    get_point: unsafe extern "system" fn(*mut c_void, i32, *mut i32, *mut f64) -> TResult,
    add_point: unsafe extern "system" fn(*mut c_void, i32, f64, *mut i32) -> TResult,
}

#[repr(C)]
struct IComponentHandlerVtbl {
    unknown: FUnknownVtbl,
    begin_edit: unsafe extern "system" fn(*mut c_void, ParamId) -> TResult,
    perform_edit: unsafe extern "system" fn(*mut c_void, ParamId, f64) -> TResult,
    end_edit: unsafe extern "system" fn(*mut c_void, ParamId) -> TResult,
    restart_component: unsafe extern "system" fn(*mut c_void, i32) -> TResult,
}

/// The vtable of a COM object (its first field).
///
/// # Safety
/// `obj` is null or a live COM object whose vtable starts with `T`'s layout.
unsafe fn vtbl<'a, T>(obj: *mut c_void) -> Option<&'a T> {
    if obj.is_null() {
        return None;
    }
    // SAFETY: the caller's contract; a COM object's first field is its vtable pointer.
    unsafe { obj.cast::<*const T>().read().as_ref() }
}

// ---- small helpers -------------------------------------------------------------------------

/// Runs `f`, turning a panic into `fallback` (a panic never unwinds into the host).
fn guard<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

fn put_c8(dst: &mut [c_char], s: &str) {
    let n = s.len().min(dst.len().saturating_sub(1));
    for (d, b) in dst.iter_mut().zip(s.bytes().take(n)) {
        *d = b as c_char;
    }
    if let Some(z) = dst.get_mut(n) {
        *z = 0;
    }
}

fn put_c16(dst: &mut [u16], s: &str) {
    let max = dst.len().saturating_sub(1);
    let mut n = 0;
    for (d, u) in dst.iter_mut().zip(s.encode_utf16().take(max)) {
        *d = u;
        n += 1;
    }
    if let Some(z) = dst.get_mut(n) {
        *z = 0;
    }
}

/// The 16 bytes behind a `TUID`/`FIDString` pointer.
///
/// # Safety
/// `p` is null or points to 16 readable bytes.
unsafe fn read_tuid(p: *const c_void) -> Option<Tuid> {
    if p.is_null() {
        return None;
    }
    // SAFETY: the caller's contract.
    Some(unsafe { p.cast::<Tuid>().read_unaligned() })
}

fn class_tuid(e: &Export) -> Tuid {
    let [a, b, c, d] = crate::ids::class_words(e.id);
    uid(a, b, c, d)
}

// ---- the factory ---------------------------------------------------------------------------

#[repr(C)]
struct FactoryVtbl {
    unknown: FUnknownVtbl,
    get_factory_info: unsafe extern "system" fn(*mut c_void, *mut PFactoryInfo) -> TResult,
    count_classes: unsafe extern "system" fn(*mut c_void) -> i32,
    get_class_info: unsafe extern "system" fn(*mut c_void, i32, *mut PClassInfo) -> TResult,
    create_instance: unsafe extern "system" fn(*mut c_void, *const c_char, *const c_char, *mut *mut c_void) -> TResult,
    get_class_info2: unsafe extern "system" fn(*mut c_void, i32, *mut PClassInfo2) -> TResult,
    get_class_info_unicode: unsafe extern "system" fn(*mut c_void, i32, *mut PClassInfoW) -> TResult,
    set_host_context: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
}

#[repr(C)]
struct Factory {
    vtbl: &'static FactoryVtbl,
}

static FACTORY_VTBL: FactoryVtbl = FactoryVtbl {
    unknown: FUnknownVtbl { query_interface: factory_query, add_ref: factory_ref, release: factory_ref },
    get_factory_info,
    count_classes,
    get_class_info,
    create_instance,
    get_class_info2,
    get_class_info_unicode,
    set_host_context,
};

static FACTORY: Factory = Factory { vtbl: &FACTORY_VTBL };

unsafe extern "system" fn factory_query(this: *mut c_void, iid: *const Tuid, obj: *mut *mut c_void) -> TResult {
    guard(NO_INTERFACE, || {
        if obj.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: the host passes a 16-byte interface id.
        let Some(iid) = (unsafe { read_tuid(iid.cast()) }) else { return INVALID_ARGUMENT };
        let ok = [FUNKNOWN_IID, IPLUGINFACTORY_IID, IPLUGINFACTORY2_IID, IPLUGINFACTORY3_IID].contains(&iid);
        // SAFETY: `obj` is the host's writable out-pointer.
        unsafe { obj.write(if ok { this } else { std::ptr::null_mut() }) };
        if ok { OK } else { NO_INTERFACE }
    })
}

/// The factory is static: references are not counted.
unsafe extern "system" fn factory_ref(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn get_factory_info(_this: *mut c_void, info: *mut PFactoryInfo) -> TResult {
    guard(FALSE, || {
        // SAFETY: the host passes a writable `PFactoryInfo` (or null).
        let Some(info) = (unsafe { info.as_mut() }) else { return INVALID_ARGUMENT };
        put_c8(&mut info.vendor, VENDOR);
        put_c8(&mut info.url, crate::URL);
        put_c8(&mut info.email, "");
        info.flags = FACTORY_UNICODE;
        OK
    })
}

unsafe extern "system" fn count_classes(_this: *mut c_void) -> i32 {
    guard(0, || i32::try_from(crate::exports().len()).unwrap_or(0))
}

fn class_at(index: i32) -> Option<&'static Export> {
    usize::try_from(index).ok().and_then(|i| crate::exports().get(i))
}

unsafe extern "system" fn get_class_info(_this: *mut c_void, index: i32, info: *mut PClassInfo) -> TResult {
    guard(FALSE, || {
        // SAFETY: the host passes a writable struct (or null).
        let (Some(e), Some(info)) = (class_at(index), unsafe { info.as_mut() }) else { return INVALID_ARGUMENT };
        info.cid = class_tuid(e);
        info.cardinality = MANY_INSTANCES;
        put_c8(&mut info.category, AUDIO_MODULE_CLASS);
        put_c8(&mut info.name, e.name);
        OK
    })
}

unsafe extern "system" fn get_class_info2(_this: *mut c_void, index: i32, info: *mut PClassInfo2) -> TResult {
    guard(FALSE, || {
        // SAFETY: the host passes a writable struct (or null).
        let (Some(e), Some(info)) = (class_at(index), unsafe { info.as_mut() }) else { return INVALID_ARGUMENT };
        info.cid = class_tuid(e);
        info.cardinality = MANY_INSTANCES;
        put_c8(&mut info.category, AUDIO_MODULE_CLASS);
        put_c8(&mut info.name, e.name);
        info.class_flags = 0;
        put_c8(&mut info.sub_categories, e.vst3_sub_categories);
        put_c8(&mut info.vendor, VENDOR);
        put_c8(&mut info.version, VERSION);
        put_c8(&mut info.sdk_version, SDK_VERSION);
        OK
    })
}

unsafe extern "system" fn get_class_info_unicode(_this: *mut c_void, index: i32, info: *mut PClassInfoW) -> TResult {
    guard(FALSE, || {
        // SAFETY: the host passes a writable struct (or null).
        let (Some(e), Some(info)) = (class_at(index), unsafe { info.as_mut() }) else { return INVALID_ARGUMENT };
        info.cid = class_tuid(e);
        info.cardinality = MANY_INSTANCES;
        put_c8(&mut info.category, AUDIO_MODULE_CLASS);
        put_c16(&mut info.name, e.name);
        info.class_flags = 0;
        put_c8(&mut info.sub_categories, e.vst3_sub_categories);
        put_c16(&mut info.vendor, VENDOR);
        put_c16(&mut info.version, VERSION);
        put_c16(&mut info.sdk_version, SDK_VERSION);
        OK
    })
}

unsafe extern "system" fn set_host_context(_this: *mut c_void, _context: *mut c_void) -> TResult {
    OK
}

unsafe extern "system" fn create_instance(_this: *mut c_void, cid: *const c_char, iid: *const c_char, obj: *mut *mut c_void) -> TResult {
    guard(FALSE, || {
        if obj.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: `obj` is the host's writable out-pointer.
        unsafe { obj.write(std::ptr::null_mut()) };
        // SAFETY: the host passes 16-byte class and interface ids.
        let (Some(cid), Some(iid)) = (unsafe { read_tuid(cid.cast()) }, unsafe { read_tuid(iid.cast()) }) else { return INVALID_ARGUMENT };
        let Some(e) = crate::exports().iter().find(|e| class_tuid(e) == cid) else { return NO_INTERFACE };
        let Some(shared) = Shared::new(e) else { return FALSE };
        let raw = Box::into_raw(Box::new(Instance::new(shared)));
        // SAFETY: `raw` is the live object just made; querying adds the one reference the host
        // gets. On failure no reference was taken and the object is freed here.
        let r = unsafe { query::<0>(raw.cast(), &iid, obj) };
        if r != OK {
            // SAFETY: made by `Box::into_raw` above, never handed out.
            drop(unsafe { Box::from_raw(raw) });
        }
        r
    })
}

/// The VST3 module's factory (the one export every host looks up).
#[unsafe(no_mangle)]
pub extern "system" fn GetPluginFactory() -> *mut c_void {
    (&raw const FACTORY).cast_mut().cast()
}

/// Linux module entry (`dlopen` handle): nothing to set up.
#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
pub extern "C" fn ModuleEntry(_handle: *mut c_void) -> bool {
    true
}

#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
pub extern "C" fn ModuleExit() -> bool {
    true
}

/// macOS bundle entry (`CFBundleRef`): nothing to set up.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub extern "C" fn bundleEntry(_bundle: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub extern "C" fn bundleExit() -> bool {
    true
}

/// Windows module entry: nothing to set up.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "system" fn InitDll() -> bool {
    true
}

#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "system" fn ExitDll() -> bool {
    true
}

// ---- the plug-in object --------------------------------------------------------------------

/// What `setupProcessing` and `setBusArrangements` chose (processing-setup side).
struct Setup {
    sample_rate: f64,
    max_block: usize,
    offline: bool,
    channels: usize,
    key_channels: usize,
}

/// One plug-in instance: four interface pointers (the object is all of them), then its state.
#[repr(C)]
struct Instance {
    component: &'static ComponentVtbl,
    processor: &'static ProcessorVtbl,
    controller: &'static ControllerVtbl,
    requirements: &'static RequirementsVtbl,
    refs: AtomicU32,
    shared: Arc<Shared>,
    /// Processing-thread state (see the module docs for why this is sound).
    engine: UnsafeCell<Engine>,
    setup: UnsafeCell<Setup>,
    key_active: AtomicBool,
    /// The event output bus (Shale's MIDI out) is on.
    midi_out_active: AtomicBool,
    /// The host's `IComponentHandler` (one reference held), or null.
    handler: AtomicPtr<c_void>,
    /// The latency last reported to the host.
    reported_latency: AtomicU32,
}

const OFF_COMPONENT: usize = offset_of!(Instance, component);
const OFF_PROCESSOR: usize = offset_of!(Instance, processor);
const OFF_CONTROLLER: usize = offset_of!(Instance, controller);
const OFF_REQUIREMENTS: usize = offset_of!(Instance, requirements);

impl Instance {
    fn new(shared: Arc<Shared>) -> Instance {
        Instance {
            component: &COMPONENT_VTBL,
            processor: &PROCESSOR_VTBL,
            controller: &CONTROLLER_VTBL,
            requirements: &REQUIREMENTS_VTBL,
            refs: AtomicU32::new(0),
            engine: UnsafeCell::new(Engine::new(Arc::clone(&shared))),
            setup: UnsafeCell::new(Setup { sample_rate: 48_000.0, max_block: 1024, offline: false, channels: 2, key_channels: 2 }),
            shared,
            key_active: AtomicBool::new(false),
            midi_out_active: AtomicBool::new(true),
            handler: AtomicPtr::new(std::ptr::null_mut()),
            reported_latency: AtomicU32::new(0),
        }
    }

    fn has_key_bus(&self) -> bool {
        self.shared.info.sidechain
    }

    /// An instrument: no audio input, an event (MIDI) input.
    fn is_instrument(&self) -> bool {
        self.shared.info.is_instrument
    }

    /// Audio input buses: main (none for an instrument) and the sidechain.
    fn audio_inputs(&self) -> usize {
        usize::from(!self.is_instrument()) + usize::from(self.has_key_bus())
    }

    /// Audio output buses: main and an instrument's extra outputs.
    fn audio_outputs(&self) -> usize {
        1 + self.shared.extra_outputs().len()
    }

    fn release_handler(&self) {
        let h = self.handler.swap(std::ptr::null_mut(), Ordering::AcqRel);
        // SAFETY: a handler we hold one reference to (taken in `setComponentHandler`).
        if let Some(v) = unsafe { vtbl::<FUnknownVtbl>(h) } {
            // SAFETY: releasing that reference.
            unsafe { (v.release)(h) };
        }
    }

    /// Tells the host the latency changed (`restartComponent(kLatencyChanged)`), when it did.
    /// Called from controller calls (the host's UI thread), never from `process`.
    fn report_latency(&self) {
        let now = self.shared.latency();
        if self.reported_latency.swap(now, Ordering::AcqRel) == now {
            return;
        }
        let h = self.handler.load(Ordering::Acquire);
        // SAFETY: a handler we hold a reference to.
        if let Some(v) = unsafe { vtbl::<IComponentHandlerVtbl>(h) } {
            // SAFETY: a valid handler; the flag is the SDK's.
            unsafe { (v.restart_component)(h, RESTART_LATENCY_CHANGED) };
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.release_handler();
    }
}

/// The instance behind an interface pointer at field offset `OFF`.
///
/// # Safety
/// `this` is a pointer this module handed out for that interface of a live instance.
unsafe fn inst<'a, const OFF: usize>(this: *mut c_void) -> Option<&'a Instance> {
    if this.is_null() {
        return None;
    }
    // SAFETY: the caller's contract: `this` points `OFF` bytes into a live `Instance`.
    unsafe { this.cast::<u8>().sub(OFF).cast::<Instance>().as_ref() }
}

unsafe extern "system" fn query<const OFF: usize>(this: *mut c_void, iid: *const Tuid, obj: *mut *mut c_void) -> TResult {
    guard(NO_INTERFACE, || {
        if obj.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: `obj` is writable.
        unsafe { obj.write(std::ptr::null_mut()) };
        // SAFETY: `this` is one of our interface pointers; `iid` 16 bytes.
        let (Some(i), Some(iid)) = (unsafe { inst::<OFF>(this) }, unsafe { read_tuid(iid.cast()) }) else { return INVALID_ARGUMENT };
        let base = std::ptr::from_ref(i).cast_mut().cast::<u8>();
        let off = if iid == FUNKNOWN_IID || iid == IPLUGINBASE_IID || iid == ICOMPONENT_IID {
            OFF_COMPONENT
        } else if iid == IAUDIOPROCESSOR_IID {
            OFF_PROCESSOR
        } else if iid == IEDITCONTROLLER_IID {
            OFF_CONTROLLER
        } else if iid == IPROCESSCONTEXTREQUIREMENTS_IID {
            OFF_REQUIREMENTS
        } else {
            return NO_INTERFACE;
        };
        i.refs.fetch_add(1, Ordering::Relaxed);
        // SAFETY: a field of the live instance; the host now holds the reference just added.
        unsafe { obj.write(base.add(off).cast()) };
        OK
    })
}

unsafe extern "system" fn add_ref<const OFF: usize>(this: *mut c_void) -> u32 {
    guard(1, || {
        // SAFETY: one of our interface pointers.
        unsafe { inst::<OFF>(this) }.map_or(1, |i| i.refs.fetch_add(1, Ordering::Relaxed).saturating_add(1))
    })
}

unsafe extern "system" fn release<const OFF: usize>(this: *mut c_void) -> u32 {
    guard(1, || {
        // SAFETY: one of our interface pointers.
        let Some(i) = (unsafe { inst::<OFF>(this) }) else { return 0 };
        let left = i.refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        if left == 0 {
            let raw = std::ptr::from_ref(i).cast_mut();
            // SAFETY: the last reference is gone: the object (made with `Box::into_raw`) is freed
            // once, here.
            drop(unsafe { Box::from_raw(raw) });
        }
        left
    })
}

unsafe extern "system" fn initialize<const OFF: usize>(_this: *mut c_void, _context: *mut c_void) -> TResult {
    OK
}

unsafe extern "system" fn terminate<const OFF: usize>(this: *mut c_void) -> TResult {
    guard(FALSE, || {
        // SAFETY: one of our interface pointers.
        if let Some(i) = unsafe { inst::<OFF>(this) } {
            i.release_handler();
        }
        OK
    })
}

// ---- IComponent ----------------------------------------------------------------------------

#[repr(C)]
struct ComponentVtbl {
    unknown: FUnknownVtbl,
    initialize: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    terminate: unsafe extern "system" fn(*mut c_void) -> TResult,
    get_controller_class_id: unsafe extern "system" fn(*mut c_void, *mut Tuid) -> TResult,
    set_io_mode: unsafe extern "system" fn(*mut c_void, i32) -> TResult,
    get_bus_count: unsafe extern "system" fn(*mut c_void, i32, i32) -> i32,
    get_bus_info: unsafe extern "system" fn(*mut c_void, i32, i32, i32, *mut BusInfo) -> TResult,
    get_routing_info: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> TResult,
    activate_bus: unsafe extern "system" fn(*mut c_void, i32, i32, i32, u8) -> TResult,
    set_active: unsafe extern "system" fn(*mut c_void, u8) -> TResult,
    set_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    get_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
}

static COMPONENT_VTBL: ComponentVtbl = ComponentVtbl {
    unknown: FUnknownVtbl { query_interface: query::<OFF_COMPONENT>, add_ref: add_ref::<OFF_COMPONENT>, release: release::<OFF_COMPONENT> },
    initialize: initialize::<OFF_COMPONENT>,
    terminate: terminate::<OFF_COMPONENT>,
    get_controller_class_id,
    set_io_mode,
    get_bus_count,
    get_bus_info,
    get_routing_info,
    activate_bus,
    set_active,
    set_state: component_set_state,
    get_state: component_get_state,
};

/// Single component: there is no separate controller class.
unsafe extern "system" fn get_controller_class_id(_this: *mut c_void, _cid: *mut Tuid) -> TResult {
    NOT_IMPLEMENTED
}

unsafe extern "system" fn set_io_mode(_this: *mut c_void, _mode: i32) -> TResult {
    NOT_IMPLEMENTED
}

unsafe extern "system" fn get_bus_count(this: *mut c_void, media: i32, dir: i32) -> i32 {
    guard(0, || {
        // SAFETY: our component pointer.
        let Some(i) = (unsafe { inst::<OFF_COMPONENT>(this) }) else { return 0 };
        match (media, dir) {
            (MEDIA_AUDIO, DIR_INPUT) => i32::try_from(i.audio_inputs()).unwrap_or(0),
            (MEDIA_AUDIO, DIR_OUTPUT) => i32::try_from(i.audio_outputs()).unwrap_or(1),
            (MEDIA_EVENT, DIR_INPUT) => i32::from(i.is_instrument()),
            (MEDIA_EVENT, DIR_OUTPUT) => i32::from(i.shared.info.midi_out),
            _ => 0,
        }
    })
}

unsafe extern "system" fn get_bus_info(this: *mut c_void, media: i32, dir: i32, index: i32, bus: *mut BusInfo) -> TResult {
    guard(FALSE, || {
        // SAFETY: our component pointer; the host's writable `BusInfo` (or null).
        let (Some(i), Some(bus)) = (unsafe { inst::<OFF_COMPONENT>(this) }, unsafe { bus.as_mut() }) else { return INVALID_ARGUMENT };
        // SAFETY: setup is only written by processing-setup calls, which the host does not run
        // concurrently with bus queries.
        let setup = unsafe { &*i.setup.get() };
        let extra = usize::try_from(index).ok().and_then(|k| k.checked_sub(1)).and_then(|k| i.shared.extra_outputs().get(k));
        let (name, bus_type, channels, flags) = match (media, dir, index) {
            (MEDIA_AUDIO, DIR_INPUT, 0) if !i.is_instrument() => ("Input", BUS_MAIN, setup.channels, BUS_DEFAULT_ACTIVE),
            (MEDIA_AUDIO, DIR_INPUT, k) if i.has_key_bus() && usize::try_from(k).ok() == Some(i.audio_inputs() - 1) => {
                ("Sidechain", BUS_AUX, setup.key_channels, 0)
            }
            (MEDIA_AUDIO, DIR_OUTPUT, 0) => ("Output", BUS_MAIN, setup.channels, BUS_DEFAULT_ACTIVE),
            (MEDIA_AUDIO, DIR_OUTPUT, _) if extra.is_some() => (extra.map_or("", String::as_str), BUS_AUX, 2, 0),
            (MEDIA_EVENT, DIR_INPUT, 0) if i.is_instrument() => ("MIDI In", BUS_MAIN, 16, BUS_DEFAULT_ACTIVE),
            (MEDIA_EVENT, DIR_OUTPUT, 0) if i.shared.info.midi_out => ("MIDI Out", BUS_MAIN, 16, BUS_DEFAULT_ACTIVE),
            _ => return INVALID_ARGUMENT,
        };
        bus.media_type = media;
        bus.direction = dir;
        bus.channel_count = i32::try_from(channels).unwrap_or(2);
        put_c16(&mut bus.name, name);
        bus.bus_type = bus_type;
        bus.flags = flags;
        OK
    })
}

unsafe extern "system" fn get_routing_info(_this: *mut c_void, _in: *mut c_void, _out: *mut c_void) -> TResult {
    NOT_IMPLEMENTED
}

unsafe extern "system" fn activate_bus(this: *mut c_void, media: i32, dir: i32, index: i32, state: u8) -> TResult {
    guard(FALSE, || {
        // SAFETY: our component pointer.
        let Some(i) = (unsafe { inst::<OFF_COMPONENT>(this) }) else { return INVALID_ARGUMENT };
        match (media, dir, index) {
            (MEDIA_AUDIO, DIR_INPUT, 1) if i.has_key_bus() => {
                i.key_active.store(state != 0, Ordering::Release);
                OK
            }
            (MEDIA_AUDIO, DIR_INPUT, 0) if !i.is_instrument() => OK,
            (MEDIA_AUDIO, DIR_OUTPUT, 0) => OK,
            (MEDIA_AUDIO, DIR_OUTPUT, k) if usize::try_from(k).is_ok_and(|k| k >= 1 && k < i.audio_outputs()) => {
                i.shared.set_output_taken(usize::try_from(k - 1).unwrap_or(usize::MAX), state != 0);
                OK
            }
            (MEDIA_EVENT, DIR_INPUT, 0) if i.is_instrument() => OK,
            (MEDIA_EVENT, DIR_OUTPUT, 0) if i.shared.info.midi_out => {
                i.midi_out_active.store(state != 0, Ordering::Release);
                OK
            }
            _ => INVALID_ARGUMENT,
        }
    })
}

unsafe extern "system" fn set_active(this: *mut c_void, state: u8) -> TResult {
    // SAFETY: our component pointer.
    let Some(i) = (unsafe { inst::<OFF_COMPONENT>(this) }) else { return INVALID_ARGUMENT };
    // SAFETY: the processing-thread state; the host never runs `setActive` with `process` or
    // the other setup calls.
    let (engine, setup) = unsafe { (&mut *i.engine.get(), &*i.setup.get()) };
    let r = guard(FALSE, || {
        if state != 0 {
            engine.set_offline(setup.offline);
            if !engine.activate(setup.sample_rate, setup.max_block, setup.channels) {
                return FALSE;
            }
            i.reported_latency.store(i.shared.latency(), Ordering::Release);
        } else {
            engine.deactivate();
        }
        OK
    });
    if r == FALSE && state != 0 {
        engine.poison();
    }
    r
}

/// Reads a host stream to its end (at most the state limit).
///
/// # Safety
/// `stream` is null or a live `IBStream`.
unsafe fn read_stream(stream: *mut c_void) -> Option<Vec<u8>> {
    // SAFETY: the caller's contract.
    let v = unsafe { vtbl::<IBStreamVtbl>(stream) }?;
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut got: i32 = 0;
        // SAFETY: a live stream; `chunk` is writable for its length; `got` is a local.
        let r = unsafe { (v.read)(stream, chunk.as_mut_ptr().cast(), chunk.len() as i32, &mut got) };
        let n = usize::try_from(got).unwrap_or(0).min(chunk.len());
        out.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
        if r != OK || n == 0 || out.len() > (16 << 20) {
            break;
        }
    }
    Some(out)
}

/// Writes `data` to a host stream.
///
/// # Safety
/// `stream` is null or a live `IBStream`.
unsafe fn write_stream(stream: *mut c_void, data: &[u8]) -> bool {
    // SAFETY: the caller's contract.
    let Some(v) = (unsafe { vtbl::<IBStreamVtbl>(stream) }) else { return false };
    let mut at = 0;
    while at < data.len() {
        let rest = data.get(at..).unwrap_or(&[]);
        let n = i32::try_from(rest.len()).unwrap_or(i32::MAX);
        let mut wrote: i32 = 0;
        // SAFETY: a live stream; `rest` is readable for `n` bytes; `wrote` is a local.
        let r = unsafe { (v.write)(stream, rest.as_ptr().cast(), n, &mut wrote) };
        let w = usize::try_from(wrote).unwrap_or(0);
        if r != OK || w == 0 {
            return false;
        }
        at += w;
    }
    true
}

/// Loads a state blob into the instance (any thread: values go through the atomics, the
/// engine's own state through [`Shared::set_engine_state`]).
fn load_blob(i: &Instance, data: &[u8]) -> bool {
    i.shared.load_state(data).is_some()
}

unsafe extern "system" fn component_set_state(this: *mut c_void, stream: *mut c_void) -> TResult {
    guard(FALSE, || {
        // SAFETY: our component pointer.
        let Some(i) = (unsafe { inst::<OFF_COMPONENT>(this) }) else { return INVALID_ARGUMENT };
        // SAFETY: the host's stream.
        let Some(data) = (unsafe { read_stream(stream) }) else { return INVALID_ARGUMENT };
        if load_blob(i, &data) { OK } else { FALSE }
    })
}

unsafe extern "system" fn component_get_state(this: *mut c_void, stream: *mut c_void) -> TResult {
    guard(FALSE, || {
        // SAFETY: our component pointer.
        let Some(i) = (unsafe { inst::<OFF_COMPONENT>(this) }) else { return INVALID_ARGUMENT };
        let blob = i.shared.save_state(&i.shared.engine_state());
        // SAFETY: the host's stream.
        if unsafe { write_stream(stream, &blob) } { OK } else { FALSE }
    })
}

// ---- IAudioProcessor -----------------------------------------------------------------------

#[repr(C)]
struct ProcessorVtbl {
    unknown: FUnknownVtbl,
    set_bus_arrangements: unsafe extern "system" fn(*mut c_void, *mut Speaker, i32, *mut Speaker, i32) -> TResult,
    get_bus_arrangement: unsafe extern "system" fn(*mut c_void, i32, i32, *mut Speaker) -> TResult,
    can_process_sample_size: unsafe extern "system" fn(*mut c_void, i32) -> TResult,
    get_latency_samples: unsafe extern "system" fn(*mut c_void) -> u32,
    setup_processing: unsafe extern "system" fn(*mut c_void, *mut ProcessSetup) -> TResult,
    set_processing: unsafe extern "system" fn(*mut c_void, u8) -> TResult,
    process: unsafe extern "system" fn(*mut c_void, *mut ProcessData) -> TResult,
    get_tail_samples: unsafe extern "system" fn(*mut c_void) -> u32,
}

static PROCESSOR_VTBL: ProcessorVtbl = ProcessorVtbl {
    unknown: FUnknownVtbl { query_interface: query::<OFF_PROCESSOR>, add_ref: add_ref::<OFF_PROCESSOR>, release: release::<OFF_PROCESSOR> },
    set_bus_arrangements,
    get_bus_arrangement,
    can_process_sample_size,
    get_latency_samples,
    setup_processing,
    set_processing,
    process,
    get_tail_samples,
};

fn speaker_channels(a: Speaker) -> Option<usize> {
    match a {
        SPEAKER_MONO => Some(1),
        SPEAKER_STEREO => Some(2),
        _ => None,
    }
}

unsafe extern "system" fn set_bus_arrangements(this: *mut c_void, ins: *mut Speaker, n_ins: i32, outs: *mut Speaker, n_outs: i32) -> TResult {
    guard(FALSE, || {
        // SAFETY: our processor pointer.
        let Some(i) = (unsafe { inst::<OFF_PROCESSOR>(this) }) else { return INVALID_ARGUMENT };
        let (Ok(ni), Ok(no)) = (usize::try_from(n_ins), usize::try_from(n_outs)) else { return INVALID_ARGUMENT };
        if outs.is_null() || no != i.audio_outputs() || ni > i.audio_inputs() || (ni > 0 && ins.is_null()) {
            return FALSE;
        }
        // SAFETY: the host passes `n_ins` and `n_outs` readable arrangements.
        let outs = unsafe { std::slice::from_raw_parts(outs, no) };
        // SAFETY: as above (`ins` checked non-null when `n_ins` > 0).
        let ins = if ni == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(ins, ni) } };
        let Some(&main_out) = outs.first() else { return FALSE };
        // An instrument's extra outputs are stereo (a mono one hears the left side).
        if outs.iter().skip(1).any(|&a| speaker_channels(a).is_none()) {
            return FALSE;
        }
        let (ch, key_arr) = if i.is_instrument() {
            match speaker_channels(main_out) {
                Some(c) => (c, ins.first()),
                None => return FALSE,
            }
        } else {
            let Some(&main_in) = ins.first() else { return FALSE };
            match speaker_channels(main_in).filter(|_| main_in == main_out) {
                Some(c) => (c, ins.get(1)),
                None => return FALSE,
            }
        };
        let key = match key_arr {
            Some(&k) => match speaker_channels(k) {
                Some(c) => c,
                None => return FALSE,
            },
            None => 2,
        };
        // SAFETY: setup calls run while inactive, never with `process`.
        let setup = unsafe { &mut *i.setup.get() };
        setup.channels = ch;
        setup.key_channels = key;
        OK
    })
}

unsafe extern "system" fn get_bus_arrangement(this: *mut c_void, dir: i32, index: i32, arr: *mut Speaker) -> TResult {
    guard(FALSE, || {
        // SAFETY: our processor pointer.
        let Some(i) = (unsafe { inst::<OFF_PROCESSOR>(this) }) else { return INVALID_ARGUMENT };
        if arr.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: setup is not written concurrently with this query.
        let setup = unsafe { &*i.setup.get() };
        let k = usize::try_from(index).unwrap_or(usize::MAX);
        let ch = match (dir, k) {
            (DIR_INPUT, 0) if !i.is_instrument() => setup.channels,
            (DIR_OUTPUT, 0) => setup.channels,
            (DIR_INPUT, _) if i.has_key_bus() && k + 1 == i.audio_inputs() => setup.key_channels,
            (DIR_OUTPUT, _) if k < i.audio_outputs() => 2,
            _ => return INVALID_ARGUMENT,
        };
        // SAFETY: the host's writable out-pointer.
        unsafe { arr.write(if ch == 1 { SPEAKER_MONO } else { SPEAKER_STEREO }) };
        OK
    })
}

unsafe extern "system" fn can_process_sample_size(_this: *mut c_void, size: i32) -> TResult {
    if size == SAMPLE32 { OK } else { FALSE }
}

unsafe extern "system" fn get_latency_samples(this: *mut c_void) -> u32 {
    guard(0, || {
        // SAFETY: our processor pointer.
        let Some(i) = (unsafe { inst::<OFF_PROCESSOR>(this) }) else { return 0 };
        let l = i.shared.latency();
        i.reported_latency.store(l, Ordering::Release);
        l
    })
}

unsafe extern "system" fn get_tail_samples(this: *mut c_void) -> u32 {
    guard(0, || {
        // SAFETY: our processor pointer.
        unsafe { inst::<OFF_PROCESSOR>(this) }.map_or(0, |i| i.shared.tail())
    })
}

unsafe extern "system" fn setup_processing(this: *mut c_void, setup: *mut ProcessSetup) -> TResult {
    guard(FALSE, || {
        // SAFETY: our processor pointer; the host's setup struct.
        let (Some(i), Some(s)) = (unsafe { inst::<OFF_PROCESSOR>(this) }, unsafe { setup.as_ref() }) else { return INVALID_ARGUMENT };
        if s.symbolic_sample_size != SAMPLE32 {
            return FALSE;
        }
        // SAFETY: setup calls run while inactive, never with `process`.
        let ours = unsafe { &mut *i.setup.get() };
        ours.sample_rate = if s.sample_rate.is_finite() && s.sample_rate > 0.0 { s.sample_rate } else { 48_000.0 };
        ours.max_block = usize::try_from(s.max_samples_per_block).unwrap_or(1024).clamp(1, MAX_BLOCK);
        ours.offline = s.process_mode == MODE_OFFLINE;
        OK
    })
}

unsafe extern "system" fn set_processing(_this: *mut c_void, _state: u8) -> TResult {
    OK
}

/// The host's process context as FreeDAWm's transport.
fn transport_of(c: &ProcessContext) -> Transport {
    let tempo = if c.state & CTX_TEMPO_VALID != 0 && c.tempo.is_finite() && c.tempo > 0.0 { c.tempo } else { 120.0 };
    let (num, den) = if c.state & CTX_TIME_SIG_VALID != 0 {
        (
            u32::try_from(c.time_sig_numerator).ok().filter(|n| *n > 0).unwrap_or(4),
            u32::try_from(c.time_sig_denominator).ok().filter(|n| *n > 0).unwrap_or(4),
        )
    } else {
        (4, 4)
    };
    let quarters = if c.state & CTX_PROJECT_TIME_MUSIC_VALID != 0 && c.project_time_music.is_finite() { c.project_time_music } else { 0.0 };
    let bar_start = if c.state & CTX_BAR_POSITION_VALID != 0 && c.bar_position_music.is_finite() { c.bar_position_music } else { 0.0 };
    let bar_len = f64::from(num) * 4.0 / f64::from(den);
    let seconds = if c.sample_rate > 0.0 { c.project_time_samples as f64 / c.sample_rate } else { 0.0 };
    Transport {
        playing: c.state & CTX_PLAYING != 0,
        recording: c.state & CTX_RECORDING != 0,
        tempo,
        numerator: num,
        denominator: den,
        samples: c.project_time_samples,
        seconds: if seconds.is_finite() { seconds } else { 0.0 },
        quarters,
        bar_start,
        bar: if bar_len > 0.0 { (bar_start / bar_len).round() as i64 } else { 0 },
    }
}

/// Channel `c` of a host bus (the last one for a higher `c`), or null.
///
/// # Safety
/// `bus` is null or a valid `AudioBusBuffers` whose `buffers` holds `num_channels` pointers.
unsafe fn bus_channel(bus: *const AudioBusBuffers, c: usize) -> *mut f32 {
    // SAFETY: the caller's contract.
    let Some(b) = (unsafe { bus.as_ref() }) else { return std::ptr::null_mut() };
    let n = usize::try_from(b.num_channels).unwrap_or(0);
    if n == 0 || b.buffers.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: index below `num_channels`.
    unsafe { b.buffers.add(c.min(n - 1)).read() }
}

/// Queues the block's notes from the host's `IEventList` (an instrument's event input) as MIDI 1.0
/// messages at their sample offsets: note on/off, poly pressure, and the controllers, channel
/// pressure and pitch bend some hosts send as `LegacyMIDICCOutEvent`.
///
/// # Safety
/// `events` is null or a live `IEventList`.
unsafe fn queue_notes(engine: &mut Engine, events: *mut c_void) {
    // SAFETY: the caller's contract.
    let Some(v) = (unsafe { vtbl::<IEventListVtbl>(events) }) else { return };
    // SAFETY: a live list.
    let n = unsafe { (v.get_event_count)(events) }.clamp(0, 65_536);
    for k in 0..n {
        // SAFETY: plain data; all-zero is a valid `Event`.
        let mut e: Event = unsafe { std::mem::zeroed() };
        // SAFETY: index below the count; `e` is writable.
        if unsafe { (v.get_event)(events, k, &mut e) } != OK || e.bus_index != 0 {
            continue;
        }
        if let Some(msg) = e.to_midi() {
            engine.queue_midi(u32::try_from(e.sample_offset).unwrap_or(0), msg);
        }
    }
}

/// Queues the block's parameter changes from the host's `IParameterChanges`.
///
/// # Safety
/// `changes` is null or a live `IParameterChanges`.
unsafe fn queue_changes(shared: &Shared, engine: &mut Engine, changes: *mut c_void) {
    // SAFETY: the caller's contract.
    let Some(v) = (unsafe { vtbl::<IParameterChangesVtbl>(changes) }) else { return };
    // SAFETY: a live object.
    let count = unsafe { (v.get_parameter_count)(changes) }.clamp(0, 4096);
    for q in 0..count {
        // SAFETY: index below the count.
        let queue = unsafe { (v.get_parameter_data)(changes, q) };
        // SAFETY: a queue the host gave (or null).
        let Some(qv) = (unsafe { vtbl::<IParamValueQueueVtbl>(queue) }) else { continue };
        // SAFETY: a live queue.
        let Some(index) = shared.index_of(unsafe { (qv.get_parameter_id)(queue) }) else { continue };
        // SAFETY: a live queue.
        let points = unsafe { (qv.get_point_count)(queue) }.clamp(0, 4096);
        for p in 0..points {
            let (mut offset, mut value) = (0i32, 0f64);
            // SAFETY: index below the count; the out-values are locals.
            if unsafe { (qv.get_point)(queue, p, &mut offset, &mut value) } == OK {
                engine.queue_change(u32::try_from(offset).unwrap_or(0), index, shared.plain(index, value));
            }
        }
    }
}

/// Adds the MIDI the engine emitted in its last run (`start` frames into the host block) to the
/// host's output event list.
///
/// # Safety
/// `events` is null or a live `IEventList`.
unsafe fn send_midi(events: *mut c_void, engine: &Engine, start: usize) {
    // SAFETY: the caller's contract.
    let Some(v) = (unsafe { vtbl::<IEventListVtbl>(events) }) else { return };
    for e in engine.midi_out() {
        let offset = i32::try_from(start.saturating_add(e.offset as usize)).unwrap_or(i32::MAX);
        if let Some(mut ev) = Event::from_midi(offset, e.msg) {
            // SAFETY: a live list; the event is a local the host copies.
            unsafe { (v.add_event)(events, &mut ev) };
        }
    }
}

/// Fills `frames` samples of every channel of a host bus with zeros.
///
/// # Safety
/// `bus` is null or a valid bus whose channels hold `frames` writable samples.
unsafe fn silence(bus: *const AudioBusBuffers, channels: usize, frames: usize) {
    for c in 0..channels {
        // SAFETY: the caller's contract.
        let dst = unsafe { bus_channel(bus, c) };
        if !dst.is_null() {
            // SAFETY: `frames` samples of a host channel.
            unsafe { std::slice::from_raw_parts_mut(dst, frames) }.fill(0.0);
        }
    }
}

unsafe extern "system" fn process(this: *mut c_void, data: *mut ProcessData) -> TResult {
    // SAFETY: our processor pointer.
    let Some(i) = (unsafe { inst::<OFF_PROCESSOR>(this) }) else { return INVALID_ARGUMENT };
    // SAFETY: the processing thread's state; `process` never runs with the setup calls.
    let engine = unsafe { &mut *i.engine.get() };
    // SAFETY: the host's process data (or null).
    let Some(d) = (unsafe { data.as_mut() }) else { return INVALID_ARGUMENT };
    let frames = usize::try_from(d.num_samples).unwrap_or(0);
    let main_out = if d.num_outputs > 0 { d.outputs } else { std::ptr::null_mut() };
    // SAFETY: the host's buses (or null).
    let out_ch = unsafe { main_out.as_ref() }.map_or(0, |b| usize::try_from(b.num_channels).unwrap_or(0));
    let r = guard(Err(()), || {
        // SAFETY: the host's parameter changes for this block.
        unsafe { queue_changes(&i.shared, engine, d.input_parameter_changes) };
        if i.is_instrument() {
            // SAFETY: the host's input events for this block (or null).
            unsafe { queue_notes(engine, d.input_events) };
        }
        // SAFETY: the host's process context (or null).
        if let Some(c) = unsafe { d.process_context.as_ref() } {
            engine.set_transport(&transport_of(c));
        }
        let ch = engine.channels();
        let main_in = if d.num_inputs > 0 && !i.is_instrument() { d.inputs } else { std::ptr::null_mut() };
        let key_bus = i.audio_inputs().saturating_sub(1);
        let key_in = if i.has_key_bus()
            && usize::try_from(d.num_inputs).is_ok_and(|n| n > key_bus)
            && i.key_active.load(Ordering::Acquire)
            && !d.inputs.is_null()
        {
            // SAFETY: `num_inputs` > `key_bus` buses.
            unsafe { d.inputs.add(key_bus) }
        } else {
            std::ptr::null_mut()
        };
        let extra_outs = usize::try_from(d.num_outputs).unwrap_or(0).saturating_sub(1).min(i.shared.extra_outputs().len());
        if frames == 0 || !engine.is_active() {
            // A parameter flush (or nothing to run): apply the changes.
            engine.run(0, false, true);
        }
        let mb = engine.max_block().max(1);
        let mut start = 0;
        while start < frames && engine.is_active() {
            let n = (frames - start).min(mb);
            for c in 0..ch {
                // SAFETY: the host's input bus; its channels hold `frames` samples.
                let src = unsafe { bus_channel(main_in, c) };
                if let Some(dst) = engine.input_mut(c).and_then(|s| s.get_mut(..n)) {
                    if src.is_null() {
                        dst.fill(0.0);
                    } else {
                        // SAFETY: `start + n` <= `frames` samples of a host channel; our buffer is
                        // a different allocation.
                        dst.copy_from_slice(unsafe { std::slice::from_raw_parts(src.add(start), n) });
                    }
                }
            }
            // SAFETY: the host's sidechain bus (or null).
            let has_key = !key_in.is_null() && !unsafe { bus_channel(key_in, 0) }.is_null();
            if has_key {
                for c in 0..ch {
                    // SAFETY: the host's sidechain bus, `frames` samples per channel.
                    let src = unsafe { bus_channel(key_in, c) };
                    if let (Some(dst), false) = (engine.key_mut(c).and_then(|s| s.get_mut(..n)), src.is_null()) {
                        // SAFETY: as above.
                        dst.copy_from_slice(unsafe { std::slice::from_raw_parts(src.add(start), n) });
                    }
                }
            }
            engine.run(n, has_key, start + n >= frames);
            if i.midi_out_active.load(Ordering::Relaxed) {
                // SAFETY: the host's output event list (or null), live for this call.
                unsafe { send_midi(d.output_events, engine, start) };
            }
            for c in 0..out_ch {
                // SAFETY: the host's output bus (`out_ch` channels).
                let dst = unsafe { bus_channel(main_out, c) };
                if let (Some(src), false) = (engine.output(c.min(ch.saturating_sub(1))).and_then(|s| s.get(..n)), dst.is_null()) {
                    // SAFETY: `start + n` <= `frames` samples of a host channel, written after
                    // every read of the input (which may be the same memory).
                    unsafe { std::slice::from_raw_parts_mut(dst.add(start), n) }.copy_from_slice(src);
                }
            }
            for k in 0..extra_outs {
                // SAFETY: `num_outputs` > `k + 1` buses.
                let bus = unsafe { d.outputs.add(k + 1) };
                // SAFETY: the host's bus.
                let bus_ch = unsafe { bus.as_ref() }.map_or(0, |b| usize::try_from(b.num_channels).unwrap_or(0));
                for c in 0..bus_ch.min(2) {
                    // SAFETY: the host's bus, `frames` samples per channel.
                    let dst = unsafe { bus_channel(bus, c) };
                    if let (Some(src), false) = (engine.extra_output(k, c).and_then(|s| s.get(..n)), dst.is_null()) {
                        // SAFETY: `start + n` <= `frames` samples of a host channel.
                        unsafe { std::slice::from_raw_parts_mut(dst.add(start), n) }.copy_from_slice(src);
                    }
                }
            }
            start += n;
        }
        for k in 0..usize::try_from(d.num_outputs).unwrap_or(0) {
            // SAFETY: `num_outputs` > `k` buses (`outputs` is non-null when it is positive).
            let bus = unsafe { d.outputs.add(k) };
            // SAFETY: the host's bus.
            let bus_ch = unsafe { bus.as_ref() }.map_or(0, |b| usize::try_from(b.num_channels).unwrap_or(0));
            if !engine.is_active() || (k > 0 && k > extra_outs) {
                // SAFETY: the host's bus.
                unsafe { silence(bus, bus_ch, frames) };
            }
            // SAFETY: the host's bus.
            if let Some(b) = unsafe { bus.as_mut() } {
                b.silence_flags = 0;
            }
        }
        Ok(())
    });
    match r {
        Ok(()) => OK,
        Err(()) => {
            engine.poison();
            // SAFETY: the host's output bus.
            unsafe { silence(main_out, out_ch, frames) };
            FALSE
        }
    }
}

// ---- IEditController -----------------------------------------------------------------------

#[repr(C)]
struct ControllerVtbl {
    unknown: FUnknownVtbl,
    initialize: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    terminate: unsafe extern "system" fn(*mut c_void) -> TResult,
    set_component_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    set_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    get_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    get_parameter_count: unsafe extern "system" fn(*mut c_void) -> i32,
    get_parameter_info: unsafe extern "system" fn(*mut c_void, i32, *mut ParameterInfo) -> TResult,
    get_param_string_by_value: unsafe extern "system" fn(*mut c_void, ParamId, f64, *mut u16) -> TResult,
    get_param_value_by_string: unsafe extern "system" fn(*mut c_void, ParamId, *const u16, *mut f64) -> TResult,
    normalized_param_to_plain: unsafe extern "system" fn(*mut c_void, ParamId, f64) -> f64,
    plain_param_to_normalized: unsafe extern "system" fn(*mut c_void, ParamId, f64) -> f64,
    get_param_normalized: unsafe extern "system" fn(*mut c_void, ParamId) -> f64,
    set_param_normalized: unsafe extern "system" fn(*mut c_void, ParamId, f64) -> TResult,
    set_component_handler: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    create_view: unsafe extern "system" fn(*mut c_void, *const c_char) -> *mut c_void,
}

static CONTROLLER_VTBL: ControllerVtbl = ControllerVtbl {
    unknown: FUnknownVtbl { query_interface: query::<OFF_CONTROLLER>, add_ref: add_ref::<OFF_CONTROLLER>, release: release::<OFF_CONTROLLER> },
    initialize: initialize::<OFF_CONTROLLER>,
    terminate: terminate::<OFF_CONTROLLER>,
    set_component_state: controller_set_component_state,
    set_state: controller_set_state,
    get_state: controller_get_state,
    get_parameter_count,
    get_parameter_info,
    get_param_string_by_value,
    get_param_value_by_string,
    normalized_param_to_plain,
    plain_param_to_normalized,
    get_param_normalized,
    set_param_normalized,
    set_component_handler,
    create_view,
};

/// The component's state handed to the controller: the same object holds the values already,
/// so this only loads a state that differs from the current one.
unsafe extern "system" fn controller_set_component_state(this: *mut c_void, stream: *mut c_void) -> TResult {
    guard(FALSE, || {
        // SAFETY: our controller pointer.
        let Some(i) = (unsafe { inst::<OFF_CONTROLLER>(this) }) else { return INVALID_ARGUMENT };
        // SAFETY: the host's stream.
        let Some(data) = (unsafe { read_stream(stream) }) else { return INVALID_ARGUMENT };
        if !data.starts_with(&i.shared.values_part()) {
            load_blob(i, &data);
        }
        OK
    })
}

/// The controller keeps no state of its own (no editor yet).
unsafe extern "system" fn controller_set_state(_this: *mut c_void, _stream: *mut c_void) -> TResult {
    OK
}

unsafe extern "system" fn controller_get_state(_this: *mut c_void, _stream: *mut c_void) -> TResult {
    OK
}

unsafe extern "system" fn get_parameter_count(this: *mut c_void) -> i32 {
    guard(0, || {
        // SAFETY: our controller pointer.
        unsafe { inst::<OFF_CONTROLLER>(this) }.map_or(0, |i| i32::try_from(i.shared.count()).unwrap_or(0))
    })
}

unsafe extern "system" fn get_parameter_info(this: *mut c_void, index: i32, info: *mut ParameterInfo) -> TResult {
    guard(FALSE, || {
        // SAFETY: our controller pointer; the host's writable struct.
        let (Some(i), Some(info)) = (unsafe { inst::<OFF_CONTROLLER>(this) }, unsafe { info.as_mut() }) else { return INVALID_ARGUMENT };
        let Ok(idx) = usize::try_from(index) else { return INVALID_ARGUMENT };
        let (Some(p), Some(id)) = (i.shared.param(idx), i.shared.id_at(idx)) else { return INVALID_ARGUMENT };
        info.id = id;
        put_c16(&mut info.title, p.name);
        put_c16(&mut info.short_title, p.name);
        put_c16(&mut info.units, i.shared.units(idx));
        info.step_count = i.shared.step_count(idx);
        info.default_normalized_value = i.shared.normalized(idx, f64::from(p.default));
        info.unit_id = 0;
        let mut flags = PARAM_CAN_AUTOMATE;
        if p.unit == soundcraft_dsp::Unit::Choice {
            flags |= PARAM_IS_LIST;
        }
        if i.shared.bypass_index() == Some(idx) {
            flags |= PARAM_IS_BYPASS;
        }
        info.flags = flags;
        OK
    })
}

unsafe extern "system" fn get_param_string_by_value(this: *mut c_void, id: ParamId, normalized: f64, out: *mut u16) -> TResult {
    guard(FALSE, || {
        // SAFETY: our controller pointer.
        let Some(i) = (unsafe { inst::<OFF_CONTROLLER>(this) }) else { return INVALID_ARGUMENT };
        let Some(idx) = i.shared.index_of(id) else { return INVALID_ARGUMENT };
        if out.is_null() {
            return INVALID_ARGUMENT;
        }
        let text = i.shared.text(idx, i.shared.plain(idx, normalized));
        // SAFETY: `String128`: the host's 128 writable UTF-16 units.
        put_c16(unsafe { std::slice::from_raw_parts_mut(out, 128) }, &text);
        OK
    })
}

unsafe extern "system" fn get_param_value_by_string(this: *mut c_void, id: ParamId, text: *const u16, out: *mut f64) -> TResult {
    guard(FALSE, || {
        // SAFETY: our controller pointer.
        let Some(i) = (unsafe { inst::<OFF_CONTROLLER>(this) }) else { return INVALID_ARGUMENT };
        let Some(idx) = i.shared.index_of(id) else { return INVALID_ARGUMENT };
        if text.is_null() || out.is_null() {
            return INVALID_ARGUMENT;
        }
        let mut units = Vec::new();
        while units.len() < 1024 {
            // SAFETY: a NUL-terminated UTF-16 string from the host, read up to its NUL.
            let u = unsafe { text.add(units.len()).read() };
            if u == 0 {
                break;
            }
            units.push(u);
        }
        let s = String::from_utf16_lossy(&units);
        let Some(v) = i.shared.parse(idx, &s) else { return FALSE };
        // SAFETY: the host's writable out-value.
        unsafe { out.write(i.shared.normalized(idx, f64::from(v))) };
        OK
    })
}

unsafe extern "system" fn normalized_param_to_plain(this: *mut c_void, id: ParamId, normalized: f64) -> f64 {
    guard(0.0, || {
        // SAFETY: our controller pointer.
        let Some(i) = (unsafe { inst::<OFF_CONTROLLER>(this) }) else { return 0.0 };
        i.shared.index_of(id).map_or(normalized, |idx| f64::from(i.shared.plain(idx, normalized)))
    })
}

unsafe extern "system" fn plain_param_to_normalized(this: *mut c_void, id: ParamId, plain: f64) -> f64 {
    guard(0.0, || {
        // SAFETY: our controller pointer.
        let Some(i) = (unsafe { inst::<OFF_CONTROLLER>(this) }) else { return 0.0 };
        i.shared.index_of(id).map_or(plain, |idx| i.shared.normalized(idx, plain))
    })
}

unsafe extern "system" fn get_param_normalized(this: *mut c_void, id: ParamId) -> f64 {
    guard(0.0, || {
        // SAFETY: our controller pointer.
        let Some(i) = (unsafe { inst::<OFF_CONTROLLER>(this) }) else { return 0.0 };
        i.shared.index_of(id).map_or(0.0, |idx| i.shared.normalized(idx, f64::from(i.shared.value(idx))))
    })
}

/// The controller's value (the host's generic editor, its automation display, and what
/// `getState` saves). While processing, the audio follows the processor's parameter changes,
/// which the host sends alongside (a late UI echo of an automated value never pulls the audio
/// back); while inactive the engine takes the value at its next activation. Also where a latency
/// change is reported (a host UI-thread call).
unsafe extern "system" fn set_param_normalized(this: *mut c_void, id: ParamId, value: f64) -> TResult {
    guard(FALSE, || {
        // SAFETY: our controller pointer.
        let Some(i) = (unsafe { inst::<OFF_CONTROLLER>(this) }) else { return INVALID_ARGUMENT };
        let Some(idx) = i.shared.index_of(id) else { return INVALID_ARGUMENT };
        let plain = i.shared.plain(idx, value);
        if i.shared.is_active() {
            i.shared.store(idx, plain);
        } else {
            i.shared.set_from_outside(idx, plain);
        }
        i.report_latency();
        OK
    })
}

unsafe extern "system" fn set_component_handler(this: *mut c_void, handler: *mut c_void) -> TResult {
    guard(FALSE, || {
        // SAFETY: our controller pointer.
        let Some(i) = (unsafe { inst::<OFF_CONTROLLER>(this) }) else { return INVALID_ARGUMENT };
        // SAFETY: the host's handler (or null): we keep one reference.
        if let Some(v) = unsafe { vtbl::<FUnknownVtbl>(handler) } {
            // SAFETY: a live handler.
            unsafe { (v.add_ref)(handler) };
        }
        let old = i.handler.swap(handler, Ordering::AcqRel);
        // SAFETY: the previous handler we held a reference to.
        if let Some(v) = unsafe { vtbl::<FUnknownVtbl>(old) } {
            // SAFETY: releasing that reference.
            unsafe { (v.release)(old) };
        }
        OK
    })
}

/// The plug-in's own editor (`"editor"`) for the plug-ins that have one; null for the others
/// (hosts then show their generic parameter editor).
#[cfg(not(feature = "editor"))]
unsafe extern "system" fn create_view(_this: *mut c_void, _name: *const c_char) -> *mut c_void {
    std::ptr::null_mut()
}

/// The plug-in's own editor (`"editor"`) for the plug-ins that have one; null for the others
/// (hosts then show their generic parameter editor).
#[cfg(feature = "editor")]
unsafe extern "system" fn create_view(this: *mut c_void, name: *const c_char) -> *mut c_void {
    guard(std::ptr::null_mut(), || {
        // SAFETY: our controller pointer.
        let Some(i) = (unsafe { inst::<OFF_CONTROLLER>(this) }) else { return std::ptr::null_mut() };
        if name.is_null() || !crate::editor::has_editor(i.shared.export.id) {
            return std::ptr::null_mut();
        }
        // SAFETY: the host passes a NUL-terminated view type.
        if unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes() != b"editor" {
            return std::ptr::null_mut();
        }
        view::create(i)
    })
}

#[cfg(feature = "editor")]
mod view {
    //! `IPlugView` over [`crate::editor::Slot`]: the editor in the host's parent window
    //! (`HWND`, `NSView`, `X11EmbedWindowID`), with `IPlugViewContentScaleSupport`, and on Linux
    //! the host's `IRunLoop` driving it (a timer, and the X connection's fd).
    //!
    //! The view is a COM object of its own holding one reference to the instance. Every call is
    //! on the host's UI thread (the VST3 threading rule for views); edits go to the host through
    //! its `IComponentHandler` from that thread, and to the engine through the shared atomics.

    use super::*;
    use crate::editor::{Link, Slot};
    use soundcraft_plugin_window::{Driver, RawParent};
    use std::sync::atomic::AtomicUsize;

    const IPLUGVIEW_IID: Tuid = uid(0x5BC3_2507, 0xD060_49EA, 0xA615_1B52, 0x2B75_5B29);
    const ISCALE_IID: Tuid = uid(0x65ED_9690, 0x8AC4_4525, 0x8AAD_EF7A, 0x72EA_703F);
    const IRUNLOOP_IID: Tuid = uid(0x18C3_5366, 0x9776_4F1A, 0x9C5B_8385, 0x7A87_1389);
    const IEVENTHANDLER_IID: Tuid = uid(0x561E_65C9, 0x13A0_496F, 0x813A_2C35, 0x654D_7983);
    const ITIMERHANDLER_IID: Tuid = uid(0x10BD_D94F, 0x4142_4774, 0x821F_AD8F, 0xECA7_2CA9);
    const ICOMPONENTHANDLER2_IID: Tuid = uid(0xF040_B4B3, 0xA360_45EC, 0xABCD_C045, 0xB4D5_A2CC);

    /// How often the host's run loop ticks the editor (Linux).
    const TIMER_MS: u64 = 16;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(super) struct ViewRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    impl ViewRect {
        fn of(size: (u32, u32)) -> ViewRect {
            ViewRect { left: 0, top: 0, right: i32::try_from(size.0).unwrap_or(i32::MAX), bottom: i32::try_from(size.1).unwrap_or(i32::MAX) }
        }
        fn size(&self) -> (u32, u32) {
            (u32::try_from(self.right.saturating_sub(self.left)).unwrap_or(0), u32::try_from(self.bottom.saturating_sub(self.top)).unwrap_or(0))
        }
    }

    #[repr(C)]
    struct PlugViewVtbl {
        unknown: FUnknownVtbl,
        is_platform_type_supported: unsafe extern "system" fn(*mut c_void, *const c_char) -> TResult,
        attached: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_char) -> TResult,
        removed: unsafe extern "system" fn(*mut c_void) -> TResult,
        on_wheel: unsafe extern "system" fn(*mut c_void, f32) -> TResult,
        on_key_down: unsafe extern "system" fn(*mut c_void, u16, i16, i16) -> TResult,
        on_key_up: unsafe extern "system" fn(*mut c_void, u16, i16, i16) -> TResult,
        get_size: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> TResult,
        on_size: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> TResult,
        on_focus: unsafe extern "system" fn(*mut c_void, u8) -> TResult,
        set_frame: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
        can_resize: unsafe extern "system" fn(*mut c_void) -> TResult,
        check_size_constraint: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> TResult,
    }

    #[repr(C)]
    struct ScaleVtbl {
        unknown: FUnknownVtbl,
        set_content_scale_factor: unsafe extern "system" fn(*mut c_void, f32) -> TResult,
    }

    #[repr(C)]
    struct TimerVtbl {
        unknown: FUnknownVtbl,
        on_timer: unsafe extern "system" fn(*mut c_void),
    }

    #[repr(C)]
    struct EventVtbl {
        unknown: FUnknownVtbl,
        on_fd_is_set: unsafe extern "system" fn(*mut c_void, i32),
    }

    #[repr(C)]
    struct PlugFrameVtbl {
        unknown: FUnknownVtbl,
        resize_view: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut ViewRect) -> TResult,
    }

    #[repr(C)]
    struct RunLoopVtbl {
        unknown: FUnknownVtbl,
        register_event_handler: unsafe extern "system" fn(*mut c_void, *mut c_void, i32) -> TResult,
        unregister_event_handler: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
        register_timer: unsafe extern "system" fn(*mut c_void, *mut c_void, u64) -> TResult,
        unregister_timer: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    }

    #[repr(C)]
    struct ComponentHandler2Vtbl {
        unknown: FUnknownVtbl,
        set_dirty: unsafe extern "system" fn(*mut c_void, u8) -> TResult,
    }

    /// One editor view: four interface pointers, then its state.
    #[repr(C)]
    struct View {
        view: &'static PlugViewVtbl,
        scale: &'static ScaleVtbl,
        timer: &'static TimerVtbl,
        events: &'static EventVtbl,
        refs: AtomicU32,
        /// The instance (one reference held, released when the view goes).
        inst: *const Instance,
        shared: Arc<Shared>,
        slot: Slot,
        /// The host's `IPlugFrame` (one reference held), or null.
        frame: AtomicPtr<c_void>,
        /// The host's `IRunLoop` while the editor is attached (one reference held), or null.
        run_loop: AtomicPtr<c_void>,
        /// The fd registered with the run loop (-1: none).
        fd: AtomicUsize,
        timer_on: AtomicBool,
    }

    const OFF_VIEW: usize = offset_of!(View, view);
    const OFF_SCALE: usize = offset_of!(View, scale);
    const OFF_TIMER: usize = offset_of!(View, timer);
    const OFF_EVENTS: usize = offset_of!(View, events);
    const NO_FD: usize = usize::MAX;

    static VIEW_VTBL: PlugViewVtbl = PlugViewVtbl {
        unknown: FUnknownVtbl { query_interface: view_query::<OFF_VIEW>, add_ref: view_add_ref::<OFF_VIEW>, release: view_release::<OFF_VIEW> },
        is_platform_type_supported,
        attached,
        removed,
        on_wheel,
        on_key_down: on_key,
        on_key_up: on_key,
        get_size,
        on_size,
        on_focus,
        set_frame,
        can_resize,
        check_size_constraint,
    };
    static SCALE_VTBL: ScaleVtbl = ScaleVtbl {
        unknown: FUnknownVtbl { query_interface: view_query::<OFF_SCALE>, add_ref: view_add_ref::<OFF_SCALE>, release: view_release::<OFF_SCALE> },
        set_content_scale_factor,
    };
    static TIMER_VTBL: TimerVtbl = TimerVtbl {
        unknown: FUnknownVtbl { query_interface: view_query::<OFF_TIMER>, add_ref: view_add_ref::<OFF_TIMER>, release: view_release::<OFF_TIMER> },
        on_timer,
    };
    static EVENT_VTBL: EventVtbl = EventVtbl {
        unknown: FUnknownVtbl { query_interface: view_query::<OFF_EVENTS>, add_ref: view_add_ref::<OFF_EVENTS>, release: view_release::<OFF_EVENTS> },
        on_fd_is_set,
    };

    /// A new view of `i`'s editor (one reference, the host's).
    pub(super) fn create(i: &Instance) -> *mut c_void {
        i.refs.fetch_add(1, Ordering::Relaxed);
        let v = Box::new(View {
            view: &VIEW_VTBL,
            scale: &SCALE_VTBL,
            timer: &TIMER_VTBL,
            events: &EVENT_VTBL,
            refs: AtomicU32::new(1),
            inst: std::ptr::from_ref(i),
            shared: Arc::clone(&i.shared),
            slot: Slot::default(),
            frame: AtomicPtr::new(std::ptr::null_mut()),
            run_loop: AtomicPtr::new(std::ptr::null_mut()),
            fd: AtomicUsize::new(NO_FD),
            timer_on: AtomicBool::new(false),
        });
        Box::into_raw(v).cast()
    }

    impl View {
        fn instance(&self) -> &Instance {
            // SAFETY: the view holds a reference to the instance for its whole life.
            unsafe { &*self.inst }
        }

        fn ptr(&self, off: usize) -> *mut c_void {
            // SAFETY: a field of this live view.
            unsafe { std::ptr::from_ref(self).cast_mut().cast::<u8>().add(off).cast() }
        }

        /// Stops the host's run loop calling us and drops our reference to it.
        fn unregister(&self) {
            let rl = self.run_loop.swap(std::ptr::null_mut(), Ordering::AcqRel);
            // SAFETY: the run loop we hold a reference to (or null).
            let Some(v) = (unsafe { vtbl::<RunLoopVtbl>(rl) }) else { return };
            if self.timer_on.swap(false, Ordering::AcqRel) {
                // SAFETY: a live run loop; our timer handler.
                unsafe { (v.unregister_timer)(rl, self.ptr(OFF_TIMER)) };
            }
            if self.fd.swap(NO_FD, Ordering::AcqRel) != NO_FD {
                // SAFETY: as above; our event handler.
                unsafe { (v.unregister_event_handler)(rl, self.ptr(OFF_EVENTS)) };
            }
            // SAFETY: releasing our reference.
            unsafe { (v.unknown.release)(rl) };
        }

        /// The host's run loop, from the frame (one reference added), or null.
        fn query_run_loop(&self) -> *mut c_void {
            let f = self.frame.load(Ordering::Acquire);
            // SAFETY: the frame we hold a reference to (or null).
            let Some(v) = (unsafe { vtbl::<FUnknownVtbl>(f) }) else { return std::ptr::null_mut() };
            let mut out: *mut c_void = std::ptr::null_mut();
            // SAFETY: a live frame; `out` is writable.
            let r = unsafe { (v.query_interface)(f, &IRUNLOOP_IID, &mut out) };
            if r == OK { out } else { std::ptr::null_mut() }
        }

        /// One round of the editor's work, then the latency the edits may have changed.
        fn tick(&self) {
            self.slot.tick();
            self.instance().report_latency();
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            self.unregister();
            self.slot.close();
            let f = self.frame.swap(std::ptr::null_mut(), Ordering::AcqRel);
            // SAFETY: the frame we held a reference to (or null).
            if let Some(v) = unsafe { vtbl::<FUnknownVtbl>(f) } {
                // SAFETY: releasing it.
                unsafe { (v.release)(f) };
            }
            let comp = self.inst.cast_mut().cast::<c_void>();
            // SAFETY: the instance's component interface (offset 0); releasing the view's reference.
            unsafe { release::<OFF_COMPONENT>(comp) };
        }
    }

    /// The view behind an interface pointer at field offset `OFF`.
    ///
    /// # Safety
    /// `this` is a pointer this module handed out for that interface of a live view.
    unsafe fn view_at<'a, const OFF: usize>(this: *mut c_void) -> Option<&'a View> {
        if this.is_null() {
            return None;
        }
        // SAFETY: the caller's contract.
        unsafe { this.cast::<u8>().sub(OFF).cast::<View>().as_ref() }
    }

    unsafe extern "system" fn view_query<const OFF: usize>(this: *mut c_void, iid: *const Tuid, obj: *mut *mut c_void) -> TResult {
        guard(NO_INTERFACE, || {
            if obj.is_null() {
                return INVALID_ARGUMENT;
            }
            // SAFETY: `obj` is writable.
            unsafe { obj.write(std::ptr::null_mut()) };
            // SAFETY: one of our view pointers; `iid` is 16 bytes.
            let (Some(v), Some(iid)) = (unsafe { view_at::<OFF>(this) }, unsafe { read_tuid(iid.cast()) }) else { return INVALID_ARGUMENT };
            let off = if iid == FUNKNOWN_IID || iid == IPLUGVIEW_IID {
                OFF_VIEW
            } else if iid == ISCALE_IID {
                OFF_SCALE
            } else if iid == ITIMERHANDLER_IID {
                OFF_TIMER
            } else if iid == IEVENTHANDLER_IID {
                OFF_EVENTS
            } else {
                return NO_INTERFACE;
            };
            v.refs.fetch_add(1, Ordering::Relaxed);
            // SAFETY: a field of the live view; the caller holds the reference just added.
            unsafe { obj.write(v.ptr(off)) };
            OK
        })
    }

    unsafe extern "system" fn view_add_ref<const OFF: usize>(this: *mut c_void) -> u32 {
        guard(1, || {
            // SAFETY: one of our view pointers.
            unsafe { view_at::<OFF>(this) }.map_or(1, |v| v.refs.fetch_add(1, Ordering::Relaxed).saturating_add(1))
        })
    }

    unsafe extern "system" fn view_release<const OFF: usize>(this: *mut c_void) -> u32 {
        guard(1, || {
            // SAFETY: one of our view pointers.
            let Some(v) = (unsafe { view_at::<OFF>(this) }) else { return 0 };
            let left = v.refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
            if left == 0 {
                let raw = std::ptr::from_ref(v).cast_mut();
                // SAFETY: the last reference is gone: made with `Box::into_raw`, freed once here.
                drop(unsafe { Box::from_raw(raw) });
            }
            left
        })
    }

    /// The host's editor calls for an instance's parameters: `IComponentHandler` (UI thread).
    struct HostLink {
        inst: *const Instance,
    }

    // SAFETY: the link lives inside the editor window, which the view (holding a reference to the
    // instance) closes before it lets the instance go; it is only called on the host's UI thread.
    unsafe impl Send for HostLink {}
    // SAFETY: as above.
    unsafe impl Sync for HostLink {}

    impl HostLink {
        fn instance(&self) -> &Instance {
            // SAFETY: see the `Send` impl.
            unsafe { &*self.inst }
        }

        fn call(&self, index: usize, f: impl FnOnce(&IComponentHandlerVtbl, *mut c_void, ParamId)) {
            let i = self.instance();
            let Some(id) = i.shared.id_at(index) else { return };
            let h = i.handler.load(Ordering::Acquire);
            // SAFETY: the handler we hold a reference to (or null).
            if let Some(v) = unsafe { vtbl::<IComponentHandlerVtbl>(h) } {
                f(v, h, id);
            }
        }
    }

    impl Link for HostLink {
        fn begin(&self, index: usize) {
            // SAFETY: a live handler, UI thread.
            self.call(index, |v, h, id| unsafe {
                (v.begin_edit)(h, id);
            });
        }

        fn perform(&self, index: usize, plain: f32) {
            let n = self.instance().shared.normalized(index, f64::from(plain));
            // SAFETY: a live handler, UI thread.
            self.call(index, |v, h, id| unsafe {
                (v.perform_edit)(h, id, n);
            });
        }

        fn end(&self, index: usize) {
            // SAFETY: a live handler, UI thread.
            self.call(index, |v, h, id| unsafe {
                (v.end_edit)(h, id);
            });
        }

        /// `IComponentHandler2::setDirty`, when the host has it.
        fn state_changed(&self) {
            let h = self.instance().handler.load(Ordering::Acquire);
            // SAFETY: the handler we hold a reference to (or null).
            let Some(v) = (unsafe { vtbl::<FUnknownVtbl>(h) }) else { return };
            let mut h2: *mut c_void = std::ptr::null_mut();
            // SAFETY: a live handler; `h2` is writable.
            if unsafe { (v.query_interface)(h, &ICOMPONENTHANDLER2_IID, &mut h2) } != OK {
                return;
            }
            // SAFETY: the host's `IComponentHandler2` (one reference added by the query).
            if let Some(v2) = unsafe { vtbl::<ComponentHandler2Vtbl>(h2) } {
                // SAFETY: as above; then releasing the query's reference.
                unsafe {
                    (v2.set_dirty)(h2, 1);
                    (v2.unknown.release)(h2);
                }
            }
        }
    }

    unsafe fn type_str<'a>(t: *const c_char) -> Option<&'a str> {
        if t.is_null() {
            return None;
        }
        // SAFETY: the host passes a NUL-terminated platform type.
        unsafe { std::ffi::CStr::from_ptr(t) }.to_str().ok()
    }

    unsafe extern "system" fn is_platform_type_supported(_this: *mut c_void, t: *const c_char) -> TResult {
        guard(FALSE, || {
            // SAFETY: the host's string.
            let ok = unsafe { type_str(t) }.is_some_and(soundcraft_plugin_window::vst3_platform_supported);
            if ok { OK } else { FALSE }
        })
    }

    unsafe extern "system" fn attached(this: *mut c_void, parent: *mut c_void, t: *const c_char) -> TResult {
        guard(FALSE, || {
            // SAFETY: our view pointer; the host's string.
            let (Some(v), Some(t)) = (unsafe { view_at::<OFF_VIEW>(this) }, unsafe { type_str(t) }) else { return INVALID_ARGUMENT };
            if !soundcraft_plugin_window::vst3_platform_supported(t) {
                return FALSE;
            }
            let Ok(parent) = RawParent::from_vst3(t, parent) else { return INVALID_ARGUMENT };
            v.unregister();
            // Linux: everything runs from the host's run loop, on its UI thread (the editor then
            // calls the component handler from that thread). Windows and macOS: the window's own
            // UI-thread timer.
            let run_loop = if cfg!(all(unix, not(target_vendor = "apple"))) { v.query_run_loop() } else { std::ptr::null_mut() };
            if cfg!(all(unix, not(target_vendor = "apple"))) && run_loop.is_null() {
                return FALSE;
            }
            let driver = if run_loop.is_null() { Driver::Internal } else { Driver::Host };
            let view_addr = std::ptr::from_ref(v) as usize;
            let on_resize = Box::new(move |w: u32, h: u32| {
                // SAFETY: the view owns the window this runs in and closes it before it goes.
                let v = unsafe { &*(view_addr as *const View) };
                let f = v.frame.load(Ordering::Acquire);
                // SAFETY: the frame we hold a reference to (or null).
                if let Some(fv) = unsafe { vtbl::<PlugFrameVtbl>(f) } {
                    let mut r = ViewRect::of((w, h));
                    // SAFETY: a live frame; our view; a rect on our stack.
                    unsafe { (fv.resize_view)(f, v.ptr(OFF_VIEW), &mut r) };
                }
            });
            let link: Arc<dyn Link> = Arc::new(HostLink { inst: v.inst });
            let fd = match v.slot.open(Arc::clone(&v.shared), link, parent, driver, on_resize) {
                Ok(fd) => fd,
                Err(_) => {
                    // SAFETY: the run loop the query gave us a reference to.
                    if let Some(rv) = unsafe { vtbl::<FUnknownVtbl>(run_loop) } {
                        // SAFETY: releasing it.
                        unsafe { (rv.release)(run_loop) };
                    }
                    return FALSE;
                }
            };
            // SAFETY: the host's run loop (or null) with the query's reference, now ours.
            if let Some(rv) = unsafe { vtbl::<RunLoopVtbl>(run_loop) } {
                v.run_loop.store(run_loop, Ordering::Release);
                // SAFETY: a live run loop; our timer handler lives until `unregister`.
                if unsafe { (rv.register_timer)(run_loop, v.ptr(OFF_TIMER), TIMER_MS) } == OK {
                    v.timer_on.store(true, Ordering::Release);
                }
                if let Some(fd) = fd.filter(|fd| *fd >= 0) {
                    // SAFETY: as above; our event handler.
                    if unsafe { (rv.register_event_handler)(run_loop, v.ptr(OFF_EVENTS), fd) } == OK {
                        v.fd.store(fd as usize, Ordering::Release);
                    }
                }
            }
            OK
        })
    }

    unsafe extern "system" fn removed(this: *mut c_void) -> TResult {
        guard(FALSE, || {
            // SAFETY: our view pointer.
            let Some(v) = (unsafe { view_at::<OFF_VIEW>(this) }) else { return INVALID_ARGUMENT };
            v.unregister();
            v.slot.close();
            OK
        })
    }

    unsafe extern "system" fn on_wheel(_this: *mut c_void, _distance: f32) -> TResult {
        FALSE
    }

    unsafe extern "system" fn on_key(_this: *mut c_void, _key: u16, _code: i16, _mods: i16) -> TResult {
        FALSE
    }

    unsafe extern "system" fn get_size(this: *mut c_void, rect: *mut ViewRect) -> TResult {
        guard(FALSE, || {
            // SAFETY: our view pointer; the host's writable rect (or null).
            let (Some(v), Some(r)) = (unsafe { view_at::<OFF_VIEW>(this) }, unsafe { rect.as_mut() }) else { return INVALID_ARGUMENT };
            *r = ViewRect::of(v.slot.size(&v.shared));
            OK
        })
    }

    unsafe extern "system" fn on_size(this: *mut c_void, rect: *mut ViewRect) -> TResult {
        guard(FALSE, || {
            // SAFETY: our view pointer; the host's rect (or null).
            let (Some(v), Some(r)) = (unsafe { view_at::<OFF_VIEW>(this) }, unsafe { rect.as_ref() }) else { return INVALID_ARGUMENT };
            let (w, h) = r.size();
            if w == 0 || h == 0 {
                return INVALID_ARGUMENT;
            }
            v.slot.set_size((w, h));
            OK
        })
    }

    unsafe extern "system" fn on_focus(_this: *mut c_void, _state: u8) -> TResult {
        OK
    }

    unsafe extern "system" fn set_frame(this: *mut c_void, frame: *mut c_void) -> TResult {
        guard(FALSE, || {
            // SAFETY: our view pointer.
            let Some(v) = (unsafe { view_at::<OFF_VIEW>(this) }) else { return INVALID_ARGUMENT };
            // SAFETY: the host's frame (or null): we keep one reference.
            if let Some(fv) = unsafe { vtbl::<FUnknownVtbl>(frame) } {
                // SAFETY: a live frame.
                unsafe { (fv.add_ref)(frame) };
            }
            let old = v.frame.swap(frame, Ordering::AcqRel);
            // SAFETY: the frame we held a reference to (or null).
            if let Some(ov) = unsafe { vtbl::<FUnknownVtbl>(old) } {
                // SAFETY: releasing it.
                unsafe { (ov.release)(old) };
            }
            OK
        })
    }

    /// The editors have fixed layouts: the host does not resize them (they ask for a new size
    /// themselves when one changes, e.g. Dist's circuit).
    unsafe extern "system" fn can_resize(_this: *mut c_void) -> TResult {
        FALSE
    }

    unsafe extern "system" fn check_size_constraint(this: *mut c_void, rect: *mut ViewRect) -> TResult {
        guard(FALSE, || {
            // SAFETY: our view pointer; the host's writable rect (or null).
            let (Some(v), Some(r)) = (unsafe { view_at::<OFF_VIEW>(this) }, unsafe { rect.as_mut() }) else { return INVALID_ARGUMENT };
            let (w, h) = v.slot.constrain(&v.shared);
            r.right = r.left.saturating_add(i32::try_from(w).unwrap_or(i32::MAX));
            r.bottom = r.top.saturating_add(i32::try_from(h).unwrap_or(i32::MAX));
            OK
        })
    }

    unsafe extern "system" fn set_content_scale_factor(this: *mut c_void, factor: f32) -> TResult {
        guard(FALSE, || {
            // SAFETY: our scale-support pointer.
            let Some(v) = (unsafe { view_at::<OFF_SCALE>(this) }) else { return INVALID_ARGUMENT };
            if v.slot.set_scale(factor) { OK } else { INVALID_ARGUMENT }
        })
    }

    unsafe extern "system" fn on_timer(this: *mut c_void) {
        guard((), || {
            // SAFETY: our timer-handler pointer.
            if let Some(v) = unsafe { view_at::<OFF_TIMER>(this) } {
                v.tick();
            }
        });
    }

    unsafe extern "system" fn on_fd_is_set(this: *mut c_void, _fd: i32) {
        guard((), || {
            // SAFETY: our event-handler pointer.
            if let Some(v) = unsafe { view_at::<OFF_EVENTS>(this) } {
                v.tick();
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn view_rect_is_the_sdks() {
            assert_eq!(std::mem::size_of::<ViewRect>(), 16);
            assert_eq!(ViewRect::of((640, 480)).size(), (640, 480));
            assert_eq!(ViewRect { left: 10, top: 10, right: 5, bottom: 30 }.size(), (0, 20));
        }
    }
}

// ---- IProcessContextRequirements -----------------------------------------------------------

#[repr(C)]
struct RequirementsVtbl {
    unknown: FUnknownVtbl,
    get_process_context_requirements: unsafe extern "system" fn(*mut c_void) -> u32,
}

static REQUIREMENTS_VTBL: RequirementsVtbl = RequirementsVtbl {
    unknown: FUnknownVtbl { query_interface: query::<OFF_REQUIREMENTS>, add_ref: add_ref::<OFF_REQUIREMENTS>, release: release::<OFF_REQUIREMENTS> },
    get_process_context_requirements,
};

/// What the transport (`Transport`) is made from: tempo, time signature, play state, position.
unsafe extern "system" fn get_process_context_requirements(_this: *mut c_void) -> u32 {
    NEED_TEMPO | NEED_TIME_SIGNATURE | NEED_TRANSPORT_STATE | NEED_PROJECT_TIME_MUSIC | NEED_BAR_POSITION_MUSIC
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_ids_follow_the_documented_scheme() {
        assert_eq!(FUNKNOWN_IID, [0, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
        assert_eq!(class_tuid(&crate::EXPORTS[0]), crate::ids::tuid(crate::ids::class_words("fs_comp")));
    }

    #[test]
    fn struct_sizes_match_the_sdk() {
        assert_eq!(std::mem::size_of::<PClassInfo>(), 16 + 4 + 32 + 64);
        assert_eq!(std::mem::size_of::<PClassInfo2>(), 16 + 4 + 32 + 64 + 4 + 128 + 64 * 3);
        assert_eq!(std::mem::size_of::<ParameterInfo>(), 4 + 3 * 256 + 4 + 8 + 4 + 4);
        assert_eq!(std::mem::size_of::<BusInfo>(), 12 + 256 + 8);
        assert_eq!(std::mem::size_of::<ProcessSetup>(), 24);
        assert_eq!(std::mem::size_of::<AudioBusBuffers>(), 24);
        assert_eq!(std::mem::size_of::<ProcessData>(), 24 + 7 * 8);
        assert_eq!(std::mem::size_of::<Event>(), 48);
        assert_eq!(std::mem::offset_of!(Event, data), 24);
        assert_eq!(std::mem::size_of::<NoteOnEvent>(), 20);
        assert_eq!(std::mem::size_of::<NoteOffEvent>(), 16);
    }
}
