//! The window.

use crate::config::{Layout, Mode, Settings, GRID_COLS, GRID_ROWS};
use crate::service::{Cmd, Service};
use crate::shared::{human_size, Direction, Level, PairRole, RunState, Shared, TransferStatus, Update};
use crate::tray::{Tray, TrayCmd};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout as ULayout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Vec2,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

static UPDATE_RESULT: std::sync::LazyLock<Mutex<Option<UpdateState>>> =
    std::sync::LazyLock::new(|| Mutex::new(None));

const ACCENT: Color32 = Color32::from_rgb(0x2f, 0x6f, 0xd6);
const OK_GREEN: Color32 = Color32::from_rgb(0x2e, 0x9e, 0x4f);
const WARN_AMBER: Color32 = Color32::from_rgb(0xd0, 0x8a, 0x10);
const ERR_RED: Color32 = Color32::from_rgb(0xc8, 0x3a, 0x3a);

#[derive(Clone, Copy, PartialEq)]
enum ConfigTab {
    Screens,
    Advanced,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum DragSrc {
    Cell(usize),
    New,
}

struct ServerDialog {
    layout: Layout,
    tab: ConfigTab,
    switch_delay_enabled: bool,
    switch_delay_ms: u64,
    switch_double_tap: bool,
    double_tap_ms: u64,
    clipboard_sharing: bool,
    drag: Option<DragSrc>,
    renaming: Option<(usize, String)>,
    note: String,
}

enum Picked {
    Files(Vec<PathBuf>),
    Folder(PathBuf),
    ReceiveFolder(PathBuf),
}

/// Keep the changes the running service asked for (new layout, newly paired computers).
fn apply_updates(settings: &mut Settings, shared: &Shared) {
    let updates: Vec<Update> = std::mem::take(&mut shared.lock().updates);
    if updates.is_empty() {
        return;
    }
    for u in updates {
        match u {
            Update::Layout(l) => settings.layout = l,
            Update::TrustClient(p) => {
                settings.trusted_clients.retain(|t| t.fingerprint != p.fingerprint);
                settings.trusted_clients.push(p);
            }
            Update::TrustServer(p) => {
                settings.trusted_servers.retain(|t| t.fingerprint != p.fingerprint);
                settings.trusted_servers.push(p);
            }
        }
    }
    if let Err(e) = settings.save() {
        shared.warn(format!("Couldn't save settings: {e}"));
    }
}

/// The icon by the clock, if the person wants it.
fn make_tray(shared: &Shared, tray_tx: &std::sync::mpsc::Sender<TrayCmd>, running: bool) -> Option<Tray> {
    let wake = shared.clone();
    match crate::tray::start(tray_tx.clone(), move || wake.repaint(), running) {
        Ok(t) => Some(t),
        Err(e) => {
            eprintln!("tray unavailable: {e}");
            None
        }
    }
}

/// Listen for later copies of the app, offer the icon by the clock, and keep the login entry
/// pointing at this program. Shared by the windowed and the background start.
fn start_helpers(settings: &mut Settings, shared: &Shared, tray_tx: &std::sync::mpsc::Sender<TrayCmd>) -> Option<Tray> {
    // A second copy of the app asks this one to show itself.
    let tx = std::sync::Mutex::new(tray_tx.clone());
    let wake = shared.clone();
    crate::instance::listen(move || {
        if let Ok(t) = tx.lock() {
            let _ = t.send(TrayCmd::Show);
        }
        wake.repaint();
    });
    let tray = if settings.show_tray_icon { make_tray(shared, tray_tx, false) } else { None };
    // Keep the login entry pointing at this copy of the app (it may have been moved).
    if settings.start_at_login {
        if let Err(e) = crate::autostart::set_enabled(true) {
            shared.warn(format!("Couldn't update the start-up entry: {e}"));
        }
    } else {
        settings.start_at_login = crate::autostart::is_enabled();
    }
    tray
}

/// Sharing that runs with no window at all (started with --background). The window is only
/// created when it's wanted, so nothing shows on screen or in the dock until then.
pub struct Background {
    settings: Settings,
    shared: Shared,
    service: Option<Service>,
    tray: Option<Tray>,
    tray_tx: std::sync::mpsc::Sender<TrayCmd>,
    tray_rx: std::sync::mpsc::Receiver<TrayCmd>,
}

impl Background {
    /// Start sharing and wait. Returns the running state when the window should open (opened
    /// again from the app menu, the icon by the clock, or a computer waiting to be paired),
    /// or None when the person quits from the icon.
    pub fn run() -> Option<Background> {
        let mut settings = Settings::load();
        let shared = Shared::new();
        shared.info("Started in the background.");
        if let Some(w) = crate::platform::environment_warning() {
            shared.warn(w);
        }
        let (tray_tx, tray_rx) = std::sync::mpsc::channel::<TrayCmd>();
        let tray = start_helpers(&mut settings, &shared, &tray_tx);
        if let Err(e) = settings.save() {
            shared.warn(format!("Couldn't save settings: {e}"));
        }
        let mut service = Service::start(&settings, &shared);
        if let Some(t) = &tray {
            t.set_running(service.is_some());
        }
        loop {
            match tray_rx.recv_timeout(std::time::Duration::from_millis(250)) {
                Ok(TrayCmd::Show) => break,
                Ok(TrayCmd::ToggleSharing) => {
                    if let Some(s) = service.take() {
                        s.stop();
                    } else {
                        service = Service::start(&settings, &shared);
                    }
                    if let Some(t) = &tray {
                        t.set_running(service.is_some());
                    }
                }
                Ok(TrayCmd::Quit) => {
                    if let Some(s) = service.take() {
                        s.stop();
                    }
                    return None;
                }
                Err(_) => {}
            }
            apply_updates(&mut settings, &shared);
            // A pairing request needs the person.
            if !shared.lock().pairing.is_empty() {
                break;
            }
        }
        Some(Background { settings, shared, service, tray, tray_tx, tray_rx })
    }
}

enum UpdateState {
    NotChecked,
    Checking,
    UpToDate,
    Available(crate::updater::Release),
    Downloading,
    Done(Result<(), String>),
}

pub struct App {
    settings: Settings,
    shared: Shared,
    service: Option<Service>,
    send_target: String,
    tray: Option<Tray>,
    tray_tx: std::sync::mpsc::Sender<TrayCmd>,
    tray_rx: std::sync::mpsc::Receiver<TrayCmd>,
    quitting: bool,
    hidden: bool,
    told_background: bool,
    tray_shows_running: bool,
    my_id: Option<String>,
    server_dialog: Option<ServerDialog>,
    settings_dialog: Option<Settings>,
    about_open: bool,
    update_state: UpdateState,
    picked: Arc<Mutex<Option<Picked>>>,
    picking: Arc<AtomicBool>,
    addresses: Vec<String>,
    addresses_at: f64,
    dirty: bool,
    screenshot: Option<PathBuf>,
    frame_count: u64,
    shot_requested: bool,
    shot_done: Arc<AtomicBool>,
    /// Width before the window grew to fit a dialog, to go back to afterwards.
    base_width: f32,
    grown_for_dialog: bool,
    fit: FitState,
}

/// What `fit_window` remembers between frames.
#[derive(Default)]
struct FitState {
    /// Window size last frame.
    last_size: Vec2,
    /// Content height the window was last fitted to.
    last_content: f32,
    /// Size of the open dialog last fitted to.
    last_dialog: Option<Vec2>,
    /// Size we asked for and haven't seen yet.
    asked: Option<Vec2>,
    /// When the person last resized the window by hand.
    dragged_at: f64,
}

impl App {
    /// `background`: true to start sharing with the window hidden; `adopted`: sharing that was
    /// already running without a window (see [`Background`]), now getting its window.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        screenshot: Option<PathBuf>,
        background: bool,
        adopted: Option<Background>,
    ) -> Self {
        let was_running = adopted.is_some();
        let (settings, shared, service, tray, tray_tx, tray_rx) = match adopted {
            Some(b) => (b.settings, b.shared, b.service, b.tray, b.tray_tx, b.tray_rx),
            None => {
                let mut settings = Settings::load();
                let shared = Shared::new();
                shared.info("Ready. Choose Server or Client, then press Start.");
                if let Some(w) = crate::platform::environment_warning() {
                    shared.warn(w);
                }
                let (tray_tx, tray_rx) = std::sync::mpsc::channel::<TrayCmd>();
                let tray = if screenshot.is_none() { start_helpers(&mut settings, &shared, &tray_tx) } else { None };
                (settings, shared, None, tray, tray_tx, tray_rx)
            }
        };
        apply_style(&cc.egui_ctx, settings.dark_mode);
        *shared.ctx.lock().unwrap_or_else(|e| e.into_inner()) = Some(cc.egui_ctx.clone());
        let my_id = crate::secure::Identity::load_existing().map(|i| crate::secure::short_id(&i.fingerprint));
        let mut app = Self {
            settings,
            shared,
            service,
            send_target: String::new(),
            tray,
            tray_tx,
            tray_rx,
            quitting: false,
            hidden: background,
            told_background: false,
            tray_shows_running: was_running,
            my_id,
            server_dialog: None,
            settings_dialog: None,
            about_open: false,
            update_state: UpdateState::NotChecked,
            picked: Arc::new(Mutex::new(None)),
            picking: Arc::new(AtomicBool::new(false)),
            addresses: crate::net::local_addresses(),
            addresses_at: 0.0,
            dirty: false,
            screenshot,
            frame_count: 0,
            shot_requested: false,
            shot_done: Arc::new(AtomicBool::new(false)),
            base_width: 380.0,
            grown_for_dialog: false,
            fit: FitState { dragged_at: f64::NEG_INFINITY, ..Default::default() },
        };
        // For checking dialogs in pictures: BORDERLESS_OPEN=configure|settings|about
        match std::env::var("BORDERLESS_OPEN").as_deref() {
            Ok("configure") => app.open_server_dialog(),
            Ok("settings") => app.settings_dialog = Some(app.settings.clone()),
            Ok("about") => app.about_open = true,
            Ok("pairing") => app.shared.add_pairing(crate::shared::PairRequest {
                id: 0,
                role: PairRole::NewClient,
                name: "office-laptop".into(),
                address: "192.168.1.42".into(),
                code: "482 913".into(),
                fingerprint: String::new(),
            }),
            _ => {}
        }
        if !was_running && (app.settings.start_on_launch || background) && app.screenshot.is_none() {
            app.start();
        }
        app
    }

    fn running(&self) -> bool {
        self.service.is_some()
    }

    fn start(&mut self) {
        if self.service.is_some() {
            return;
        }
        if let Err(e) = self.settings.save() {
            self.shared.warn(format!("Couldn't save settings: {e}"));
        }
        self.dirty = false;
        self.service = Service::start(&self.settings, &self.shared);
        if self.my_id.is_none() {
            self.my_id = crate::secure::Identity::load_existing().map(|i| crate::secure::short_id(&i.fingerprint));
        }
    }

    fn stop(&mut self) {
        if let Some(s) = self.service.take() {
            s.stop();
        }
    }

    fn restart_if_running(&mut self) {
        if self.running() {
            self.stop();
            // Give the old listener a moment to release the port.
            std::thread::sleep(std::time::Duration::from_millis(150));
            self.start();
        } else if let Err(e) = self.settings.save() {
            self.shared.warn(format!("Couldn't save settings: {e}"));
        }
        self.dirty = false;
    }

    fn send_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let peers = self.shared.lock().peers.clone();
        let Some(svc) = &self.service else {
            self.shared.warn("Start sharing and connect to another computer first, then send files.");
            return;
        };
        if peers.is_empty() {
            self.shared.warn("No other computer is connected yet, so there is nowhere to send files.");
            return;
        }
        let to = if peers.contains(&self.send_target) { self.send_target.clone() } else { peers[0].clone() };
        svc.send(Cmd::SendFiles { to, paths });
    }

    fn pick(&self, kind: u8) {
        if self.picking.swap(true, Ordering::SeqCst) {
            return;
        }
        let out = self.picked.clone();
        let busy = self.picking.clone();
        let start_dir = self.settings.receive_folder.clone();
        std::thread::spawn(move || {
            let res = match kind {
                0 => rfd::FileDialog::new().set_title("Choose files to send").pick_files().map(Picked::Files),
                1 => rfd::FileDialog::new().set_title("Choose a folder to send").pick_folder().map(Picked::Folder),
                _ => rfd::FileDialog::new()
                    .set_title("Where should received files go?")
                    .set_directory(start_dir)
                    .pick_folder()
                    .map(Picked::ReceiveFolder),
            };
            *out.lock().unwrap() = res;
            busy.store(false, Ordering::SeqCst);
        });
    }

    // ------------------------------------------------------------------ panels

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button(if self.running() { "Stop" } else { "Start" }).clicked() {
                    if self.running() {
                        self.stop()
                    } else {
                        self.start()
                    }
                }
                if ui.button("Send files…").clicked() {
                    self.pick(0);
                }
                if ui.button("Open received files folder").clicked() {
                    crate::files::open_in_file_manager(&self.settings.receive_folder);
                }
                ui.separator();
                if ui.button("Save settings").clicked() {
                    match self.settings.save() {
                        Ok(()) => self.shared.info("Settings saved"),
                        Err(e) => self.shared.error(format!("Couldn't save settings: {e}")),
                    }
                }
                if ui.button("Quit").clicked() {
                    self.quitting = true;
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui.button("Settings…").clicked() {
                    self.settings_dialog = Some(self.settings.clone());
                }
                if ui.button("Configure Server…").clicked() {
                    self.open_server_dialog();
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("About Borderless").clicked() {
                    self.about_open = true;
                }
            });
        });
    }

    fn open_server_dialog(&mut self) {
        let s = &self.settings;
        self.server_dialog = Some(ServerDialog {
            layout: s.layout.clone(),
            tab: ConfigTab::Screens,
            switch_delay_enabled: s.switch_delay_enabled,
            switch_delay_ms: s.switch_delay_ms,
            switch_double_tap: s.switch_double_tap,
            double_tap_ms: s.double_tap_ms,
            clipboard_sharing: s.clipboard_sharing,
            drag: None,
            renaming: None,
            note: String::new(),
        });
    }

    // ------------------------------------------------------------------ main window

    /// Always visible: whether sharing runs, who is connected, where the mouse is, Start/Stop,
    /// and (when a computer is connected) sending files. Kept to as few lines as possible.
    fn status_card(&mut self, ui: &mut egui::Ui) {
        let (state, text, active, peers) = {
            let g = self.shared.lock();
            (g.state.unwrap_or(RunState::Stopped), g.status_text.clone(), g.active_screen.clone(), g.peers.clone())
        };
        if !peers.contains(&self.send_target) {
            self.send_target = peers.first().cloned().unwrap_or_default();
        }
        group(ui, state == RunState::Connected, |ui| {
            // Line 1: state, who this is, Start/Stop.
            ui.horizontal(|ui| {
                let color = match state {
                    RunState::Stopped => Color32::GRAY,
                    RunState::Starting | RunState::Waiting => WARN_AMBER,
                    RunState::Connected => OK_GREEN,
                };
                let (r, dot) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 5.0, color);
                let tip = if state == RunState::Connected { format!("{text}\nEncrypted; only paired computers can connect.") } else { text.clone() };
                dot.on_hover_text(tip);
                let role = match self.settings.mode {
                    Mode::Server => "Server",
                    Mode::Client => "Client",
                };
                ui.label(RichText::new(format!("{role} · {}", self.settings.screen_name)).strong());
                ui.with_layout(ULayout::right_to_left(Align::Center), |ui| {
                    let label = if self.running() { "Stop" } else { "Start" };
                    let btn = egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
                        .fill(if self.running() { ERR_RED } else { ACCENT })
                        .min_size(Vec2::new(64.0, 24.0));
                    if ui.add(btn).on_hover_text("Start or stop sharing").clicked() {
                        if self.running() {
                            self.stop()
                        } else {
                            self.start()
                        }
                    }
                    if self.dirty
                        && ui
                            .add(egui::Button::new("Apply").min_size(Vec2::new(54.0, 24.0)))
                            .on_hover_text("Save the changed setup (and restart if running)")
                            .clicked()
                    {
                        self.restart_if_running();
                    }
                });
            });

            // Line 2: screens and who is connected, or why it isn't.
            ui.horizontal(|ui| {
                if state != RunState::Stopped
                    && self.settings.mode == Mode::Server
                    && self.settings.layout.screen_count() > 1
                {
                    layout_preview_compact(ui, &self.settings.layout, &self.settings.screen_name, &peers);
                }
                let line = if state == RunState::Stopped || peers.is_empty() {
                    text.clone()
                } else if self.settings.mode == Mode::Server {
                    let mut l = format!("{} connected", peers.join(", "));
                    if let Some(a) = &active {
                        l.push_str(&format!(" · mouse on {a}"));
                    }
                    l
                } else {
                    format!("Connected to {}", peers.join(", "))
                };
                ui.label(RichText::new(line).weak());
            });

            // Line 3, only with someone to send to: files.
            if !peers.is_empty() {
                ui.horizontal(|ui| {
                    ui.label("Send to");
                    egui::ComboBox::from_id_salt("send_to")
                        .width(96.0)
                        .selected_text(self.send_target.clone())
                        .show_ui(ui, |ui| {
                            for p in &peers {
                                ui.selectable_value(&mut self.send_target, p.clone(), p);
                            }
                        });
                    if ui.button("Files…").on_hover_text("Or drop files anywhere on this window").clicked() {
                        self.pick(0);
                    }
                    if ui.button("Folder…").clicked() {
                        self.pick(1);
                    }
                });
            }
        });
    }

    /// Folded away: who this computer is and how it connects. Open by default until it runs.
    fn setup_section(&mut self, ui: &mut egui::Ui) {
        let running = self.running();
        let header = match self.settings.mode {
            Mode::Server => format!("Setup  ·  Server, {} screen{}", self.settings.layout.screen_count(), if self.settings.layout.screen_count() == 1 { "" } else { "s" }),
            Mode::Client if self.settings.auto_config => "Setup  ·  Client, finds the server itself".to_string(),
            Mode::Client => format!("Setup  ·  Client of {}", self.settings.server_address),
        };
        egui::CollapsingHeader::new(RichText::new(header).strong())
            .id_salt("setup")
            .default_open(!running)
            .show(ui, |ui| {
                if running {
                    ui.label(RichText::new("Stop sharing to change the name or role.").small().weak());
                }
                egui::Grid::new("setup_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    ui.label("Name");
                    let r = ui.add_enabled(!running, egui::TextEdit::singleline(&mut self.settings.screen_name).desired_width(200.0))
                        .on_hover_text("How other computers see this one");
                    if r.changed() {
                        self.dirty = true;
                    }
                    if r.lost_focus() {
                        self.keep_self_in_layout();
                    }
                    ui.end_row();

                    ui.label("Role");
                    ui.add_enabled_ui(!running, |ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .radio(self.settings.mode == Mode::Server, "Server")
                                .on_hover_text("Share this computer's mouse and keyboard")
                                .clicked()
                            {
                                self.settings.mode = Mode::Server;
                                self.dirty = true;
                            }
                            if ui
                                .radio(self.settings.mode == Mode::Client, "Client")
                                .on_hover_text("Use another computer's mouse and keyboard")
                                .clicked()
                            {
                                self.settings.mode = Mode::Client;
                                self.dirty = true;
                            }
                        });
                    });
                    ui.end_row();

                    match self.settings.mode {
                        Mode::Server => {
                            ui.label("Address");
                            let a = if self.addresses.is_empty() { "none found".to_string() } else { self.addresses.join(", ") };
                            ui.label(RichText::new(a).color(ACCENT)).on_hover_text("Type this on a client if it doesn't find the server itself");
                            ui.end_row();
                            ui.label("Screens");
                            ui.horizontal(|ui| {
                                layout_preview_compact(ui, &self.settings.layout, &self.settings.screen_name, &self.shared.lock().peers);
                                if ui.button("Arrange…").on_hover_text("Place the screens like the computers on your desk").clicked() {
                                    self.open_server_dialog();
                                }
                            });
                            ui.end_row();
                        }
                        Mode::Client => {
                            ui.label("Server");
                            ui.add_enabled_ui(!running, |ui| {
                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut self.settings.auto_config, "Find automatically").changed() {
                                        self.dirty = true;
                                    }
                                    if !self.settings.auto_config {
                                        let r = ui.add(
                                            egui::TextEdit::singleline(&mut self.settings.server_address)
                                                .hint_text("e.g. 192.168.1.20")
                                                .desired_width(130.0),
                                        );
                                        if r.changed() {
                                            self.dirty = true;
                                        }
                                    }
                                });
                            });
                            ui.end_row();
                        }
                    }

                    ui.label("Received");
                    ui.horizontal(|ui| {
                        let folder = self.settings.receive_folder.display().to_string();
                        let short = match dirs::home_dir().map(|h| h.display().to_string()) {
                            Some(h) if folder.starts_with(&h) => format!("~{}", &folder[h.len()..]),
                            _ => folder.clone(),
                        };
                        ui.label(RichText::new(short).weak()).on_hover_text(folder);
                        if ui.small_button("Open").clicked() {
                            crate::files::open_in_file_manager(&self.settings.receive_folder);
                        }
                    });
                    ui.end_row();
                });
                ui.add_space(2.0);
                if ui.link("More settings…").clicked() {
                    self.settings_dialog = Some(self.settings.clone());
                }
            });
    }

    /// After renaming this computer, make sure it still has a place in the screen layout.
    fn keep_self_in_layout(&mut self) {
        let me = self.settings.screen_name.trim().to_string();
        self.settings.screen_name = me.clone();
        if !self.settings.layout.contains(&me) {
            let center = GRID_ROWS / 2 * GRID_COLS + GRID_COLS / 2;
            if self.settings.layout.cells[center].is_none() {
                self.settings.layout.cells[center] = Some(me);
            } else if let Some(free) = self.settings.layout.cells.iter().position(|c| c.is_none()) {
                self.settings.layout.cells[free] = Some(me);
            }
        }
    }

    /// Folded away, and only shown once something was sent or received.
    fn transfers_section(&mut self, ui: &mut egui::Ui) {
        let transfers = self.shared.lock().transfers.clone();
        if transfers.is_empty() {
            return;
        }
        let active: Vec<_> = transfers.iter().filter(|t| t.status == TransferStatus::Active).collect();
        let header = if active.is_empty() {
            format!("Transfers  ·  {} finished", transfers.len())
        } else {
            let (done, size) = active.iter().fold((0u64, 0u64), |(d, s), t| (d + t.done, s + t.size));
            let pct = if size == 0 { 0 } else { done * 100 / size };
            format!("Transfers  ·  {} in progress, {pct}%", active.len())
        };
        egui::CollapsingHeader::new(RichText::new(header).strong()).id_salt("transfers").show(ui, |ui| {
            ui.horizontal(|ui| {
                let has_finished = transfers.iter().any(|t| t.status != TransferStatus::Active);
                if ui.add_enabled(has_finished, egui::Button::new("Clear finished").small()).clicked() {
                    self.shared.lock().transfers.retain(|t| t.status == TransferStatus::Active);
                }
                if ui.small_button("Open received folder").clicked() {
                    crate::files::open_in_file_manager(&self.settings.receive_folder);
                }
            });
            egui::ScrollArea::vertical().id_salt("transfer_list").max_height(160.0).show(ui, |ui| {
                for t in transfers.iter().rev() {
                    self.transfer_row(ui, t);
                }
            });
        });
    }

    fn transfer_row(&self, ui: &mut egui::Ui, t: &crate::shared::Transfer) {
        ui.horizontal(|ui| {
            let (arrow, col) = match t.direction {
                Direction::Outgoing => ("↑", ACCENT),
                Direction::Incoming => ("↓", OK_GREEN),
            };
            ui.label(RichText::new(arrow).color(col).strong());
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let name = if t.name.chars().count() > 36 {
                        format!("…{}", t.name.chars().rev().take(34).collect::<Vec<_>>().into_iter().rev().collect::<String>())
                    } else {
                        t.name.clone()
                    };
                    ui.label(RichText::new(name).strong());
                    let dir = match t.direction {
                        Direction::Outgoing => format!("to {}", t.peer),
                        Direction::Incoming => format!("from {}", t.peer),
                    };
                    ui.label(RichText::new(dir).weak().small());
                });
                let frac = if t.size == 0 {
                    if t.status == TransferStatus::Done { 1.0 } else { 0.0 }
                } else {
                    t.done as f32 / t.size as f32
                };
                let secs = t.started.elapsed().as_secs_f64().max(0.001);
                let detail = match t.status {
                    TransferStatus::Active if t.done > 0 => format!(
                        "{} of {} · {}/s",
                        human_size(t.done),
                        human_size(t.size),
                        human_size((t.done as f64 / secs) as u64)
                    ),
                    _ => format!("{} · {}", human_size(t.size), t.detail),
                };
                let bar_col = match t.status {
                    TransferStatus::Done => OK_GREEN,
                    TransferStatus::Failed => ERR_RED,
                    TransferStatus::Cancelled => Color32::GRAY,
                    TransferStatus::Active => ACCENT,
                };
                ui.horizontal(|ui| {
                    ui.add(
                        egui::ProgressBar::new(frac.clamp(0.0, 1.0))
                            .desired_width((ui.available_width() - 64.0).max(80.0))
                            .fill(bar_col)
                            .text(RichText::new(detail).small()),
                    );
                    match t.status {
                        TransferStatus::Active => {
                            if ui.small_button("Cancel").on_hover_text("Stop this transfer").clicked() {
                                self.shared.lock().cancel.insert(t.key);
                            }
                        }
                        TransferStatus::Done if t.saved_to.is_some() => {
                            if ui.small_button("Show").on_hover_text("Open the folder it was saved in").clicked() {
                                if let Some(dir) = t.saved_to.as_ref().and_then(|p| p.parent()) {
                                    crate::files::open_in_file_manager(dir);
                                }
                            }
                        }
                        _ => {}
                    }
                });
            });
        });
        ui.add_space(2.0);
    }

    /// Folded away; the header says when something went wrong.
    fn log_section(&mut self, ui: &mut egui::Ui) {
        let lines = self.shared.lock().log.clone();
        let problems = lines.iter().filter(|l| l.level != Level::Info).count();
        let mut header = RichText::new(if problems == 0 {
            "Log".to_string()
        } else {
            format!("Log  ·  ⚠ {problems} warning{}", if problems == 1 { "" } else { "s" })
        })
        .strong();
        if lines.iter().any(|l| l.level == Level::Error) {
            header = header.color(ERR_RED);
        } else if problems > 0 {
            header = header.color(WARN_AMBER);
        }
        egui::CollapsingHeader::new(header).id_salt("log").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.small_button("Copy").clicked() {
                    let text: String = lines.iter().map(|l| format!("[{}] {}\n", l.time, l.text)).collect();
                    ui.ctx().copy_text(text);
                }
                if ui.small_button("Clear").clicked() {
                    self.shared.lock().log.clear();
                }
            });
            egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .corner_radius(4)
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("log_lines")
                        .stick_to_bottom(true)
                        .auto_shrink([false, true])
                        .max_height(170.0)
                        .show(ui, |ui| {
                            for l in lines.iter() {
                                let col = match l.level {
                                    Level::Info => ui.visuals().text_color(),
                                    Level::Warn => WARN_AMBER,
                                    Level::Error => ERR_RED,
                                };
                                ui.label(RichText::new(format!("[{}] {}", l.time, l.text)).monospace().size(11.5).color(col));
                            }
                        });
                });
        });
    }

    /// Fit the window to what's shown, but only when that changes: a section opened or
    /// closed, a computer connected, a dialog came or went. A size the person dragged the
    /// window to is kept, and never fought while they drag.
    fn fit_window(&mut self, ctx: &egui::Context, content_bottom: f32) {
        let Some(cur) = ctx.input(|i| i.viewport().inner_rect).map(|r| r.size()) else { return };
        let now = ctx.input(|i| i.time);
        let any_dialog = self.server_dialog.is_some()
            || self.settings_dialog.is_some()
            || self.about_open
            || !self.shared.lock().pairing.is_empty();
        let dialog = ["server_cfg", "settings", "pairing", "about"]
            .iter()
            .filter_map(|n| ctx.memory(|m| m.area_rect(egui::Id::unique(*n))))
            .filter(|_| any_dialog)
            .map(|r| r.size())
            .reduce(|a, b| a.max(b));

        // A size change we didn't ask for is the person resizing: leave it alone.
        let ours = self.fit.asked.is_some_and(|a| (a - cur).abs().max_elem() <= 1.5);
        if (cur - self.fit.last_size).abs().max_elem() > 0.5 {
            // The first size seen is the window opening, not a drag.
            if !ours && self.fit.last_size != Vec2::ZERO {
                self.fit.dragged_at = now;
            }
            self.fit.last_size = cur;
        }
        if ours {
            self.fit.asked = None;
        }
        let content = content_bottom.ceil() + 8.0;
        let dragging = now - self.fit.dragged_at < 0.5;
        let content_changed = (content - self.fit.last_content).abs() > 1.0;
        let dialog_changed = dialog.map(|d| d.round()) != self.fit.last_dialog;
        if dragging {
            // Text rewrapping while the width changes isn't something to react to.
            self.fit.last_content = content;
            if dialog_changed {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
            }
            return;
        }
        if !content_changed && !dialog_changed {
            return;
        }
        self.fit.last_content = content;
        self.fit.last_dialog = dialog.map(|d| d.round());

        let mut want = Vec2::new(cur.x, content);
        match dialog {
            Some(d) => {
                if !self.grown_for_dialog {
                    self.base_width = cur.x;
                    self.grown_for_dialog = true;
                }
                want.x = want.x.max(d.x + 40.0);
                want.y = want.y.max(d.y + 60.0);
            }
            None if self.grown_for_dialog => {
                want.x = self.base_width;
                self.grown_for_dialog = false;
            }
            None => {}
        }
        if let Some(m) = ctx.input(|i| i.viewport().monitor_size) {
            want = want.min(m - Vec2::splat(60.0));
        }
        if (want - cur).abs().max_elem() > 1.5 {
            self.fit.asked = Some(want);
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(want));
        }
    }

    // ------------------------------------------------------------------ dialogs

    fn server_dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.server_dialog.take() else { return };
        let peers = self.shared.lock().peers.clone();
        let me = self.settings.screen_name.clone();
        let mut close = false;
        let mut apply = false;
        egui::Modal::new(egui::Id::unique("server_cfg")).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.heading("Server Configuration");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut d.tab, ConfigTab::Screens, "Screens and links");
                ui.selectable_value(&mut d.tab, ConfigTab::Advanced, "Advanced server settings");
            });
            ui.separator();
            match d.tab {
                ConfigTab::Screens => screens_editor(ui, &mut d, &me, &peers),
                ConfigTab::Advanced => {
                    ui.add_space(6.0);
                    egui::Grid::new("adv").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
                        ui.checkbox(&mut d.switch_delay_enabled, "Switch after waiting");
                        ui.add_enabled(
                            d.switch_delay_enabled,
                            egui::DragValue::new(&mut d.switch_delay_ms).range(10..=5000).suffix(" ms"),
                        );
                        ui.end_row();
                        ui.checkbox(&mut d.switch_double_tap, "Switch on double tap within");
                        ui.add_enabled(
                            d.switch_double_tap,
                            egui::DragValue::new(&mut d.double_tap_ms).range(50..=2000).suffix(" ms"),
                        );
                        ui.end_row();
                        ui.checkbox(&mut d.clipboard_sharing, "Share the clipboard (copied text)");
                        ui.label("");
                        ui.end_row();
                    });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Waiting or double tapping stops the mouse from jumping to another screen by accident \
                             when you reach for something at the edge.",
                        )
                        .weak()
                        .small(),
                    );
                    ui.add_space(120.0);
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                if !d.note.is_empty() {
                    ui.label(RichText::new(&d.note).color(WARN_AMBER).small());
                }
                ui.with_layout(ULayout::right_to_left(Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                    if ui.add(egui::Button::new(RichText::new("OK").color(Color32::WHITE)).fill(ACCENT)).clicked() {
                        apply = true;
                        close = true;
                    }
                });
            });
        });
        if ui_escape(ctx) {
            close = true;
        }
        if apply {
            self.settings.layout = d.layout.clone();
            self.settings.switch_delay_enabled = d.switch_delay_enabled;
            self.settings.switch_delay_ms = d.switch_delay_ms;
            self.settings.switch_double_tap = d.switch_double_tap;
            self.settings.double_tap_ms = d.double_tap_ms;
            self.settings.clipboard_sharing = d.clipboard_sharing;
            if self.running() && self.settings.mode == Mode::Server {
                self.shared.info("Restarting the server with the new layout");
            }
            self.restart_if_running();
        }
        if !close {
            self.server_dialog = Some(d);
        }
    }

    fn settings_dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(mut s) = self.settings_dialog.take() else { return };
        let mut close = false;
        let mut apply = false;
        if let Some(Picked::ReceiveFolder(p)) = {
            let mut g = self.picked.lock().unwrap();
            if matches!(*g, Some(Picked::ReceiveFolder(_))) { g.take() } else { None }
        } {
            s.receive_folder = p;
        }
        egui::Modal::new(egui::Id::unique("settings")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading("Settings");
            ui.add_space(6.0);
            egui::Grid::new("settings_grid").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
                ui.label("Screen name:");
                ui.add(egui::TextEdit::singleline(&mut s.screen_name).desired_width(240.0));
                ui.end_row();
                ui.label("Port:");
                ui.add(egui::DragValue::new(&mut s.port).range(1024..=65535));
                ui.end_row();
                ui.label("Received files go to:");
                ui.horizontal(|ui| {
                    let mut text = s.receive_folder.display().to_string();
                    if ui.add(egui::TextEdit::singleline(&mut text).desired_width(250.0)).changed() {
                        s.receive_folder = PathBuf::from(text);
                    }
                    if ui.button("Browse…").clicked() {
                        self.pick(2);
                    }
                });
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.file_receiving, "Accept files sent from other computers");
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.open_folder_when_received, "Open the folder when a file arrives");
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.clipboard_sharing, "Share the clipboard (copied text)");
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.start_on_launch, "Start sharing when the app opens");
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.dark_mode, "Dark appearance");
                ui.end_row();
                ui.label(RichText::new("Background").strong());
                ui.checkbox(&mut s.run_in_background, "Keep running in the background when the window is closed");
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.start_at_login, "Start Borderless when I log in to this computer")
                    .on_hover_text("Starts hidden, with sharing on, each time you log in. Open it from the app menu or the icon by the clock.");
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.show_tray_icon, "Show an icon by the clock")
                    .on_hover_text("Its menu opens Borderless, pauses sharing or quits. Without it, open Borderless from the app menu and quit with File > Quit.");
                ui.end_row();
            });
            ui.add_space(6.0);
            ui.separator();
            ui.label(RichText::new("Security").strong());
            ui.label(
                RichText::new(
                    "Connections are encrypted. A new computer can only join after you approve it on both computers \
                     and the pairing codes match.",
                )
                .weak()
                .small(),
            );
            ui.horizontal(|ui| {
                ui.label("This computer's ID:");
                ui.label(RichText::new(self.my_id.clone().unwrap_or_else(|| "created when you first press Start".into())).monospace());
            });
            let mut forget: Option<(bool, String)> = None;
            if s.trusted_clients.is_empty() && s.trusted_servers.is_empty() {
                ui.label(RichText::new("No paired computers yet.").weak());
            } else {
                ui.label("Paired computers:");
                egui::ScrollArea::vertical().id_salt("paired").max_height(110.0).show(ui, |ui| {
                    for (is_client, list) in [(true, &s.trusted_clients), (false, &s.trusted_servers)] {
                        for t in list.iter() {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&t.name).strong());
                                ui.label(
                                    RichText::new(if is_client { "may use this computer's mouse" } else { "may control this computer" })
                                        .weak()
                                        .small(),
                                );
                                ui.label(RichText::new(crate::secure::short_id(&t.fingerprint)).monospace().small());
                                if ui.small_button("Forget").on_hover_text("It will have to be approved again").clicked() {
                                    forget = Some((is_client, t.fingerprint.clone()));
                                }
                            });
                        }
                    }
                });
            }
            if let Some((is_client, fp)) = forget {
                if is_client {
                    s.trusted_clients.retain(|t| t.fingerprint != fp);
                } else {
                    s.trusted_servers.retain(|t| t.fingerprint != fp);
                }
            }
            ui.add_space(8.0);
            ui.separator();
            ui.with_layout(ULayout::right_to_left(Align::Center), |ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if ui.add(egui::Button::new(RichText::new("OK").color(Color32::WHITE)).fill(ACCENT)).clicked() {
                    apply = true;
                    close = true;
                }
            });
        });
        if ui_escape(ctx) {
            close = true;
        }
        if apply {
            let old_name = self.settings.screen_name.clone();
            let new_name = s.screen_name.trim().to_string();
            s.screen_name = if new_name.is_empty() { old_name.clone() } else { new_name };
            if s.screen_name != old_name {
                s.layout.rename(&old_name, &s.screen_name);
            }
            if s.dark_mode != self.settings.dark_mode {
                apply_style(ctx, s.dark_mode);
            }
            if s.start_at_login != crate::autostart::is_enabled() {
                match crate::autostart::set_enabled(s.start_at_login) {
                    Ok(()) if s.start_at_login => self.shared.info("Borderless will start when you log in to this computer."),
                    Ok(()) => self.shared.info("Borderless won't start by itself any more."),
                    Err(e) => {
                        self.shared.error(format!("Couldn't change the start-up setting: {e}"));
                        s.start_at_login = crate::autostart::is_enabled();
                    }
                }
            }
            if s.show_tray_icon != self.settings.show_tray_icon {
                self.tray = if s.show_tray_icon { make_tray(&self.shared, &self.tray_tx, self.running()) } else { None };
                self.tray_shows_running = self.running();
            }
            self.settings = s;
            self.restart_if_running();
            self.shared.info("Settings saved");
        } else if !close {
            self.settings_dialog = Some(s);
        }
    }

    fn pairing_ui(&mut self, ctx: &egui::Context) {
        let req = self.shared.lock().pairing.first().cloned();
        let Some(req) = req else { return };
        let mut answer: Option<bool> = None;
        egui::Modal::new(egui::Id::unique("pairing")).show(ctx, |ui| {
            ui.set_width(440.0);
            match req.role {
                PairRole::NewClient => {
                    ui.heading("A new computer wants to connect");
                    ui.add_space(4.0);
                    ui.label(format!(
                        "\"{}\" ({}) is asking to use this computer's mouse, keyboard, clipboard and file sharing.",
                        req.name, req.address
                    ));
                }
                PairRole::NewServer => {
                    ui.heading("Allow this server to control this computer?");
                    ui.add_space(4.0);
                    ui.label(format!(
                        "\"{}\" ({}) wants to move this computer's mouse, type on it, and share the clipboard and files.",
                        req.name, req.address
                    ));
                }
            }
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                ui.label("Pairing code");
                ui.label(RichText::new(&req.code).monospace().size(34.0).strong().color(ACCENT));
            });
            if !req.fingerprint.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(format!("its ID: {}", crate::secure::short_id(&req.fingerprint))).weak().small().monospace());
                });
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new("Only allow it if the other computer shows exactly the same code. If the codes differ, someone may be listening in: choose Decline.")
                    .color(WARN_AMBER),
            );
            ui.add_space(8.0);
            ui.with_layout(ULayout::right_to_left(Align::Center), |ui| {
                if ui.button("Decline").clicked() {
                    answer = Some(false);
                }
                if ui.add(egui::Button::new(RichText::new("Codes match, allow").color(Color32::WHITE)).fill(OK_GREEN)).clicked() {
                    answer = Some(true);
                }
            });
        });
        if let Some(allow) = answer {
            self.shared.remove_pairing(req.id);
            if let Some(svc) = &self.service {
                svc.send(Cmd::Pair { id: req.id, allow });
            }
        }
    }

    fn toggle_sharing(&mut self) {
        if self.running() {
            self.stop()
        } else {
            self.start()
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn check_for_updates(&mut self, ctx: &egui::Context) {
        if !matches!(self.update_state, UpdateState::NotChecked) {
            return;
        }
        self.update_state = UpdateState::Checking;
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("update-check".into())
            .spawn(move || {
                let state = match crate::updater::check() {
                    Ok(Some(release)) => UpdateState::Available(release),
                    Ok(None) => UpdateState::UpToDate,
                    Err(_) => UpdateState::UpToDate,
                };
                UPDATE_RESULT.lock().map(|mut r| *r = Some(state)).ok();
                ctx.request_repaint();
            })
            .ok();
    }

    fn poll_update_result(&mut self) {
        if let Ok(mut r) = UPDATE_RESULT.lock() {
            if let Some(state) = r.take() {
                self.update_state = state;
            }
        }
    }

    fn do_update(&mut self, ctx: &egui::Context, release: crate::updater::Release) {
        self.update_state = UpdateState::Downloading;
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("update-download".into())
            .spawn(move || {
                let result = crate::updater::download_and_replace(&release);
                UPDATE_RESULT.lock().map(|mut r| *r = Some(UpdateState::Done(result))).ok();
                ctx.request_repaint();
            })
            .ok();
    }

    fn about_ui(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }
        self.poll_update_result();
        let r = egui::Modal::new(egui::Id::unique("about")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
                draw_logo(ui.painter(), r);
                ui.heading("Borderless");
                ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                ui.add_space(6.0);
                ui.label("Use one mouse and keyboard across several computers. Move the pointer off the edge of one screen and it appears on the next. Copied text and files travel too.");
                ui.add_space(6.0);
                ui.label(RichText::new("Works on Windows and Ubuntu (X11 and Wayland).").weak().small());
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                match &self.update_state {
                    UpdateState::NotChecked | UpdateState::Checking => {
                        ui.label(RichText::new("Checking for updates...").weak());
                    }
                    UpdateState::UpToDate => {
                        ui.label(RichText::new("You're on the latest version.").color(OK_GREEN));
                    }
                    UpdateState::Available(release) => {
                        ui.label(RichText::new(format!("Version {} is available!", release.version)).strong().color(ACCENT));
                        if release.asset_url.is_some() {
                            // Clone release before the closure borrows self.
                            let release_clone = release.clone();
                            if ui.button(RichText::new("Update now").strong().color(Color32::WHITE))
                                .on_hover_text("Download and replace the running binary")
                                .clicked()
                            {
                                self.do_update(ctx, release_clone);
                            }
                        } else {
                            ui.label(RichText::new("No binary for this platform. Download from the releases page.").weak());
                        }
                    }
                    UpdateState::Downloading => {
                        ui.label(RichText::new("Downloading update...").weak());
                    }
                    UpdateState::Done(Ok(())) => {
                        ui.label(RichText::new("Updated! Restart Borderless to use the new version.").strong().color(OK_GREEN));
                    }
                    UpdateState::Done(Err(e)) => {
                        ui.label(RichText::new(format!("Update failed: {e}")).color(ERR_RED));
                    }
                }
                ui.add_space(8.0);
                if ui.button("Close").clicked() {
                    self.about_open = false;
                }
            });
        });
        if r.should_close() {
            self.about_open = false;
        }
    }
}

impl eframe::App for App {
    /// Runs even while the window is hidden in the background.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Changes the running service asked us to keep.
        apply_updates(&mut self.settings, &self.shared);

        // Check for updates in the background (once per session).
        self.check_for_updates(ctx);
        self.poll_update_result();

        // Started hidden (Windows): the toolkit shows new windows after their first frame.
        if self.hidden && ctx.cumulative_frame_nr() < 5 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }

        while let Ok(cmd) = self.tray_rx.try_recv() {
            match cmd {
                TrayCmd::Show => self.show_window(ctx),
                TrayCmd::ToggleSharing => self.toggle_sharing(),
                TrayCmd::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        // A pairing request needs the person: bring the window up.
        if self.hidden && !self.shared.lock().pairing.is_empty() {
            self.show_window(ctx);
        }

        if let Some(t) = &self.tray {
            if self.tray_shows_running != self.running() {
                self.tray_shows_running = self.running();
                t.set_running(self.tray_shows_running);
            }
        }

        // Closing the window keeps the app running in the background.
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quitting
            && self.screenshot.is_none()
            && self.settings.run_in_background
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden = true;
            if !self.told_background {
                self.told_background = true;
                self.shared.info(if self.tray.as_ref().is_some_and(|t| t.visible) {
                    "Borderless is still running in the background. Use its icon by the clock to open it or quit."
                } else {
                    "Borderless is still running in the background. Open it again from the app menu to bring this window back."
                });
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.frame_count += 1;

        // Refresh the address list now and then.
        let now = ctx.input(|i| i.time);
        if now - self.addresses_at > 10.0 {
            self.addresses_at = now;
            self.addresses = crate::net::local_addresses();
        }

        // Files picked or dropped.
        let picked = {
            let mut g = self.picked.lock().unwrap();
            if matches!(*g, Some(Picked::Files(_)) | Some(Picked::Folder(_))) { g.take() } else { None }
        };
        match picked {
            Some(Picked::Files(v)) => self.send_files(v),
            Some(Picked::Folder(p)) => self.send_files(vec![p]),
            _ => {}
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() {
            self.send_files(dropped);
        }

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        let mut content_bottom = 0.0;
        egui::CentralPanel::default().show(ui, |ui| {
            let top = ui.cursor().top();
            // Scrolls if the window is made smaller than what's shown.
            let content_height = egui::ScrollArea::vertical()
                .id_salt("main_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let start = ui.cursor().top();
                    ui.add_space(2.0);
                    self.status_card(ui);
                    ui.add_space(2.0);
                    self.setup_section(ui);
                    self.transfers_section(ui);
                    self.log_section(ui);
                    ui.cursor().top() - ui.spacing().item_spacing.y - start
                })
                .inner;
            content_bottom = top + content_height;
            // Files dragged over the window: show where they'll go.
            let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
            if hovering {
                let r = ui.max_rect();
                let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
                p.rect_filled(r, 8.0, ui.visuals().panel_fill.gamma_multiply(0.92));
                dashed_rect(&p, r.shrink(4.0), ACCENT);
                let msg = if self.send_target.is_empty() {
                    "Connect another computer first".to_string()
                } else {
                    format!("Drop to send to {}", self.send_target)
                };
                p.text(r.center(), Align2::CENTER_CENTER, msg, FontId::proportional(16.0), ACCENT);
            }
        });

        self.server_dialog_ui(&ctx);
        self.settings_dialog_ui(&ctx);
        self.about_ui(&ctx);
        self.pairing_ui(&ctx);
        self.fit_window(&ctx, content_bottom);

        // Keep progress bars moving.
        if self.shared.lock().transfers.iter().any(|t| t.status == TransferStatus::Active) {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }

        // --screenshot <file>: draw ~120 frames, save the picture, quit.
        if let Some(path) = self.screenshot.clone() {
            ctx.request_repaint();
            if self.frame_count >= 120 && !self.shot_requested {
                self.shot_requested = true;
                let done = self.shot_done.clone();
                let c2 = ctx.clone();
                ctx.request_screenshot(move |img| {
                    let [w, h] = img.size;
                    let mut buf = Vec::with_capacity(w * h * 4);
                    for p in &img.pixels {
                        buf.extend_from_slice(&[p.r(), p.g(), p.b(), 255]);
                    }
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    match image::save_buffer(&path, &buf, w as u32, h as u32, image::ColorType::Rgba8) {
                        Ok(()) => eprintln!("saved screenshot to {}", path.display()),
                        Err(e) => eprintln!("couldn't save screenshot: {e}"),
                    }
                    done.store(true, Ordering::SeqCst);
                    c2.request_repaint();
                });
            }
            if self.shot_done.load(Ordering::SeqCst) || self.frame_count > 900 {
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------- helpers

fn ui_escape(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

fn group(ui: &mut egui::Ui, selected: bool, add: impl FnOnce(&mut egui::Ui)) {
    let stroke = if selected {
        Stroke::new(1.0, ACCENT.gamma_multiply(0.6))
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };
    egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(stroke)
        .corner_radius(8)
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        });
}

fn dashed_rect(p: &egui::Painter, r: Rect, color: Color32) {
    let stroke = Stroke::new(1.2, color);
    let dash = 6.0;
    let gap = 4.0;
    let seg = |a: Pos2, b: Pos2| {
        p.extend(egui::Shape::dashed_line(&[a, b], stroke, dash, gap));
    };
    seg(r.left_top(), r.right_top());
    seg(r.right_top(), r.right_bottom());
    seg(r.right_bottom(), r.left_bottom());
    seg(r.left_bottom(), r.left_top());
}

fn draw_monitor(p: &egui::Painter, r: Rect, fill: Color32, frame: Color32) {
    let screen = Rect::from_min_max(r.min, Pos2::new(r.max.x, r.min.y + r.height() * 0.78));
    p.rect_filled(screen, 4.0, frame);
    p.rect_filled(screen.shrink(3.0), 2.0, fill);
    let stand_top = screen.bottom();
    let cx = r.center().x;
    let neck = Rect::from_min_max(Pos2::new(cx - r.width() * 0.06, stand_top), Pos2::new(cx + r.width() * 0.06, r.bottom() - 3.0));
    p.rect_filled(neck, 0.0, frame);
    let base = Rect::from_min_max(Pos2::new(cx - r.width() * 0.22, r.bottom() - 4.0), Pos2::new(cx + r.width() * 0.22, r.bottom()));
    p.rect_filled(base, 2.0, frame);
}

pub fn draw_logo(p: &egui::Painter, r: Rect) {
    let w = r.width();
    let left = Rect::from_min_size(r.min + Vec2::new(0.0, w * 0.18), Vec2::new(w * 0.52, w * 0.5));
    let right = Rect::from_min_size(r.min + Vec2::new(w * 0.48, w * 0.32), Vec2::new(w * 0.52, w * 0.5));
    draw_monitor(p, left, Color32::from_rgb(0xd6, 0xe6, 0xff), ACCENT);
    draw_monitor(p, right, Color32::from_rgb(0xd8, 0xf3, 0xe0), OK_GREEN);
    p.arrow(Pos2::new(r.min.x + w * 0.22, r.min.y + w * 0.38), Vec2::new(w * 0.5, w * 0.12), Stroke::new(w * 0.05, Color32::from_rgb(0x22, 0x22, 0x33)));
}

/// A small picture of just the used part of the screen layout. Blue: this computer, green:
/// connected, grey: not connected. Hover for the names.
fn layout_preview_compact(ui: &mut egui::Ui, layout: &Layout, me: &str, peers: &[String]) {
    let used: Vec<(usize, usize, String)> = (0..GRID_ROWS)
        .flat_map(|r| (0..GRID_COLS).map(move |c| (c, r)))
        .filter_map(|(c, r)| layout.get(c, r).map(|n| (c, r, n.clone())))
        .collect();
    if used.is_empty() {
        return;
    }
    let (c0, c1) = (used.iter().map(|u| u.0).min().unwrap_or(0), used.iter().map(|u| u.0).max().unwrap_or(0));
    let (r0, r1) = (used.iter().map(|u| u.1).min().unwrap_or(0), used.iter().map(|u| u.1).max().unwrap_or(0));
    let cell = Vec2::new(20.0, 13.0);
    let size = Vec2::new(cell.x * (c1 - c0 + 1) as f32 + 4.0, cell.y * (r1 - r0 + 1) as f32 + 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let mut names = Vec::new();
    for (c, r, name) in &used {
        let min = rect.min + Vec2::new(2.0 + (c - c0) as f32 * cell.x, 2.0 + (r - r0) as f32 * cell.y);
        let cr = Rect::from_min_size(min, cell).shrink(1.5);
        let is_me = name.eq_ignore_ascii_case(me);
        let online = peers.iter().any(|p| p.eq_ignore_ascii_case(name));
        let col = if is_me {
            ACCENT
        } else if online {
            OK_GREEN
        } else {
            Color32::from_gray(150)
        };
        p.rect_filled(cr, 3.0, col);
        names.push(format!("{name}{}", if is_me { " (this computer)" } else if online { " (connected)" } else { "" }));
    }
    resp.on_hover_text(names.join("\n"));
}

fn screens_editor(ui: &mut egui::Ui, d: &mut ServerDialog, me: &str, peers: &[String]) {
    ui.label("Drag screens to match how your computers sit on the desk. Drag the new screen icon into the grid to add one; drag a screen onto the bin to remove it. Double-click a screen to rename it.");
    ui.add_space(6.0);

    // Top row: bin on the left, new screen on the right.
    let pointer = ui.ctx().pointer_interact_pos();
    let released = ui.ctx().input(|i| i.pointer.any_released());
    let (top, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), Sense::hover());
    let bin_rect = Rect::from_min_size(top.min + Vec2::new(4.0, 4.0), Vec2::new(56.0, 56.0));
    let new_rect = Rect::from_min_size(Pos2::new(top.max.x - 60.0, top.min.y + 4.0), Vec2::new(56.0, 56.0));
    let bin_hot = d.drag.is_some_and(|s| matches!(s, DragSrc::Cell(_))) && pointer.is_some_and(|p| bin_rect.contains(p));
    {
        let p = ui.painter();
        p.rect_filled(bin_rect, 8.0, if bin_hot { ERR_RED.gamma_multiply(0.25) } else { ui.visuals().faint_bg_color });
        // bin icon
        let c = bin_rect.center();
        let col = if bin_hot { ERR_RED } else { ui.visuals().text_color() };
        let body = Rect::from_center_size(c + Vec2::new(0.0, 4.0), Vec2::new(20.0, 22.0));
        p.rect_stroke(body, 2.0, Stroke::new(2.0, col), StrokeKind::Middle);
        p.line_segment([Pos2::new(c.x - 14.0, c.y - 9.0), Pos2::new(c.x + 14.0, c.y - 9.0)], Stroke::new(2.0, col));
        p.line_segment([Pos2::new(c.x - 4.0, c.y - 13.0), Pos2::new(c.x + 4.0, c.y - 13.0)], Stroke::new(2.0, col));
        for dx in [-5.0, 0.0, 5.0] {
            p.line_segment([Pos2::new(c.x + dx, c.y - 2.0), Pos2::new(c.x + dx, c.y + 11.0)], Stroke::new(1.5, col));
        }
        p.rect_filled(new_rect, 8.0, ui.visuals().faint_bg_color);
        draw_monitor(p, new_rect.shrink(10.0), Color32::from_rgb(0xd6, 0xe6, 0xff), ACCENT);
        p.text(new_rect.right_top() + Vec2::new(-8.0, 8.0), Align2::CENTER_CENTER, "+", FontId::proportional(18.0), ACCENT);
        p.text(bin_rect.right_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, "Remove", FontId::proportional(12.0), ui.visuals().weak_text_color());
        p.text(new_rect.left_center() - Vec2::new(8.0, 0.0), Align2::RIGHT_CENTER, "New screen", FontId::proportional(12.0), ui.visuals().weak_text_color());
    }
    let new_resp = ui.interact(new_rect, ui.scope_id().with("new_screen"), Sense::drag());
    if new_resp.drag_started() {
        d.drag = Some(DragSrc::New);
    }
    if new_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }

    ui.add_space(4.0);
    let cell = Vec2::new(122.0, 88.0);
    let (grid, _) = ui.allocate_exact_size(Vec2::new(cell.x * GRID_COLS as f32, cell.y * GRID_ROWS as f32), Sense::hover());
    let grid = Rect::from_min_size(Pos2::new(ui.max_rect().center().x - grid.width() / 2.0, grid.min.y), grid.size());
    ui.painter().rect_filled(grid.expand(4.0), 8.0, ui.visuals().extreme_bg_color);
    let cell_rect = |i: usize| {
        let (c, r) = (i % GRID_COLS, i / GRID_COLS);
        Rect::from_min_size(grid.min + Vec2::new(c as f32 * cell.x, r as f32 * cell.y), cell).shrink(4.0)
    };
    let hovered_cell = pointer.and_then(|p| (0..GRID_COLS * GRID_ROWS).find(|i| cell_rect(*i).contains(p)));

    for i in 0..GRID_COLS * GRID_ROWS {
        let r = cell_rect(i);
        let resp = ui.interact(r, ui.scope_id().with(("cell", i)), Sense::click_and_drag());
        let name = d.layout.cells[i].clone();
        let is_drop_target = d.drag.is_some() && hovered_cell == Some(i);
        let p = ui.painter();
        if is_drop_target {
            p.rect_filled(r, 6.0, ACCENT.gamma_multiply(0.18));
        }
        p.rect_stroke(r, 6.0, Stroke::new(1.0, ui.visuals().weak_text_color().gamma_multiply(0.35)), StrokeKind::Inside);
        if let Some(name) = &name {
            let dragging_this = d.drag == Some(DragSrc::Cell(i));
            let is_me = name.eq_ignore_ascii_case(me);
            let online = peers.iter().any(|p| p.eq_ignore_ascii_case(name));
            let fill = if is_me { Color32::from_rgb(0xd6, 0xe6, 0xff) } else if online { Color32::from_rgb(0xd8, 0xf3, 0xe0) } else { Color32::from_gray(225) };
            let frame = if is_me { ACCENT } else if online { OK_GREEN } else { Color32::from_gray(120) };
            let mon = Rect::from_center_size(r.center() - Vec2::new(0.0, 4.0), Vec2::new(50.0, 38.0));
            if !dragging_this {
                draw_monitor(p, mon, fill, frame);
            } else {
                p.rect_stroke(mon, 4.0, Stroke::new(1.0, frame.gamma_multiply(0.5)), StrokeKind::Inside);
            }
            let label = if name.chars().count() > 15 { format!("{}…", name.chars().take(14).collect::<String>()) } else { name.clone() };
            p.text(Pos2::new(r.center().x, r.bottom() - 14.0), Align2::CENTER_CENTER, label, FontId::proportional(12.5), ui.visuals().strong_text_color());
            let sub = if is_me { "this computer" } else if online { "connected" } else { "" };
            if !sub.is_empty() {
                p.text(Pos2::new(r.center().x, r.top() + 2.0), Align2::CENTER_TOP, sub, FontId::proportional(10.0), frame);
            }
            if resp.drag_started() {
                d.drag = Some(DragSrc::Cell(i));
            }
            if resp.double_clicked() {
                d.renaming = Some((i, name.clone()));
            }
            if resp.hovered() && d.drag.is_none() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }
    }

    // Dragged item follows the pointer.
    if let (Some(src), Some(pos)) = (d.drag, pointer) {
        let (fill, frame) = match src {
            DragSrc::New => (Color32::from_gray(225), Color32::from_gray(120)),
            DragSrc::Cell(i) => {
                let n = d.layout.cells[i].clone().unwrap_or_default();
                if n.eq_ignore_ascii_case(me) {
                    (Color32::from_rgb(0xd6, 0xe6, 0xff), ACCENT)
                } else {
                    (Color32::from_gray(225), Color32::from_gray(120))
                }
            }
        };
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("drag_layer"));
        let p = ui.ctx().layer_painter(layer);
        draw_monitor(&p, Rect::from_center_size(pos, Vec2::new(58.0, 44.0)), fill, frame);
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }

    if released {
        if let Some(src) = d.drag.take() {
            d.note.clear();
            match src {
                DragSrc::Cell(from) => {
                    if bin_hot {
                        let n = d.layout.cells[from].clone().unwrap_or_default();
                        if n.eq_ignore_ascii_case(me) {
                            d.note = "This computer can't be removed from its own layout.".into();
                        } else {
                            d.layout.cells[from] = None;
                        }
                    } else if let Some(to) = hovered_cell {
                        d.layout.cells.swap(from, to);
                    }
                }
                DragSrc::New => {
                    if let Some(to) = hovered_cell {
                        if d.layout.cells[to].is_none() {
                            let mut n = 1;
                            let mut name = "new-screen".to_string();
                            while d.layout.contains(&name) {
                                n += 1;
                                name = format!("new-screen-{n}");
                            }
                            d.layout.cells[to] = Some(name);
                            d.renaming = Some((to, d.layout.cells[to].clone().unwrap()));
                        } else {
                            d.note = "Drop the new screen on an empty square.".into();
                        }
                    }
                }
            }
        }
    }

    ui.add_space(8.0);
    // Rename box.
    let mut finish: Option<Option<String>> = None;
    if let Some((idx, text)) = d.renaming.as_mut() {
        let idx = *idx;
        ui.horizontal(|ui| {
            ui.label("Screen name (must match the name set on that computer):");
            let r = ui.add(egui::TextEdit::singleline(text).desired_width(180.0));
            r.request_focus();
            if ui.button("Done").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                finish = Some(Some(text.trim().to_string()));
            }
        });
        if let Some(Some(new)) = &finish {
            let old = d.layout.cells[idx].clone().unwrap_or_default();
            if new.is_empty() {
                d.note = "A screen needs a name.".into();
            } else if old.eq_ignore_ascii_case(me) {
                d.note = "Rename this computer in Settings.".into();
            } else if d.layout.cells.iter().enumerate().any(|(j, c)| j != idx && c.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(new))) {
                d.note = format!("There is already a screen named \"{new}\".");
            } else {
                d.layout.cells[idx] = Some(new.clone());
            }
        }
    } else {
        ui.label(
            RichText::new("Tip: a computer that connects with a name not in the grid is placed next to this one automatically.")
                .weak()
                .small(),
        );
    }
    if finish.is_some() {
        d.renaming = None;
    }
}

fn apply_style(ctx: &egui::Context, dark: bool) {
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(10.0, 4.0);
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(egui::TextStyle::Heading, FontId::proportional(19.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(11.5));
        s.visuals.selection.bg_fill = ACCENT;
        s.visuals.hyperlink_color = ACCENT;
        for w in [
            &mut s.visuals.widgets.inactive,
            &mut s.visuals.widgets.hovered,
            &mut s.visuals.widgets.active,
            &mut s.visuals.widgets.noninteractive,
        ] {
            w.corner_radius = CornerRadius::same(5);
        }
    });
}

/// The app icon as a PNG (drawn by assets/make_icon.py).
pub const ICON_PNG: &[u8] = include_bytes!("../assets/borderless.png");

/// The app icon at its full size, 256x256 RGBA.
pub fn app_icon() -> egui::IconData {
    let img = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png)
        .expect("built-in icon is a valid PNG")
        .into_rgba8();
    let (width, height) = img.dimensions();
    egui::IconData { rgba: img.into_raw(), width, height }
}
