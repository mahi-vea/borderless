<p align="center">
  <img src="app/assets/borderless.png" alt="Borderless icon" width="128">
</p>

<h1 align="center">Borderless</h1>

<p align="center">
  <strong>One mouse and keyboard for all your computers.</strong><br>
  Move your pointer off the edge of one screen and it appears on the next.<br>
  Clipboard and files follow you.
</p>

<p align="center">
  <a href="../../releases/latest"><img src="https://img.shields.io/github/v/release/mahi-vea/borderless?style=flat-square" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue?style=flat-square" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20Windows-lightgrey?style=flat-square" alt="Platforms">
</p>

---

## What it does

Borderless shares a single mouse and keyboard across computers on your local network. It works like having multiple monitors — except each monitor is a different computer.

| Feature | |
|---|---|
| Mouse + keyboard sharing | Move the cursor seamlessly between machines |
| Clipboard sync | Copy on one, paste on the other |
| File transfer | Drag-and-drop or pick files to send |
| Encrypted | All traffic is TLS-encrypted; only paired devices connect |
| Auto-discovery | Clients find the server on the LAN automatically |
| Wayland native | Works on GNOME 46+ and KDE Plasma 6.1+ without Xorg |
| Background mode | Runs with no window or dock icon; just the tray |
| Self-update | Checks GitHub Releases and updates in place |

---

## Screenshots

<table>
<tr>
<td width="50%">

**Main window**
<img src="docs/now.png" alt="Main window" width="100%">

</td>
<td width="50%">

**Pairing a new computer**
<img src="docs/pairing.png" alt="Pairing dialog" width="100%">

</td>
</tr>
<tr>
<td>

**Server configuration — arrange screens**
<img src="docs/configure.png" alt="Configure server" width="100%">

</td>
<td>

**Settings**
<img src="docs/settings.png" alt="Settings dialog" width="100%">

</td>
</tr>
</table>

---

## Quick start

### 1. Download

Grab the latest build from the [Releases page](../../releases/latest):

| Platform | File |
|---|---|
| **Ubuntu 24.04+** (x86_64) | `borderless-linux-x86_64` |
| **Windows 10/11** (x86_64) | `borderless-windows-x86_64.exe` |

On Linux, make it executable: `chmod +x borderless-linux-x86_64 && ./borderless-linux-x86_64`

### 2. Set up

1. On the computer whose mouse and keyboard you want to share, choose **Server** and press **Start**.
2. On each other computer, choose **Client** and press **Start**. Auto-discovery finds the server automatically.
3. Both computers show a **six-digit pairing code**. Check the codes match, then click **"Codes match, allow"** on both sides. After this, they recognise each other.
4. On the server, click **Configure Server** and drag the screens to match where the computers sit on your desk.
5. Move your mouse off the edge of the screen — it appears on the next computer.

### 3. Done

Copied text follows you between machines. Drop files onto the window (or use **Send files**) to transfer them.

---

## Building from source

### Prerequisites

- [Rust](https://rustup.rs/) stable toolchain
- **Linux**: `sudo apt install libx11-dev libxtst-dev` (Wayland support loads `libxkbcommon` at runtime)
- **Windows**: no extra dependencies

### Build and run

```bash
cd app
cargo build --release
./target/release/borderless
```

### Run tests

```bash
cd app
cargo test
```

---

## Installing (Linux)

```bash
# Copy the binary
cp app/target/release/borderless ~/.local/bin/

# Add app menu entry
cp app/dist/ubuntu/borderless.desktop ~/.local/share/applications/

# The app installs its icon on first run
```

Or use the pre-built binary from [Releases](../../releases/latest).

---

## Network

| Port | Protocol | Purpose |
|---|---|---|
| **24820** | TCP | Connections between server and clients |
| **24821** | UDP | Auto-discovery on the local network |

Allow these through your firewall. On Windows, the OS asks the first time you press Start.

---

## Platform notes

### Linux (Wayland)

Wayland support uses the desktop's own portals (xdg-desktop-portal):
- **Server**: InputCapture portal — the desktop asks permission to let Borderless watch the screen edges.
- **Client**: RemoteDesktop portal — Ubuntu asks once to allow remote control; the answer is remembered.
- Requires **GNOME 46+** (Ubuntu 24.04+) or **KDE Plasma 6.1+**.
- To force the X11 backend: `BORDERLESS_INPUT=x11 ./borderless`

### Linux (X11 / Ubuntu 22.04)

Works out of the box on X11 sessions. Ubuntu 22.04 users should select "Ubuntu on Xorg" at the login screen, or build from source (the pre-built binary targets Ubuntu 24.04's glibc).

### Windows

Works on Windows 10 and 11. To control apps running as administrator, start Borderless as administrator too.

---

## Security

- All traffic between computers is **TLS-encrypted** (self-signed certificates, pinned after pairing).
- First connection uses a **six-digit pairing code** shown on both screens — only proceed if they match.
- Paired computers are remembered. Remove them in **Edit > Settings > Paired computers**.

---

## Updating

Borderless checks for new versions on startup. When an update is available, the About dialog offers a one-click update that downloads and replaces the binary in place. Next launch uses the new version.

You can also download new releases manually from the [Releases page](../../releases).

---

## Diagnostic flags

| Flag | What it does |
|---|---|
| `--test-platform` | Check that input capture and injection work |
| `--test-capture` | Interactive test: push pointer against an edge |
| `BORDERLESS_DEBUG=1` | Verbose Wayland portal logging |
| `BORDERLESS_INPUT=x11` | Force X11 backend on Wayland |
| `BORDERLESS_WINDOW=wayland` | Keep native Wayland window (default is Xwayland) |

---

## Making a release

Releases are built on each target platform and uploaded to GitHub Releases. The self-updater in the app picks them up automatically.

```bash
# 1. Bump version in app/Cargo.toml, update CHANGELOG.md, commit and tag
git tag v0.X.0
git push origin main --tags

# 2. Create the release on GitHub
gh release create v0.X.0 --title "v0.X.0" --notes "See CHANGELOG.md for details."

# 3. Build and upload on each machine:

# Ubuntu 24.04 (primary Linux build)
cd app && cargo build --release
gh release upload v0.X.0 target/release/borderless#borderless-linux-x86_64

# Ubuntu 22.04 (older glibc, X11 only)
cd app && cargo build --release
gh release upload v0.X.0 target/release/borderless#borderless-linux-x86_64-ubuntu22

# Windows
cd app && cargo build --release
gh release upload v0.X.0 target\release\borderless.exe#borderless-windows-x86_64.exe
```

---

## Contributing

Contributions welcome! See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines.

## License

[MIT](LICENSE)
