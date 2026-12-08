//! Reading the local mouse/keyboard (server) and playing remote input back (client).

use crate::proto::ScreenRect;

#[cfg(test)]
pub mod mock;
#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod x11;
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod windows;

#[derive(Debug, Clone, Copy)]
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
}

pub type EventSink = Box<dyn Fn(InputEvent) + Send + 'static>;

pub trait Capture: Send {
    fn screen(&self) -> ScreenRect;
    /// Take over the mouse and keyboard: from now on input goes to another computer.
    fn enter_remote(&mut self);
    /// Give the mouse and keyboard back and put the pointer at (x, y).
    fn leave_remote(&mut self, x: i32, y: i32);
    fn stop(&mut self);
}

pub trait Injector: Send {
    fn screen(&mut self) -> ScreenRect;
    fn mouse_move(&mut self, x: i32, y: i32);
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
        x11::start_capture(sink)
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
        x11::new_injector()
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

/// Explain why sharing may not work on this desktop (e.g. a Wayland session on Linux).
pub fn environment_warning() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var("XDG_SESSION_TYPE").map(|v| v == "wayland").unwrap_or(false);
        if wayland {
            return Some(
                "This desktop is running Wayland. Mouse and keyboard sharing needs an Xorg session: \
                 log out, click the gear icon on the login screen and pick \"Ubuntu on Xorg\"."
                    .into(),
            );
        }
        if std::env::var_os("DISPLAY").is_none() {
            return Some("No X display found, so the mouse and keyboard can't be shared.".into());
        }
    }
    None
}
