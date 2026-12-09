//! Saved settings and the server's screen layout.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const GRID_COLS: usize = 5;
pub const GRID_ROWS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Server,
    Client,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    /// Row-major grid of screen names.
    pub cells: Vec<Option<String>>,
}

impl Default for Layout {
    fn default() -> Self {
        Self { cells: vec![None; GRID_COLS * GRID_ROWS] }
    }
}

impl Layout {
    pub fn with_server(name: &str) -> Self {
        let mut l = Self::default();
        l.cells[GRID_ROWS / 2 * GRID_COLS + GRID_COLS / 2] = Some(name.to_string());
        l
    }

    pub fn fix_size(&mut self) {
        self.cells.resize(GRID_COLS * GRID_ROWS, None);
    }

    pub fn get(&self, col: usize, row: usize) -> Option<&String> {
        self.cells.get(row * GRID_COLS + col).and_then(|c| c.as_ref())
    }

    pub fn position_of(&self, name: &str) -> Option<(usize, usize)> {
        self.cells
            .iter()
            .position(|c| c.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)))
            .map(|i| (i % GRID_COLS, i / GRID_COLS))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.position_of(name).is_some()
    }

    pub fn neighbor(&self, name: &str, side: Side) -> Option<String> {
        let (c, r) = self.position_of(name)?;
        let (c, r) = (c as i32, r as i32);
        let (nc, nr) = match side {
            Side::Left => (c - 1, r),
            Side::Right => (c + 1, r),
            Side::Top => (c, r - 1),
            Side::Bottom => (c, r + 1),
        };
        if nc < 0 || nr < 0 || nc >= GRID_COLS as i32 || nr >= GRID_ROWS as i32 {
            return None;
        }
        self.get(nc as usize, nr as usize).cloned()
    }

    pub fn screen_count(&self) -> usize {
        self.cells.iter().filter(|c| c.is_some()).count()
    }

    /// Put a new screen next to `anchor` (right, left, below, above, then anywhere free).
    pub fn auto_place(&mut self, name: &str, anchor: &str) -> bool {
        if self.contains(name) {
            return true;
        }
        if let Some((c, r)) = self.position_of(anchor) {
            let tries = [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)];
            for (dc, dr) in tries {
                let (nc, nr) = (c as i32 + dc, r as i32 + dr);
                if nc >= 0 && nr >= 0 && (nc as usize) < GRID_COLS && (nr as usize) < GRID_ROWS {
                    let idx = nr as usize * GRID_COLS + nc as usize;
                    if self.cells[idx].is_none() {
                        self.cells[idx] = Some(name.to_string());
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn rename(&mut self, old: &str, new: &str) {
        for c in self.cells.iter_mut().flatten() {
            if c.eq_ignore_ascii_case(old) {
                *c = new.to_string();
            }
        }
    }
}

/// A computer the person has approved, identified by its certificate fingerprint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub name: String,
    pub fingerprint: String,
}

pub const CONFIG_VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 0 for files written before versions were recorded.
    #[serde(default)]
    pub config_version: u32,
    pub mode: Mode,
    pub screen_name: String,
    pub server_address: String,
    pub auto_config: bool,
    pub port: u16,
    pub layout: Layout,
    pub clipboard_sharing: bool,
    pub file_receiving: bool,
    pub receive_folder: PathBuf,
    pub open_folder_when_received: bool,
    pub switch_delay_enabled: bool,
    pub switch_delay_ms: u64,
    pub switch_double_tap: bool,
    pub double_tap_ms: u64,
    pub start_on_launch: bool,
    pub dark_mode: bool,
    /// Closing the window keeps sharing running, with an icon by the clock.
    pub run_in_background: bool,
    /// Start (hidden, sharing) when the person logs in.
    pub start_at_login: bool,
    /// Show the icon by the clock (open / pause sharing / quit).
    pub show_tray_icon: bool,
    /// Server side: computers allowed to connect.
    pub trusted_clients: Vec<TrustedPeer>,
    /// Client side: servers this computer agreed to be controlled by.
    pub trusted_servers: Vec<TrustedPeer>,
}

pub fn default_screen_name() -> String {
    hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .map(|h| h.split('.').next().unwrap_or("").to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "my-computer".to_string())
}

pub fn default_receive_folder() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Borderless")
}

impl Default for Settings {
    fn default() -> Self {
        let name = default_screen_name();
        Self {
            mode: Mode::Server,
            layout: Layout::with_server(&name),
            screen_name: name,
            server_address: String::new(),
            auto_config: true,
            port: crate::proto::DEFAULT_PORT,
            clipboard_sharing: true,
            file_receiving: true,
            receive_folder: default_receive_folder(),
            open_folder_when_received: false,
            switch_delay_enabled: false,
            switch_delay_ms: 250,
            switch_double_tap: false,
            double_tap_ms: 250,
            start_on_launch: false,
            dark_mode: false,
            run_in_background: true,
            start_at_login: false,
            show_tray_icon: true,
            trusted_clients: Vec::new(),
            trusted_servers: Vec::new(),
            config_version: CONFIG_VERSION,
        }
    }
}

fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("borderless").join("settings.json"))
}

impl Settings {
    pub fn trusts_client(&self, fp: &str) -> Option<&TrustedPeer> {
        self.trusted_clients.iter().find(|t| t.fingerprint == fp)
    }

    pub fn load() -> Self {
        let mut s: Settings = config_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        s.layout.fix_size();
        if s.screen_name.trim().is_empty() {
            s.screen_name = default_screen_name();
        }
        if !s.layout.contains(&s.screen_name) {
            if s.layout.screen_count() == 0 {
                s.layout = Layout::with_server(&s.screen_name);
            } else if let Some(free) = s.layout.cells.iter().position(|c| c.is_none()) {
                s.layout.cells[free] = Some(s.screen_name.clone());
            }
        }
        // Older versions used 24800, which clashes with the original sharing tools.
        if s.port == 0 || (s.config_version < 2 && s.port == 24800) {
            s.port = crate::proto::DEFAULT_PORT;
        }
        s.config_version = CONFIG_VERSION;
        s
    }

    pub fn save(&self) -> Result<(), String> {
        let p = config_path().ok_or("no settings folder on this computer")?;
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::secure::write_private(&p, text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn neighbors() {
        let mut l = Layout::with_server("a");
        assert!(l.auto_place("b", "a"));
        assert!(l.auto_place("c", "a"));
        assert_eq!(l.neighbor("a", Side::Right).as_deref(), Some("b"));
        assert_eq!(l.neighbor("a", Side::Left).as_deref(), Some("c"));
        assert_eq!(l.neighbor("b", Side::Left).as_deref(), Some("a"));
        assert_eq!(l.neighbor("a", Side::Top), None);
    }
}
