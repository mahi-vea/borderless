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
    picked: Arc<Mutex<Option<Picked>>>,
    picking: Arc<AtomicBool>,
    addresses: Vec<String>,
    addresses_at: f64,
    dirty: bool,
    screenshot: Option<PathBuf>,
    frame_count: u64,
    shot_requested: bool,
    shot_done: Arc<AtomicBool>,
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
            picked: Arc::new(Mutex::new(None)),
            picking: Arc::new(AtomicBool::new(false)),
            addresses: crate::net::local_addresses(),
            addresses_at: 0.0,
            dirty: false,
            screenshot,
            frame_count: 0,
            shot_requested: false,
            shot_done: Arc::new(AtomicBool::new(false)),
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

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let (state, text, active) = {
            let g = self.shared.lock();
            (g.state.unwrap_or(RunState::Stopped), g.status_text.clone(), g.active_screen.clone())
        };
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let color = match state {
                RunState::Stopped => Color32::GRAY,
                RunState::Starting | RunState::Waiting => WARN_AMBER,
                RunState::Connected => OK_GREEN,
            };
            let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 6.0, color);
            ui.label(RichText::new(text).strong());
            if state == RunState::Connected {
                ui.label(RichText::new("encrypted").small().color(OK_GREEN))
                    .on_hover_text("Everything sent between the computers is encrypted, and only paired computers can connect.");
            }
            if self.settings.mode == Mode::Server && state != RunState::Stopped {
                if let Some(a) = active {
                    ui.label(RichText::new(format!("· mouse is on \"{a}\"")).weak());
                }
            }
            ui.with_layout(ULayout::right_to_left(Align::Center), |ui| {
                let label = if self.running() { "Stop" } else { "Start" };
                let btn = egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
                    .fill(if self.running() { ERR_RED } else { ACCENT })
                    .min_size(Vec2::new(86.0, 28.0));
                if ui.add(btn).on_hover_text("Start or stop sharing").clicked() {
                    if self.running() {
                        self.stop()
                    } else {
                        self.start()
                    }
                }
                let apply = ui
                    .add_enabled(self.dirty, egui::Button::new("Apply").min_size(Vec2::new(70.0, 28.0)))
                    .on_hover_text("Save changes (and restart if running)");
                if apply.clicked() {
                    self.restart_if_running();
                }
            });
        });
        ui.add_space(6.0);
    }

    fn mode_groups(&mut self, ui: &mut egui::Ui) {
        let running = self.running();
        // Screen name row
        ui.horizontal(|ui| {
            ui.label("Screen name:");
            let r = ui.add_enabled(
                !running,
                egui::TextEdit::singleline(&mut self.settings.screen_name).desired_width(250.0),
            );
            if r.changed() {
                self.dirty = true;
            }
            if r.lost_focus() {
                let old_in_layout = self.settings.layout.position_of(&self.settings.screen_name).is_some();
                if !old_in_layout {
                    // Keep the server's own screen in the layout under its new name.
                    let me = self.settings.screen_name.trim().to_string();
                    self.settings.screen_name = me.clone();
                    if let Some(i) = self.settings.layout.cells.iter().position(|c| c.is_some()) {
                        let _ = i;
                    }
                    if !self.settings.layout.contains(&me) {
                        let center = GRID_ROWS / 2 * GRID_COLS + GRID_COLS / 2;
                        if self.settings.layout.cells[center].is_none() {
                            self.settings.layout.cells[center] = Some(me);
                        } else if let Some(free) = self.settings.layout.cells.iter().position(|c| c.is_none()) {
                            self.settings.layout.cells[free] = Some(me);
                        }
                    }
                }
            }
            ui.label(RichText::new("how other computers see this one").weak().small());
        });
        ui.add_space(4.0);

        let server_sel = self.settings.mode == Mode::Server;
        group(ui, server_sel, |ui| {
            if ui
                .add_enabled(
                    !running,
                    egui::RadioButton::new(server_sel, RichText::new("Server (share this computer's mouse and keyboard)").strong()),
                )
                .clicked()
            {
                self.settings.mode = Mode::Server;
                self.dirty = true;
            }
            ui.add_enabled_ui(server_sel, |ui| {
                ui.indent("srv", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("This computer's IP addresses:");
                        let a = if self.addresses.is_empty() { "none found".to_string() } else { self.addresses.join(", ") };
                        ui.label(RichText::new(a).strong().color(ACCENT));
                    });
                    ui.horizontal(|ui| {
                        layout_preview(ui, &self.settings.layout, &self.settings.screen_name, &self.shared.lock().peers);
                        ui.vertical(|ui| {
                            ui.label(format!(
                                "{} screen{} in the layout",
                                self.settings.layout.screen_count(),
                                if self.settings.layout.screen_count() == 1 { "" } else { "s" }
                            ));
                            ui.label(RichText::new("Arrange screens to match where the computers sit on your desk.").weak().small());
                            ui.add_space(2.0);
                            if ui.button("Configure Server…").clicked() {
                                self.open_server_dialog();
                            }
                        });
                    });
                });
            });
        });
        ui.add_space(6.0);

        let client_sel = self.settings.mode == Mode::Client;
        group(ui, client_sel, |ui| {
            if ui
                .add_enabled(
                    !running,
                    egui::RadioButton::new(client_sel, RichText::new("Client (use another computer's mouse and keyboard)").strong()),
                )
                .clicked()
            {
                self.settings.mode = Mode::Client;
                self.dirty = true;
            }
            ui.add_enabled_ui(client_sel && !running, |ui| {
                ui.indent("cli", |ui| {
                    if ui
                        .checkbox(&mut self.settings.auto_config, "Auto config (find the server on this network)")
                        .changed()
                    {
                        self.dirty = true;
                    }
                    ui.horizontal(|ui| {
                        ui.label("Server IP:");
                        let r = ui.add_enabled(
                            !self.settings.auto_config,
                            egui::TextEdit::singleline(&mut self.settings.server_address)
                                .hint_text("e.g. 192.168.1.20")
                                .desired_width(180.0),
                        );
                        if r.changed() {
                            self.dirty = true;
                        }
                    });
                });
            });
        });
    }

    fn files_group(&mut self, ui: &mut egui::Ui) {
        let peers = self.shared.lock().peers.clone();
        if !peers.contains(&self.send_target) {
            self.send_target = peers.first().cloned().unwrap_or_default();
        }
        let hovering_files = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        group(ui, true, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("File transfer").strong());
                ui.with_layout(ULayout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Open received folder").clicked() {
                        crate::files::open_in_file_manager(&self.settings.receive_folder);
                    }
                    let has_finished = self.shared.lock().transfers.iter().any(|t| t.status != TransferStatus::Active);
                    if ui.add_enabled(has_finished, egui::Button::new("Clear finished").small()).clicked() {
                        self.shared.lock().transfers.retain(|t| t.status == TransferStatus::Active);
                    }
                });
            });
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label("Send to:");
                let can_send = !peers.is_empty();
                ui.add_enabled_ui(can_send, |ui| {
                    egui::ComboBox::from_id_salt("send_to")
                        .width(170.0)
                        .selected_text(if can_send { self.send_target.clone() } else { "no computer connected".into() })
                        .show_ui(ui, |ui| {
                            for p in &peers {
                                ui.selectable_value(&mut self.send_target, p.clone(), p);
                            }
                        });
                    if ui.button("Send files…").clicked() {
                        self.pick(0);
                    }
                    if ui.button("Send folder…").clicked() {
                        self.pick(1);
                    }
                });
            });
            ui.add_space(4.0);

            // Drop zone
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::hover());
            let p = ui.painter();
            let fill = if hovering_files { ACCENT.gamma_multiply(0.15) } else { ui.visuals().faint_bg_color };
            p.rect_filled(rect, 6.0, fill);
            dashed_rect(p, rect.shrink(1.0), if hovering_files { ACCENT } else { ui.visuals().weak_text_color() });
            let msg = if hovering_files {
                "Let go to send"
            } else if peers.is_empty() {
                "Connect another computer, then drop files or folders here to send them"
            } else {
                "Drop files or folders here to send them"
            };
            p.text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(13.0), ui.visuals().text_color());

            // Transfers
            let transfers = self.shared.lock().transfers.clone();
            if transfers.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("Received files are saved to {}", self.settings.receive_folder.display()))
                        .weak()
                        .small(),
                );
            } else {
                ui.add_space(4.0);
                egui::ScrollArea::vertical().id_salt("transfers").max_height(150.0).show(ui, |ui| {
                    for t in transfers.iter().rev() {
                        ui.horizontal(|ui| {
                            let (arrow, col) = match t.direction {
                                Direction::Outgoing => ("↑", ACCENT),
                                Direction::Incoming => ("↓", OK_GREEN),
                            };
                            ui.label(RichText::new(arrow).color(col).strong());
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    let name = if t.name.chars().count() > 46 {
                                        format!("…{}", t.name.chars().rev().take(44).collect::<Vec<_>>().into_iter().rev().collect::<String>())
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
                                    TransferStatus::Active => format!("{} · {}", human_size(t.size), t.detail),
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
                });
            }
        });
    }

    fn log_group(&mut self, ui: &mut egui::Ui) {
        group(ui, true, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Log").strong());
                ui.with_layout(ULayout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Clear").clicked() {
                        self.shared.lock().log.clear();
                    }
                    if ui.small_button("Copy").clicked() {
                        let text: String = self
                            .shared
                            .lock()
                            .log
                            .iter()
                            .map(|l| format!("[{}] {}\n", l.time, l.text))
                            .collect();
                        ui.ctx().copy_text(text);
                    }
                });
            });
            let lines = self.shared.lock().log.clone();
            egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .corner_radius(4)
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("log")
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .max_height(ui.available_height().max(90.0))
                        .show(ui, |ui| {
                            for l in lines.iter() {
                                let col = match l.level {
                                    Level::Info => ui.visuals().text_color(),
                                    Level::Warn => WARN_AMBER,
                                    Level::Error => ERR_RED,
                                };
                                ui.label(RichText::new(format!("[{}] {}", l.time, l.text)).monospace().size(12.0).color(col));
                            }
                        });
                });
        });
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

    fn about_ui(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }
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
                ui.label(RichText::new("Works on Windows and Ubuntu (Xorg session).").weak().small());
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
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(4.0);
            self.mode_groups(ui);
            ui.add_space(6.0);
            self.files_group(ui);
            ui.add_space(6.0);
            self.log_group(ui);
        });

        self.server_dialog_ui(&ctx);
        self.settings_dialog_ui(&ctx);
        self.about_ui(&ctx);
        self.pairing_ui(&ctx);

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
        .inner_margin(Margin::same(10))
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

/// A small, non-interactive picture of the screen layout for the main window.
fn layout_preview(ui: &mut egui::Ui, layout: &Layout, me: &str, peers: &[String]) {
    let cell = Vec2::new(30.0, 20.0);
    let size = Vec2::new(cell.x * GRID_COLS as f32 + 8.0, cell.y * GRID_ROWS as f32 + 8.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 6.0, ui.visuals().extreme_bg_color);
    for r in 0..GRID_ROWS {
        for c in 0..GRID_COLS {
            let min = rect.min + Vec2::new(4.0 + c as f32 * cell.x, 4.0 + r as f32 * cell.y);
            let cr = Rect::from_min_size(min, cell).shrink(2.0);
            if let Some(name) = layout.get(c, r) {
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
            } else {
                p.rect_stroke(cr, 3.0, Stroke::new(1.0, ui.visuals().weak_text_color().gamma_multiply(0.4)), StrokeKind::Inside);
            }
        }
    }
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

pub fn app_icon() -> egui::IconData {
    // A simple drawn icon: two screens with an arrow, 64x64.
    let n = 64usize;
    let mut rgba = vec![0u8; n * n * 4];
    let mut put = |x: usize, y: usize, c: [u8; 4]| {
        if x < n && y < n {
            let i = (y * n + x) * 4;
            rgba[i..i + 4].copy_from_slice(&c);
        }
    };
    let blue = [0x2f, 0x6f, 0xd6, 255];
    let green = [0x2e, 0x9e, 0x4f, 255];
    let light = [0xf4, 0xf7, 0xff, 255];
    for (ox, oy, col) in [(2usize, 10usize, blue), (30, 24, green)] {
        for y in 0..24 {
            for x in 0..32 {
                let edge = x < 3 || y < 3 || x >= 29 || y >= 21;
                put(ox + x, oy + y, if edge { col } else { light });
            }
        }
        for y in 24..28 {
            for x in 13..19 {
                put(ox + x, oy + y, col);
            }
        }
        for x in 8..24 {
            put(ox + x, oy + 28, col);
            put(ox + x, oy + 29, col);
        }
    }
    egui::IconData { rgba, width: n as u32, height: n as u32 }
}
