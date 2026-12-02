//! Test-only VST3 plugin for soundcraft-vst3-host (two audio module classes):
//!
//! - "Fixture Gain" (`Fx`): stereo or mono in → out × gain, with a separate edit controller
//!   (connected through IConnectionPoint, synced through the component state, and messaging
//!   through the host's `IMessage`: the processor allocates one at `initialize` and dereferences
//!   it, sends "connected" at `connect`, and sends "gain" {value} from `setState` and from
//!   `process` whenever the Gain parameter changes; the controller takes "gain" as its own value
//!   and asks for `restartComponent(kParamValuesChanged)`. The other way: the controller sends
//!   "mode" {value} to the processor whenever its Mode changes (`setParamNormalized`, from
//!   whatever thread the host calls it on) and asks for `restartComponent(kLatencyChanged)`;
//!   the processor's latency is 3 samples plus the mode step it was told). Params: 7 "Gain"
//!   (plain 0..2, linear, units dB), 3 "Mode" (3 steps: A/B/C), 12 "Freq" (20..20000 Hz, log),
//!   9 hidden, 11 bypass. Starts at gain 0.5 (its state) although the declared default is 1.0.
//!   Reports 3 samples of latency (plus the mode, see above). Accepts `setupProcessing` in
//!   `kRealtime` mode only (refuses `kOffline`, as some plugins do; the host falls back). State: the component stores the gain (one LE f64), the
//!   controller the Freq value (one LE f64). Its controller has an editor view (`IPlugView`,
//!   320×240, no real drawing) supporting NSView/HWND/X11.
//! - "Fixture Synth" (`Instrument|Synth`): a single-component instrument (the component is also
//!   its edit controller). No audio input, one stereo output, one event input; every output
//!   sample is the velocity of the last note-on plus its channel (sample-accurate), 0 once every
//!   held (channel, key) has had its note-off. Poly pressure, and through `IMidiMapping` MIDI
//!   CC 7 on channel 1 and CC 11 on channel 6 (hidden parameter 1), set it to their value too.
//!   Program change on channel 1 maps to hidden parameter 2 ("Program", 127 steps), which sets
//!   it to its normalized value. A SysEx data event sets it to the message's second byte (-1
//!   for anything not `F0` … `F7`).
//!
//! - "Fixture Chords" (`Instrument|Generator`): a chord tool (event input and output, two stereo
//!   outputs, a separate controller) whose controller does, when its "Chord" parameter is set
//!   (the click), everything a chord tool's GUI does on a click; see "chords" below.
//!
//! The module checks the host's module lifecycle the way real plugins depend on it (see "module
//! lifecycle" below) and aborts the process when it is broken.
//!
//! Test code: panics are fine here, the host must survive anything anyway.

#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_int, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper, Interface, uid};

const GAIN_CID: TUID = uid(0x5C0A1D00, 0x11112222, 0x33334444, 0x55556666);
const GAIN_CTRL_CID: TUID = uid(0x5C0A1D01, 0x11112222, 0x33334444, 0x55556666);
const SYNTH_CID: TUID = uid(0x5C0A1D02, 0x11112222, 0x33334444, 0x55556666);

fn copy_c8(src: &str, dst: &mut [c_char]) {
    for (d, s) in dst.iter_mut().zip(src.bytes().chain(std::iter::once(0))) {
        *d = s as c_char;
    }
}

fn copy_c16(src: &str, dst: &mut [TChar]) {
    let mut n = 0;
    for (d, s) in dst.iter_mut().zip(src.encode_utf16()) {
        *d = s;
        n += 1;
    }
    if let Some(z) = dst.get_mut(n) {
        *z = 0;
    }
}

fn audio_bus(bus: *mut BusInfo, dir: BusDirection, name: &str) {
    let b = unsafe { &mut *bus };
    b.mediaType = MediaTypes_::kAudio as MediaType;
    b.direction = dir;
    b.channelCount = 2;
    copy_c16(name, &mut b.name);
    b.busType = BusTypes_::kMain as BusType;
    b.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
}

unsafe fn channels<'a>(bus: &AudioBusBuffers, frames: usize) -> Vec<&'a mut [f32]> {
    let n = bus.numChannels.max(0) as usize;
    let table = unsafe { std::slice::from_raw_parts(bus.__field0.channelBuffers32, n) };
    table.iter().map(|&p| unsafe { std::slice::from_raw_parts_mut(p, frames) }).collect()
}

// ---- gain ----------------------------------------------------------------------------------

struct GainProcessor {
    /// Normalized gain (plain = 2 × normalized).
    gain: AtomicU64,
    /// The mode the controller told us ("mode" message; normalized): adds to the latency.
    mode: AtomicU64,
    arrangement: AtomicU64,
    /// The host (`initialize`), which allocates our messages.
    host: Mutex<Option<ComPtr<IHostApplication>>>,
    /// The connection point the host connected us to (its proxy towards the controller).
    peer: Mutex<Option<ComPtr<IConnectionPoint>>>,
    _live: Live,
}

/// A message from the host, dereferenced: a plugin built on the SDK assumes `allocateMessage`
/// succeeds, so the host's `createInstance` must give one.
fn allocate_message(host: &Option<ComPtr<IHostApplication>>, id: &std::ffi::CStr) -> ComPtr<IMessage> {
    let host = host.as_ref().expect("the host context");
    let mut obj: *mut c_void = std::ptr::null_mut();
    let (mut cid, mut iid) = (IMessage::IID, IMessage::IID);
    let r = unsafe { host.createInstance(cid.as_mut_ptr().cast(), iid.as_mut_ptr().cast(), &mut obj) };
    assert_eq!(r, kResultOk, "the host allocates IMessage");
    let m = unsafe { ComPtr::from_raw(obj.cast::<IMessage>()) }.expect("a non-null message");
    unsafe { m.setMessageID(id.as_ptr()) };
    assert_eq!(unsafe { std::ffi::CStr::from_ptr(m.getMessageID()) }, id, "the id reads back");
    assert!(!unsafe { m.getAttributes() }.is_null(), "attributes");
    m
}

/// Sends `id` {value} to `peer` (the host's proxy), from whatever thread this is.
fn send_value(host: &Mutex<Option<ComPtr<IHostApplication>>>, peer: &Mutex<Option<ComPtr<IConnectionPoint>>>, id: &std::ffi::CStr, value: f64) {
    let m = allocate_message(&host.lock().unwrap(), id);
    let a = unsafe { ComRef::from_raw(m.getAttributes()) }.expect("attributes");
    assert_eq!(unsafe { a.setFloat(c"value".as_ptr(), value) }, kResultOk);
    if let Some(p) = peer.lock().unwrap().as_ref() {
        unsafe { p.notify(m.as_ptr()) };
    }
}

impl Class for GainProcessor {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint);
}

impl IPluginBaseTrait for GainProcessor {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        assert!(!context.is_null(), "host context");
        let host = unsafe { ComRef::from_raw(context) }.and_then(|c| c.cast::<IHostApplication>());
        assert!(host.is_some(), "the context is an IHostApplication");
        // Like IK's and Steinberg's own plugins: a message allocated (and used) at initialize.
        let m = allocate_message(&host, c"init");
        let a = unsafe { ComRef::from_raw(m.getAttributes()) }.expect("attributes");
        assert_eq!(unsafe { a.setInt(c"version".as_ptr(), 3) }, kResultOk);
        let mut v = 0i64;
        assert_eq!(unsafe { a.getInt(c"version".as_ptr(), &mut v) }, kResultOk);
        assert_eq!(v, 3);
        *self.host.lock().unwrap() = host;
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        *self.host.lock().unwrap() = None;
        *self.peer.lock().unwrap() = None;
        kResultOk
    }
}

impl IConnectionPointTrait for GainProcessor {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        let Some(other) = (unsafe { ComRef::from_raw(other) }) else { return kInvalidArgument };
        *self.peer.lock().unwrap() = Some(other.to_com_ptr());
        // A message during connect (the SDK's own plugins do this to announce themselves).
        send_value(&self.host, &self.peer, c"connected", 1.0);
        kResultOk
    }
    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        *self.peer.lock().unwrap() = None;
        kResultOk
    }
    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        let Some(m) = (unsafe { ComRef::from_raw(message) }) else { return kInvalidArgument };
        if unsafe { std::ffi::CStr::from_ptr(m.getMessageID()) } == c"mode" {
            let a = unsafe { ComRef::from_raw(m.getAttributes()) }.expect("attributes");
            let mut v = 0.0f64;
            assert_eq!(unsafe { a.getFloat(c"value".as_ptr(), &mut v) }, kResultOk);
            self.mode.store(v.to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
}

impl IComponentTrait for GainProcessor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        unsafe { *class_id = GAIN_CTRL_CID };
        kResultOk
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    /// One main bus each way, and an auxiliary input: the sidechain, added to the output.
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        match (media == MediaTypes_::kAudio as MediaType, dir == BusDirections_::kInput as BusDirection) {
            (true, true) => 2,
            (true, false) => 1,
            _ => 0,
        }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if media != MediaTypes_::kAudio as MediaType || !(0..=1).contains(&index) {
            return kInvalidArgument;
        }
        if index == 1 {
            if dir != BusDirections_::kInput as BusDirection {
                return kInvalidArgument;
            }
            audio_bus(bus, dir, "Sidechain");
            let b = unsafe { &mut *bus };
            b.busType = BusTypes_::kAux as BusType;
            b.flags = 0;
            return kResultOk;
        }
        audio_bus(bus, dir, "Main");
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = [0u8; 8];
        let mut n = 0;
        if unsafe { s.read(bytes.as_mut_ptr().cast(), 8, &mut n) } != kResultOk || n != 8 {
            return kResultFalse;
        }
        let g = f64::from_le_bytes(bytes);
        if !(0.0..=1.0).contains(&g) {
            return kResultFalse;
        }
        self.gain.store(g.to_bits(), Ordering::Relaxed);
        // The controller follows a restored state through a message (notify during setState).
        send_value(&self.host, &self.peer, c"gain", g);
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = f64::from_bits(self.gain.load(Ordering::Relaxed)).to_le_bytes();
        let mut n = 0;
        unsafe { s.write(bytes.as_mut_ptr().cast(), 8, &mut n) }
    }
}

impl IAudioProcessorTrait for GainProcessor {
    unsafe fn setBusArrangements(&self, inputs: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        if !(1..=2).contains(&n_in) || n_out != 1 {
            return kResultFalse;
        }
        let (i, o) = unsafe { (*inputs, *outputs) };
        if i != o || (i != SpeakerArr::kStereo && i != SpeakerArr::kMono) {
            return kResultFalse;
        }
        self.arrangement.store(i, Ordering::Relaxed);
        kResultTrue
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if index != 0 && !(index == 1 && dir == BusDirections_::kInput as BusDirection) {
            return kInvalidArgument;
        }
        unsafe { *arr = self.arrangement.load(Ordering::Relaxed) };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        3 + (f64::from_bits(self.mode.load(Ordering::Relaxed)) * 2.0).round() as u32
    }
    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        let s = unsafe { &*setup };
        assert_eq!(s.symbolicSampleSize, SymbolicSampleSizes_::kSample32 as i32);
        assert!(s.maxSamplesPerBlock > 0 && s.sampleRate > 0.0);
        // Like some plugins: only realtime mode is accepted (the host falls back to it).
        if s.processMode != ProcessModes_::kRealtime as i32 {
            return kResultFalse;
        }
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kNotImplemented
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = unsafe { &*data };
        assert!(!d.processContext.is_null());
        assert_eq!(d.processMode, ProcessModes_::kRealtime as i32, "the mode this processor accepted in setupProcessing");
        if let Some(changes) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
            for i in 0..unsafe { changes.getParameterCount() } {
                let Some(q) = (unsafe { ComRef::from_raw(changes.getParameterData(i)) }) else { continue };
                let (mut off, mut v) = (0, 0.0);
                let n = unsafe { q.getPointCount() };
                if unsafe { q.getParameterId() } == 7 && n > 0 && unsafe { q.getPoint(n - 1, &mut off, &mut v) } == kResultOk {
                    self.gain.store(v.to_bits(), Ordering::Relaxed);
                    // Processor → controller sync from the audio thread, as real plugins do.
                    send_value(&self.host, &self.peer, c"gain", v);
                }
            }
        }
        if !(1..=2).contains(&d.numInputs) || d.numOutputs != 1 {
            return kResultOk;
        }
        let frames = d.numSamples.max(0) as usize;
        let g = 2.0 * f64::from_bits(self.gain.load(Ordering::Relaxed)) as f32;
        let (ins, outs) = unsafe { (channels(&*d.inputs, frames), channels(&*d.outputs, frames)) };
        // The sidechain bus (when the host gave buffers for it) is added to the output.
        let key = if d.numInputs == 2 { unsafe { channels(&*d.inputs.add(1), frames) } } else { Vec::new() };
        for (c, (i, o)) in ins.iter().zip(outs).enumerate() {
            let k = key.get(c);
            for (n, (x, y)) in i.iter().zip(o.iter_mut()).enumerate() {
                *y = g * x + k.and_then(|k| k.get(n)).copied().unwrap_or(0.0);
            }
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

struct GainController {
    gain: AtomicU64,
    freq: AtomicU64,
    /// Normalized Mode, pushed to the processor by message when it changes.
    mode: AtomicU64,
    host: Mutex<Option<ComPtr<IHostApplication>>>,
    peer: Mutex<Option<ComPtr<IConnectionPoint>>>,
    handler: Mutex<Option<ComPtr<IComponentHandler>>>,
    _live: Live,
}

struct View {
    attached: std::sync::atomic::AtomicBool,
    _live: Live,
}

impl Class for View {
    type Interfaces = (IPlugView,);
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, t: FIDString) -> tresult {
        let t = unsafe { std::ffi::CStr::from_ptr(t) }.to_bytes();
        if t == b"NSView" || t == b"HWND" || t == b"X11EmbedWindowID" { kResultTrue } else { kResultFalse }
    }
    unsafe fn attached(&self, parent: *mut c_void, _t: FIDString) -> tresult {
        if parent.is_null() {
            return kInvalidArgument;
        }
        self.attached.store(true, Ordering::Relaxed);
        kResultOk
    }
    unsafe fn removed(&self) -> tresult {
        assert!(self.attached.swap(false, Ordering::Relaxed), "removed without attached");
        kResultOk
    }
    unsafe fn onWheel(&self, _d: f32) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyDown(&self, _k: char16, _c: i16, _m: i16) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyUp(&self, _k: char16, _c: i16, _m: i16) -> tresult {
        kResultFalse
    }
    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        let r = unsafe { &mut *size };
        *r = ViewRect { left: 0, top: 0, right: 320, bottom: 240 };
        kResultOk
    }
    unsafe fn onSize(&self, _s: *mut ViewRect) -> tresult {
        kResultOk
    }
    unsafe fn onFocus(&self, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setFrame(&self, _f: *mut IPlugFrame) -> tresult {
        kResultOk
    }
    unsafe fn canResize(&self) -> tresult {
        kResultFalse
    }
    unsafe fn checkSizeConstraint(&self, _r: *mut ViewRect) -> tresult {
        kResultOk
    }
}

impl Class for GainController {
    type Interfaces = (IEditController, IConnectionPoint);
}

impl IPluginBaseTrait for GainController {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        let host = unsafe { ComRef::from_raw(context) }.and_then(|c| c.cast::<IHostApplication>());
        // An attribute list on its own, as some controllers keep for their GUI state.
        let h = host.as_ref().expect("the host context");
        let mut obj: *mut c_void = std::ptr::null_mut();
        let (mut cid, mut iid) = (IAttributeList::IID, IAttributeList::IID);
        assert_eq!(unsafe { h.createInstance(cid.as_mut_ptr().cast(), iid.as_mut_ptr().cast(), &mut obj) }, kResultOk);
        let list = unsafe { ComPtr::from_raw(obj.cast::<IAttributeList>()) }.expect("a non-null list");
        assert_eq!(unsafe { list.setFloat(c"zoom".as_ptr(), 1.5) }, kResultOk);
        *self.host.lock().unwrap() = host;
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        *self.host.lock().unwrap() = None;
        *self.peer.lock().unwrap() = None;
        *self.handler.lock().unwrap() = None;
        kResultOk
    }
}

impl IConnectionPointTrait for GainController {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        let Some(other) = (unsafe { ComRef::from_raw(other) }) else { return kInvalidArgument };
        *self.peer.lock().unwrap() = Some(other.to_com_ptr());
        // Controller → processor during connect (goes straight through: UI thread).
        send_value(&self.host, &self.peer, c"hello", 0.0);
        kResultOk
    }
    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        *self.peer.lock().unwrap() = None;
        kResultOk
    }
    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        let Some(m) = (unsafe { ComRef::from_raw(message) }) else { return kInvalidArgument };
        let id = unsafe { std::ffi::CStr::from_ptr(m.getMessageID()) };
        if id == c"gain" {
            let a = unsafe { ComRef::from_raw(m.getAttributes()) }.expect("attributes");
            let mut v = 0.0f64;
            assert_eq!(unsafe { a.getFloat(c"value".as_ptr(), &mut v) }, kResultOk);
            self.gain.store(v.to_bits(), Ordering::Relaxed);
            // The controller's values changed behind the host's back: say so.
            if let Some(h) = self.handler.lock().unwrap().as_ref() {
                unsafe { h.restartComponent(RestartFlags_::kParamValuesChanged as i32) };
            }
        }
        kResultOk
    }
}

const GAIN_PARAMS: [(u32, &str, &str, i32, f64, i32); 7] = [
    (7, "Gain", "dB", 0, 0.5, ParameterInfo_::ParameterFlags_::kCanAutomate),
    (9, "Secret", "", 0, 0.0, ParameterInfo_::ParameterFlags_::kIsHidden),
    (3, "Mode", "", 2, 0.0, ParameterInfo_::ParameterFlags_::kIsList),
    (11, "Bypass", "", 1, 0.0, ParameterInfo_::ParameterFlags_::kIsBypass),
    (12, "Freq", "Hz", 0, 0.5, 0),
    // Like JUCE and the SDK's default `Parameter`: no plain mapping (identity), so the real range
    // is only in the plugin's own text (-24..+24, the default 0.375 is -6), without the units.
    (13, "Level", "dB", 0, 0.375, ParameterInfo_::ParameterFlags_::kCanAutomate),
    // Identity too, but its text already carries the units (0..12 dB).
    (14, "Drive", "dB", 0, 0.0, ParameterInfo_::ParameterFlags_::kCanAutomate),
];

impl IEditControllerTrait for GainController {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = [0u8; 8];
        let mut n = 0;
        if unsafe { s.read(bytes.as_mut_ptr().cast(), 8, &mut n) } == kResultOk && n == 8 {
            self.gain.store(f64::from_le_bytes(bytes).to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = [0u8; 8];
        let mut n = 0;
        if unsafe { s.read(bytes.as_mut_ptr().cast(), 8, &mut n) } == kResultOk && n == 8 {
            self.freq.store(f64::from_le_bytes(bytes).clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = f64::from_bits(self.freq.load(Ordering::Relaxed)).to_le_bytes();
        let mut n = 0;
        unsafe { s.write(bytes.as_mut_ptr().cast(), 8, &mut n) }
    }
    unsafe fn getParameterCount(&self) -> i32 {
        GAIN_PARAMS.len() as i32
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let Some(&(id, title, units, steps, def, flags)) = GAIN_PARAMS.get(index as usize) else { return kInvalidArgument };
        let i = unsafe { &mut *info };
        i.id = id;
        copy_c16(title, &mut i.title);
        copy_c16(title, &mut i.shortTitle);
        copy_c16(units, &mut i.units);
        i.stepCount = steps;
        i.defaultNormalizedValue = def;
        i.unitId = 0;
        i.flags = flags;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, id: u32, n: f64, string: *mut String128) -> tresult {
        let s = unsafe { &mut *string };
        let text = match id {
            3 => ["A", "B", "C"][((n * 2.0).round() as usize).min(2)].to_string(),
            13 => format!("{:.1}", 48.0 * n - 24.0).replace('-', "\u{2212}"),
            14 => format!("{:.1} dB", 12.0 * n),
            _ => format!("{:.2}", unsafe { self.normalizedParamToPlain(id, n) }),
        };
        copy_c16(&text, s);
        kResultOk
    }
    unsafe fn getParamValueByString(&self, _id: u32, _s: *mut TChar, _v: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, id: u32, n: f64) -> f64 {
        match id {
            7 => 2.0 * n,
            3 => (n * 2.0).round(),
            12 => 20.0 * 1000f64.powf(n),
            _ => n,
        }
    }
    unsafe fn plainParamToNormalized(&self, id: u32, v: f64) -> f64 {
        match id {
            7 => v / 2.0,
            3 => v / 2.0,
            12 => (v / 20.0).ln() / 1000f64.ln(),
            _ => v,
        }
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        match id {
            7 => f64::from_bits(self.gain.load(Ordering::Relaxed)),
            12 => f64::from_bits(self.freq.load(Ordering::Relaxed)),
            3 => f64::from_bits(self.mode.load(Ordering::Relaxed)),
            _ => 0.0,
        }
    }
    unsafe fn setParamNormalized(&self, id: u32, v: f64) -> tresult {
        if id == 7 {
            self.gain.store(v.to_bits(), Ordering::Relaxed);
        } else if id == 12 {
            self.freq.store(v.to_bits(), Ordering::Relaxed);
        } else if id == 3 && self.mode.swap(v.to_bits(), Ordering::Relaxed) != v.to_bits() {
            // Controller → processor from whatever thread the host set the value on (a GUI or
            // loader thread in real plugins): the processor's latency follows the mode.
            send_value(&self.host, &self.peer, c"mode", v);
            if let Some(h) = self.handler.lock().unwrap().as_ref() {
                unsafe { h.restartComponent(RestartFlags_::kLatencyChanged as i32) };
            }
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        // Exercise the host's handler: an edit from the "plugin GUI" must be accepted.
        let h = unsafe { ComRef::from_raw(handler) };
        if let Some(h) = h {
            assert_eq!(unsafe { h.beginEdit(7) }, kResultOk);
            assert_eq!(unsafe { h.performEdit(7, 0.9) }, kResultOk);
            assert_eq!(unsafe { h.endEdit(7) }, kResultOk);
        }
        *self.handler.lock().unwrap() = h.map(|h| h.to_com_ptr());
        kResultOk
    }
    unsafe fn createView(&self, name: FIDString) -> *mut IPlugView {
        if name.is_null() || unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes() != b"editor" {
            return std::ptr::null_mut();
        }
        match ComWrapper::new(View { attached: std::sync::atomic::AtomicBool::new(false), _live: Live::new(&OBJECTS) }).to_com_ptr::<IPlugView>() {
            Some(p) => p.into_raw(),
            None => std::ptr::null_mut(),
        }
    }
}

// ---- synth ---------------------------------------------------------------------------------

struct Synth {
    level: AtomicU32,
    /// Held notes: a channel bitmask per key.
    keys: std::sync::Mutex<[u16; 128]>,
    _live: Live,
}

impl Class for Synth {
    type Interfaces = (IComponent, IAudioProcessor, IEditController, IMidiMapping);
}

/// The synth's hidden parameter that MIDI CC 7 drives.
const VOLUME_PARAM: ParamID = 1;
/// The synth's hidden program parameter (MIDI program change on channel 1).
const PROGRAM_PARAM: ParamID = 2;

impl IMidiMappingTrait for Synth {
    unsafe fn getMidiControllerAssignment(&self, bus: i32, channel: i16, ctrl: CtrlNumber, id: *mut ParamID) -> tresult {
        let target = match (bus, channel, ctrl) {
            (0, 0, 7) | (0, 5, 11) => VOLUME_PARAM,
            (0, 0, c) if c == ControllerNumbers_::kCtrlProgramChange as CtrlNumber => PROGRAM_PARAM,
            _ => return kResultFalse,
        };
        unsafe { *id = target };
        kResultOk
    }
}

impl IPluginBaseTrait for Synth {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Synth {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        let out = dir == BusDirections_::kOutput as BusDirection;
        if media == MediaTypes_::kAudio as MediaType && out {
            // The main output and "Aux" (half the level).
            2
        } else if media == MediaTypes_::kEvent as MediaType && !out {
            1
        } else {
            0
        }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if index == 1 && media == MediaTypes_::kAudio as MediaType && dir == BusDirections_::kOutput as BusDirection {
            audio_bus(bus, dir, "Aux");
            let b = unsafe { &mut *bus };
            b.busType = BusTypes_::kAux as BusType;
            b.flags = 0;
            return kResultOk;
        }
        if index != 0 {
            return kInvalidArgument;
        }
        if media == MediaTypes_::kAudio as MediaType && dir == BusDirections_::kOutput as BusDirection {
            audio_bus(bus, dir, "Out");
            return kResultOk;
        }
        if media == MediaTypes_::kEvent as MediaType && dir == BusDirections_::kInput as BusDirection {
            let b = unsafe { &mut *bus };
            b.mediaType = media;
            b.direction = dir;
            b.channelCount = 16;
            copy_c16("Notes", &mut b.name);
            b.busType = BusTypes_::kMain as BusType;
            b.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
            return kResultOk;
        }
        kInvalidArgument
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
}

impl IAudioProcessorTrait for Synth {
    unsafe fn setBusArrangements(&self, _i: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        if n_in == 0 && n_out == 2 && unsafe { *outputs } == SpeakerArr::kStereo { kResultTrue } else { kResultFalse }
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if dir != BusDirections_::kOutput as BusDirection || !(0..=1).contains(&index) {
            return kInvalidArgument;
        }
        unsafe { *arr = SpeakerArr::kStereo };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = unsafe { &*data };
        if d.numOutputs != 2 {
            return kResultOk;
        }
        let frames = d.numSamples.max(0) as usize;
        let mut events = Vec::new();
        if let Some(list) = unsafe { ComRef::from_raw(d.inputEvents) } {
            for i in 0..unsafe { list.getEventCount() } {
                let mut e: Event = unsafe { std::mem::zeroed() };
                if unsafe { list.getEvent(i, &mut e) } == kResultOk {
                    events.push(e);
                }
            }
        }
        let mut volume = None;
        if let Some(changes) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
            for i in 0..unsafe { changes.getParameterCount() } {
                let Some(q) = (unsafe { ComRef::from_raw(changes.getParameterData(i)) }) else { continue };
                let (mut at, mut v) = (0i32, 0f64);
                let pid = unsafe { q.getParameterId() };
                if (pid == VOLUME_PARAM || pid == PROGRAM_PARAM) && unsafe { q.getPoint(0, &mut at, &mut v) } == kResultOk {
                    volume = Some((at.max(0) as usize, v as f32));
                }
            }
        }
        let outs = unsafe { channels(&*d.outputs, frames) };
        let mut level = f32::from_bits(self.level.load(Ordering::Relaxed));
        let mut keys = self.keys.lock().unwrap();
        let mut out = vec![0.0f32; frames];
        for (i, o) in out.iter_mut().enumerate() {
            for e in events.iter().filter(|e| e.sampleOffset as usize == i) {
                if e.r#type == Event_::EventTypes_::kNoteOnEvent as u16 {
                    let n = unsafe { e.__field0.noteOn };
                    if (0..128).contains(&n.pitch) && (0..16).contains(&n.channel) {
                        keys[n.pitch as usize] |= 1 << n.channel;
                        level = n.velocity + f32::from(n.channel);
                    }
                } else if e.r#type == Event_::EventTypes_::kNoteOffEvent as u16 {
                    let n = unsafe { e.__field0.noteOff };
                    if (0..128).contains(&n.pitch) && (0..16).contains(&n.channel) {
                        keys[n.pitch as usize] &= !(1 << n.channel);
                    }
                    if keys.iter().all(|&k| k == 0) {
                        level = 0.0;
                    }
                } else if e.r#type == Event_::EventTypes_::kPolyPressureEvent as u16 {
                    level = unsafe { e.__field0.polyPressure.pressure };
                } else if e.r#type == Event_::EventTypes_::kDataEvent as u16 {
                    // A SysEx: its second byte (the maker's id), or -1 when not F0 … F7.
                    let d = unsafe { e.__field0.data };
                    let bytes = if d.bytes.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(d.bytes, d.size as usize) } };
                    let whole = d.r#type == DataEvent_::DataTypes_::kMidiSysEx as u32
                        && bytes.len() >= 3
                        && bytes[0] == 0xF0
                        && bytes[bytes.len() - 1] == 0xF7;
                    level = if whole { f32::from(bytes[1]) } else { -1.0 };
                }
            }
            if let Some((at, v)) = volume
                && at == i
            {
                level = v;
            }
            *o = level;
        }
        self.level.store(level.to_bits(), Ordering::Relaxed);
        for ch in outs {
            ch.copy_from_slice(&out);
        }
        for ch in unsafe { channels(&*d.outputs.add(1), frames) } {
            for (o, x) in ch.iter_mut().zip(&out) {
                *o = 0.5 * x;
            }
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IEditControllerTrait for Synth {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> i32 {
        1
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        let i = unsafe { &mut *info };
        i.id = PROGRAM_PARAM;
        copy_c16("Program", &mut i.title);
        copy_c16("Program", &mut i.shortTitle);
        i.stepCount = 127;
        i.defaultNormalizedValue = 0.0;
        i.unitId = 0;
        i.flags = ParameterInfo_::ParameterFlags_::kIsHidden | ParameterInfo_::ParameterFlags_::kIsProgramChange;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, _id: u32, _n: f64, _s: *mut String128) -> tresult {
        kInvalidArgument
    }
    unsafe fn getParamValueByString(&self, _id: u32, _s: *mut TChar, _v: *mut f64) -> tresult {
        kInvalidArgument
    }
    unsafe fn normalizedParamToPlain(&self, _id: u32, n: f64) -> f64 {
        n
    }
    unsafe fn plainParamToNormalized(&self, _id: u32, v: f64) -> f64 {
        v
    }
    unsafe fn getParamNormalized(&self, _id: u32) -> f64 {
        0.0
    }
    unsafe fn setParamNormalized(&self, _id: u32, _v: f64) -> tresult {
        kResultOk
    }
    unsafe fn setComponentHandler(&self, _handler: *mut IComponentHandler) -> tresult {
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

// ---- chords --------------------------------------------------------------------------------
//
// "Fixture Chords" does what a chord tool's GUI (Scaler, say) does when the user clicks in it:
// its controller, inside the host's own call (`setParamNormalized` from the host's editor handle,
// under the host's editor lock, the way a click reaches it through the GUI), re-enters the host
// with everything a click makes such a plug-in call: begin/perform/endEdit, a host `IMessage`
// with every kind of attribute notified to the processor, an attribute list of its own, the
// optional handler interfaces (setDirty, group edits, unit notices, interface support), the
// interfaces a host may not offer (asking with garbage in its out variable and checking the
// host wrote null, as FUnknown requires), and `restartComponent` with every flag, one call each.
// The processor plays the chord: on the next `process` it sends the notes out on its event
// output and an output parameter change, and the host must hand it both lists (an output event
// list and output parameter changes, never null, for a plug-in with an event output).

const CHORDS_CID: TUID = uid(0x5C0A1D03, 0x11112222, 0x33334444, 0x55556666);
const CHORDS_CTRL_CID: TUID = uid(0x5C0A1D04, 0x11112222, 0x33334444, 0x55556666);
/// "Chord": setting it is the click (7 chords).
const CHORD_PARAM: ParamID = 1;
/// "Octave": edited by the plug-in itself when a chord is clicked.
const OCTAVE_PARAM: ParamID = 2;
/// The notes of a chord (the root is added).
const CHORD_SHAPE: [u8; 3] = [0, 4, 7];

struct ChordsProcessor {
    host: Mutex<Option<ComPtr<IHostApplication>>>,
    peer: Mutex<Option<ComPtr<IConnectionPoint>>>,
    /// Notes asked for by the controller, sent out on the next `process`.
    pending: Mutex<Vec<u8>>,
    /// Notes sent out so far (the audio output carries it).
    sent: AtomicU32,
    _live: Live,
}

impl Class for ChordsProcessor {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint);
}

impl IPluginBaseTrait for ChordsProcessor {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        *self.host.lock().unwrap() = unsafe { ComRef::from_raw(context) }.and_then(|c| c.cast::<IHostApplication>());
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        *self.host.lock().unwrap() = None;
        *self.peer.lock().unwrap() = None;
        kResultOk
    }
}

impl IConnectionPointTrait for ChordsProcessor {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        *self.peer.lock().unwrap() = unsafe { ComRef::from_raw(other) }.map(|o| o.to_com_ptr());
        kResultOk
    }
    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        *self.peer.lock().unwrap() = None;
        kResultOk
    }
    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        let Some(m) = (unsafe { ComRef::from_raw(message) }) else { return kInvalidArgument };
        if unsafe { std::ffi::CStr::from_ptr(m.getMessageID()) } != c"play" {
            return kResultOk;
        }
        let a = unsafe { ComRef::from_raw(m.getAttributes()) }.expect("attributes");
        let (mut root, mut velocity) = (0i64, 0f64);
        assert_eq!(unsafe { a.getInt(c"root".as_ptr(), &mut root) }, kResultOk);
        assert_eq!(unsafe { a.getFloat(c"velocity".as_ptr(), &mut velocity) }, kResultOk);
        let mut name = [0u16; 32];
        assert_eq!(unsafe { a.getString(c"name".as_ptr(), name.as_mut_ptr(), 64) }, kResultOk);
        let name = String::from_utf16_lossy(&name[..name.iter().position(|&u| u == 0).unwrap_or(0)]);
        assert_eq!(name, "C major");
        let (mut data, mut size): (*const c_void, u32) = (std::ptr::null(), 0);
        assert_eq!(unsafe { a.getBinary(c"shape".as_ptr(), &mut data, &mut size) }, kResultOk);
        let shape = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) };
        assert_eq!(shape, CHORD_SHAPE);
        self.pending.lock().unwrap().extend(shape.iter().map(|n| n + root as u8));
        kResultOk
    }
}

impl IComponentTrait for ChordsProcessor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        unsafe { *class_id = CHORDS_CTRL_CID };
        kResultOk
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    /// Two stereo outputs (the main one and "Monitor"), one event input, one event output.
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        let out = dir == BusDirections_::kOutput as BusDirection;
        match (media == MediaTypes_::kAudio as MediaType, out) {
            (true, true) => 2,
            (true, false) => 0,
            (false, _) => 1,
        }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        let out = dir == BusDirections_::kOutput as BusDirection;
        if media == MediaTypes_::kAudio as MediaType && out && (0..2).contains(&index) {
            audio_bus(bus, dir, if index == 0 { "Out" } else { "Monitor" });
            if index == 1 {
                let b = unsafe { &mut *bus };
                b.busType = BusTypes_::kAux as BusType;
                b.flags = 0;
            }
            return kResultOk;
        }
        if media == MediaTypes_::kEvent as MediaType && index == 0 {
            let b = unsafe { &mut *bus };
            b.mediaType = media;
            b.direction = dir;
            b.channelCount = 16;
            copy_c16(if out { "MIDI Out" } else { "MIDI In" }, &mut b.name);
            b.busType = BusTypes_::kMain as BusType;
            b.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
            return kResultOk;
        }
        kInvalidArgument
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
}

impl IAudioProcessorTrait for ChordsProcessor {
    unsafe fn setBusArrangements(&self, _i: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        if n_in == 0 && n_out == 2 && unsafe { *outputs } == SpeakerArr::kStereo { kResultTrue } else { kResultFalse }
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if dir != BusDirections_::kOutput as BusDirection || !(0..2).contains(&index) {
            return kInvalidArgument;
        }
        unsafe { *arr = SpeakerArr::kStereo };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = unsafe { &*data };
        // A plug-in with an event output writes to these without checking, as many do.
        if d.outputEvents.is_null() || d.outputParameterChanges.is_null() {
            violation("process without an output event list or output parameter changes for a plug-in with an event output");
        }
        let notes: Vec<u8> = std::mem::take(&mut *self.pending.lock().unwrap());
        let events = unsafe { ComRef::from_raw(d.outputEvents) }.expect("output events");
        for (i, &pitch) in notes.iter().enumerate() {
            let mut e: Event = unsafe { std::mem::zeroed() };
            e.r#type = Event_::EventTypes_::kNoteOnEvent as u16;
            e.sampleOffset = i as i32;
            e.__field0.noteOn = NoteOnEvent { channel: 0, pitch: i16::from(pitch), tuning: 0.0, velocity: 0.8, length: 0, noteId: -1 };
            assert_eq!(unsafe { events.addEvent(&mut e) }, kResultOk, "the host takes output events");
        }
        if !notes.is_empty() {
            let changes = unsafe { ComRef::from_raw(d.outputParameterChanges) }.expect("output parameter changes");
            let mut index = 0;
            let q = unsafe { ComRef::from_raw(changes.addParameterData(&OCTAVE_PARAM, &mut index)) }.expect("an output queue");
            assert_eq!(unsafe { q.addPoint(0, 0.75, &mut index) }, kResultOk);
            self.sent.fetch_add(notes.len() as u32, Ordering::Relaxed);
        }
        let frames = d.numSamples.max(0) as usize;
        let level = self.sent.load(Ordering::Relaxed) as f32;
        for b in 0..d.numOutputs.max(0) as usize {
            for ch in unsafe { channels(&*d.outputs.add(b), frames) } {
                ch.fill(level);
            }
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

struct ChordsController {
    host: Mutex<Option<ComPtr<IHostApplication>>>,
    peer: Mutex<Option<ComPtr<IConnectionPoint>>>,
    handler: Mutex<Option<ComPtr<IComponentHandler>>>,
    chord: AtomicU64,
    octave: AtomicU64,
    /// Clicks handled (each re-entered the host with everything above).
    clicks: AtomicU32,
    _live: Live,
}

impl Class for ChordsController {
    type Interfaces = (IEditController, IConnectionPoint);
}

impl IPluginBaseTrait for ChordsController {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        *self.host.lock().unwrap() = unsafe { ComRef::from_raw(context) }.and_then(|c| c.cast::<IHostApplication>());
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        *self.host.lock().unwrap() = None;
        *self.peer.lock().unwrap() = None;
        *self.handler.lock().unwrap() = None;
        kResultOk
    }
}

impl IConnectionPointTrait for ChordsController {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        *self.peer.lock().unwrap() = unsafe { ComRef::from_raw(other) }.map(|o| o.to_com_ptr());
        kResultOk
    }
    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        *self.peer.lock().unwrap() = None;
        kResultOk
    }
    unsafe fn notify(&self, _message: *mut IMessage) -> tresult {
        kResultOk
    }
}

/// Asks `obj` (through its FUnknown) for `iid` with garbage in the out variable, as careless
/// plug-ins do: on failure the host must have written null there.
fn ask(obj: *mut FUnknown, iid: [u8; 16]) -> Option<ComPtr<FUnknown>> {
    let iid: TUID = iid.map(|b| b as c_char);
    let mut out = 0xBAD0_BAD0_usize as *mut c_void;
    let r = unsafe { ((*(*obj).vtbl).queryInterface)(obj, &iid, &mut out) };
    if r == kResultOk {
        if out.is_null() {
            violation("queryInterface succeeded with a null object");
        }
        unsafe { ComPtr::from_raw(out.cast::<FUnknown>()) }
    } else {
        if !out.is_null() {
            violation("queryInterface failed but left the plug-in's out-pointer non-null (FUnknown requires null)");
        }
        None
    }
}

impl ChordsController {
    /// Everything a click in a chord tool's GUI makes it call on the host, from inside the
    /// host's own call into the controller.
    fn click(&self, chord: f64) {
        self.clicks.fetch_add(1, Ordering::Relaxed);
        let h = self.handler.lock().unwrap().clone().expect("a component handler");
        // The plug-in moves its own Octave parameter.
        let octave = 0.25 + chord / 4.0;
        self.octave.store(octave.to_bits(), Ordering::Relaxed);
        assert_eq!(unsafe { h.beginEdit(OCTAVE_PARAM) }, kResultOk);
        assert_eq!(unsafe { h.performEdit(OCTAVE_PARAM, octave) }, kResultOk);
        assert_eq!(unsafe { h.endEdit(OCTAVE_PARAM) }, kResultOk);
        // Tells the processor to play the chord: a host message with every kind of attribute.
        let m = allocate_message(&self.host.lock().unwrap(), c"play");
        let a = unsafe { ComRef::from_raw(m.getAttributes()) }.expect("attributes");
        let name: Vec<u16> = "C major".encode_utf16().chain(Some(0)).collect();
        unsafe {
            assert_eq!(a.setInt(c"root".as_ptr(), 60), kResultOk);
            assert_eq!(a.setFloat(c"velocity".as_ptr(), 0.8), kResultOk);
            assert_eq!(a.setString(c"name".as_ptr(), name.as_ptr()), kResultOk);
            assert_eq!(a.setBinary(c"shape".as_ptr(), CHORD_SHAPE.as_ptr().cast(), CHORD_SHAPE.len() as u32), kResultOk);
        }
        if let Some(p) = self.peer.lock().unwrap().clone() {
            assert_eq!(unsafe { p.notify(m.as_ptr()) }, kResultOk);
        }
        // An attribute list of its own (some keep GUI state in one).
        let host = self.host.lock().unwrap().clone().expect("the host");
        let mut obj: *mut c_void = std::ptr::null_mut();
        let (mut cid, mut iid) = (IAttributeList::IID, IAttributeList::IID);
        assert_eq!(unsafe { host.createInstance(cid.as_mut_ptr().cast(), iid.as_mut_ptr().cast(), &mut obj) }, kResultOk);
        drop(unsafe { ComPtr::from_raw(obj.cast::<IAttributeList>()) });
        // A class the host does not make: refused, the out-pointer null.
        let (mut cid, mut iid): (TUID, [u8; 16]) = ([9; 16], FUnknown::IID);
        let mut obj = 0xBAD_usize as *mut c_void;
        assert_ne!(unsafe { host.createInstance(&mut cid, iid.as_mut_ptr().cast(), &mut obj) }, kResultOk);
        assert!(obj.is_null(), "createInstance wrote null for a class it does not make");
        // The optional handler interfaces, asked the careless way.
        let unknown = h.as_ptr().cast::<FUnknown>();
        if let Some(h2) = ask(unknown, IComponentHandler2::IID).and_then(|u| u.cast::<IComponentHandler2>()) {
            unsafe {
                assert_eq!(h2.setDirty(1), kResultOk);
                assert_eq!(h2.startGroupEdit(), kResultOk);
                assert_eq!(h2.finishGroupEdit(), kResultOk);
            }
        }
        if let Some(u) = ask(unknown, IUnitHandler::IID).and_then(|u| u.cast::<IUnitHandler>()) {
            unsafe {
                assert_eq!(u.notifyUnitSelection(0), kResultOk);
                assert_eq!(u.notifyProgramListChange(0, 0), kResultOk);
            }
        }
        let host_unknown = host.as_ptr().cast::<FUnknown>();
        if let Some(s) = ask(host_unknown, IPlugInterfaceSupport::IID).and_then(|u| u.cast::<IPlugInterfaceSupport>()) {
            let iid: TUID = IEditController::IID.map(|b| b as c_char);
            assert_eq!(unsafe { s.isPlugInterfaceSupported(&iid) }, kResultTrue);
        }
        // Interfaces a host need not offer: a context menu, bus activation, something unknown.
        for iid in [IComponentHandler3::IID, IComponentHandlerBusActivation::IID, [0x42; 16]] {
            let _ = ask(unknown, iid);
            let _ = ask(host_unknown, iid);
        }
        // Every restart flag, one call each, from inside the host's call.
        for bit in 0..12 {
            assert_eq!(unsafe { h.restartComponent(1 << bit) }, kResultOk);
        }
    }
}

const CHORDS_PARAMS: [(u32, &str, i32); 2] = [(CHORD_PARAM, "Chord", 6), (OCTAVE_PARAM, "Octave", 4)];

impl IEditControllerTrait for ChordsController {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        // How many clicks were handled, so a test can tell from outside.
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = self.clicks.load(Ordering::Relaxed).to_le_bytes();
        let mut n = 0;
        unsafe { s.write(bytes.as_mut_ptr().cast(), 4, &mut n) }
    }
    unsafe fn getParameterCount(&self) -> i32 {
        CHORDS_PARAMS.len() as i32
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let Some(&(id, title, steps)) = CHORDS_PARAMS.get(index as usize) else { return kInvalidArgument };
        let i = unsafe { &mut *info };
        i.id = id;
        copy_c16(title, &mut i.title);
        copy_c16(title, &mut i.shortTitle);
        i.stepCount = steps;
        i.defaultNormalizedValue = 0.0;
        i.unitId = 0;
        i.flags = ParameterInfo_::ParameterFlags_::kCanAutomate;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, _id: u32, _n: f64, _s: *mut String128) -> tresult {
        kResultFalse
    }
    unsafe fn getParamValueByString(&self, _id: u32, _s: *mut TChar, _v: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, _id: u32, n: f64) -> f64 {
        n
    }
    unsafe fn plainParamToNormalized(&self, _id: u32, v: f64) -> f64 {
        v
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        match id {
            CHORD_PARAM => f64::from_bits(self.chord.load(Ordering::Relaxed)),
            OCTAVE_PARAM => f64::from_bits(self.octave.load(Ordering::Relaxed)),
            _ => 0.0,
        }
    }
    unsafe fn setParamNormalized(&self, id: u32, v: f64) -> tresult {
        if id == CHORD_PARAM && self.chord.swap(v.to_bits(), Ordering::Relaxed) != v.to_bits() {
            self.click(v);
        } else if id == OCTAVE_PARAM {
            self.octave.store(v.to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        *self.handler.lock().unwrap() = unsafe { ComRef::from_raw(handler) }.map(|h| h.to_com_ptr());
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

// ---- factory -------------------------------------------------------------------------------

struct Factory {
    _live: Live,
}

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

const CLASSES: [(TUID, &str, &str, &str); 5] = [
    (GAIN_CID, "Audio Module Class", "Fixture Gain", "Fx"),
    (GAIN_CTRL_CID, "Component Controller Class", "Fixture Gain", ""),
    (SYNTH_CID, "Audio Module Class", "Fixture Synth", "Instrument|Synth"),
    (CHORDS_CID, "Audio Module Class", "Fixture Chords", "Instrument|Generator"),
    (CHORDS_CTRL_CID, "Component Controller Class", "Fixture Chords", ""),
];

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let i = unsafe { &mut *info };
        copy_c8("SoundCraft tests", &mut i.vendor);
        copy_c8("https://example.invalid", &mut i.url);
        copy_c8("tests@example.invalid", &mut i.email);
        i.flags = PFactoryInfo_::FactoryFlags_::kUnicode as i32;
        kResultOk
    }
    unsafe fn countClasses(&self) -> i32 {
        CLASSES.len() as i32
    }
    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        let Some(&(cid, cat, name, _)) = CLASSES.get(index as usize) else { return kInvalidArgument };
        let i = unsafe { &mut *info };
        i.cid = cid;
        i.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as i32;
        copy_c8(cat, &mut i.category);
        copy_c8(name, &mut i.name);
        kResultOk
    }
    unsafe fn createInstance(&self, cid: FIDString, iid: FIDString, obj: *mut *mut c_void) -> tresult {
        set_up_late_state();
        let cid = unsafe { *(cid as *const TUID) };
        let unknown = if cid == GAIN_CID {
            ComWrapper::new(GainProcessor {
                gain: AtomicU64::new(0.25f64.to_bits()),
                mode: AtomicU64::new(0),
                arrangement: AtomicU64::new(SpeakerArr::kStereo),
                host: Mutex::new(None),
                peer: Mutex::new(None),
                _live: Live::new(&OBJECTS),
            })
            .to_com_ptr::<FUnknown>()
        } else if cid == GAIN_CTRL_CID {
            ComWrapper::new(GainController {
                gain: AtomicU64::new(0.5f64.to_bits()),
                freq: AtomicU64::new(0.5f64.to_bits()),
                mode: AtomicU64::new(0),
                host: Mutex::new(None),
                peer: Mutex::new(None),
                handler: Mutex::new(None),
                _live: Live::new(&OBJECTS),
            })
            .to_com_ptr::<FUnknown>()
        } else if cid == CHORDS_CID {
            ComWrapper::new(ChordsProcessor {
                host: Mutex::new(None),
                peer: Mutex::new(None),
                pending: Mutex::new(Vec::new()),
                sent: AtomicU32::new(0),
                _live: Live::new(&OBJECTS),
            })
            .to_com_ptr::<FUnknown>()
        } else if cid == CHORDS_CTRL_CID {
            ComWrapper::new(ChordsController {
                host: Mutex::new(None),
                peer: Mutex::new(None),
                handler: Mutex::new(None),
                chord: AtomicU64::new(0),
                octave: AtomicU64::new(0),
                clicks: AtomicU32::new(0),
                _live: Live::new(&OBJECTS),
            })
            .to_com_ptr::<FUnknown>()
        } else if cid == SYNTH_CID {
            ComWrapper::new(Synth { level: AtomicU32::new(0), keys: std::sync::Mutex::new([0; 128]), _live: Live::new(&OBJECTS) })
                .to_com_ptr::<FUnknown>()
        } else {
            None
        };
        match unknown {
            Some(u) => {
                let p = u.as_ptr();
                unsafe { ((*(*p).vtbl).queryInterface)(p, iid as *const TUID, obj) }
            }
            None => kInvalidArgument,
        }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        let Some(&(cid, cat, name, subs)) = CLASSES.get(index as usize) else { return kInvalidArgument };
        let i = unsafe { &mut *info };
        i.cid = cid;
        i.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as i32;
        copy_c8(cat, &mut i.category);
        copy_c8(name, &mut i.name);
        i.classFlags = 0;
        copy_c8(subs, &mut i.subCategories);
        copy_c8("", &mut i.vendor);
        copy_c8("1.2.3", &mut i.version);
        copy_c8("VST 3.8.0", &mut i.sdkVersion);
        kResultOk
    }
}

// ---- module lifecycle ----------------------------------------------------------------------
//
// The contract real plugins rely on: the host runs the module exit once the factory and every
// plugin object are released, on the thread that ran the module entry, and before the process
// tears down the module's statics. Breaking it ends the process with status 3, much as real
// plugins crash (HALion Sonic segfaults in its static destructors when the module exit never ran,
// and in its module exit when that runs from an exit handler after it was used; Massive X in its
// module exit when that runs on another thread than the entry).

/// Module entries minus module exits (they nest, as in the VST3 SDK).
static ENTERED: AtomicI64 = AtomicI64::new(0);
/// The OS thread that ran the outermost module entry.
static ENTRY_THREAD: AtomicUsize = AtomicUsize::new(0);
/// Factories handed out and not yet released.
static FACTORIES: AtomicI64 = AtomicI64::new(0);
/// Plugin objects alive: components, controllers, views.
static OBJECTS: AtomicI64 = AtomicI64::new(0);
static TEARDOWN_REGISTERED: AtomicBool = AtomicBool::new(false);
/// With `VST3_FIXTURE_LATE_STATE` set, the first plugin made sets up state that the process exit
/// tears down, like a static a real plugin initialises lazily; the module exit needs it.
static LATE_STATE_REGISTERED: AtomicBool = AtomicBool::new(false);
static LATE_STATE_GONE: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> c_int;
    fn _exit(status: c_int) -> !;
}

/// Counts itself in one of the counters above for as long as it exists.
struct Live(&'static AtomicI64);

impl Live {
    fn new(counter: &'static AtomicI64) -> Live {
        counter.fetch_add(1, Ordering::SeqCst);
        Live(counter)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Ends the process at once with status 3 (no crash report: one test expects this).
fn violation(what: &str) -> ! {
    eprintln!("vst3-fixture: host contract violation: {what}");
    unsafe { _exit(3) }
}

/// The OS id of the calling thread (`std::thread::current` is gone in exit handlers).
fn os_thread() -> usize {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn pthread_self() -> usize;
        }
        unsafe { pthread_self() }
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThreadId() -> u32;
        }
        unsafe { GetCurrentThreadId() as usize }
    }
}

fn module_entry() -> bool {
    if ENTERED.fetch_add(1, Ordering::SeqCst) == 0 {
        ENTRY_THREAD.store(os_thread(), Ordering::SeqCst);
    }
    if !TEARDOWN_REGISTERED.swap(true, Ordering::SeqCst) {
        unsafe { atexit(static_teardown) };
    }
    true
}

/// Called whenever the factory makes a plugin object.
fn set_up_late_state() {
    if std::env::var_os("VST3_FIXTURE_LATE_STATE").is_some() && !LATE_STATE_REGISTERED.swap(true, Ordering::SeqCst) {
        unsafe { atexit(late_state_teardown) };
    }
}

extern "C" fn late_state_teardown() {
    LATE_STATE_GONE.store(true, Ordering::SeqCst);
}

fn module_exit() -> bool {
    let left = ENTERED.fetch_sub(1, Ordering::SeqCst) - 1;
    if left < 0 {
        violation("module exit without a module entry");
    }
    let (factories, objects) = (FACTORIES.load(Ordering::SeqCst), OBJECTS.load(Ordering::SeqCst));
    if left == 0 && (factories != 0 || objects != 0) {
        violation(&format!("module exit with {factories} factories and {objects} plugin objects alive"));
    }
    if left == 0 && os_thread() != ENTRY_THREAD.load(Ordering::SeqCst) {
        violation("module exit on another thread than the module entry");
    }
    if LATE_STATE_GONE.load(Ordering::SeqCst) {
        violation("module exit after the process exit tore down state the module set up while in use");
    }
    true
}

/// Stands in for the C++ static destructors a real module registers while it loads.
extern "C" fn static_teardown() {
    if ENTERED.load(Ordering::SeqCst) > 0 && OBJECTS.load(Ordering::SeqCst) == 0 {
        violation("static teardown of a module that is not in use but was never exited");
    }
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn InitDll() -> bool {
    module_entry()
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn ExitDll() -> bool {
    module_exit()
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn bundleEntry(bundle: *mut c_void) -> bool {
    !bundle.is_null() && module_entry()
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn bundleExit() -> bool {
    module_exit()
}

#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
extern "C" fn ModuleEntry(handle: *mut c_void) -> bool {
    !handle.is_null() && module_entry()
}

#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
extern "C" fn ModuleExit() -> bool {
    module_exit()
}

#[unsafe(no_mangle)]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    match ComWrapper::new(Factory { _live: Live::new(&FACTORIES) }).to_com_ptr::<IPluginFactory>() {
        Some(p) => p.into_raw(),
        None => std::ptr::null_mut(),
    }
}
