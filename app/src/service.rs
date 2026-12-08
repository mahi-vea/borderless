//! A running server or client, as seen from the window.

use crate::config::{Mode, Settings};
use crate::shared::{RunState, Shared};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub enum Cmd {
    SendFiles { to: String, paths: Vec<PathBuf> },
    /// The person's answer to a pairing request.
    Pair { id: u64, allow: bool },
    Stop,
}

pub struct Service {
    send: Box<dyn Fn(Cmd) + Send>,
    stop: Arc<AtomicBool>,
    #[allow(dead_code)]
    pub mode: Mode,
}

impl Service {
    pub fn start(settings: &Settings, shared: &Shared) -> Option<Service> {
        if let Some(w) = crate::platform::environment_warning() {
            shared.warn(w);
        }
        let identity = match crate::secure::Identity::load_or_create() {
            Ok(i) => Arc::new(i),
            Err(e) => {
                shared.error(format!("Couldn't create this computer's security key: {e}"));
                return None;
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        shared.set_state(RunState::Starting, "Starting…");
        let send = match settings.mode {
            Mode::Server => crate::server::start(settings.clone(), shared.clone(), stop.clone(), identity),
            Mode::Client => crate::client::start(settings.clone(), shared.clone(), stop.clone(), identity),
        };
        match send {
            Ok(send) => Some(Service { send, stop, mode: settings.mode }),
            Err(e) => {
                shared.error(e);
                shared.set_state(RunState::Stopped, "Not running");
                None
            }
        }
    }

    pub fn send(&self, cmd: Cmd) {
        (self.send)(cmd);
    }

    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        (self.send)(Cmd::Stop);
    }
}
