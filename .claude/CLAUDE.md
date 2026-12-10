# Borderless

## Overview

Borderless is a cross-platform desktop application for sharing a single mouse and keyboard across multiple computers on a local network. It supports clipboard synchronization and file transfer between connected machines. All communication is TLS-encrypted with a six-digit pairing code for first-time trust.

**Platforms**: Linux (X11 and Wayland) and Windows.  
**Language**: Rust (stable toolchain, single crate).  
**GUI framework**: eframe/egui (immediate mode, OpenGL backend).  
**Current version**: 0.1.0  

## Architecture

The application is a single binary with two roles:
- **Server**: the machine whose physical mouse and keyboard are shared. Watches mouse position and captures input when the pointer crosses a screen edge.
- **Client**: receives input events from the server and injects them locally as if they came from a real mouse/keyboard.

### Source layout (`app/src/`)

| Module | Responsibility |
|---|---|
| `main.rs` | Entry point, CLI flags, Xwayland fallback, window setup |
| `ui.rs` | Entire GUI (~1300 lines). Status card, setup section, server config dialog, settings dialog, about dialog with update check |
| `server.rs` | Server logic: accepts connections, tracks mouse across the layout grid, dispatches input events to the active client |
| `client.rs` | Client logic: connects to server, receives input, drives the local `Injector` |
| `platform/mod.rs` | Trait definitions for `Capture` (read local input) and `Injector` (play back remote input), plus platform detection |
| `platform/x11.rs` | Linux X11 backend using XTest and XRecord extensions |
| `platform/wayland.rs` | Linux Wayland backend using xdg-desktop-portal (InputCapture + RemoteDesktop) and libei via the `reis` crate |
| `platform/xkb.rs` | Parses XKB keymaps from the Wayland compositor for keyboard translation |
| `platform/windows.rs` | Windows backend using SendInput and raw input hooks |
| `platform/mock.rs` | Test double for platform code, used in integration tests |
| `proto.rs` | Wire protocol: `Msg` enum serialized with `postcard` over TLS. Version negotiation at connect time |
| `secure.rs` | TLS setup with `rustls`, self-signed certificate generation, pairing code derivation |
| `config.rs` | Settings struct, layout grid (5x3), JSON persistence to `~/.config/borderless/` |
| `service.rs` | Starts/stops server or client threads, bridges between service and UI |
| `shared.rs` | Thread-safe shared state (status, peers, transfers, log) between service threads and the GUI |
| `updater.rs` | Checks GitHub Releases API for newer versions, downloads and replaces the running binary |
| `tray.rs` | System tray icon (`ksni` on Linux, `tray-icon` on Windows) |
| `autostart.rs` | Login-item management (`.desktop` files on Linux, registry on Windows) |
| `clip.rs` | Clipboard read/write via `arboard` |
| `files.rs` | File transfer protocol over the existing TLS connection |
| `instance.rs` | Single-instance enforcement via a Unix socket / named mutex |
| `keys.rs` | Keysym normalization between platforms |
| `net.rs` | UDP broadcast for auto-discovery on the LAN |

### Protocol

Binary messages are serialized with `postcard` and sent over `rustls` TLS connections. The `Msg` enum in `proto.rs` defines all message types. Protocol versioning:
- `PROTOCOL_VERSION` (currently 3): what this build speaks.
- `MIN_PROTOCOL_VERSION` (currently 2): oldest version accepted.
- New message types go at the end of the enum. Bump `PROTOCOL_VERSION` and keep `MIN_PROTOCOL_VERSION` as low as backward compat allows.

### Wayland details

The Wayland backend uses two xdg-desktop-portal interfaces:
- **InputCapture** (server): places barriers on screen edges. When the pointer pushes through one, the desktop hands over mouse+keyboard via libei. GNOME 46 requires tearing down and recreating the entire capture session when edges change.
- **RemoteDesktop** (client): provides a virtual mouse and keyboard. A permission token is persisted so the prompt only appears once.

The portal APIs are async (`ashpd`); each runs on a dedicated thread with `pollster::block_on`. The GUI window opens through Xwayland so it can be hidden (Wayland has no API for hiding your own window).

### Self-update

`updater.rs` hits `https://api.github.com/repos/mahi-vea/borderless/releases/latest`, parses the JSON for matching asset names (`borderless-linux-x86_64` or `borderless-windows-x86_64.exe`), downloads the binary, and atomically replaces the running executable.

## Build

```bash
cd app
cargo build --release    # binary at target/release/borderless
cargo test               # 17 tests covering protocol, server logic, platform, updater, crypto
cargo clippy             # lint
```

Linux build dependencies: `libx11-dev`, `libxtst-dev`. `libxkbcommon` is loaded at runtime.

## Key invariants

- `std::env::remove_var("WAYLAND_DISPLAY")` in `main.rs` runs before any threads are spawned. Do not move it.
- egui IDs must be unique. Use `id_salt()` when creating widgets in loops or conditional blocks.
- The `dist/` directory contains desktop entry files and a user-facing README, not binaries. Release binaries are GitHub Release assets only.
- Tests in `server.rs` use real threads and loopback networking with the mock platform. Hangs indicate real deadlocks.
- The pre-built Linux binary targets Ubuntu 24.04 (glibc 2.39). Ubuntu 22.04 users must build from source.

## Release process

### 1. Prepare the release

```bash
# Bump version in app/Cargo.toml, update CHANGELOG.md, then:
git add -A && git commit -m "Release v0.X.0"
git tag v0.X.0
git push origin main --tags
```

### 2. Create the GitHub Release (empty shell)

```bash
gh release create v0.X.0 --title "v0.X.0" --notes "See CHANGELOG.md for details."
```

### 3. Build and upload on each platform

**Ubuntu 24.04** (primary Linux build):
```bash
cd app
cargo build --release
gh release upload v0.X.0 target/release/borderless#borderless-linux-x86_64
```

**Ubuntu 22.04** (older glibc, X11 only):
```bash
git pull
cd app
cargo build --release
gh release upload v0.X.0 target/release/borderless#borderless-linux-x86_64-ubuntu22
```

**Windows**:
```bash
git pull
cd app
cargo build --release
gh release upload v0.X.0 target\release\borderless.exe#borderless-windows-x86_64.exe
```

### Asset naming convention

The self-updater in `updater.rs` looks for these exact asset names:
- `borderless-linux-x86_64` — downloaded on Linux
- `borderless-windows-x86_64.exe` — downloaded on Windows

The Ubuntu 22.04 build (`borderless-linux-x86_64-ubuntu22`) is a manual download option; the updater does not select it automatically. Users on 22.04 should build from source or download it manually.
