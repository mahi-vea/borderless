# Changelog

All notable changes to Borderless are documented here.

## [0.1.0] - 2026-12-10

### Added
- Wayland support via xdg-desktop-portal (InputCapture + RemoteDesktop portals).
  Works on GNOME 46+ (Ubuntu 24.04+) and KDE Plasma 6.1+.
- Background mode: runs with no window or dock icon, controlled from the tray.
- `MousePush` protocol message for edge gestures (auto-hiding docks, hot corners).
- Tray icon toggle in settings ("Show an icon by the clock").
- App icon installed to the user's icon theme for launchers and the dock.
- `--test-capture` CLI flag for interactive edge-capture testing.
- `BORDERLESS_INPUT=x11` environment variable to force X11 backend on Wayland.
- `BORDERLESS_WINDOW=wayland` to keep a native Wayland window instead of Xwayland.
- Self-update: the app checks GitHub Releases for new versions and can update in place.

### Changed
- Compact UI: smaller default window (380x240), collapsible setup section.
- Protocol version bumped to 3 (backward compatible with version 2).
- Tray icon scaling uses Lanczos3 for better quality.

### Fixed
- Tray icon properly removed on Linux when the app exits.

## [0.0.1] - 2026-11-19

### Added
- Initial release: mouse/keyboard sharing, clipboard sync, file transfer.
- X11 (Linux) and Windows support.
- TLS encryption with six-digit pairing codes.
- Auto-discovery on local network.
- System tray integration.
- Start at login option.
