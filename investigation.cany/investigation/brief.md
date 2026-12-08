# Brief

**Question:** Build a desktop app with the core features of the keyboard/mouse sharing program at /usr/bin/barrier (server/client, screen layout, clipboard sharing), plus file transfer between machines, for Windows and Ubuntu.

**Purpose:** The person wants a working rebuild with extra features (file transfer) that runs on Windows and Ubuntu.

**Targets:**
- /usr/bin/barrier

**Constraints:**
- Clean room: nothing inside the original is read
- Rust + eframe/egui in app/
- Only change files inside app/
- --screenshot option required

**Done when:** cargo build succeeds for Linux (and a Windows build is attempted), the app shares mouse/keyboard/clipboard between server and client, sends files both ways, and --screenshot saves a non-blank picture.
