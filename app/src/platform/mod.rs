//! Reading the local mouse/keyboard (server) and playing remote input back (client).

use crate::config::Side;
use crate::proto::ScreenRect;

#[cfg(test)]
pub mod mock;
#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod wayland;
#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod x11;
#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod xkb;
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod windows;

#[derive(Debug, Clone)]
pub enum InputEvent {
    /// Where the local pointer is (only while the mouse is on this computer).
    LocalPos(i32, i32),
    /// Pointer movement while the mouse is on another computer.
    RelMove(i32, i32),
    Button(u8, bool),
    Wheel(i32, i32),
    Key(u32, bool),
    /// The keyboard/mouse couldn't be taken over (another program holds them).
    #[allow(dead_code)]
    GrabFailed,
    /// The desktop took the mouse and keyboard back by itself (e.g. the screen locked).
    #[allow(dead_code)]
    Returned,
    /// Watching the mouse and keyboard stopped working; the text says why.
    #[allow(dead_code)]
    Unavailable(String),
}

pub type EventSink = Box<dyn Fn(InputEvent) + Send + 'static>;

pub trait Capture: Send {
    fn screen(&self) -> ScreenRect;
    /// Take over the mouse and keyboard: from now on input goes to another computer.
    fn enter_remote(&mut self);
    /// Give the mouse and keyboard back and put the pointer at (x, y).
    fn leave_remote(&mut self, x: i32, y: i32);
    /// The screen edges that currently lead to another computer. Only some systems need this
    /// (Wayland, where the desktop must be told which edges to watch).
    fn set_edges(&mut self, _sides: &[Side]) {}
    fn stop(&mut self);
}

pub trait Injector: Send {
    fn screen(&mut self) -> ScreenRect;
    fn mouse_move(&mut self, x: i32, y: i32);
    /// Move the pointer by (dx, dy) as a real mouse would, so edge gestures (pressure to reveal
    /// a dock, hot corners) see it. Used only while pinned against a screen edge.
    fn mouse_push(&mut self, _dx: i32, _dy: i32) {}
    fn button(&mut self, button: u8, down: bool);
    fn wheel(&mut self, dx: i32, dy: i32);
    fn key(&mut self, keysym: u32, down: bool);
    /// Let go of every key and button this computer is holding down for the remote user.
    fn release_all(&mut self);
}

pub fn start_capture(sink: EventSink) -> Result<Box<dyn Capture>, String> {
    #[cfg(test)]
    {
        mock::start_capture(sink)
    }
    #[cfg(all(not(test), target_os = "linux"))]
    {
        if linux_uses_wayland() {
            wayland::start_capture(sink)
        } else {
            x11::start_capture(sink)
        }
    }
    #[cfg(all(not(test), windows))]
    {
        windows::start_capture(sink)
    }
    #[cfg(all(not(test), not(any(target_os = "linux", windows))))]
    {
        let _ = sink;
        Err("sharing the mouse is not supported on this system".into())
    }
}

pub fn new_injector() -> Result<Box<dyn Injector>, String> {
    #[cfg(test)]
    {
        mock::new_injector()
    }
    #[cfg(all(not(test), target_os = "linux"))]
    {
        if linux_uses_wayland() {
            wayland::new_injector()
        } else {
            x11::new_injector()
        }
    }
    #[cfg(all(not(test), windows))]
    {
        windows::new_injector()
    }
    #[cfg(all(not(test), not(any(target_os = "linux", windows))))]
    {
        Err("controlling this computer is not supported on this system".into())
    }
}

/// Whether to use the Wayland backend. `BORDERLESS_INPUT=x11` or `=wayland` overrides the guess.
/// Decided once, at start-up (the window may later be moved to Xwayland, see `main`).
#[cfg(target_os = "linux")]
pub fn linux_uses_wayland() -> bool {
    static DECIDED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DECIDED.get_or_init(decide_wayland)
}

#[cfg(target_os = "linux")]
fn decide_wayland() -> bool {
    match std::env::var("BORDERLESS_INPUT").as_deref() {
        Ok("x11") => return false,
        Ok("wayland") => return true,
        _ => {}
    }
    let session_wayland = std::env::var("XDG_SESSION_TYPE").map(|v| v == "wayland").unwrap_or(false);
    session_wayland || (std::env::var_os("WAYLAND_DISPLAY").is_some() && std::env::var_os("DISPLAY").is_none())
}

/// Explain why sharing may not work on this desktop.
pub fn environment_warning() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        if linux_uses_wayland() {
            return None;
        }
        if std::env::var_os("DISPLAY").is_none() {
            return Some("No X display found, so the mouse and keyboard can't be shared.".into());
        }
    }
    None
}
