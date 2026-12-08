//! One encrypted connection: a reader thread and a writer thread.
//! Input events go through a fast lane; file chunks go through a slow, bounded lane so a big
//! transfer never makes the mouse lag.

use crate::proto::{read_msg, write_msg, Msg};
use crate::secure::{Secure, SecureWriter};
use std::io::{BufReader, BufWriter, Write};
use std::net::{IpAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[derive(Clone)]
pub struct Conn {
    fast: Sender<Msg>,
    slow: SyncSender<Msg>,
    alive: Arc<AtomicBool>,
    stream: Arc<TcpStream>,
}

impl Conn {
    /// Wrap a connected stream. `on_msg` runs on the reader thread for every message; `on_close`
    /// runs once when the connection ends.
    pub fn spawn(
        secure: Secure,
        mut on_msg: impl FnMut(Msg) + Send + 'static,
        on_close: impl FnOnce(String) + Send + 'static,
    ) -> std::io::Result<Conn> {
        let stream = secure.tcp().try_clone()?;
        stream.set_nodelay(true).ok();
        stream.set_read_timeout(None).ok();
        let read_half = secure.reader()?;
        let write_half = secure.writer()?;
        let (fast_tx, fast_rx) = mpsc::channel::<Msg>();
        let (slow_tx, slow_rx) = mpsc::sync_channel::<Msg>(6);
        let alive = Arc::new(AtomicBool::new(true));
        let stream = Arc::new(stream);

        let a = alive.clone();
        let s2 = stream.clone();
        thread::Builder::new().name("net-writer".into()).spawn(move || {
            writer_loop(write_half, fast_rx, slow_rx, &a);
            a.store(false, Ordering::SeqCst);
            let _ = s2.shutdown(std::net::Shutdown::Both);
        })?;

        let a = alive.clone();
        let s3 = stream.clone();
        thread::Builder::new().name("net-reader".into()).spawn(move || {
            let mut r = BufReader::with_capacity(256 * 1024, read_half);
            let reason = loop {
                match read_msg(&mut r) {
                    Ok(m) => on_msg(m),
                    Err(e) => {
                        break match e.kind() {
                            std::io::ErrorKind::UnexpectedEof => "the other computer closed the connection".to_string(),
                            _ => e.to_string(),
                        }
                    }
                }
                if !a.load(Ordering::SeqCst) {
                    break "connection closed".to_string();
                }
            };
            a.store(false, Ordering::SeqCst);
            let _ = s3.shutdown(std::net::Shutdown::Both);
            on_close(reason);
        })?;

        Ok(Conn { fast: fast_tx, slow: slow_tx, alive, stream })
    }

    pub fn send(&self, m: Msg) {
        let _ = self.fast.send(m);
    }

    /// Blocking send on the bulk lane (used by file senders). Fails when the connection is gone.
    pub fn send_bulk(&self, m: Msg) -> Result<(), ()> {
        if !self.is_alive() {
            return Err(());
        }
        self.slow.send(m).map_err(|_| ())
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn close(&self) {
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    #[allow(dead_code)]
    pub fn peer_ip(&self) -> Option<IpAddr> {
        self.stream.peer_addr().ok().map(|a| a.ip())
    }
}

fn writer_loop(stream: SecureWriter, fast: Receiver<Msg>, slow: Receiver<Msg>, alive: &AtomicBool) {
    let mut w = BufWriter::with_capacity(128 * 1024, stream);
    let mut idle_ticks = 0u32;
    loop {
        if !alive.load(Ordering::SeqCst) {
            return;
        }
        let mut wrote = false;
        // Everything waiting in the fast lane first.
        loop {
            match fast.try_recv() {
                Ok(m) => {
                    if write_msg(&mut w, &m).is_err() {
                        return;
                    }
                    wrote = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return drain_bulk(&mut w, &slow),
            }
        }
        // Then one bulk message.
        if let Ok(m) = slow.try_recv() {
            if write_msg(&mut w, &m).is_err() {
                return;
            }
            wrote = true;
        }
        if wrote {
            if w.flush().is_err() {
                return;
            }
            idle_ticks = 0;
            continue;
        }
        match fast.recv_timeout(Duration::from_millis(3)) {
            Ok(m) => {
                if write_msg(&mut w, &m).is_err() || w.flush().is_err() {
                    return;
                }
                idle_ticks = 0;
            }
            Err(RecvTimeoutError::Timeout) => {
                idle_ticks += 1;
                // Keep-alive every ~3 seconds so dead links are noticed.
                if idle_ticks > 1000 {
                    idle_ticks = 0;
                    if write_msg(&mut w, &Msg::Ping).is_err() || w.flush().is_err() {
                        return;
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return drain_bulk(&mut w, &slow),
        }
    }
}

/// Every handle to the connection is gone: finish sending queued file data, then stop.
fn drain_bulk(w: &mut BufWriter<SecureWriter>, slow: &Receiver<Msg>) {
    while let Ok(m) = slow.recv() {
        if write_msg(w, &m).is_err() {
            return;
        }
    }
    let _ = w.flush();
}

/// This computer's IPv4 addresses, most useful first.
pub fn local_addresses() -> Vec<String> {
    let mut v: Vec<String> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter(|i| {
            // Skip virtual adapters (containers, VMs) that other computers can't reach.
            let n = i.name.to_ascii_lowercase();
            !["docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "lxc", "tailscale", "zt"].iter().any(|p| n.starts_with(p))
                && !n.contains("vethernet")
        })
        .filter_map(|i| match i.ip() {
            IpAddr::V4(a) if !a.is_link_local() => Some(a.to_string()),
            _ => None,
        })
        .collect();
    v.sort_by_key(|a| if a.starts_with("192.168.") || a.starts_with("10.") { 0 } else { 1 });
    v.dedup();
    v
}
