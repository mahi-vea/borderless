# Handoff

Round 2 done: background running, start at login, and security.
- Background: closing the window hides it (if Settings > run_in_background is on), with a tray icon (ksni on Linux, tray-icon on Windows) and a single-instance control port 24822 on localhost; launching again shows the window. `--background` starts hidden (re-hidden for the first 5 frames, because eframe shows windows after the first frame) and starts sharing.
- Start at login: autostart.rs writes ~/.config/autostart/borderless.desktop or HKCU Run.
- Security: secure.rs does TLS 1.3 via rustls with ring, mutual certificates, an identity in the config dir with mode 0600, a fingerprint trust list, and a pairing code shown on both sides. The server holds new clients as pending until approved (120 s timeout); the client asks before letting a new server control it.
- Default port moved to 24820 (discovery 24821), because 24800 clashed with the person's running Barrier; old settings are migrated. Protocol version is now 2.
- Tests: 10 pass, covering encrypted transfer, pairing approval, decline, and the autostart file.
- Checked on the desktop with XDG_CONFIG_HOME=/tmp/bl-cfg-test: hidden at start, shown on relaunch, hidden on close.
- This desktop has no StatusNotifierWatcher, so the tray falls back to relaunch and registers with assume_sni_available.
- The Windows build cross-compiles (zig at /tmp/zigtool); the tray, registry and hooks are untested on real Windows.
