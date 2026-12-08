//! Watches the local clipboard and sets it when another computer shares text.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::Duration;

const MAX_TEXT: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct ClipHandle {
    tx: Sender<String>,
}

impl ClipHandle {
    pub fn set(&self, text: String) {
        let _ = self.tx.send(text);
    }
}

/// `on_change` is called (on the clipboard thread) when the person copies new text here.
pub fn start(on_change: impl Fn(String) + Send + 'static, stop: Arc<AtomicBool>) -> Option<ClipHandle> {
    let (tx, rx) = mpsc::channel::<String>();
    let (ready_tx, ready_rx) = mpsc::channel::<bool>();
    std::thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || {
            let mut cb = match arboard::Clipboard::new() {
                Ok(c) => c,
                Err(_) => {
                    let _ = ready_tx.send(false);
                    return;
                }
            };
            let _ = ready_tx.send(true);
            let mut last: Option<String> = cb.get_text().ok();
            while !stop.load(Ordering::SeqCst) {
                match rx.recv_timeout(Duration::from_millis(400)) {
                    Ok(text) => {
                        if last.as_deref() != Some(text.as_str()) {
                            let _ = cb.set_text(text.clone());
                            last = Some(text);
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if let Ok(t) = cb.get_text() {
                    if last.as_deref() != Some(t.as_str()) {
                        last = Some(t.clone());
                        if !t.is_empty() && t.len() <= MAX_TEXT {
                            on_change(t);
                        }
                    }
                }
            }
        })
        .ok()?;
    if ready_rx.recv_timeout(Duration::from_secs(3)).unwrap_or(false) {
        Some(ClipHandle { tx })
    } else {
        None
    }
}
