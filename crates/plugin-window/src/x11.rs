//! Linux/BSD: an X11 child window of the host's window, on an X connection of its own.
//!
//! Each window opens its own `xcb` connection (libxcb loaded at run time), so two editors, or two
//! plug-in binaries, never share state. Events are read in [`Window::tick`], which the host's timer
//! / fd callback calls ([`crate::Driver::Host`]) or a thread of the window's own calls
//! ([`crate::Driver::Internal`]).
#![allow(unsafe_code)]

use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, RawDisplayHandle, RawWindowHandle, XcbDisplayHandle, XcbWindowHandle};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ButtonPressEvent, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, InputFocus,
    KeyButMask, PropMode, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, WindowClass,
};
use x11rb::xcb_ffi::XCBConnection;

use crate::core::{ClipboardAction, FrameOutput, Shared, clipboard_shortcut, guard, is_printable, key_from_char, lock};
use crate::gpu::Gpu;
use crate::{Driver, RawParent, WindowOptions};

/// The connection as a display handle wgpu's GL backend can keep (EGL wants one at instance
/// creation). The window drops the Gpu before the connection.
#[derive(Debug, Clone, Copy)]
struct KeptDisplay {
    connection: usize,
    screen: i32,
}

impl HasDisplayHandle for KeptDisplay {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = RawDisplayHandle::Xcb(XcbDisplayHandle::new(std::ptr::NonNull::new(self.connection as *mut std::ffi::c_void), self.screen));
        // SAFETY: the connection outlives the wgpu instance holding this (see `X11::drop_gpu`).
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

struct Atoms {
    clipboard: Atom,
    utf8: Atom,
    targets: Atom,
    prop: Atom,
}

struct X11 {
    conn: XCBConnection,
    screen: i32,
    win: u32,
    parent: u32,
    atoms: Atoms,
    min_keycode: u8,
    syms_per_code: u8,
    keysyms: Vec<u32>,
    clipboard: Option<String>,
    paste_wait: Option<Instant>,
    visible: bool,
    cursor_font: Option<u32>,
    cursors: Vec<(egui::CursorIcon, u32)>,
    current_cursor: egui::CursorIcon,
}

pub(crate) struct Window {
    x: Arc<Mutex<X11>>,
    shared: Arc<Shared>,
    thread: Option<(JoinHandle<()>, Arc<AtomicBool>)>,
    fd: i32,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Window {
    pub fn open(parent: RawParent, options: &WindowOptions, shared: Arc<Shared>) -> Result<Window, String> {
        let RawParent::X11 { window: parent } = parent else {
            return Err("this build embeds in X11 windows only".into());
        };
        let (conn, screen) = XCBConnection::connect(None).map_err(|e| format!("X connection: {e}"))?;
        conn.setup().roots.get(screen).ok_or("no X screen")?;
        // Fails cleanly on a bad parent id.
        conn.get_geometry(parent).map_err(err)?.reply().map_err(|e| format!("parent window {parent:#x}: {e:?}"))?;
        let (w, h) = shared.host_size();
        let win = conn.generate_id().map_err(err)?;
        let mask = EventMask::EXPOSURE
            | EventMask::STRUCTURE_NOTIFY
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::KEY_PRESS
            | EventMask::KEY_RELEASE
            | EventMask::ENTER_WINDOW
            | EventMask::LEAVE_WINDOW
            | EventMask::FOCUS_CHANGE;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            win,
            parent,
            0,
            0,
            w.clamp(1, 32767) as u16,
            h.clamp(1, 32767) as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(mask).background_pixel(0x0014_1417),
        )
        .map_err(err)?
        .check()
        .map_err(|e| format!("create window: {e:?}"))?;
        if options.follow_parent {
            // Our own per-client event mask on the host's window: its size changes.
            conn.change_window_attributes(parent, &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY)).map_err(err)?;
        }
        conn.map_window(win).map_err(err)?;
        let intern = |name: &[u8]| -> Result<Atom, String> { Ok(conn.intern_atom(false, name).map_err(err)?.reply().map_err(err)?.atom) };
        let atoms = Atoms {
            clipboard: intern(b"CLIPBOARD")?,
            utf8: intern(b"UTF8_STRING")?,
            targets: intern(b"TARGETS")?,
            prop: intern(b"_FREEDAWM_PASTE")?,
        };
        let setup = conn.setup();
        let (min_keycode, max_keycode) = (setup.min_keycode, setup.max_keycode);
        let map =
            conn.get_keyboard_mapping(min_keycode, max_keycode.saturating_sub(min_keycode).saturating_add(1)).map_err(err)?.reply().map_err(err)?;
        conn.flush().map_err(err)?;
        let fd = conn.as_raw_fd();
        let x = X11 {
            conn,
            screen: screen as i32,
            win,
            parent,
            atoms,
            min_keycode,
            syms_per_code: map.keysyms_per_keycode,
            keysyms: map.keysyms,
            clipboard: None,
            paste_wait: None,
            visible: true,
            cursor_font: None,
            cursors: Vec::new(),
            current_cursor: egui::CursorIcon::Default,
        };
        let x = Arc::new(Mutex::new(x));
        let thread = if options.driver == Driver::Internal {
            let stop = Arc::new(AtomicBool::new(false));
            let (x2, s2, stop2) = (x.clone(), shared.clone(), stop.clone());
            let interval = (shared.frame_interval / 2).max(Duration::from_millis(2));
            let handle = std::thread::Builder::new()
                .name("plugin-window".into())
                .spawn(move || {
                    while !stop2.load(Ordering::Acquire) {
                        guard("window thread", || tick(&x2, &s2, true));
                        s2.deliver_resize_request();
                        std::thread::sleep(interval);
                    }
                })
                .map_err(err)?;
            Some((handle, stop))
        } else {
            None
        };
        Ok(Window { x, shared, thread, fd })
    }

    pub fn set_size(&self, w: u32, h: u32) {
        let x = lock(&self.x);
        let _ = x.conn.configure_window(x.win, &ConfigureWindowAux::new().width(w.clamp(1, 32767)).height(h.clamp(1, 32767)));
        let _ = x.conn.flush();
    }

    pub fn set_visible(&self, visible: bool) {
        let mut x = lock(&self.x);
        x.visible = visible;
        let _ = if visible { x.conn.map_window(x.win).map(drop) } else { x.conn.unmap_window(x.win).map(drop) };
        let _ = x.conn.flush();
        self.shared.request_repaint();
    }

    pub fn tick(&self) {
        tick(&self.x, &self.shared, false);
    }

    pub fn event_fd(&self) -> Option<i32> {
        Some(self.fd)
    }

    pub fn close(mut self) {
        if let Some((handle, stop)) = self.thread.take() {
            stop.store(true, Ordering::Release);
            let _ = handle.join();
        }
        // The surface goes before the window and the connection it was made on.
        lock(&self.shared.core).gpu = None;
        let x = lock(&self.x);
        let _ = x.conn.destroy_window(x.win);
        if let Some(font) = x.cursor_font {
            let _ = x.conn.close_font(font);
        }
        for (_, c) in &x.cursors {
            let _ = x.conn.free_cursor(*c);
        }
        let _ = x.conn.flush();
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some((handle, stop)) = self.thread.take() {
            stop.store(true, Ordering::Release);
            let _ = handle.join();
        }
        lock(&self.shared.core).gpu = None;
    }
}

/// Pump X events and draw if due. `blocking`: the window's own thread may wait for the lock; the
/// host's thread never does.
fn tick(xm: &Mutex<X11>, shared: &Shared, blocking: bool) {
    let mut x = if blocking {
        lock(xm)
    } else {
        match xm.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        }
    };
    if shared.is_closed() {
        return;
    }
    x.pump(shared);
    let (conn_ptr, screen, win) = (x.conn.get_raw_xcb_connection() as usize, x.screen, x.win);
    let mut make_gpu = || -> Result<Gpu, String> {
        let window = RawWindowHandle::Xcb(XcbWindowHandle::new(std::num::NonZeroU32::new(win).ok_or("no window")?));
        let display = RawDisplayHandle::Xcb(XcbDisplayHandle::new(std::ptr::NonNull::new(conn_ptr as *mut std::ffi::c_void), screen));
        let kept = KeptDisplay { connection: conn_ptr, screen };
        // SAFETY: the window and connection live in `X11`, which outlives the Gpu (dropped first in
        // `close`/`drop`).
        unsafe { Gpu::new(Some(display), &|| Some(Box::new(kept)), window, shared.pixel_size()) }
    };
    let visible = x.visible;
    if let Some(out) = shared.frame(visible, &mut make_gpu) {
        x.apply(&out);
    }
    let _ = x.conn.flush();
}

impl X11 {
    fn pump(&mut self, shared: &Shared) {
        if let Some(t) = self.paste_wait
            && t.elapsed() > Duration::from_secs(1)
        {
            self.paste_wait = None;
        }
        let mut n = 0;
        while let Ok(Some(event)) = self.conn.poll_for_event() {
            n += 1;
            if n > 10_000 {
                break;
            }
            self.handle(shared, event);
        }
    }

    fn mods(state: KeyButMask) -> egui::Modifiers {
        let ctrl = state.contains(KeyButMask::CONTROL);
        egui::Modifiers { alt: state.contains(KeyButMask::MOD1), ctrl, shift: state.contains(KeyButMask::SHIFT), mac_cmd: false, command: ctrl }
    }

    fn handle(&mut self, shared: &Shared, event: Event) {
        let k = shared.host_to_points();
        let pos = |x: i16, y: i16| egui::pos2(f32::from(x) * k, f32::from(y) * k);
        match event {
            Event::Expose(_) => shared.request_repaint(),
            Event::ConfigureNotify(e) if e.window == self.parent && shared.follow_parent => {
                let (w, h) = (u32::from(e.width), u32::from(e.height));
                if shared.host_size() != (w, h) && w > 0 && h > 0 {
                    let (w, h) = crate::constrain_size((w, h), shared.min_size, shared.max_size);
                    let _ = self.conn.configure_window(self.win, &ConfigureWindowAux::new().width(w).height(h));
                    shared.set_host_size(w, h);
                }
            }
            Event::ConfigureNotify(e) if e.window == self.win => {
                shared.set_host_size(u32::from(e.width).max(1), u32::from(e.height).max(1));
            }
            Event::MotionNotify(e) => {
                let p = pos(e.event_x, e.event_y);
                lock(&shared.input).pointer = Some(p);
                shared.push_event(egui::Event::PointerMoved(p));
            }
            Event::EnterNotify(e) => {
                let p = pos(e.event_x, e.event_y);
                lock(&shared.input).pointer = Some(p);
                shared.push_event(egui::Event::PointerMoved(p));
            }
            Event::LeaveNotify(_) => {
                lock(&shared.input).pointer = None;
                shared.push_event(egui::Event::PointerGone);
            }
            Event::ButtonPress(e) => self.button(shared, &e, true, pos(e.event_x, e.event_y)),
            Event::ButtonRelease(e) => self.button(shared, &e, false, pos(e.event_x, e.event_y)),
            Event::KeyPress(e) => self.key(shared, e.detail, e.state, true),
            Event::KeyRelease(e) => self.key(shared, e.detail, e.state, false),
            Event::FocusIn(_) => {
                lock(&shared.input).focused = true;
                shared.push_event(egui::Event::WindowFocused(true));
            }
            Event::FocusOut(_) => {
                lock(&shared.input).focused = false;
                shared.push_event(egui::Event::WindowFocused(false));
            }
            Event::SelectionRequest(e) => self.serve_selection(&e),
            Event::SelectionClear(e) if e.selection == self.atoms.clipboard => self.clipboard = None,
            Event::SelectionNotify(e) => self.receive_paste(shared, &e),
            Event::MappingNotify(_) => self.reload_keymap(),
            _ => {}
        }
    }

    fn button(&mut self, shared: &Shared, e: &ButtonPressEvent, pressed: bool, p: egui::Pos2) {
        let modifiers = Self::mods(e.state);
        let button = match e.detail {
            1 => Some(egui::PointerButton::Primary),
            2 => Some(egui::PointerButton::Middle),
            3 => Some(egui::PointerButton::Secondary),
            8 => Some(egui::PointerButton::Extra1),
            9 => Some(egui::PointerButton::Extra2),
            _ => None,
        };
        if let Some(button) = button {
            if pressed {
                // Focus on click: hosts rarely forward keys to embedded X11 children.
                let _ = self.conn.set_input_focus(InputFocus::PARENT, self.win, x11rb::CURRENT_TIME);
            }
            shared.push_event(egui::Event::PointerButton { pos: p, button, pressed, modifiers });
            return;
        }
        if !pressed {
            return;
        }
        let delta = match e.detail {
            4 => egui::vec2(0.0, 1.0),
            5 => egui::vec2(0.0, -1.0),
            6 => egui::vec2(1.0, 0.0),
            7 => egui::vec2(-1.0, 0.0),
            _ => return,
        };
        shared.push_event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, phase: egui::TouchPhase::Move, modifiers });
    }

    fn reload_keymap(&mut self) {
        let setup = self.conn.setup();
        let (lo, hi) = (setup.min_keycode, setup.max_keycode);
        if let Ok(Ok(map)) = self.conn.get_keyboard_mapping(lo, hi.saturating_sub(lo).saturating_add(1)).map(|c| c.reply()) {
            self.min_keycode = lo;
            self.syms_per_code = map.keysyms_per_keycode;
            self.keysyms = map.keysyms;
        }
    }

    fn keysym(&self, code: u8, state: KeyButMask) -> u32 {
        let per = usize::from(self.syms_per_code.max(1));
        let Some(base) = usize::from(code).checked_sub(usize::from(self.min_keycode)).map(|i| i * per) else { return 0 };
        let get = |i: usize| self.keysyms.get(base + i).copied().unwrap_or(0);
        let shift = state.contains(KeyButMask::SHIFT);
        let unshifted = get(0);
        let shifted = if get(1) == 0 { unshifted } else { get(1) };
        // The keypad's second level is its digits when Num Lock (Mod2) is on.
        if (0xff80..=0xffbd).contains(&shifted) && shifted != unshifted {
            let numlock = state.contains(KeyButMask::MOD2);
            return if numlock != shift { shifted } else { unshifted };
        }
        let mut sym = if shift { shifted } else { unshifted };
        if state.contains(KeyButMask::LOCK) && !shift && (0x61..=0x7a).contains(&sym) {
            sym -= 0x20;
        }
        sym
    }

    fn key(&mut self, shared: &Shared, code: u8, state: KeyButMask, pressed: bool) {
        let modifiers = Self::mods(state);
        shared.set_modifiers(modifiers);
        let sym = self.keysym(code, state);
        let ch = keysym_char(sym);
        let key = keysym_key(sym).or_else(|| ch.and_then(key_from_char));
        if let Some(key) = key {
            if pressed {
                match clipboard_shortcut(key, modifiers.command) {
                    Some(ClipboardAction::Copy) => shared.push_event(egui::Event::Copy),
                    Some(ClipboardAction::Cut) => shared.push_event(egui::Event::Cut),
                    Some(ClipboardAction::Paste) => self.start_paste(shared),
                    None => {}
                }
            }
            shared.push_event(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
        }
        if pressed
            && !modifiers.ctrl
            && !modifiers.alt
            && let Some(c) = ch
            && is_printable(c)
        {
            shared.push_event(egui::Event::Text(c.to_string()));
        }
    }

    fn start_paste(&mut self, shared: &Shared) {
        let owner = self.conn.get_selection_owner(self.atoms.clipboard).ok().and_then(|c| c.reply().ok()).map(|r| r.owner).unwrap_or(0);
        if owner == self.win || owner == 0 {
            if let Some(t) = self.clipboard.clone() {
                shared.push_event(egui::Event::Paste(t));
            }
            return;
        }
        let _ = self.conn.convert_selection(self.win, self.atoms.clipboard, self.atoms.utf8, self.atoms.prop, x11rb::CURRENT_TIME);
        self.paste_wait = Some(Instant::now());
    }

    fn receive_paste(&mut self, shared: &Shared, e: &SelectionNotifyEvent) {
        if self.paste_wait.take().is_none() || e.property == u32::from(AtomEnum::NONE) {
            return;
        }
        let reply = self.conn.get_property(true, self.win, e.property, AtomEnum::ANY, 0, 1 << 20).ok().and_then(|c| c.reply().ok());
        if let Some(r) = reply
            && !r.value.is_empty()
        {
            shared.push_event(egui::Event::Paste(String::from_utf8_lossy(&r.value).into_owned()));
        }
    }

    fn serve_selection(&mut self, e: &SelectionRequestEvent) {
        let property = if e.property == u32::from(AtomEnum::NONE) { e.target } else { e.property };
        let ok = match &self.clipboard {
            Some(text) if e.selection == self.atoms.clipboard => {
                if e.target == self.atoms.targets {
                    let targets = [self.atoms.targets, self.atoms.utf8, u32::from(AtomEnum::STRING)];
                    x11rb::wrapper::ConnectionExt::change_property32(&self.conn, PropMode::REPLACE, e.requestor, property, AtomEnum::ATOM, &targets)
                        .is_ok()
                } else if e.target == self.atoms.utf8 || e.target == u32::from(AtomEnum::STRING) {
                    x11rb::wrapper::ConnectionExt::change_property8(&self.conn, PropMode::REPLACE, e.requestor, property, e.target, text.as_bytes())
                        .is_ok()
                } else {
                    false
                }
            }
            _ => false,
        };
        let reply = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property: if ok { property } else { u32::from(AtomEnum::NONE) },
        };
        let _ = self.conn.send_event(false, e.requestor, EventMask::NO_EVENT, reply);
    }

    fn apply(&mut self, out: &FrameOutput) {
        if let Some(text) = &out.copied_text {
            self.clipboard = Some(text.clone());
            let _ = self.conn.set_selection_owner(self.win, self.atoms.clipboard, x11rb::CURRENT_TIME);
        }
        if out.cursor != self.current_cursor {
            self.current_cursor = out.cursor;
            let cursor = self.cursor(out.cursor);
            let _ = self.conn.change_window_attributes(self.win, &ChangeWindowAttributesAux::new().cursor(cursor));
        }
    }

    /// A core-font cursor for an egui cursor (0 = the parent's).
    fn cursor(&mut self, icon: egui::CursorIcon) -> u32 {
        use egui::CursorIcon as C;
        let glyph: u16 = match icon {
            C::Text | C::VerticalText => 152,                                             // xterm
            C::PointingHand => 60,                                                        // hand2
            C::ResizeHorizontal | C::ResizeColumn | C::ResizeEast | C::ResizeWest => 108, // sb_h_double_arrow
            C::ResizeVertical | C::ResizeRow | C::ResizeNorth | C::ResizeSouth => 116,    // sb_v_double_arrow
            C::Grab | C::Grabbing | C::Move | C::AllScroll => 52,                         // fleur
            C::Crosshair => 34,                                                           // crosshair
            C::NotAllowed | C::NoDrop => 88,                                              // pirate
            _ => return 0,
        };
        if let Some((_, c)) = self.cursors.iter().find(|(i, _)| *i == icon) {
            return *c;
        }
        let font = match self.cursor_font {
            Some(f) => f,
            None => {
                let Ok(f) = self.conn.generate_id() else { return 0 };
                if self.conn.open_font(f, b"cursor").is_err() {
                    return 0;
                }
                self.cursor_font = Some(f);
                f
            }
        };
        let Ok(c) = self.conn.generate_id() else { return 0 };
        if self.conn.create_glyph_cursor(c, font, font, glyph, glyph + 1, 0, 0, 0, 0xffff, 0xffff, 0xffff).is_err() {
            return 0;
        }
        self.cursors.push((icon, c));
        c
    }
}

/// The character a keysym types, if any.
fn keysym_char(sym: u32) -> Option<char> {
    match sym {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym),
        0x0100_0000..=0x0110_ffff => char::from_u32(sym - 0x0100_0000),
        0xffb0..=0xffb9 => char::from_u32(u32::from(b'0') + (sym - 0xffb0)),
        0xffae => Some('.'),
        0xffab => Some('+'),
        0xffad => Some('-'),
        0xffaa => Some('*'),
        0xffaf => Some('/'),
        _ => None,
    }
}

/// The egui key for a non-character keysym.
fn keysym_key(sym: u32) -> Option<egui::Key> {
    use egui::Key as K;
    Some(match sym {
        0xff08 => K::Backspace,
        0xff09 | 0xfe20 => K::Tab,
        0xff0d | 0xff8d => K::Enter,
        0xff1b => K::Escape,
        0xffff | 0xff9f => K::Delete,
        0xff50 | 0xff95 => K::Home,
        0xff51 | 0xff96 => K::ArrowLeft,
        0xff52 | 0xff97 => K::ArrowUp,
        0xff53 | 0xff98 => K::ArrowRight,
        0xff54 | 0xff99 => K::ArrowDown,
        0xff55 | 0xff9a => K::PageUp,
        0xff56 | 0xff9b => K::PageDown,
        0xff57 | 0xff9c => K::End,
        0xff63 | 0xff9e => K::Insert,
        0x20 => K::Space,
        0xffbe..=0xffc9 => egui::Key::from_name(&format!("F{}", sym - 0xffbe + 1))?,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysyms_map() {
        assert_eq!(keysym_char(0x61), Some('a'));
        assert_eq!(keysym_char(0x0100_20ac), Some('€'));
        assert_eq!(keysym_char(0xffb5), Some('5'));
        assert_eq!(keysym_key(0xff0d), Some(egui::Key::Enter));
        assert_eq!(keysym_key(0xffbe), Some(egui::Key::F1));
        assert_eq!(keysym_key(0x61), None);
    }
}
