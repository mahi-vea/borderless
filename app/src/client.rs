//! The client: connects to a server and lets it drive this computer's mouse and keyboard.

use crate::config::{Settings, TrustedPeer};
use crate::files;
use crate::net::Conn;
use crate::platform;
use crate::proto::{self, Msg};
use crate::secure::{pairing_code, Identity, Secure};
use crate::service::Cmd;
use crate::shared::{PairRequest, PairRole, RunState, Shared, Update};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

enum Ev {
    Msg(u64, Msg),
    Closed(u64, String),
    Clipboard(String),
    Cmd(Cmd),
}

pub fn start(settings: Settings, shared: Shared, stop: Arc<AtomicBool>, identity: Arc<Identity>) -> Result<Box<dyn Fn(Cmd) + Send>, String> {
    if !settings.auto_config && settings.server_address.trim().is_empty() {
        return Err("Type the server's IP address (shown in the server's window), or tick Auto config.".into());
    }
    let (tx, rx) = mpsc::channel::<Ev>();
    let tx2 = tx.clone();
    let shared2 = shared.clone();
    thread::Builder::new()
        .name("client".into())
        .spawn(move || run(settings, shared2, stop, tx2, rx, identity))
        .map_err(|e| e.to_string())?;
    let tx = Mutex::new(tx);
    Ok(Box::new(move |cmd| {
        if let Ok(t) = tx.lock() {
            let _ = t.send(Ev::Cmd(cmd));
        }
    }))
}

fn sleep_unless_stopped(stop: &AtomicBool, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end && !stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(50));
    }
}

/// Listen for a server announcing itself on the local network.
fn discover(stop: &AtomicBool, wait: Duration) -> Result<Option<(SocketAddr, String)>, String> {
    let sock = UdpSocket::bind(("0.0.0.0", proto::DISCOVERY_PORT))
        .map_err(|e| format!("Auto config can't listen for servers ({e}). Type the server's IP address instead."))?;
    let _ = sock.set_read_timeout(Some(Duration::from_millis(300)));
    let end = Instant::now() + wait;
    let mut buf = [0u8; 512];
    while Instant::now() < end && !stop.load(Ordering::SeqCst) {
        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let mut parts = text.splitn(3, '|');
            if parts.next() == Some(proto::DISCOVERY_MAGIC) {
                let port: u16 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(proto::DEFAULT_PORT);
                let name = parts.next().unwrap_or("server").to_string();
                return Ok(Some((SocketAddr::new(src.ip(), port), name)));
            }
        }
    }
    Ok(None)
}

fn resolve(addr: &str, port: u16) -> Option<SocketAddr> {
    let a = addr.trim();
    if let Ok(sa) = a.parse::<SocketAddr>() {
        return Some(sa);
    }
    (a, port).to_socket_addrs().ok()?.next().or_else(|| a.to_socket_addrs().ok()?.next())
}

fn run(settings: Settings, shared: Shared, stop: Arc<AtomicBool>, tx: Sender<Ev>, rx: mpsc::Receiver<Ev>, identity: Arc<Identity>) {
    let mut trusted_servers = settings.trusted_servers.clone();
    let mut denied: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut injector = match platform::new_injector() {
        Ok(i) => Some(i),
        Err(e) => {
            shared.error(format!("This computer can't be controlled remotely: {e}"));
            None
        }
    };

    let clip = if settings.clipboard_sharing {
        let t = Mutex::new(tx.clone());
        crate::clip::start(
            move |text| {
                if let Ok(t) = t.lock() {
                    let _ = t.send(Ev::Clipboard(text));
                }
            },
            stop.clone(),
        )
    } else {
        None
    };

    shared.info(format!("Client started as \"{}\"", settings.screen_name));
    let mut generation: u64 = 0;
    let mut last_error = String::new();

    'outer: while !stop.load(Ordering::SeqCst) {
        // Drop commands that came in while disconnected.
        while let Ok(ev) = rx.try_recv() {
            if let Ev::Cmd(Cmd::Stop) = ev {
                break 'outer;
            }
            if let Ev::Cmd(Cmd::SendFiles { .. }) = ev {
                shared.warn("Not connected to a server yet, so the files weren't sent.");
            }
        }

        // 1. Find the server.
        let target = if settings.auto_config {
            shared.set_state(RunState::Waiting, "Looking for a server on this network…");
            match discover(&stop, Duration::from_secs(4)) {
                Ok(Some((addr, name))) => {
                    shared.info(format!("Found server \"{}\" at {}", name, addr.ip()));
                    Some(addr)
                }
                Ok(None) => None,
                Err(e) => {
                    if e != last_error {
                        shared.warn(&e);
                        last_error = e;
                    }
                    if !settings.server_address.trim().is_empty() {
                        resolve(&settings.server_address, settings.port)
                    } else {
                        sleep_unless_stopped(&stop, 3000);
                        None
                    }
                }
            }
        } else {
            let r = resolve(&settings.server_address, settings.port);
            if r.is_none() {
                let e = format!("Can't find the address \"{}\"", settings.server_address);
                if e != last_error {
                    shared.error(&e);
                    last_error = e;
                }
            }
            r
        };
        let Some(addr) = target else {
            sleep_unless_stopped(&stop, 1000);
            continue;
        };

        // 2. Connect, encrypt, and introduce ourselves.
        shared.set_state(RunState::Waiting, format!("Connecting to {}…", addr));
        let stream = match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
            Ok(s) => s,
            Err(e) => {
                let msg = format!("Couldn't connect to {}: {}. Retrying…", addr, e);
                if msg != last_error {
                    shared.warn(&msg);
                    last_error = msg;
                }
                sleep_unless_stopped(&stop, 2000);
                continue;
            }
        };
        let secure = match Secure::client(stream, &identity) {
            Ok(s) => s,
            Err(e) => {
                let msg = format!(
                    "{} answered, but not as this app ({}). Another program, such as Barrier, may be using that port. Retrying…",
                    addr, e
                );
                if msg != last_error {
                    shared.warn(&msg);
                    last_error = msg;
                }
                sleep_unless_stopped(&stop, 3000);
                continue;
            }
        };
        let server_fp = secure.peer_fingerprint.clone();
        if denied.contains(&server_fp) {
            let _ = secure.tcp().shutdown(std::net::Shutdown::Both);
            let msg = format!("Not connecting to {}: you declined that server earlier. Press Stop and Start to ask again.", addr);
            if msg != last_error {
                shared.warn(&msg);
                last_error = msg;
            }
            sleep_unless_stopped(&stop, 5000);
            continue;
        }
        let code = pairing_code(&identity.fingerprint, &server_fp);
        let screen = injector.as_mut().map(|i| i.screen()).unwrap_or_default();

        generation += 1;
        let gen = generation;
        let t_msg = Mutex::new(tx.clone());
        let t_close = tx.clone();
        let mut receiver = files::Receiver::new(
            shared.clone(),
            "server".into(),
            settings.receive_folder.clone(),
            settings.file_receiving,
            settings.open_folder_when_received,
        );
        let ready = Arc::new(AtomicBool::new(false));
        let ready2 = ready.clone();
        let conn = match Conn::spawn(
            secure,
            move |m| {
                // Files are only accepted once both sides have approved each other.
                let m = if ready2.load(Ordering::SeqCst) {
                    match receiver.handle(m) {
                        Some(m) => m,
                        None => return,
                    }
                } else if matches!(m, Msg::FileStart { .. } | Msg::FileChunk { .. } | Msg::FileEnd { .. }) {
                    return;
                } else {
                    m
                };
                if let Msg::Welcome { server_name } = &m {
                    receiver.peer = server_name.clone();
                }
                if let Ok(t) = t_msg.lock() {
                    let _ = t.send(Ev::Msg(gen, m));
                }
            },
            move |reason| {
                let _ = t_close.send(Ev::Closed(gen, reason));
            },
        ) {
            Ok(c) => c,
            Err(e) => {
                shared.error(e.to_string());
                sleep_unless_stopped(&stop, 2000);
                continue;
            }
        };
        conn.send(Msg::Hello { version: proto::PROTOCOL_VERSION, name: settings.screen_name.clone(), screen });

        // 3. Pairing: both people approve a new pair of computers after comparing the code.
        let mut we_trust = trusted_servers.iter().any(|t| t.fingerprint == server_fp);
        let mut welcomed: Option<String> = None;
        let mut asked = false;
        let started = Instant::now();
        let pair_id = gen;
        let mut retry_ms = 2000;
        let server_name = loop {
            if stop.load(Ordering::SeqCst) {
                conn.close();
                break 'outer;
            }
            if we_trust {
                if let Some(n) = &welcomed {
                    break Some(n.clone());
                }
            }
            if started.elapsed() > Duration::from_secs(150) {
                shared.warn("Pairing wasn't finished in time.");
                break None;
            }
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Ev::Msg(g, m)) if g == gen => match m {
                    Msg::Welcome { server_name } => welcomed = Some(server_name),
                    Msg::PairingPending { server_name } => {
                        shared.info(format!(
                            "\"{}\" hasn't paired with this computer yet. Approve it on that computer; the code there should be {}.",
                            server_name, code
                        ));
                        shared.set_state(RunState::Waiting, format!("Waiting for approval on \"{}\" · code {}", server_name, code));
                        if !we_trust && !asked {
                            asked = true;
                            shared.add_pairing(PairRequest {
                                id: pair_id,
                                role: PairRole::NewServer,
                                name: server_name,
                                address: addr.ip().to_string(),
                                code: code.clone(),
                                fingerprint: server_fp.clone(),
                            });
                        }
                    }
                    Msg::Reject { reason } => {
                        shared.error(format!("The server refused this computer: {reason}"));
                        retry_ms = 8000;
                        break None;
                    }
                    _ => {}
                },
                Ok(Ev::Closed(g, reason)) if g == gen => {
                    shared.warn(format!("The server closed the connection ({reason})."));
                    break None;
                }
                Ok(Ev::Cmd(Cmd::Pair { id, allow })) if id == pair_id => {
                    shared.remove_pairing(id);
                    if allow {
                        we_trust = true;
                    } else {
                        denied.insert(server_fp.clone());
                        shared.warn("You declined that server, so it can't control this computer.");
                        break None;
                    }
                }
                Ok(Ev::Cmd(Cmd::Stop)) => {
                    conn.close();
                    break 'outer;
                }
                Ok(Ev::Cmd(Cmd::SendFiles { .. })) => shared.warn("Not connected to a server yet, so the files weren't sent."),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    // The server already trusts us but we haven't approved it yet: ask now.
                    if !asked && !we_trust && welcomed.is_some() {
                        asked = true;
                        shared.add_pairing(PairRequest {
                            id: pair_id,
                            role: PairRole::NewServer,
                            name: welcomed.clone().unwrap_or_default(),
                            address: addr.ip().to_string(),
                            code: code.clone(),
                            fingerprint: server_fp.clone(),
                        });
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break 'outer,
            }
        };
        shared.remove_pairing(pair_id);
        let Some(server_name) = server_name else {
            conn.close();
            shared.set_peers(Vec::new());
            sleep_unless_stopped(&stop, retry_ms);
            continue;
        };
        if !trusted_servers.iter().any(|t| t.fingerprint == server_fp) {
            let peer = TrustedPeer { name: server_name.clone(), fingerprint: server_fp.clone() };
            trusted_servers.push(peer.clone());
            shared.push_update(Update::TrustServer(peer));
            shared.info(format!("Paired with server \"{}\"", server_name));
        }
        ready.store(true, Ordering::SeqCst);
        last_error.clear();
        shared.info(format!("Connected securely to server \"{}\" at {}", server_name, addr.ip()));
        shared.set_peers(vec![server_name.clone()]);
        shared.set_state(RunState::Connected, format!("Connected to \"{}\"", server_name));

        // 3. Follow the server's lead.
        let mut controlled = false;
        loop {
            if stop.load(Ordering::SeqCst) {
                conn.close();
                break 'outer;
            }
            let ev = match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(ev) => ev,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break 'outer,
            };
            match ev {
                Ev::Msg(g, m) if g == gen => {
                    let Some(inj) = injector.as_mut() else { continue };
                    match m {
                        Msg::Enter { x, y } => {
                            controlled = true;
                            inj.mouse_move(x, y);
                        }
                        Msg::Leave => {
                            controlled = false;
                            inj.release_all();
                        }
                        Msg::MouseMove { x, y } => inj.mouse_move(x, y),
                        Msg::MousePush { dx, dy } => inj.mouse_push(dx, dy),
                        Msg::MouseButton { button, down } => inj.button(button, down),
                        Msg::Wheel { dx, dy } => inj.wheel(dx, dy),
                        Msg::Key { keysym, down } => inj.key(keysym, down),
                        Msg::Clipboard { text } => {
                            if let Some(c) = &clip {
                                c.set(text);
                            }
                        }
                        Msg::Ping => conn.send(Msg::Pong),
                        _ => {}
                    }
                }
                Ev::Msg(..) => {}
                Ev::Closed(g, reason) if g == gen => {
                    if controlled {
                        if let Some(i) = injector.as_mut() {
                            i.release_all();
                        }
                    }
                    shared.warn(format!("Lost the connection to the server ({reason}). Reconnecting…"));
                    shared.set_peers(Vec::new());
                    sleep_unless_stopped(&stop, 1000);
                    break;
                }
                Ev::Closed(..) => {}
                Ev::Clipboard(text) => conn.send(Msg::Clipboard { text }),
                Ev::Cmd(Cmd::SendFiles { paths, .. }) => {
                    files::send_paths(conn.clone(), server_name.clone(), paths, shared.clone());
                }
                Ev::Cmd(Cmd::Pair { id, .. }) => shared.remove_pairing(id),
                Ev::Cmd(Cmd::Stop) => {
                    conn.close();
                    break 'outer;
                }
            }
        }
    }
    if let Some(i) = injector.as_mut() {
        i.release_all();
    }
    shared.info("Client stopped");
    shared.set_state(RunState::Stopped, "Not running");
}
