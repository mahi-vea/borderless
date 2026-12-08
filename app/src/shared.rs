//! State shared between the background service threads and the window.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub time: String,
    pub level: Level,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RunState {
    Stopped,
    Starting,
    /// Server waiting / client trying to connect.
    Waiting,
    Connected,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    Outgoing,
    Incoming,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TransferStatus {
    Active,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Transfer {
    pub key: u64,
    pub name: String,
    pub peer: String,
    pub direction: Direction,
    pub size: u64,
    pub done: u64,
    pub status: TransferStatus,
    pub detail: String,
    pub started: Instant,
    pub saved_to: Option<std::path::PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PairRole {
    /// Server side: a new computer wants to use this computer's mouse and keyboard.
    NewClient,
    /// Client side: a server wants to control this computer.
    NewServer,
}

/// A connection waiting for the person to approve it.
#[derive(Clone, Debug)]
pub struct PairRequest {
    pub id: u64,
    pub role: PairRole,
    pub name: String,
    pub address: String,
    pub code: String,
    pub fingerprint: String,
}

/// Changes the running service wants saved into the settings.
#[derive(Clone, Debug)]
pub enum Update {
    Layout(crate::config::Layout),
    TrustClient(crate::config::TrustedPeer),
    TrustServer(crate::config::TrustedPeer),
}

#[derive(Default)]
pub struct Inner {
    pub pairing: Vec<PairRequest>,
    pub updates: Vec<Update>,
    pub log: VecDeque<LogLine>,
    pub state: Option<RunState>,
    pub status_text: String,
    /// Names of the screens currently connected (server: clients; client: the server).
    pub peers: Vec<String>,
    /// Screen the shared mouse is currently on (server only).
    pub active_screen: Option<String>,
    pub transfers: Vec<Transfer>,
    pub next_key: u64,
    /// Transfers the person asked to cancel.
    pub cancel: std::collections::HashSet<u64>,
}

#[derive(Clone)]
pub struct Shared {
    pub inner: Arc<Mutex<Inner>>,
    pub ctx: Arc<Mutex<Option<eframe::egui::Context>>>,
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

impl Shared {
    pub fn new() -> Self {
        let s = Self { inner: Arc::new(Mutex::new(Inner::default())), ctx: Arc::new(Mutex::new(None)) };
        s.set_state(RunState::Stopped, "Not running");
        s
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn repaint(&self) {
        if let Some(ctx) = self.ctx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            ctx.request_repaint();
        }
    }

    pub fn log(&self, level: Level, text: impl Into<String>) {
        let text = text.into();
        let line = LogLine { time: clock_string(), level, text };
        eprintln!("[{}] {:?}: {}", line.time, line.level, line.text);
        {
            let mut g = self.lock();
            g.log.push_back(line);
            while g.log.len() > 2000 {
                g.log.pop_front();
            }
        }
        self.repaint();
    }
    pub fn info(&self, t: impl Into<String>) {
        self.log(Level::Info, t)
    }
    pub fn warn(&self, t: impl Into<String>) {
        self.log(Level::Warn, t)
    }
    pub fn error(&self, t: impl Into<String>) {
        self.log(Level::Error, t)
    }

    pub fn set_state(&self, state: RunState, text: impl Into<String>) {
        {
            let mut g = self.lock();
            g.state = Some(state);
            g.status_text = text.into();
            if state == RunState::Stopped {
                g.peers.clear();
                g.pairing.clear();
                g.active_screen = None;
            }
        }
        self.repaint();
    }

    #[allow(dead_code)]
    pub fn state(&self) -> RunState {
        self.lock().state.unwrap_or(RunState::Stopped)
    }

    pub fn push_update(&self, u: Update) {
        self.lock().updates.push(u);
        self.repaint();
    }

    pub fn add_pairing(&self, r: PairRequest) {
        {
            let mut g = self.lock();
            g.pairing.retain(|p| p.id != r.id);
            g.pairing.push(r);
        }
        self.repaint();
    }

    pub fn remove_pairing(&self, id: u64) {
        self.lock().pairing.retain(|p| p.id != id);
        self.repaint();
    }

    pub fn set_peers(&self, peers: Vec<String>) {
        self.lock().peers = peers;
        self.repaint();
    }

    pub fn set_active_screen(&self, name: Option<String>) {
        self.lock().active_screen = name;
        self.repaint();
    }

    pub fn new_transfer(&self, name: &str, peer: &str, direction: Direction, size: u64) -> u64 {
        let mut g = self.lock();
        g.next_key += 1;
        let key = g.next_key;
        g.transfers.push(Transfer {
            key,
            name: name.to_string(),
            peer: peer.to_string(),
            direction,
            size,
            done: 0,
            status: TransferStatus::Active,
            detail: String::new(),
            started: Instant::now(),
            saved_to: None,
        });
        drop(g);
        self.repaint();
        key
    }

    pub fn update_transfer(&self, key: u64, f: impl FnOnce(&mut Transfer)) {
        let mut g = self.lock();
        if let Some(t) = g.transfers.iter_mut().find(|t| t.key == key) {
            f(t);
        }
        drop(g);
        self.repaint();
    }
}

fn clock_string() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let offset = local_offset_secs();
    let t = (secs as i64 + offset).rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60)
}

/// Best-effort local time offset without extra dependencies.
fn local_offset_secs() -> i64 {
    use std::sync::OnceLock;
    static OFF: OnceLock<i64> = OnceLock::new();
    *OFF.get_or_init(|| {
        #[cfg(unix)]
        {
            if let Ok(out) = std::process::Command::new("date").arg("+%z").output() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if s.len() == 5 {
                    let sign = if s.starts_with('-') { -1 } else { 1 };
                    let h: i64 = s[1..3].parse().unwrap_or(0);
                    let m: i64 = s[3..5].parse().unwrap_or(0);
                    return sign * (h * 3600 + m * 60);
                }
            }
            0
        }
        #[cfg(windows)]
        {
            platform_tz_offset()
        }
        #[cfg(not(any(unix, windows)))]
        {
            0
        }
    })
}

#[cfg(windows)]
fn platform_tz_offset() -> i64 {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    unsafe {
        let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
        let r = GetTimeZoneInformation(&mut tz);
        let mut bias = tz.Bias;
        if r == 2 {
            bias += tz.DaylightBias;
        }
        -(bias as i64) * 60
    }
}

pub fn human_size(n: u64) -> String {
    let n = n as f64;
    if n < 1024.0 {
        format!("{} B", n as u64)
    } else if n < 1024.0 * 1024.0 {
        format!("{:.1} KB", n / 1024.0)
    } else if n < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", n / 1024.0 / 1024.0)
    } else {
        format!("{:.2} GB", n / 1024.0 / 1024.0 / 1024.0)
    }
}
