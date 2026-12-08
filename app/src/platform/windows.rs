//! Windows support: low-level hooks to capture input, SendInput to play it back.

use super::{Capture, EventSink, InputEvent, Injector};
use crate::keys;
use crate::proto::ScreenRect;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static REMOTE: AtomicBool = AtomicBool::new(false);
static CX: AtomicI32 = AtomicI32::new(0);
static CY: AtomicI32 = AtomicI32::new(0);
static SINK: Mutex<Option<EventSink>> = Mutex::new(None);

fn emit(ev: InputEvent) {
    if let Ok(g) = SINK.lock() {
        if let Some(s) = g.as_ref() {
            s(ev);
        }
    }
}

fn virtual_screen() -> ScreenRect {
    unsafe {
        ScreenRect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        }
    }
}

fn primary_center() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN) / 2, GetSystemMetrics(SM_CYSCREEN) / 2) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && REMOTE.load(Ordering::SeqCst) {
        let info = &*(lparam as *const MSLLHOOKSTRUCT);
        if info.flags & LLMHF_INJECTED == 0 {
            let hi = ((info.mouseData >> 16) & 0xffff) as u16 as i16 as i32;
            match wparam as u32 {
                WM_MOUSEMOVE => {
                    let dx = info.pt.x - CX.load(Ordering::SeqCst);
                    let dy = info.pt.y - CY.load(Ordering::SeqCst);
                    if dx != 0 || dy != 0 {
                        emit(InputEvent::RelMove(dx, dy));
                    }
                }
                WM_LBUTTONDOWN => emit(InputEvent::Button(1, true)),
                WM_LBUTTONUP => emit(InputEvent::Button(1, false)),
                WM_MBUTTONDOWN => emit(InputEvent::Button(2, true)),
                WM_MBUTTONUP => emit(InputEvent::Button(2, false)),
                WM_RBUTTONDOWN => emit(InputEvent::Button(3, true)),
                WM_RBUTTONUP => emit(InputEvent::Button(3, false)),
                WM_XBUTTONDOWN => emit(InputEvent::Button(if hi == 1 { 8 } else { 9 }, true)),
                WM_XBUTTONUP => emit(InputEvent::Button(if hi == 1 { 8 } else { 9 }, false)),
                WM_MOUSEWHEEL => emit(InputEvent::Wheel(0, hi)),
                WM_MOUSEHWHEEL => emit(InputEvent::Wheel(hi, 0)),
                _ => {}
            }
            return 1;
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && REMOTE.load(Ordering::SeqCst) {
        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        if info.flags & LLKHF_INJECTED == 0 {
            let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let ext = info.flags & LLKHF_EXTENDED != 0;
            if let Some(ks) = keys::vk_to_keysym(info.vkCode as u16, ext) {
                emit(InputEvent::Key(ks, down));
            }
            return 1;
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

enum Cmd {
    Enter,
    Leave(i32, i32),
    Stop,
}

struct WinCapture {
    cmd: Sender<Cmd>,
    screen: ScreenRect,
}

impl Capture for WinCapture {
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

impl Drop for WinCapture {
    fn drop(&mut self) {
        let _ = self.cmd.send(Cmd::Stop);
    }
}

pub fn start_capture(sink: EventSink) -> Result<Box<dyn Capture>, String> {
    *SINK.lock().map_err(|e| e.to_string())? = Some(sink);
    REMOTE.store(false, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel::<Cmd>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    thread::Builder::new()
        .name("win-capture".into())
        .spawn(move || unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let mh = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
            let kh = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0);
            if mh.is_null() || kh.is_null() {
                let _ = ready_tx.send(Err("Windows refused to let this app watch the mouse and keyboard".into()));
                return;
            }
            let _ = ready_tx.send(Ok(()));
            let rect = virtual_screen();
            let mut last = (i32::MIN, i32::MIN);
            let mut last_poll = Instant::now();
            let mut msg: MSG = std::mem::zeroed();
            'outer: loop {
                MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 4, QS_ALLINPUT);
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                loop {
                    match rx.try_recv() {
                        Ok(Cmd::Enter) => {
                            let (cx, cy) = primary_center();
                            CX.store(cx, Ordering::SeqCst);
                            CY.store(cy, Ordering::SeqCst);
                            SetCursorPos(cx, cy);
                            REMOTE.store(true, Ordering::SeqCst);
                        }
                        Ok(Cmd::Leave(x, y)) => {
                            REMOTE.store(false, Ordering::SeqCst);
                            SetCursorPos(x, y);
                            last = (i32::MIN, i32::MIN);
                        }
                        Ok(Cmd::Stop) | Err(TryRecvError::Disconnected) => break 'outer,
                        Err(TryRecvError::Empty) => break,
                    }
                }
                if !REMOTE.load(Ordering::SeqCst) && last_poll.elapsed() >= Duration::from_millis(4) {
                    last_poll = Instant::now();
                    let mut p = POINT { x: 0, y: 0 };
                    if GetCursorPos(&mut p) != 0 {
                        let pos = (p.x, p.y);
                        let at_edge = pos.0 <= rect.x || pos.1 <= rect.y || pos.0 >= rect.right() || pos.1 >= rect.bottom();
                        if pos != last || at_edge {
                            emit(InputEvent::LocalPos(pos.0, pos.1));
                            last = pos;
                        }
                    }
                }
            }
            REMOTE.store(false, Ordering::SeqCst);
            UnhookWindowsHookEx(mh);
            UnhookWindowsHookEx(kh);
            if let Ok(mut g) = SINK.lock() {
                *g = None;
            }
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(Box::new(WinCapture { cmd: tx, screen: virtual_screen() })),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("the input watcher didn't start".into()),
    }
}

// ---------------------------------------------------------------- injection

#[derive(Clone, Copy)]
enum Pressed {
    Vk(u16, bool),
    Unicode(u16),
}

struct WinInjector {
    held_keys: HashMap<u32, Pressed>,
    held_buttons: Vec<u8>,
}

pub fn new_injector() -> Result<Box<dyn Injector>, String> {
    Ok(Box::new(WinInjector { held_keys: HashMap::new(), held_buttons: Vec::new() }))
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

fn mouse_input(dx: i32, dy: i32, data: i32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data as _, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

fn key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn press(p: Pressed, down: bool) {
    let up = if down { 0 } else { KEYEVENTF_KEYUP };
    match p {
        Pressed::Vk(vk, ext) => {
            let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
            let flags = up | if ext { KEYEVENTF_EXTENDEDKEY } else { 0 };
            send(&[key_input(vk, scan, flags)]);
        }
        Pressed::Unicode(c) => send(&[key_input(0, c, KEYEVENTF_UNICODE | up)]),
    }
}

impl Injector for WinInjector {
    fn screen(&mut self) -> ScreenRect {
        virtual_screen()
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        let r = virtual_screen();
        let nx = (((x - r.x) as i64 * 65535) / (r.w - 1).max(1) as i64) as i32;
        let ny = (((y - r.y) as i64 * 65535) / (r.h - 1).max(1) as i64) as i32;
        send(&[mouse_input(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)]);
    }

    fn button(&mut self, button: u8, down: bool) {
        let (flags, data) = match (button, down) {
            (1, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (1, false) => (MOUSEEVENTF_LEFTUP, 0),
            (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (3, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (3, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (8, true) => (MOUSEEVENTF_XDOWN, XBUTTON1 as i32),
            (8, false) => (MOUSEEVENTF_XUP, XBUTTON1 as i32),
            (9, true) => (MOUSEEVENTF_XDOWN, XBUTTON2 as i32),
            (9, false) => (MOUSEEVENTF_XUP, XBUTTON2 as i32),
            _ => return,
        };
        if down {
            if !self.held_buttons.contains(&button) {
                self.held_buttons.push(button);
            }
        } else {
            self.held_buttons.retain(|b| *b != button);
        }
        send(&[mouse_input(0, 0, data, flags)]);
    }

    fn wheel(&mut self, dx: i32, dy: i32) {
        if dy != 0 {
            send(&[mouse_input(0, 0, dy, MOUSEEVENTF_WHEEL)]);
        }
        if dx != 0 {
            send(&[mouse_input(0, 0, dx, MOUSEEVENTF_HWHEEL)]);
        }
    }

    fn key(&mut self, keysym: u32, down: bool) {
        if down {
            let p = if let Some((vk, ext)) = keys::keysym_to_vk(keysym) {
                Pressed::Vk(vk, ext)
            } else if let Some(c) = keys::keysym_to_char(keysym) {
                let mut b = [0u16; 2];
                let enc = c.encode_utf16(&mut b);
                if enc.len() != 1 {
                    return;
                }
                Pressed::Unicode(enc[0])
            } else {
                return;
            };
            self.held_keys.insert(keysym, p);
            press(p, true);
        } else if let Some(p) = self.held_keys.remove(&keysym) {
            press(p, false);
        } else if let Some((vk, ext)) = keys::keysym_to_vk(keysym) {
            press(Pressed::Vk(vk, ext), false);
        }
    }

    fn release_all(&mut self) {
        for (_, p) in self.held_keys.drain() {
            press(p, false);
        }
        for b in std::mem::take(&mut self.held_buttons) {
            self.button(b, false);
            self.held_buttons.clear();
        }
    }
}
