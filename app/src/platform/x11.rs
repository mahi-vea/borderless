//! Linux (Xorg) support using the X protocol directly: pointer grabs for capture and the
//! XTEST extension for playing input back.

use super::{Capture, EventSink, InputEvent, Injector};
use crate::proto::ScreenRect;
use std::collections::HashMap;
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::thread;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{self, ConnectionExt as _, EventMask, GrabMode, GrabStatus};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::{CURRENT_TIME, NONE};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Keycode <-> keysym table. Keycodes are X/XKB keycodes (Linux evdev code + 8).
pub(super) struct Keymap {
    min: u8,
    per: usize,
    syms: Vec<u32>,
}

impl Keymap {
    /// `syms` holds `per` keysyms for each keycode from `min` upwards.
    pub(super) fn from_table(min: u8, per: usize, syms: Vec<u32>) -> Self {
        Self { min, per, syms }
    }

    fn load(conn: &RustConnection) -> Res<Self> {
        let setup = conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let r = conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        Ok(Self { min, per: r.keysyms_per_keycode as usize, syms: r.keysyms })
    }

    pub(super) fn keysym(&self, code: u8) -> u32 {
        if code < self.min || self.per == 0 {
            return 0;
        }
        let i = (code - self.min) as usize * self.per;
        let first = self.syms.get(i).copied().unwrap_or(0);
        if first != 0 {
            first
        } else {
            self.syms.get(i + 1).copied().unwrap_or(0)
        }
    }

    pub(super) fn keycode(&self, ks: u32) -> Option<u8> {
        if self.per == 0 {
            return None;
        }
        let count = self.syms.len() / self.per;
        for col in 0..self.per {
            for k in 0..count {
                if self.syms[k * self.per + col] == ks {
                    return Some(self.min + k as u8);
                }
            }
        }
        None
    }
}

fn root_rect(conn: &RustConnection, screen_num: usize) -> (u32, ScreenRect) {
    let s = &conn.setup().roots[screen_num];
    (s.root, ScreenRect { x: 0, y: 0, w: s.width_in_pixels as i32, h: s.height_in_pixels as i32 })
}

/// The X display's keyboard layout (under Wayland this is Xwayland, which mirrors the desktop's).
pub(super) fn display_keymap() -> Option<Keymap> {
    let (conn, _) = x11rb::connect(None).ok()?;
    Keymap::load(&conn).ok()
}

/// Size of the X display's screen, if there is one.
pub(super) fn display_rect() -> Option<ScreenRect> {
    let (conn, sn) = x11rb::connect(None).ok()?;
    Some(root_rect(&conn, sn).1)
}

// ---------------------------------------------------------------- capture

enum Cmd {
    Enter,
    Leave(i32, i32),
    Stop,
}

struct X11Capture {
    cmd: Sender<Cmd>,
    screen: ScreenRect,
}

impl Capture for X11Capture {
    fn screen(&self) -> ScreenRect {
        self.screen
    }
    fn enter_remote(&mut self) {
        let _ = self.cmd.send(Cmd::Enter);
    }
    fn leave_remote(&mut self, x: i32, y: i32) {
        let _ = self.cmd.send(Cmd::Leave(x, y));
    }
    fn stop(&mut self) {
        let _ = self.cmd.send(Cmd::Stop);
    }
}

impl Drop for X11Capture {
    fn drop(&mut self) {
        let _ = self.cmd.send(Cmd::Stop);
    }
}

pub fn start_capture(sink: EventSink) -> Result<Box<dyn Capture>, String> {
    let (conn, sn) = x11rb::connect(None).map_err(|e| format!("can't reach the X display: {e}"))?;
    let (_, screen) = root_rect(&conn, sn);
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("x11-capture".into())
        .spawn(move || {
            if let Err(e) = capture_loop(conn, sn, rx, &sink) {
                eprintln!("capture stopped: {e}");
                sink(InputEvent::GrabFailed);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Box::new(X11Capture { cmd: tx, screen }))
}

fn make_blank_cursor(conn: &RustConnection, root: u32) -> Res<u32> {
    let pix = conn.generate_id()?;
    conn.create_pixmap(1, pix, root, 1, 1)?;
    let gc = conn.generate_id()?;
    conn.create_gc(gc, pix, &xproto::CreateGCAux::new().foreground(0))?;
    conn.poly_fill_rectangle(pix, gc, &[xproto::Rectangle { x: 0, y: 0, width: 1, height: 1 }])?;
    let cur = conn.generate_id()?;
    conn.create_cursor(cur, pix, pix, 0, 0, 0, 0, 0, 0, 0, 0)?;
    conn.free_gc(gc)?;
    conn.free_pixmap(pix)?;
    conn.flush()?;
    Ok(cur)
}

fn try_grab(conn: &RustConnection, root: u32, cursor: u32) -> Res<bool> {
    for _ in 0..30 {
        let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        let p = conn
            .grab_pointer(false, root, mask, GrabMode::ASYNC, GrabMode::ASYNC, NONE, cursor, CURRENT_TIME)?
            .reply()?;
        if p.status == GrabStatus::SUCCESS {
            let k = conn.grab_keyboard(false, root, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)?.reply()?;
            if k.status == GrabStatus::SUCCESS {
                return Ok(true);
            }
            conn.ungrab_pointer(CURRENT_TIME)?;
            conn.flush()?;
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(false)
}

fn capture_loop(conn: RustConnection, sn: usize, rx: mpsc::Receiver<Cmd>, sink: &EventSink) -> Res<()> {
    let (root, rect) = root_rect(&conn, sn);
    let cursor = make_blank_cursor(&conn, root)?;
    let mut keymap = Keymap::load(&conn)?;
    let (cx, cy) = rect.center();
    let mut remote = false;
    let mut last = (i32::MIN, i32::MIN);
    loop {
        loop {
            match rx.try_recv() {
                Ok(Cmd::Enter) => {
                    if remote {
                        continue;
                    }
                    if try_grab(&conn, root, cursor)? {
                        conn.warp_pointer(NONE, root, 0, 0, 0, 0, cx as i16, cy as i16)?;
                        conn.flush()?;
                        remote = true;
                    } else {
                        sink(InputEvent::GrabFailed);
                    }
                }
                Ok(Cmd::Leave(x, y)) => {
                    if remote {
                        conn.ungrab_keyboard(CURRENT_TIME)?;
                        conn.ungrab_pointer(CURRENT_TIME)?;
                        remote = false;
                    }
                    conn.warp_pointer(NONE, root, 0, 0, 0, 0, x as i16, y as i16)?;
                    conn.flush()?;
                    last = (i32::MIN, i32::MIN);
                }
                Ok(Cmd::Stop) | Err(TryRecvError::Disconnected) => {
                    if remote {
                        conn.ungrab_keyboard(CURRENT_TIME)?;
                        conn.ungrab_pointer(CURRENT_TIME)?;
                        conn.flush()?;
                    }
                    return Ok(());
                }
                Err(TryRecvError::Empty) => break,
            }
        }

        if remote {
            let mut any = false;
            while let Some(ev) = conn.poll_for_event()? {
                any = true;
                match ev {
                    Event::MotionNotify(e) => {
                        let (dx, dy) = (e.root_x as i32 - cx, e.root_y as i32 - cy);
                        if dx != 0 || dy != 0 {
                            sink(InputEvent::RelMove(dx, dy));
                            conn.warp_pointer(NONE, root, 0, 0, 0, 0, cx as i16, cy as i16)?;
                            conn.flush()?;
                        }
                    }
                    Event::ButtonPress(e) => match e.detail {
                        4 => sink(InputEvent::Wheel(0, 120)),
                        5 => sink(InputEvent::Wheel(0, -120)),
                        6 => sink(InputEvent::Wheel(-120, 0)),
                        7 => sink(InputEvent::Wheel(120, 0)),
                        b => sink(InputEvent::Button(b, true)),
                    },
                    Event::ButtonRelease(e) => {
                        if !(4..=7).contains(&e.detail) {
                            sink(InputEvent::Button(e.detail, false));
                        }
                    }
                    Event::KeyPress(e) => {
                        let ks = keymap.keysym(e.detail);
                        if ks != 0 {
                            sink(InputEvent::Key(ks, true));
                        }
                    }
                    Event::KeyRelease(e) => {
                        let ks = keymap.keysym(e.detail);
                        if ks != 0 {
                            sink(InputEvent::Key(ks, false));
                        }
                    }
                    Event::MappingNotify(_) => {
                        if let Ok(k) = Keymap::load(&conn) {
                            keymap = k;
                        }
                    }
                    _ => {}
                }
            }
            if !any {
                thread::sleep(Duration::from_millis(1));
            }
        } else {
            while conn.poll_for_event()?.is_some() {}
            let p = conn.query_pointer(root)?.reply()?;
            let pos = (p.root_x as i32, p.root_y as i32);
            let at_edge = pos.0 <= rect.x || pos.1 <= rect.y || pos.0 >= rect.right() || pos.1 >= rect.bottom();
            if pos != last || at_edge {
                sink(InputEvent::LocalPos(pos.0, pos.1));
                last = pos;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

// ---------------------------------------------------------------- injection

struct X11Injector {
    conn: RustConnection,
    root: u32,
    sn: usize,
    keymap: Keymap,
    /// keysym -> keycode used when it was pressed
    held_keys: HashMap<u32, u8>,
    held_buttons: Vec<u8>,
    wheel_acc: (i32, i32),
}

pub fn new_injector() -> Result<Box<dyn Injector>, String> {
    let (conn, sn) = x11rb::connect(None).map_err(|e| format!("can't reach the X display: {e}"))?;
    let ok = conn
        .xtest_get_version(2, 2)
        .map_err(|e| e.to_string())?
        .reply()
        .is_ok();
    if !ok {
        return Err("the X server has no XTEST extension, so input can't be played back".into());
    }
    let keymap = Keymap::load(&conn).map_err(|e| e.to_string())?;
    let (root, _) = root_rect(&conn, sn);
    Ok(Box::new(X11Injector { conn, root, sn, keymap, held_keys: HashMap::new(), held_buttons: Vec::new(), wheel_acc: (0, 0) }))
}

impl X11Injector {
    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) {
        let _ = self.conn.xtest_fake_input(kind, detail, CURRENT_TIME, self.root, x, y, 0);
    }
    fn flush(&self) {
        let _ = self.conn.flush();
    }
    fn click(&self, b: u8) {
        self.fake(xproto::BUTTON_PRESS_EVENT, b, 0, 0);
        self.fake(xproto::BUTTON_RELEASE_EVENT, b, 0, 0);
    }
}

impl Injector for X11Injector {
    fn screen(&mut self) -> ScreenRect {
        // Re-read in case the resolution changed.
        if let Ok(r) = self.conn.get_geometry(self.root).map_err(|_| ()).and_then(|c| c.reply().map_err(|_| ())) {
            return ScreenRect { x: 0, y: 0, w: r.width as i32, h: r.height as i32 };
        }
        root_rect(&self.conn, self.sn).1
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        self.fake(xproto::MOTION_NOTIFY_EVENT, 0, x as i16, y as i16);
        self.flush();
    }

    fn mouse_push(&mut self, dx: i32, dy: i32) {
        // XTEST motion with detail 1 is relative, so pointer barriers (dock reveal) apply.
        let clamp = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        self.fake(xproto::MOTION_NOTIFY_EVENT, 1, clamp(dx), clamp(dy));
        self.flush();
    }

    fn button(&mut self, button: u8, down: bool) {
        if down {
            if !self.held_buttons.contains(&button) {
                self.held_buttons.push(button);
            }
            self.fake(xproto::BUTTON_PRESS_EVENT, button, 0, 0);
        } else {
            self.held_buttons.retain(|b| *b != button);
            self.fake(xproto::BUTTON_RELEASE_EVENT, button, 0, 0);
        }
        self.flush();
    }

    fn wheel(&mut self, dx: i32, dy: i32) {
        self.wheel_acc.0 += dx;
        self.wheel_acc.1 += dy;
        while self.wheel_acc.1 >= 120 {
            self.click(4);
            self.wheel_acc.1 -= 120;
        }
        while self.wheel_acc.1 <= -120 {
            self.click(5);
            self.wheel_acc.1 += 120;
        }
        while self.wheel_acc.0 >= 120 {
            self.click(7);
            self.wheel_acc.0 -= 120;
        }
        while self.wheel_acc.0 <= -120 {
            self.click(6);
            self.wheel_acc.0 += 120;
        }
        self.flush();
    }

    fn key(&mut self, keysym: u32, down: bool) {
        if down {
            let ks = keysym;
            let code = self
                .keymap
                .keycode(ks)
                .or_else(|| self.keymap.keycode(crate::keys::normalize(ks)))
                .or_else(|| {
                    // Upper-case letters: use the letter's key.
                    if (0x41..=0x5a).contains(&ks) {
                        self.keymap.keycode(ks + 0x20)
                    } else {
                        None
                    }
                });
            let Some(code) = code else { return };
            self.held_keys.insert(ks, code);
            self.fake(xproto::KEY_PRESS_EVENT, code, 0, 0);
        } else {
            let code = self.held_keys.remove(&keysym).or_else(|| self.keymap.keycode(keysym));
            let Some(code) = code else { return };
            self.fake(xproto::KEY_RELEASE_EVENT, code, 0, 0);
        }
        self.flush();
    }

    fn release_all(&mut self) {
        let keys: Vec<u8> = self.held_keys.drain().map(|(_, c)| c).collect();
        for c in keys {
            self.fake(xproto::KEY_RELEASE_EVENT, c, 0, 0);
        }
        for b in std::mem::take(&mut self.held_buttons) {
            self.fake(xproto::BUTTON_RELEASE_EVENT, b, 0, 0);
        }
        self.flush();
    }
}
