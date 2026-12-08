//! Only one copy of the app runs at a time. Opening it again brings the running copy's window
//! forward instead (useful when it's hidden in the background).

use crate::proto::CONTROL_PORT;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Duration;

const SHOW: &[u8] = b"borderless-show\n";

/// Ask an already-running copy to show its window. Returns true if one answered.
pub fn signal_existing() -> bool {
    let addr = (Ipv4Addr::LOCALHOST, CONTROL_PORT).into();
    match TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        Ok(mut s) => {
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            if s.write_all(SHOW).is_err() {
                return false;
            }
            let mut ack = [0u8; 2];
            matches!(s.read(&mut ack), Ok(n) if n > 0 && &ack[..n.min(2)] == b"ok")
        }
        Err(_) => false,
    }
}

/// Listen for "show" requests from later copies. Only this computer can connect.
pub fn listen(on_show: impl Fn() + Send + 'static) -> bool {
    let Ok(l) = TcpListener::bind((Ipv4Addr::LOCALHOST, CONTROL_PORT)) else { return false };
    std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            for mut s in l.incoming().flatten() {
                let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
                let mut buf = [0u8; 32];
                if let Ok(n) = s.read(&mut buf) {
                    if &buf[..n] == SHOW {
                        let _ = s.write_all(b"ok");
                        on_show();
                    }
                }
            }
        })
        .is_ok()
}
