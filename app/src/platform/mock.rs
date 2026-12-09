//! Stand-in mouse/keyboard used by the automated tests, so they never touch the real desktop.

use super::{Capture, EventSink, InputEvent, Injector};
use crate::proto::ScreenRect;
use std::sync::Mutex;

pub static SINK: Mutex<Option<EventSink>> = Mutex::new(None);
pub static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn emit(ev: InputEvent) {
    if let Some(s) = SINK.lock().unwrap().as_ref() {
        s(ev);
    }
}

fn log(s: String) {
    LOG.lock().unwrap().push(s);
}

struct MockCapture;
impl Capture for MockCapture {
    fn screen(&self) -> ScreenRect {
        ScreenRect { x: 0, y: 0, w: 1920, h: 1080 }
    }
    fn enter_remote(&mut self) {
        log("capture enter".into());
    }
    fn leave_remote(&mut self, x: i32, y: i32) {
        log(format!("capture leave {x} {y}"));
    }
    fn stop(&mut self) {}
}

struct MockInjector;
impl Injector for MockInjector {
    fn screen(&mut self) -> ScreenRect {
        ScreenRect { x: 0, y: 0, w: 1280, h: 720 }
    }
    fn mouse_move(&mut self, x: i32, y: i32) {
        log(format!("move {x} {y}"));
    }
    fn mouse_push(&mut self, dx: i32, dy: i32) {
        log(format!("push {dx} {dy}"));
    }
    fn button(&mut self, b: u8, down: bool) {
        log(format!("button {b} {down}"));
    }
    fn wheel(&mut self, dx: i32, dy: i32) {
        log(format!("wheel {dx} {dy}"));
    }
    fn key(&mut self, ks: u32, down: bool) {
        log(format!("key {ks:#x} {down}"));
    }
    fn release_all(&mut self) {
        log("release_all".into());
    }
}

pub fn start_capture(sink: EventSink) -> Result<Box<dyn Capture>, String> {
    *SINK.lock().unwrap() = Some(sink);
    Ok(Box::new(MockCapture))
}

pub fn new_injector() -> Result<Box<dyn Injector>, String> {
    Ok(Box::new(MockInjector))
}
