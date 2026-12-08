//! Sending and receiving files (and whole folders) over a connection.

use crate::net::Conn;
use crate::proto::Msg;
use crate::shared::{Direction, Shared, TransferStatus};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime};

const CHUNK: usize = 32 * 1024;

fn new_id() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let t = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    (t << 12) ^ COUNTER.fetch_add(1, Ordering::SeqCst)
}

/// Expand the chosen paths into (file on disk, name to send). Folders keep their structure.
fn expand(paths: &[PathBuf]) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for p in paths {
        let base = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
        if p.is_dir() {
            walk(p, &base, &mut out, 0);
        } else if p.is_file() {
            out.push((p.clone(), base));
        }
    }
    out
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<(PathBuf, String)>, depth: u32) {
    if depth > 32 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let name = format!("{}/{}", prefix, e.file_name().to_string_lossy());
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            walk(&p, &name, out, depth + 1);
        } else if ft.is_file() {
            out.push((p, name));
        }
    }
}

/// Send files on a background thread.
pub fn send_paths(conn: Conn, peer: String, paths: Vec<PathBuf>, shared: Shared) {
    let files = expand(&paths);
    if files.is_empty() {
        shared.warn("Nothing to send: the chosen items are empty or can't be read.");
        return;
    }
    // Register every file first so the list shows them as queued.
    let jobs: Vec<(PathBuf, String, u64, u64)> = files
        .into_iter()
        .map(|(path, name)| {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let key = shared.new_transfer(&name, &peer, Direction::Outgoing, size);
            shared.update_transfer(key, |t| t.detail = "Queued".into());
            (path, name, size, key)
        })
        .collect();
    let total = jobs.len();
    shared.info(format!("Sending {} file{} to {}", total, if total == 1 { "" } else { "s" }, peer));

    std::thread::spawn(move || {
        for (path, name, size, key) in jobs {
            if shared.lock().cancel.contains(&key) {
                shared.update_transfer(key, |t| {
                    t.status = TransferStatus::Cancelled;
                    t.detail = "Cancelled".into();
                });
                continue;
            }
            match send_one(&conn, &path, &name, size, key, &shared) {
                Ok(true) => {
                    shared.update_transfer(key, |t| {
                        t.status = TransferStatus::Done;
                        t.done = t.size;
                        t.detail = "Sent".into();
                    });
                    shared.info(format!("Sent \"{}\" to {}", name, peer));
                }
                Ok(false) => {
                    shared.update_transfer(key, |t| {
                        t.status = TransferStatus::Cancelled;
                        t.detail = "Cancelled".into();
                    });
                }
                Err(e) => {
                    shared.update_transfer(key, |t| {
                        t.status = TransferStatus::Failed;
                        t.detail = e.clone();
                    });
                    shared.error(format!("Couldn't send \"{}\": {}", name, e));
                    if !conn.is_alive() {
                        // Mark the rest as failed too.
                        let mut g = shared.lock();
                        for t in g.transfers.iter_mut() {
                            if t.status == TransferStatus::Active && t.direction == Direction::Outgoing && t.peer == peer {
                                t.status = TransferStatus::Failed;
                                t.detail = "Connection lost".into();
                            }
                        }
                        drop(g);
                        shared.repaint();
                        return;
                    }
                }
            }
        }
    });
}

fn send_one(conn: &Conn, path: &Path, name: &str, size: u64, key: u64, shared: &Shared) -> Result<bool, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let id = new_id();
    conn.send_bulk(Msg::FileStart { id, name: name.to_string(), size }).map_err(|_| "Connection lost".to_string())?;
    shared.update_transfer(key, |t| {
        t.detail = "Sending".into();
        t.started = Instant::now();
    });
    let mut buf = vec![0u8; CHUNK];
    let mut sent: u64 = 0;
    let mut last_ui = Instant::now();
    loop {
        if shared.lock().cancel.contains(&key) {
            let _ = conn.send_bulk(Msg::FileCancel { id });
            return Ok(false);
        }
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        conn.send_bulk(Msg::FileChunk { id, data: buf[..n].to_vec() }).map_err(|_| "Connection lost".to_string())?;
        sent += n as u64;
        if last_ui.elapsed().as_millis() > 80 {
            last_ui = Instant::now();
            shared.update_transfer(key, |t| t.done = sent);
        }
    }
    conn.send_bulk(Msg::FileEnd { id }).map_err(|_| "Connection lost".to_string())?;
    Ok(true)
}

struct Incoming {
    key: u64,
    file: BufWriter<File>,
    part: PathBuf,
    target: PathBuf,
    got: u64,
    last_ui: Instant,
}

/// Lives on a connection's reader thread and writes incoming files to disk.
pub struct Receiver {
    pub shared: Shared,
    pub peer: String,
    pub folder: PathBuf,
    pub enabled: bool,
    pub open_when_done: bool,
    open: HashMap<u64, Incoming>,
    ignored: HashSet<u64>,
    warned_off: bool,
}

impl Receiver {
    pub fn new(shared: Shared, peer: String, folder: PathBuf, enabled: bool, open_when_done: bool) -> Self {
        Self { shared, peer, folder, enabled, open_when_done, open: HashMap::new(), ignored: HashSet::new(), warned_off: false }
    }

    /// Returns the message back if it isn't about files.
    pub fn handle(&mut self, m: Msg) -> Option<Msg> {
        match m {
            Msg::FileStart { id, name, size } => self.start(id, &name, size),
            Msg::FileChunk { id, data } => self.chunk(id, &data),
            Msg::FileEnd { id } => self.end(id),
            Msg::FileCancel { id } => {
                if let Some(inc) = self.open.remove(&id) {
                    drop(inc.file);
                    let _ = std::fs::remove_file(&inc.part);
                    self.shared.update_transfer(inc.key, |t| {
                        t.status = TransferStatus::Cancelled;
                        t.detail = "Cancelled by sender".into();
                    });
                }
            }
            other => return Some(other),
        }
        None
    }

    fn start(&mut self, id: u64, name: &str, size: u64) {
        if !self.enabled {
            self.ignored.insert(id);
            if !self.warned_off {
                self.warned_off = true;
                self.shared.warn(format!("{} tried to send files, but receiving files is turned off in Settings.", self.peer));
            }
            return;
        }
        let rel = sanitize(name);
        let key = self.shared.new_transfer(&rel.to_string_lossy(), &self.peer, Direction::Incoming, size);
        let target = unique_path(&self.folder.join(&rel));
        let part = with_suffix(&target, ".part");
        let res = (|| -> std::io::Result<File> {
            if let Some(dir) = part.parent() {
                std::fs::create_dir_all(dir)?;
            }
            File::create(&part)
        })();
        match res {
            Ok(f) => {
                self.shared.update_transfer(key, |t| t.detail = "Receiving".into());
                self.open.insert(id, Incoming { key, file: BufWriter::with_capacity(256 * 1024, f), part, target, got: 0, last_ui: Instant::now() });
            }
            Err(e) => {
                self.ignored.insert(id);
                self.shared.update_transfer(key, |t| {
                    t.status = TransferStatus::Failed;
                    t.detail = e.to_string();
                });
                self.shared.error(format!("Couldn't save \"{}\": {}", name, e));
            }
        }
    }

    fn chunk(&mut self, id: u64, data: &[u8]) {
        if self.ignored.contains(&id) {
            return;
        }
        let Some(inc) = self.open.get_mut(&id) else { return };
        if self.shared.lock().cancel.contains(&inc.key) {
            let inc = self.open.remove(&id).unwrap();
            drop(inc.file);
            let _ = std::fs::remove_file(&inc.part);
            self.ignored.insert(id);
            self.shared.update_transfer(inc.key, |t| {
                t.status = TransferStatus::Cancelled;
                t.detail = "Cancelled".into();
            });
            return;
        }
        if let Err(e) = inc.file.write_all(data) {
            let inc = self.open.remove(&id).unwrap();
            drop(inc.file);
            let _ = std::fs::remove_file(&inc.part);
            self.ignored.insert(id);
            let msg = e.to_string();
            self.shared.update_transfer(inc.key, |t| {
                t.status = TransferStatus::Failed;
                t.detail = msg.clone();
            });
            self.shared.error(format!("Couldn't write a received file: {}", msg));
            return;
        }
        inc.got += data.len() as u64;
        if inc.last_ui.elapsed().as_millis() > 80 {
            inc.last_ui = Instant::now();
            let got = inc.got;
            self.shared.update_transfer(inc.key, |t| t.done = got);
        }
    }

    fn end(&mut self, id: u64) {
        self.ignored.remove(&id);
        let Some(mut inc) = self.open.remove(&id) else { return };
        let res = inc.file.flush().and_then(|_| {
            drop(inc.file);
            std::fs::rename(&inc.part, &inc.target)
        });
        match res {
            Ok(()) => {
                let target = inc.target.clone();
                let got = inc.got;
                self.shared.update_transfer(inc.key, |t| {
                    t.status = TransferStatus::Done;
                    t.done = got;
                    t.size = got;
                    t.detail = "Saved".into();
                    t.saved_to = Some(target.clone());
                });
                self.shared.info(format!("Received \"{}\" from {}", target.file_name().unwrap_or_default().to_string_lossy(), self.peer));
                if self.open_when_done {
                    crate::files::open_in_file_manager(&self.folder);
                }
            }
            Err(e) => {
                let msg = e.to_string();
                self.shared.update_transfer(inc.key, |t| {
                    t.status = TransferStatus::Failed;
                    t.detail = msg.clone();
                });
            }
        }
    }

    /// The connection ended: anything half-received is removed.
    pub fn abort_all(&mut self) {
        for (_, inc) in self.open.drain() {
            drop(inc.file);
            let _ = std::fs::remove_file(&inc.part);
            self.shared.update_transfer(inc.key, |t| {
                t.status = TransferStatus::Failed;
                t.detail = "Connection lost".into();
            });
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.abort_all();
    }
}

/// Keep only safe path parts: no absolute paths, no "..", no drive letters.
pub fn sanitize(name: &str) -> PathBuf {
    let mut p = PathBuf::new();
    for part in name.split(['/', '\\']) {
        let clean: String = part
            .chars()
            .filter(|c| !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control())
            .collect();
        let clean = clean.trim().trim_end_matches('.').to_string();
        if clean.is_empty() || clean == "." || clean == ".." {
            continue;
        }
        p.push(clean);
    }
    if p.as_os_str().is_empty() {
        p.push("received-file");
    }
    p
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn unique_path(p: &Path) -> PathBuf {
    if !p.exists() && !with_suffix(p, ".part").exists() {
        return p.to_path_buf();
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
    for i in 1..10000 {
        let cand = dir.join(format!("{} ({}){}", stem, i, ext));
        if !cand.exists() && !with_suffix(&cand, ".part").exists() {
            return cand;
        }
    }
    p.to_path_buf()
}

pub fn open_in_file_manager(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sanitize_names() {
        assert_eq!(sanitize("../../etc/passwd"), PathBuf::from("etc").join("passwd"));
        assert_eq!(sanitize("C:\\Windows\\x.txt"), PathBuf::from("C").join("Windows").join("x.txt"));
        assert_eq!(sanitize("photos/a.jpg"), PathBuf::from("photos").join("a.jpg"));
        assert_eq!(sanitize(".."), PathBuf::from("received-file"));
    }

    /// Send a folder with two files over a real loopback TCP connection and check the copies.
    #[test]
    fn transfer_over_loopback() {
        use std::net::{TcpListener, TcpStream};
        use std::sync::{Arc, Mutex};
        let base = std::env::temp_dir().join(format!("borderless-test-{}", new_id()));
        let src = base.join("src").join("photos");
        let dst = base.join("dst");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        let big: Vec<u8> = (0..6_000_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(src.join("a.bin"), &big).unwrap();
        std::fs::write(src.join("sub").join("b.txt"), b"hello").unwrap();

        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let out = TcpStream::connect(addr).unwrap();
        let (inc, _) = l.accept().unwrap();
        let (ia, ib) = (crate::secure::Identity::generate().unwrap(), crate::secure::Identity::generate().unwrap());
        let srv = std::thread::spawn(move || crate::secure::Secure::server(inc, &ia).unwrap());
        let out = crate::secure::Secure::client(out, &ib).unwrap();
        let inc = srv.join().unwrap();
        let shared = Shared::new();
        let recv = Arc::new(Mutex::new(Receiver::new(shared.clone(), "peer".into(), dst.clone(), true, false)));
        let r2 = recv.clone();
        let _rconn = Conn::spawn(inc, move |m| { r2.lock().unwrap().handle(m); }, |r| eprintln!("receiver closed: {r}")).unwrap();
        let sconn = Conn::spawn(out, |_| {}, |r| eprintln!("sender closed: {r}")).unwrap();
        send_paths(sconn, "peer".into(), vec![src.clone()], shared.clone());
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let done = shared.lock().transfers.iter().filter(|t| t.status == TransferStatus::Done).count();
            if done == 4 { break; }
            if Instant::now() >= deadline { for t in shared.lock().transfers.iter() { eprintln!("{} {:?} {:?} {} {}/{}", t.name, t.direction, t.status, t.detail, t.done, t.size); } panic!("timeout"); }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(std::fs::read(dst.join("photos").join("a.bin")).unwrap(), big);
        assert_eq!(std::fs::read(dst.join("photos").join("sub").join("b.txt")).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(&base);
    }
}
