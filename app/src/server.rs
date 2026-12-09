//! The server: owns the real mouse and keyboard and moves them between screens.

use crate::clip::ClipHandle;
use crate::config::{Layout, Settings, Side, TrustedPeer};
use crate::files;
use crate::net::Conn;
use crate::platform::{self, Capture, InputEvent};
use crate::proto::{self, read_msg, write_msg, Msg, ScreenRect};
use crate::secure::{pairing_code, Identity, Secure, SecureWriter};
use crate::service::Cmd;
use crate::shared::{PairRequest, PairRole, RunState, Shared, Update};
use std::net::{TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

enum Ev {
    Input(InputEvent),
    Hello { secure: Secure, name: String, screen: ScreenRect, version: u32 },
    Msg { id: u64, msg: Msg },
    Closed { id: u64, reason: String },
    Clipboard(String),
    Cmd(Cmd),
}

/// A new computer waiting for the person to approve it.
struct Pending {
    id: u64,
    secure: Secure,
    writer: SecureWriter,
    name: String,
    screen: ScreenRect,
    version: u32,
    ip: String,
    since: Instant,
}

const PAIRING_TIMEOUT: Duration = Duration::from_secs(120);

struct Client {
    id: u64,
    name: String,
    conn: Conn,
    screen: ScreenRect,
    /// Protocol version the client speaks.
    version: u32,
}

pub fn start(
    settings: Settings,
    shared: Shared,
    stop: Arc<AtomicBool>,
    identity: Arc<Identity>,
) -> Result<Box<dyn Fn(Cmd) + Send>, String> {
    let listener = TcpListener::bind(("0.0.0.0", settings.port)).map_err(|e| {
        format!(
            "Port {} is already in use by another program ({}). It may be another copy of this app or a different \
             mouse-sharing tool such as Barrier. Quit that program, or pick another port in Edit > Settings on every computer.",
            settings.port, e
        )
    })?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;

    let (tx, rx) = mpsc::channel::<Ev>();

    let tx_in = Mutex::new(tx.clone());
    let capture = platform::start_capture(Box::new(move |ev| {
        if let Ok(t) = tx_in.lock() {
            let _ = t.send(Ev::Input(ev));
        }
    }))
    .map_err(|e| format!("Couldn't watch this computer's mouse and keyboard: {e}"))?;

    // Accept loop.
    {
        let identity = identity.clone();
        let tx = tx.clone();
        let stop = stop.clone();
        let shared = shared.clone();
        thread::Builder::new()
            .name("accept".into())
            .spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, addr)) => {
                            let tx = tx.clone();
                            let shared = shared.clone();
                            let identity = identity.clone();
                            thread::spawn(move || {
                                let _ = stream.set_nonblocking(false);
                                let secure = match Secure::server(stream, &identity) {
                                    Ok(s) => s,
                                    Err(e) => {
                                        shared.warn(format!(
                                            "Refused a connection from {}: it failed the encrypted handshake ({}). \
                                             It may be an older version of this app or a different program.",
                                            addr.ip(),
                                            e
                                        ));
                                        return;
                                    }
                                };
                                let _ = secure.tcp().set_read_timeout(Some(Duration::from_secs(5)));
                                let hello = secure.reader().and_then(|mut r| read_msg(&mut r));
                                match hello {
                                    Ok(Msg::Hello { version, name, screen }) => {
                                        let _ = secure.tcp().set_read_timeout(None);
                                        let _ = tx.send(Ev::Hello { secure, name, screen, version });
                                    }
                                    _ => shared.warn(format!("Ignored a connection from {} that didn't introduce itself", addr.ip())),
                                }
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(60)),
                        Err(_) => thread::sleep(Duration::from_millis(200)),
                    }
                }
            })
            .map_err(|e| e.to_string())?;
    }

    // Let clients with "Auto config" find us.
    {
        let stop = stop.clone();
        let payload = format!("{}|{}|{}", proto::DISCOVERY_MAGIC, settings.port, settings.screen_name);
        thread::spawn(move || {
            let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) else { return };
            let _ = sock.set_broadcast(true);
            while !stop.load(Ordering::SeqCst) {
                let _ = sock.send_to(payload.as_bytes(), ("255.255.255.255", proto::DISCOVERY_PORT));
                for _ in 0..20 {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
    }

    let clip = if settings.clipboard_sharing {
        let tx = Mutex::new(tx.clone());
        let c = crate::clip::start(
            move |t| {
                if let Ok(tx) = tx.lock() {
                    let _ = tx.send(Ev::Clipboard(t));
                }
            },
            stop.clone(),
        );
        if c.is_none() {
            shared.warn("The clipboard isn't available, so clipboard sharing is off.");
        }
        c
    } else {
        None
    };

    let addrs = crate::net::local_addresses();
    shared.info(format!(
        "Server started as \"{}\" on port {}. This computer's addresses: {}",
        settings.screen_name,
        settings.port,
        if addrs.is_empty() { "none found".to_string() } else { addrs.join(", ") }
    ));
    shared.set_state(RunState::Waiting, "Running, waiting for other computers to connect");
    shared.set_active_screen(Some(settings.screen_name.clone()));

    let local = capture.screen();
    let core = Core {
        layout: settings.layout.clone(),
        settings,
        shared: shared.clone(),
        capture,
        local,
        clients: Vec::new(),
        active: None,
        pos: (0, 0),
        edge_side: None,
        edge_since: Instant::now(),
        last_tap: None,
        tap_ok: false,
        clip,
        tx: tx.clone(),
        stop: stop.clone(),
        identity,
        pending: Vec::new(),
    };
    thread::Builder::new().name("server".into()).spawn(move || core.run(rx)).map_err(|e| e.to_string())?;

    let tx = Mutex::new(tx);
    Ok(Box::new(move |cmd| {
        if let Ok(t) = tx.lock() {
            let _ = t.send(Ev::Cmd(cmd));
        }
    }))
}

struct Core {
    settings: Settings,
    layout: Layout,
    shared: Shared,
    capture: Box<dyn Capture>,
    local: ScreenRect,
    clients: Vec<Client>,
    active: Option<u64>,
    pos: (i32, i32),
    edge_side: Option<Side>,
    edge_since: Instant,
    last_tap: Option<(Side, Instant)>,
    tap_ok: bool,
    clip: Option<ClipHandle>,
    tx: Sender<Ev>,
    stop: Arc<AtomicBool>,
    identity: Arc<Identity>,
    pending: Vec<Pending>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

impl Core {
    fn run(mut self, rx: mpsc::Receiver<Ev>) {
        loop {
            let ev = match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(ev) => ev,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.expire_pending();
                    if self.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            match ev {
                Ev::Input(i) => self.on_input(i),
                Ev::Hello { secure, name, screen, version } => self.on_hello(secure, name, screen, version),
                Ev::Msg { id, msg } => self.on_msg(id, msg),
                Ev::Closed { id, reason } => self.on_closed(id, &reason),
                Ev::Clipboard(text) => {
                    for c in &self.clients {
                        c.conn.send(Msg::Clipboard { text: text.clone() });
                    }
                }
                Ev::Cmd(Cmd::SendFiles { to, paths }) => {
                    if let Some(c) = self.clients.iter().find(|c| c.name == to) {
                        files::send_paths(c.conn.clone(), c.name.clone(), paths, self.shared.clone());
                    } else {
                        self.shared.warn(format!("\"{}\" isn't connected, so the files weren't sent.", to));
                    }
                }
                Ev::Cmd(Cmd::Pair { id, allow }) => self.on_pair_decision(id, allow),
                Ev::Cmd(Cmd::Stop) => break,
            }
            if self.stop.load(Ordering::SeqCst) {
                break;
            }
        }
        // Shut down.
        if self.active.is_some() {
            let (x, y) = self.local.center();
            self.capture.leave_remote(x, y);
        }
        self.capture.stop();
        for c in &self.clients {
            c.conn.close();
        }
        for p in self.pending.drain(..) {
            close_tcp(&p.secure);
        }
        self.shared.info("Server stopped");
        self.shared.set_state(RunState::Stopped, "Not running");
    }

    fn client(&self, id: u64) -> Option<&Client> {
        self.clients.iter().find(|c| c.id == id)
    }

    fn client_by_name(&self, name: &str) -> Option<&Client> {
        self.clients.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }

    fn publish_peers(&self) {
        self.shared.set_peers(self.clients.iter().map(|c| c.name.clone()).collect());
        if self.clients.is_empty() {
            self.shared.set_state(RunState::Waiting, "Running, waiting for other computers to connect");
        } else {
            let n = self.clients.len();
            self.shared.set_state(RunState::Connected, format!("Running, {} computer{} connected", n, if n == 1 { "" } else { "s" }));
        }
    }

    fn on_hello(&mut self, secure: Secure, name: String, screen: ScreenRect, version: u32) {
        let ip = secure.tcp().peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
        let Ok(mut writer) = secure.writer() else { return };
        let reject = |w: &mut SecureWriter, s: &Secure, reason: String| {
            let _ = write_msg(w, &Msg::Reject { reason });
            close_tcp(s);
        };
        if !(proto::MIN_PROTOCOL_VERSION..=proto::PROTOCOL_VERSION).contains(&version) {
            self.shared.warn(format!("\"{}\" ({}) runs a different version and can't connect", name, ip));
            reject(&mut writer, &secure, "Different version of the app; please update both computers.".into());
            return;
        }
        let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect::<String>().trim().to_string();
        let in_use = name.eq_ignore_ascii_case(&self.settings.screen_name)
            || self.client_by_name(&name).is_some()
            || self.pending.iter().any(|p| p.name.eq_ignore_ascii_case(&name));
        if name.is_empty() || in_use {
            self.shared.warn(format!("Refused \"{}\" ({}): that screen name is already in use", name, ip));
            reject(&mut writer, &secure, format!("The screen name \"{}\" is already in use. Pick another name in Settings.", name));
            return;
        }
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        if self.settings.trusts_client(&secure.peer_fingerprint).is_some() {
            self.accept(id, secure, writer, name, screen, version, ip);
            return;
        }
        // Not paired yet: the person has to approve it here, after comparing codes.
        if self.pending.len() >= 3 {
            reject(&mut writer, &secure, "The server is busy with other pairing requests. Try again in a minute.".into());
            return;
        }
        let code = pairing_code(&self.identity.fingerprint, &secure.peer_fingerprint);
        if write_msg(&mut writer, &Msg::PairingPending { server_name: self.settings.screen_name.clone() }).is_err() {
            return;
        }
        self.shared.info(format!(
            "New computer \"{}\" ({}) wants to connect. Check that it shows the code {} and approve it in this window.",
            name, ip, code
        ));
        self.shared.add_pairing(PairRequest {
            id,
            role: PairRole::NewClient,
            name: name.clone(),
            address: ip.clone(),
            code,
            fingerprint: secure.peer_fingerprint.clone(),
        });
        self.pending.push(Pending { id, secure, writer, name, screen, version, ip, since: Instant::now() });
    }

    fn on_pair_decision(&mut self, id: u64, allow: bool) {
        let Some(idx) = self.pending.iter().position(|p| p.id == id) else { return };
        let mut p = self.pending.remove(idx);
        self.shared.remove_pairing(id);
        if allow {
            let peer = TrustedPeer { name: p.name.clone(), fingerprint: p.secure.peer_fingerprint.clone() };
            self.settings.trusted_clients.retain(|t| t.fingerprint != peer.fingerprint);
            self.settings.trusted_clients.push(peer.clone());
            self.shared.push_update(Update::TrustClient(peer));
            self.shared.info(format!("Paired with \"{}\"", p.name));
            self.accept(p.id, p.secure, p.writer, p.name, p.screen, p.version, p.ip);
        } else {
            self.shared.warn(format!("Declined \"{}\" ({})", p.name, p.ip));
            let _ = write_msg(&mut p.writer, &Msg::Reject { reason: "The server's owner declined this computer.".into() });
            close_tcp(&p.secure);
        }
    }

    fn expire_pending(&mut self) {
        let expired: Vec<u64> = self.pending.iter().filter(|p| p.since.elapsed() > PAIRING_TIMEOUT).map(|p| p.id).collect();
        for id in expired {
            if let Some(idx) = self.pending.iter().position(|p| p.id == id) {
                let mut p = self.pending.remove(idx);
                self.shared.remove_pairing(id);
                self.shared.warn(format!("Nobody approved \"{}\" in time, so it was turned away", p.name));
                let _ = write_msg(&mut p.writer, &Msg::Reject { reason: "Nobody approved this computer on the server in time.".into() });
                close_tcp(&p.secure);
            }
        }
    }

    /// Let a trusted computer in.
    #[allow(clippy::too_many_arguments)]
    fn accept(
        &mut self,
        id: u64,
        secure: Secure,
        mut writer: SecureWriter,
        name: String,
        screen: ScreenRect,
        version: u32,
        ip: String,
    ) {
        if !self.layout.contains(&name) {
            if self.layout.auto_place(&name, &self.settings.screen_name) {
                self.shared.info(format!("\"{}\" was added next to this computer. Use Configure Server to move it.", name));
                self.shared.push_update(Update::Layout(self.layout.clone()));
            } else {
                self.shared.warn(format!("Refused \"{}\": there is no free spot next to this computer in the layout", name));
                let _ = write_msg(&mut writer, &Msg::Reject { reason: "There's no room for this screen in the server's layout.".into() });
                close_tcp(&secure);
                return;
            }
        }
        if write_msg(&mut writer, &Msg::Welcome { server_name: self.settings.screen_name.clone() }).is_err() {
            return;
        }
        let tx_msg = Mutex::new(self.tx.clone());
        let tx_close = self.tx.clone();
        let mut receiver = files::Receiver::new(
            self.shared.clone(),
            name.clone(),
            self.settings.receive_folder.clone(),
            self.settings.file_receiving,
            self.settings.open_folder_when_received,
        );
        let conn = Conn::spawn(
            secure,
            move |m| {
                if let Some(other) = receiver.handle(m) {
                    if let Ok(t) = tx_msg.lock() {
                        let _ = t.send(Ev::Msg { id, msg: other });
                    }
                }
            },
            move |reason| {
                let _ = tx_close.send(Ev::Closed { id, reason });
            },
        );
        match conn {
            Ok(conn) => {
                self.shared.info(format!("\"{}\" connected securely from {} (screen {}×{})", name, ip, screen.w, screen.h));
                self.clients.push(Client { id, name, conn, screen, version });
                self.publish_peers();
                self.update_edges();
            }
            Err(e) => self.shared.error(format!("Connection setup failed: {e}")),
        }
    }

    fn on_closed(&mut self, id: u64, reason: &str) {
        let Some(idx) = self.clients.iter().position(|c| c.id == id) else { return };
        let c = self.clients.remove(idx);
        self.shared.warn(format!("\"{}\" disconnected ({})", c.name, reason));
        if self.active == Some(id) {
            self.active = None;
            let (x, y) = self.local.center();
            self.capture.leave_remote(x, y);
            self.shared.set_active_screen(Some(self.settings.screen_name.clone()));
        }
        self.publish_peers();
        self.update_edges();
    }

    /// Tell the capture which screen edges lead to a connected computer.
    fn update_edges(&mut self) {
        let sides: Vec<Side> = [Side::Left, Side::Right, Side::Top, Side::Bottom]
            .into_iter()
            .filter(|s| {
                self.layout
                    .neighbor(&self.settings.screen_name, *s)
                    .is_some_and(|n| self.client_by_name(&n).is_some())
            })
            .collect();
        self.capture.set_edges(&sides);
    }

    fn on_msg(&mut self, id: u64, msg: Msg) {
        match msg {
            Msg::Clipboard { text } => {
                if let Some(c) = &self.clip {
                    c.set(text.clone());
                }
                for c in self.clients.iter().filter(|c| c.id != id) {
                    c.conn.send(Msg::Clipboard { text: text.clone() });
                }
            }
            Msg::Ping => {
                if let Some(c) = self.client(id) {
                    c.conn.send(Msg::Pong);
                }
            }
            Msg::Hello { screen, .. } => {
                if let Some(c) = self.clients.iter_mut().find(|c| c.id == id) {
                    c.screen = screen;
                }
            }
            _ => {}
        }
    }

    fn on_input(&mut self, ev: InputEvent) {
        // The screen size can change (and on Wayland is only known once the desktop answers).
        self.local = self.capture.screen();
        match ev {
            InputEvent::LocalPos(x, y) => self.on_local_pos(x, y),
            InputEvent::RelMove(dx, dy) => self.on_rel_move(dx, dy),
            InputEvent::GrabFailed => {
                if let Some(id) = self.active.take() {
                    if let Some(c) = self.client(id) {
                        c.conn.send(Msg::Leave);
                    }
                    self.shared.set_active_screen(Some(self.settings.screen_name.clone()));
                    self.shared.warn("Couldn't take over the mouse and keyboard (another program is holding them, e.g. an open menu). Try again.");
                }
            }
            InputEvent::Returned => {
                if let Some(id) = self.active.take() {
                    if let Some(c) = self.client(id) {
                        c.conn.send(Msg::Leave);
                    }
                    self.shared.set_active_screen(Some(self.settings.screen_name.clone()));
                }
            }
            InputEvent::Unavailable(why) => self.shared.error(why),
            InputEvent::Button(b, down) => self.forward(Msg::MouseButton { button: b, down }),
            InputEvent::Wheel(dx, dy) => self.forward(Msg::Wheel { dx, dy }),
            InputEvent::Key(keysym, down) => self.forward(Msg::Key { keysym, down }),
        }
    }

    fn forward(&self, m: Msg) {
        if let Some(c) = self.active.and_then(|id| self.client(id)) {
            c.conn.send(m);
        }
    }

    fn on_local_pos(&mut self, x: i32, y: i32) {
        if self.active.is_some() {
            return;
        }
        let r = self.local;
        let side = if x <= r.x {
            Side::Left
        } else if x >= r.right() {
            Side::Right
        } else if y <= r.y {
            Side::Top
        } else if y >= r.bottom() {
            Side::Bottom
        } else {
            self.edge_side = None;
            return;
        };
        let Some(target) = self.layout.neighbor(&self.settings.screen_name, side) else { return };
        let Some(client_id) = self.client_by_name(&target).map(|c| c.id) else { return };

        let now = Instant::now();
        if self.edge_side != Some(side) {
            self.edge_side = Some(side);
            self.edge_since = now;
            self.tap_ok = self
                .last_tap
                .is_some_and(|(s, t)| s == side && now.duration_since(t) <= Duration::from_millis(self.settings.double_tap_ms));
            self.last_tap = Some((side, now));
        }
        let need_delay = self.settings.switch_delay_enabled;
        let need_tap = self.settings.switch_double_tap;
        let ok = (!need_delay && !need_tap)
            || (need_delay && now.duration_since(self.edge_since) >= Duration::from_millis(self.settings.switch_delay_ms))
            || (need_tap && self.tap_ok);
        if !ok {
            return;
        }
        let frac = along(side, r, x, y);
        self.edge_side = None;
        self.last_tap = None;
        self.enter_client(client_id, side, frac, true);
    }

    fn enter_client(&mut self, id: u64, side: Side, frac: f32, from_local: bool) {
        let Some((cr, conn, name)) = self.client(id).map(|c| (c.screen, c.conn.clone(), c.name.clone())) else { return };
        let (x, y) = entry_point(side, cr, frac);
        if from_local {
            self.capture.enter_remote();
        }
        conn.send(Msg::Enter { x, y });
        conn.send(Msg::MouseMove { x, y });
        self.active = Some(id);
        self.pos = (x, y);
        self.shared.set_active_screen(Some(name));
    }

    fn on_rel_move(&mut self, dx: i32, dy: i32) {
        let Some(id) = self.active else { return };
        let Some(c) = self.client(id).map(|c| (c.screen, c.conn.clone(), c.name.clone(), c.version)) else { return };
        let (cr, conn, cname, cversion) = c;
        let (nx, ny) = (self.pos.0 + dx, self.pos.1 + dy);
        let side = if nx < cr.x {
            Some(Side::Left)
        } else if nx > cr.right() {
            Some(Side::Right)
        } else if ny < cr.y {
            Some(Side::Top)
        } else if ny > cr.bottom() {
            Some(Side::Bottom)
        } else {
            None
        };
        if let Some(side) = side {
            if let Some(nb) = self.layout.neighbor(&cname, side) {
                let frac = along(side, cr, nx.clamp(cr.x, cr.right()), ny.clamp(cr.y, cr.bottom()));
                if nb.eq_ignore_ascii_case(&self.settings.screen_name) {
                    conn.send(Msg::Leave);
                    self.active = None;
                    let (x, y) = entry_point(side, self.local, frac);
                    // Keep away from the far edges so we don't bounce straight back.
                    let x = x.clamp(self.local.x + 1, self.local.right() - 1);
                    let y = y.clamp(self.local.y + 1, self.local.bottom() - 1);
                    self.capture.leave_remote(x, y);
                    self.edge_side = None;
                    self.shared.set_active_screen(Some(self.settings.screen_name.clone()));
                    return;
                }
                if let Some(next) = self.client_by_name(&nb).map(|n| n.id) {
                    conn.send(Msg::Leave);
                    self.enter_client(next, side, frac, false);
                    return;
                }
            }
        }
        let p = (nx.clamp(cr.x, cr.right()), ny.clamp(cr.y, cr.bottom()));
        if p != self.pos {
            self.pos = p;
            conn.send(Msg::MouseMove { x: p.0, y: p.1 });
        }
        // Pushed past an edge that leads nowhere: pass the push on, so the client's desktop can
        // react to it (an auto-hiding dock or panel only appears when pushed against).
        let push = (nx - p.0, ny - p.1);
        if push != (0, 0) && cversion >= 3 {
            conn.send(Msg::MousePush { dx: push.0, dy: push.1 });
        }
    }
}

fn close_tcp(s: &Secure) {
    let _ = s.tcp().shutdown(std::net::Shutdown::Both);
}

/// How far along the crossed edge the pointer is (0..1).
fn along(side: Side, r: ScreenRect, x: i32, y: i32) -> f32 {
    match side {
        Side::Left | Side::Right => (y - r.y) as f32 / (r.h - 1).max(1) as f32,
        Side::Top | Side::Bottom => (x - r.x) as f32 / (r.w - 1).max(1) as f32,
    }
    .clamp(0.0, 1.0)
}

/// Where the pointer appears on screen `r` after crossing its neighbour's `side` edge.
fn entry_point(side: Side, r: ScreenRect, frac: f32) -> (i32, i32) {
    let fy = r.y + (frac * (r.h - 1) as f32).round() as i32;
    let fx = r.x + (frac * (r.w - 1) as f32).round() as i32;
    match side {
        Side::Right => (r.x + 1, fy),
        Side::Left => (r.right() - 1, fy),
        Side::Bottom => (fx, r.y + 1),
        Side::Top => (fx, r.bottom() - 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entry_points() {
        let r = ScreenRect { x: 0, y: 0, w: 1920, h: 1080 };
        assert_eq!(entry_point(Side::Right, r, 0.5), (1, 540));
        assert_eq!(entry_point(Side::Left, r, 0.0), (1918, 0));
        assert!((along(Side::Right, r, 1919, 1079) - 1.0).abs() < 1e-6);
    }

    fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn log_has(s: &str) -> bool {
        crate::platform::mock::LOG.lock().unwrap().iter().any(|l| l == s)
    }

    /// A real server and client talking over loopback, with stand-in mouse/keyboard.
    #[test]
    fn server_and_client_end_to_end() {
        use crate::platform::mock;
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let base = std::env::temp_dir().join(format!("borderless-e2e-{port}"));
        let mut ss = Settings::default();
        ss.mode = crate::config::Mode::Server;
        ss.screen_name = "srv".into();
        ss.layout = Layout::with_server("srv");
        ss.port = port;
        ss.clipboard_sharing = false;
        ss.receive_folder = base.join("server-inbox");
        let mut cs = ss.clone();
        cs.mode = crate::config::Mode::Client;
        cs.screen_name = "cli".into();
        cs.server_address = "127.0.0.1".into();
        cs.auto_config = false;
        cs.receive_folder = base.join("client-inbox");

        let s_shared = Shared::new();
        let c_shared = Shared::new();
        let s_stop = Arc::new(AtomicBool::new(false));
        let c_stop = Arc::new(AtomicBool::new(false));
        let s_id = Arc::new(Identity::generate().unwrap());
        let c_id = Arc::new(Identity::generate().unwrap());
        let s_cmd = start(ss, s_shared.clone(), s_stop.clone(), s_id.clone()).unwrap();
        let c_cmd = crate::client::start(cs, c_shared.clone(), c_stop.clone(), c_id.clone()).unwrap();

        // Neither computer knows the other: both must be asked, with the same code.
        wait_for("server pairing prompt", || !s_shared.lock().pairing.is_empty());
        wait_for("client pairing prompt", || !c_shared.lock().pairing.is_empty());
        let sp = s_shared.lock().pairing[0].clone();
        let cp = c_shared.lock().pairing[0].clone();
        assert_eq!(sp.code, cp.code);
        assert_eq!(sp.fingerprint, c_id.fingerprint);
        assert_eq!(cp.fingerprint, s_id.fingerprint);
        assert!(s_shared.lock().peers.is_empty(), "nobody gets in before approval");
        s_cmd(Cmd::Pair { id: sp.id, allow: true });
        c_cmd(Cmd::Pair { id: cp.id, allow: true });

        wait_for("client to connect", || s_shared.lock().peers == vec!["cli".to_string()]);
        wait_for("client to see server", || c_shared.lock().peers == vec!["srv".to_string()]);
        // Both remember each other.
        let s_updates = s_shared.lock().updates.clone();
        assert!(s_updates.iter().any(|u| matches!(u, Update::TrustClient(p) if p.fingerprint == c_id.fingerprint)));
        let c_updates = c_shared.lock().updates.clone();
        assert!(c_updates.iter().any(|u| matches!(u, Update::TrustServer(p) if p.fingerprint == s_id.fingerprint)));
        // The new client was placed to the right of the server.
        let placed = s_updates
            .iter()
            .find_map(|u| if let Update::Layout(l) = u { Some(l.clone()) } else { None })
            .expect("layout update");
        assert_eq!(placed.neighbor("srv", Side::Right).as_deref(), Some("cli"));

        // Pointer hits the right edge: control moves to the client, entering at its left edge.
        mock::emit(InputEvent::LocalPos(1919, 540));
        wait_for("capture to start", || log_has("capture enter"));
        wait_for("client pointer to appear", || log_has("move 1 360"));
        assert_eq!(s_shared.lock().active_screen.as_deref(), Some("cli"));

        // Typing and clicking are played back on the client.
        mock::emit(InputEvent::Key(0x61, true));
        mock::emit(InputEvent::Key(0x61, false));
        mock::emit(InputEvent::Button(1, true));
        mock::emit(InputEvent::Wheel(0, 120));
        mock::emit(InputEvent::RelMove(100, 50));
        wait_for("key", || log_has("key 0x61 false"));
        wait_for("button", || log_has("button 1 true"));
        wait_for("wheel", || log_has("wheel 0 120"));
        wait_for("relative move", || log_has("move 101 410"));

        // Pushing past the bottom edge (nothing below): pinned to the edge, and the extra push
        // is passed on as relative movement.
        mock::emit(InputEvent::RelMove(0, 400));
        wait_for("pinned to bottom edge", || log_has("move 101 719"));
        wait_for("push passed on", || log_has("push 0 91"));
        mock::emit(InputEvent::RelMove(0, -309));
        wait_for("back up", || log_has("move 101 410"));

        // Moving back off the client's left edge returns to the server's right side.
        mock::emit(InputEvent::RelMove(-500, 0));
        wait_for("return to server", || {
            mock::LOG.lock().unwrap().iter().any(|l| l.starts_with("capture leave 1918 ") && l[19..].parse::<i32>().is_ok_and(|y| (610..=620).contains(&y)))
        });
        assert_eq!(s_shared.lock().active_screen.as_deref(), Some("srv"));
        wait_for("client lets go of keys", || log_has("release_all"));

        // Files both ways.
        let src = base.join("outbox");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("from-client.txt"), b"client says hi").unwrap();
        std::fs::write(src.join("from-server.txt"), b"server says hi").unwrap();
        c_cmd(Cmd::SendFiles { to: "srv".into(), paths: vec![src.join("from-client.txt")] });
        s_cmd(Cmd::SendFiles { to: "cli".into(), paths: vec![src.join("from-server.txt")] });
        let a = base.join("server-inbox").join("from-client.txt");
        let b = base.join("client-inbox").join("from-server.txt");
        wait_for("file at server", || std::fs::read(&a).ok().as_deref() == Some(&b"client says hi"[..]));
        wait_for("file at client", || std::fs::read(&b).ok().as_deref() == Some(&b"server says hi"[..]));

        c_stop.store(true, Ordering::SeqCst);
        c_cmd(Cmd::Stop);
        wait_for("server to notice", || s_shared.lock().peers.is_empty());
        s_stop.store(true, Ordering::SeqCst);
        s_cmd(Cmd::Stop);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A computer the person declines never gets control, files or the clipboard.
    #[test]
    fn declined_client_is_turned_away() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut ss = Settings::default();
        ss.screen_name = "srv2".into();
        ss.layout = Layout::with_server("srv2");
        ss.port = port;
        ss.clipboard_sharing = false;
        let mut cs = ss.clone();
        cs.mode = crate::config::Mode::Client;
        cs.screen_name = "intruder".into();
        cs.server_address = "127.0.0.1".into();
        cs.auto_config = false;
        let (s_shared, c_shared) = (Shared::new(), Shared::new());
        let (s_stop, c_stop) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let s_cmd = start(ss, s_shared.clone(), s_stop.clone(), Arc::new(Identity::generate().unwrap())).unwrap();
        let c_cmd = crate::client::start(cs, c_shared.clone(), c_stop.clone(), Arc::new(Identity::generate().unwrap())).unwrap();
        wait_for("server pairing prompt", || !s_shared.lock().pairing.is_empty());
        let id = s_shared.lock().pairing[0].id;
        s_cmd(Cmd::Pair { id, allow: false });
        wait_for("client to be told", || c_shared.lock().log.iter().any(|l| l.text.contains("declined")));
        assert!(s_shared.lock().peers.is_empty());
        assert!(s_shared.lock().updates.iter().all(|u| !matches!(u, Update::TrustClient(_))));
        c_stop.store(true, Ordering::SeqCst);
        c_cmd(Cmd::Stop);
        s_stop.store(true, Ordering::SeqCst);
        s_cmd(Cmd::Stop);
    }
}
