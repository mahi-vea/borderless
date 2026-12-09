//! Wire format: every message is a 4-byte big-endian length followed by a postcard-encoded `Msg`.

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub const PROTOCOL_VERSION: u32 = 3;
/// Oldest version still accepted. Version 2 lacks `MousePush`, which is never sent to it.
pub const MIN_PROTOCOL_VERSION: u32 = 2;
/// Kept away from 24800, which the original sharing tools use, so both can run side by side.
pub const DEFAULT_PORT: u16 = 24820;
pub const DISCOVERY_PORT: u16 = 24821;
/// Local-only port a second copy of the app uses to bring the first one's window forward.
pub const CONTROL_PORT: u16 = 24822;
pub const DISCOVERY_MAGIC: &str = "BORDERLESS2";
const MAX_FRAME: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl ScreenRect {
    pub fn right(&self) -> i32 {
        self.x + self.w - 1
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h - 1
    }
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Msg {
    /// Client -> server, first message.
    Hello { version: u32, name: String, screen: ScreenRect },
    /// Server -> client: accepted.
    Welcome { server_name: String },
    /// Server -> client: this computer isn't paired yet; the person must approve it on the server.
    PairingPending { server_name: String },
    /// Server -> client: refused (then the connection closes).
    Reject { reason: String },
    /// The cursor has entered this screen at (x, y).
    Enter { x: i32, y: i32 },
    /// The cursor has left this screen.
    Leave,
    MouseMove { x: i32, y: i32 },
    /// Buttons use X11 numbering: 1 left, 2 middle, 3 right, 8 back, 9 forward.
    MouseButton { button: u8, down: bool },
    /// Wheel movement in 1/120 notches. Positive dy = away from the user (up).
    Wheel { dx: i32, dy: i32 },
    /// Keys are X11 keysyms of the unshifted key.
    Key { keysym: u32, down: bool },
    Clipboard { text: String },
    FileStart { id: u64, name: String, size: u64 },
    FileChunk { id: u64, data: Vec<u8> },
    FileEnd { id: u64 },
    FileCancel { id: u64 },
    Ping,
    Pong,
    /// (Version 3+, keep new messages at the end.) The pointer is pinned against an edge with no
    /// computer beyond it and is pushed further by (dx, dy). Played back as relative movement so
    /// the desktop's edge gestures work, e.g. an auto-hiding dock that needs a push to appear.
    MousePush { dx: i32, dy: i32 },
}

pub fn write_msg<W: Write>(w: &mut W, msg: &Msg) -> std::io::Result<()> {
    let bytes = postcard::to_stdvec(msg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    w.write_all(&(bytes.len() as u32).to_be_bytes())?;
    w.write_all(&bytes)?;
    Ok(())
}

pub fn read_msg<R: Read>(r: &mut R) -> std::io::Result<Msg> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "message too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    postcard::from_bytes(&buf)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let mut buf = Vec::new();
        write_msg(&mut buf, &Msg::Key { keysym: 0xff0d, down: true }).unwrap();
        write_msg(&mut buf, &Msg::FileChunk { id: 7, data: vec![1, 2, 3] }).unwrap();
        let mut c = std::io::Cursor::new(buf);
        assert!(matches!(read_msg(&mut c).unwrap(), Msg::Key { keysym: 0xff0d, down: true }));
        assert!(matches!(read_msg(&mut c).unwrap(), Msg::FileChunk { id: 7, .. }));
    }
}
