//! Linux (Wayland) support through the desktop's own permission channels (xdg-desktop-portal).
//!
//! * Server: the InputCapture portal. We place "barriers" on the screen edges that lead to another
//!   computer; when the pointer pushes through one, the desktop hands the mouse and keyboard to us.
//! * Client: the RemoteDesktop portal gives us a virtual mouse and keyboard.
//!
//! In both cases the input itself travels over libei, spoken here by the pure-Rust `reis` crate.

use super::x11::Keymap;
use super::{xkb, Capture, EventSink, InputEvent, Injector};
use crate::config::Side;
use crate::proto::ScreenRect;
use ashpd::desktop::input_capture::{
    self, ActivatedBarrier, Barrier, Capabilities, EnableOptions, GetZonesOptions, InputCapture, Region,
    ReleaseOptions, SetPointerBarriersOptions,
};
use ashpd::desktop::remote_desktop::{self, DeviceType, RemoteDesktop, SelectDevicesOptions, StartOptions};
use ashpd::desktop::PersistMode;
use futures_util::stream::{self, StreamExt};
use reis::ei;
use reis::event::{DeviceCapability, EiEvent};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const APP_NAME: &str = "Borderless";

/// How long the pointer may rest against an edge, held by the desktop, before we give it back.
const PENDING_TIMEOUT: Duration = Duration::from_secs(4);
/// Moving this far back from the edge gives the pointer back to this computer.
const PENDING_BACK_OFF: f32 = 3.0;

fn portal_error(what: &str, e: ashpd::Error) -> String {
    match e {
        ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => format!("{what}: permission was declined"),
        ashpd::Error::PortalNotFound(_) => format!(
            "{what}: this desktop doesn't offer it (it needs GNOME 46 / KDE Plasma 6.1 or newer, or log in with \"Ubuntu on Xorg\")"
        ),
        e => format!("{what}: {e}"),
    }
}

/// Extra logging when BORDERLESS_DEBUG is set.
fn debug(args: std::fmt::Arguments) {
    if std::env::var_os("BORDERLESS_DEBUG").is_some() {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let t = START.get_or_init(Instant::now).elapsed().as_secs_f32();
        eprintln!("[wayland {t:6.2}s] {args}");
    }
}

fn now_us() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1_000
}

/// Keymap from the compositor's keyboard, or failing that from the X display (Xwayland), which
/// mirrors the desktop's layout.
fn keymap_of(dev: &reis::event::Device) -> Option<Keymap> {
    if let Some(km) = dev.keymap() {
        match km.fd.try_clone().map_err(|e| e.to_string()).and_then(|fd| xkb::keymap_from_fd(fd, km.size)) {
            Ok(k) => return Some(k),
            Err(e) => eprintln!("keyboard layout: {e}"),
        }
    }
    super::x11::display_keymap()
}

fn union(rects: impl IntoIterator<Item = ScreenRect>) -> Option<ScreenRect> {
    let mut it = rects.into_iter();
    let first = it.next()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x + first.w, first.y + first.h);
    for r in it {
        x0 = x0.min(r.x);
        y0 = y0.min(r.y);
        x1 = x1.max(r.x + r.w);
        y1 = y1.max(r.y + r.h);
    }
    Some(ScreenRect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
}

/// X button number <-> Linux evdev button code.
fn evdev_button(b: u8) -> Option<u32> {
    Some(match b {
        1 => 0x110, // BTN_LEFT
        2 => 0x112, // BTN_MIDDLE
        3 => 0x111, // BTN_RIGHT
        8 => 0x113, // BTN_SIDE (back)
        9 => 0x114, // BTN_EXTRA (forward)
        _ => return None,
    })
}

fn x_button(code: u32) -> Option<u8> {
    Some(match code {
        0x110 => 1,
        0x112 => 2,
        0x111 => 3,
        0x113 | 0x116 => 8, // BTN_SIDE, BTN_BACK
        0x114 | 0x115 => 9, // BTN_EXTRA, BTN_FORWARD
        _ => return None,
    })
}

// ======================================================================== capture (server)

fn zone_rect(z: &Region) -> ScreenRect {
    ScreenRect { x: z.x_offset(), y: z.y_offset(), w: z.width() as i32, h: z.height() as i32 }
}

/// Barriers along the outer edges of the desktop on the given sides, one per monitor edge.
fn make_barriers(zones: &[ScreenRect], sides: &[Side]) -> (Vec<Barrier>, HashMap<u32, Side>) {
    let mut out = Vec::new();
    let mut map = HashMap::new();
    let Some(all) = union(zones.iter().copied()) else { return (out, map) };
    let mut id = 1u32;
    for z in zones {
        let (x, y, w, h) = (z.x, z.y, z.w, z.h);
        for &side in sides {
            let pos = match side {
                Side::Left if x == all.x => (x, y, x, y + h - 1),
                Side::Right if x + w == all.x + all.w => (x + w, y, x + w, y + h - 1),
                Side::Top if y == all.y => (x, y, x + w - 1, y),
                Side::Bottom if y + h == all.y + all.h => (x, y + h, x + w - 1, y + h),
                _ => continue,
            };
            let Some(nz) = NonZeroU32::new(id) else { continue };
            out.push(Barrier::new(nz, pos));
            map.insert(id, side);
            id += 1;
        }
    }
    (out, map)
}

/// Pin a pointer position onto the crossed edge, inside `r`.
fn on_edge(side: Side, r: ScreenRect, x: i32, y: i32) -> (i32, i32) {
    let (x, y) = (x.clamp(r.x, r.right()), y.clamp(r.y, r.bottom()));
    match side {
        Side::Left => (r.x, y),
        Side::Right => (r.right(), y),
        Side::Top => (x, r.y),
        Side::Bottom => (x, r.bottom()),
    }
}

fn nearest_side(r: ScreenRect, x: i32, y: i32) -> Side {
    let d = [
        ((x - r.x).abs(), Side::Left),
        ((r.right() - x).abs(), Side::Right),
        ((y - r.y).abs(), Side::Top),
        ((r.bottom() - y).abs(), Side::Bottom),
    ];
    d.iter().min_by_key(|(d, _)| *d).map(|(_, s)| *s).unwrap_or(Side::Right)
}

/// Unit vector pointing from `side` back into the screen.
fn inward(side: Side) -> (f32, f32) {
    match side {
        Side::Left => (1.0, 0.0),
        Side::Right => (-1.0, 0.0),
        Side::Top => (0.0, 1.0),
        Side::Bottom => (0.0, -1.0),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// The pointer is on this computer.
    Local,
    /// The desktop handed us the input at an edge; waiting for the server to decide.
    Pending { side: Side, pos: (i32, i32), since: Instant, back: f32 },
    /// Input goes to another computer.
    Remote,
}

struct CapState {
    mode: Mode,
    screen: ScreenRect,
    motion: (f32, f32),
    scroll: (f32, f32),
}

struct CapShared {
    state: Mutex<CapState>,
    sink: Mutex<EventSink>,
}

impl CapShared {
    fn emit(&self, ev: InputEvent) {
        if let Ok(s) = self.sink.lock() {
            s(ev);
        }
    }
}

enum Cmd {
    Enter,
    Leave(i32, i32),
    /// From the input thread: give a pending edge hit back (the person moved away or clicked).
    Cancel,
    Edges(Vec<Side>),
    Stop,
}

struct WaylandCapture {
    shared: Arc<CapShared>,
    cmd: async_channel::Sender<Cmd>,
}

impl Capture for WaylandCapture {
    fn screen(&self) -> ScreenRect {
        self.shared.state.lock().map(|s| s.screen).unwrap_or_default()
    }
    fn enter_remote(&mut self) {
        let _ = self.cmd.send_blocking(Cmd::Enter);
    }
    fn leave_remote(&mut self, x: i32, y: i32) {
        let _ = self.cmd.send_blocking(Cmd::Leave(x, y));
    }
    fn set_edges(&mut self, sides: &[Side]) {
        let _ = self.cmd.send_blocking(Cmd::Edges(sides.to_vec()));
    }
    fn stop(&mut self) {
        let _ = self.cmd.send_blocking(Cmd::Stop);
    }
}

impl Drop for WaylandCapture {
    fn drop(&mut self) {
        let _ = self.cmd.send_blocking(Cmd::Stop);
    }
}

pub fn start_capture(sink: EventSink) -> Result<Box<dyn Capture>, String> {
    // Until the desktop tells us its layout, guess from Xwayland (corrected moments later).
    let guess = super::x11::display_rect().unwrap_or(ScreenRect { x: 0, y: 0, w: 1920, h: 1080 });
    let shared = Arc::new(CapShared {
        state: Mutex::new(CapState { mode: Mode::Local, screen: guess, motion: (0.0, 0.0), scroll: (0.0, 0.0) }),
        sink: Mutex::new(sink),
    });
    let (tx, rx) = async_channel::unbounded();
    {
        let shared = shared.clone();
        let tx = tx.clone();
        thread::Builder::new()
            .name("wayland-capture".into())
            .spawn(move || {
                if let Err(e) = pollster::block_on(capture_portal(shared.clone(), rx, tx)) {
                    eprintln!("capture stopped: {e}");
                    shared.emit(InputEvent::Unavailable(format!(
                        "Couldn't watch this computer's mouse and keyboard on Wayland ({e})."
                    )));
                }
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(Box::new(WaylandCapture { shared, cmd: tx }))
}

enum PortalEv {
    Activated(input_capture::Activated),
    Deactivated,
    Disabled,
    ZonesChanged,
    Cmd(Cmd),
    Tick,
}

/// Why a capture session ended.
enum End {
    /// The edges or the screen layout changed: start a fresh session with new barriers.
    Restart,
    Stop,
}

async fn capture_portal(
    shared: Arc<CapShared>,
    rx: async_channel::Receiver<Cmd>,
    tx: async_channel::Sender<Cmd>,
) -> Result<(), String> {
    let ic = InputCapture::new().await.map_err(|e| portal_error("input capture", e))?;
    let mut sides: Vec<Side> = Vec::new();
    loop {
        if sides.is_empty() {
            // No edge leads anywhere: don't hold a session, just wait for one.
            match rx.recv().await {
                Ok(Cmd::Edges(s)) => sides = s,
                Ok(Cmd::Stop) | Err(_) => return Ok(()),
                Ok(_) => {}
            }
            continue;
        }
        match capture_session(&ic, &shared, &rx, &tx, &mut sides).await? {
            End::Restart => {}
            End::Stop => return Ok(()),
        }
    }
}

/// One InputCapture session with fixed barriers. GNOME 46 refuses barrier changes while capture
/// is on, and stops sending input after capture is switched off and on again, so any change of
/// edges or screens ends the session and the caller starts a new one.
async fn capture_session(
    ic: &InputCapture,
    shared: &Arc<CapShared>,
    rx: &async_channel::Receiver<Cmd>,
    tx: &async_channel::Sender<Cmd>,
    sides: &mut Vec<Side>,
) -> Result<End, String> {
    debug(format_args!("asking the desktop for input capture on {sides:?}"));
    let caps = Capabilities::Keyboard | Capabilities::Pointer;
    let (session, _) = ic
        .create_session(None, input_capture::CreateSessionOptions::default().set_capabilities(caps))
        .await
        .map_err(|e| portal_error("input capture", e))?;
    debug(format_args!("input capture session created"));
    let fd = ic
        .connect_to_eis(&session, input_capture::ConnectToEISOptions::default())
        .await
        .map_err(|e| portal_error("connecting to the input stream", e))?;
    {
        let shared = shared.clone();
        let tx = tx.clone();
        thread::Builder::new()
            .name("wayland-capture-ei".into())
            .spawn(move || {
                if let Err(e) = capture_ei(fd, &shared, &tx) {
                    eprintln!("input stream ended: {e}");
                }
            })
            .map_err(|e| e.to_string())?;
    }

    let activated = ic.receive_activated().await.map_err(|e| e.to_string())?.map(PortalEv::Activated);
    let deactivated = ic.receive_deactivated().await.map_err(|e| e.to_string())?.map(|_| PortalEv::Deactivated);
    let disabled = ic.receive_disabled().await.map_err(|e| e.to_string())?.map(|_| PortalEv::Disabled);
    let zones_changed = ic.receive_zones_changed().await.map_err(|e| e.to_string())?.map(|_| PortalEv::ZonesChanged);
    let ticks = async_io::Timer::interval(Duration::from_millis(10)).map(|_| PortalEv::Tick);
    let cmds = rx.clone().map(PortalEv::Cmd);
    let mut events = stream::select_all([
        activated.boxed_local(),
        deactivated.boxed_local(),
        disabled.boxed_local(),
        zones_changed.boxed_local(),
        ticks.boxed_local(),
        cmds.boxed_local(),
    ]);

    let z = ic
        .zones(&session, GetZonesOptions::default())
        .await
        .and_then(|r| r.response())
        .map_err(|e| portal_error("reading the screen layout", e))?;
    let zones: Vec<ScreenRect> = z.regions().iter().map(zone_rect).collect();
    debug(format_args!("zones {zones:?} (set {})", z.zone_set()));
    if let (Some(u), Ok(mut st)) = (union(zones.iter().copied()), shared.state.lock()) {
        st.screen = u;
    }
    let (barriers, barrier_sides) = make_barriers(&zones, sides);
    debug(format_args!("barriers: {:?}", barriers.iter().map(|b| b.position().as_tuple()).collect::<Vec<_>>()));
    match ic
        .set_pointer_barriers(&session, &barriers, z.zone_set(), SetPointerBarriersOptions::default())
        .await
        .and_then(|r| r.response())
    {
        Ok(r) if !r.failed_barriers().is_empty() => {
            eprintln!("the desktop refused {} of {} screen-edge barriers", r.failed_barriers().len(), barriers.len())
        }
        Ok(_) => {}
        Err(e) => eprintln!("setting screen-edge barriers failed: {e}"),
    }
    if !barriers.is_empty() {
        ic.enable(&session, EnableOptions::default()).await.map_err(|e| portal_error("input capture", e))?;
        debug(format_args!("capture enabled"));
    }

    let mut activation: Option<u32> = None;
    // Set when the session must be replaced; acted on once the pointer is back on this computer.
    let mut restart = false;
    let mut end = End::Stop;

    macro_rules! release {
        ($pos:expr) => {{
            let opts = ReleaseOptions::default()
                .set_activation_id(activation)
                .set_cursor_position($pos.map(|(x, y): (i32, i32)| (x as f64, y as f64)));
            if let Err(e) = ic.release(&session, opts).await {
                eprintln!("giving the pointer back failed: {e}");
            }
            activation = None;
        }};
    }
    let take_mode = |shared: &CapShared| shared.state.lock().map(|mut s| std::mem::replace(&mut s.mode, Mode::Local)).unwrap_or(Mode::Local);

    while let Some(ev) = events.next().await {
        match ev {
            PortalEv::Activated(a) => {
                activation = a.activation_id();
                debug(format_args!("activated: {:?} at {:?} barrier {:?}", activation, a.cursor_position(), a.barrier_id()));
                let Ok(mut st) = shared.state.lock() else { continue };
                let r = st.screen;
                let (cx, cy) = a.cursor_position().map(|(x, y)| (x.round() as i32, y.round() as i32)).unwrap_or(r.center());
                let side = match a.barrier_id() {
                    Some(ActivatedBarrier::Barrier(id)) => barrier_sides.get(&id.get()).copied(),
                    _ => None,
                }
                .unwrap_or_else(|| nearest_side(r, cx, cy));
                let pos = on_edge(side, r, cx, cy);
                st.mode = Mode::Pending { side, pos, since: Instant::now(), back: 0.0 };
                st.motion = (0.0, 0.0);
                drop(st);
                shared.emit(InputEvent::LocalPos(pos.0, pos.1));
            }
            PortalEv::Deactivated => {
                activation = None;
                // The desktop took the pointer back by itself (e.g. the screen locked).
                if take_mode(shared) == Mode::Remote {
                    shared.emit(InputEvent::Returned);
                }
            }
            PortalEv::Disabled => {
                // Turned off by the desktop; start over with a new session.
                activation = None;
                if take_mode(shared) == Mode::Remote {
                    shared.emit(InputEvent::Returned);
                }
                restart = true;
            }
            PortalEv::ZonesChanged => restart = true,
            PortalEv::Cmd(Cmd::Enter) => {
                if let Ok(mut st) = shared.state.lock() {
                    if matches!(st.mode, Mode::Pending { .. }) {
                        st.mode = Mode::Remote;
                        st.motion = (0.0, 0.0);
                        st.scroll = (0.0, 0.0);
                    }
                }
            }
            PortalEv::Cmd(Cmd::Leave(x, y)) => {
                if take_mode(shared) != Mode::Local {
                    release!(Some((x, y)));
                }
            }
            PortalEv::Cmd(Cmd::Cancel) => {
                let back = {
                    let Ok(mut st) = shared.state.lock() else { continue };
                    match st.mode {
                        Mode::Pending { side, pos, .. } => {
                            st.mode = Mode::Local;
                            let (ix, iy) = inward(side);
                            Some((pos.0 + 2 * ix as i32, pos.1 + 2 * iy as i32))
                        }
                        _ => None,
                    }
                };
                if let Some(p) = back {
                    release!(Some(p));
                    shared.emit(InputEvent::LocalPos(p.0, p.1));
                }
            }
            PortalEv::Cmd(Cmd::Edges(s)) => {
                if s != *sides {
                    *sides = s;
                    restart = true;
                }
            }
            PortalEv::Cmd(Cmd::Stop) => break,
            PortalEv::Tick => {
                let mut again = None;
                let mut timed_out = false;
                if let Ok(st) = shared.state.lock() {
                    if let Mode::Pending { pos, since, .. } = st.mode {
                        if since.elapsed() > PENDING_TIMEOUT {
                            timed_out = true;
                        } else {
                            again = Some(pos);
                        }
                    }
                }
                if let Some((x, y)) = again {
                    // Keep reporting the edge so switch delays can count.
                    shared.emit(InputEvent::LocalPos(x, y));
                }
                if timed_out {
                    let _ = tx.send(Cmd::Cancel).await;
                }
            }
        }
        if restart && shared.state.lock().map(|s| s.mode == Mode::Local).unwrap_or(false) {
            end = End::Restart;
            break;
        }
    }
    if take_mode(shared) != Mode::Local {
        let _ = ic.release(&session, ReleaseOptions::default().set_activation_id(activation)).await;
    }
    let _ = session.close().await;
    debug(format_args!("input capture session closed"));
    Ok(end)
}

/// Read captured input from the desktop and hand it to the server.
fn capture_ei(fd: OwnedFd, shared: &CapShared, tx: &async_channel::Sender<Cmd>) -> Result<(), String> {
    let ctx = ei::Context::new(UnixStream::from(fd)).map_err(|e| e.to_string())?;
    let (conn, events) = ctx
        .handshake_blocking(APP_NAME, ei::handshake::ContextType::Receiver)
        .map_err(|e| format!("handshake: {e:?}"))?;
    debug(format_args!("input stream connected"));
    let mut keymap: Option<Keymap> = None;
    let mut logged = 0;
    for ev in events {
        let ev = ev.map_err(|e| format!("{e:?}"))?;
        let mode = shared.state.lock().map(|s| s.mode).unwrap_or(Mode::Local);
        if logged < 40 {
            logged += 1;
            debug(format_args!("ei event: {ev:?}"));
        }
        match ev {
            EiEvent::SeatAdded(s) => {
                s.seat.bind_capabilities(
                    DeviceCapability::Pointer
                        | DeviceCapability::PointerAbsolute
                        | DeviceCapability::Keyboard
                        | DeviceCapability::Button
                        | DeviceCapability::Scroll,
                );
                let _ = conn.flush();
            }
            EiEvent::DeviceAdded(d) => {
                if d.device.has_capability(DeviceCapability::Keyboard) {
                    keymap = keymap_of(&d.device).or(keymap);
                }
            }
            EiEvent::Disconnected(_) => return Ok(()),
            EiEvent::PointerMotion(m) => match mode {
                Mode::Remote => {
                    let Ok(mut st) = shared.state.lock() else { continue };
                    st.motion.0 += m.dx;
                    st.motion.1 += m.dy;
                    let (dx, dy) = (st.motion.0.trunc(), st.motion.1.trunc());
                    st.motion.0 -= dx;
                    st.motion.1 -= dy;
                    drop(st);
                    if dx != 0.0 || dy != 0.0 {
                        shared.emit(InputEvent::RelMove(dx as i32, dy as i32));
                    }
                }
                Mode::Pending { .. } => {
                    let cancel = shared
                        .state
                        .lock()
                        .map(|mut st| {
                            if let Mode::Pending { side, ref mut back, .. } = st.mode {
                                let (ix, iy) = inward(side);
                                *back = (*back + m.dx * ix + m.dy * iy).max(0.0);
                                *back >= PENDING_BACK_OFF
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if cancel {
                        let _ = tx.send_blocking(Cmd::Cancel);
                    }
                }
                Mode::Local => {}
            },
            EiEvent::Button(b) => match mode {
                Mode::Remote => {
                    if let Some(xb) = x_button(b.button) {
                        shared.emit(InputEvent::Button(xb, b.state == ei::button::ButtonState::Press));
                    }
                }
                Mode::Pending { .. } => {
                    let _ = tx.send_blocking(Cmd::Cancel);
                }
                Mode::Local => {}
            },
            EiEvent::ScrollDiscrete(s) if mode == Mode::Remote => {
                // libei: +y is down, in 1/120ths of a wheel click. Ours: +y is up.
                shared.emit(InputEvent::Wheel(s.discrete_dx, -s.discrete_dy));
            }
            EiEvent::ScrollDelta(s) if mode == Mode::Remote => {
                // Touchpad scrolling in pixels: about 15 px per wheel click.
                const UNITS_PER_PX: f32 = 120.0 / 15.0;
                let Ok(mut st) = shared.state.lock() else { continue };
                st.scroll.0 += s.dx * UNITS_PER_PX;
                st.scroll.1 += s.dy * UNITS_PER_PX;
                let (dx, dy) = (st.scroll.0.trunc(), st.scroll.1.trunc());
                st.scroll.0 -= dx;
                st.scroll.1 -= dy;
                drop(st);
                if dx != 0.0 || dy != 0.0 {
                    shared.emit(InputEvent::Wheel(dx as i32, -dy as i32));
                }
            }
            EiEvent::KeyboardKey(k) => match mode {
                Mode::Remote => {
                    let ks = keymap.as_ref().map(|km| km.keysym((k.key + 8).min(255) as u8)).unwrap_or(0);
                    if ks != 0 {
                        shared.emit(InputEvent::Key(ks, k.state == ei::keyboard::KeyState::Press));
                    }
                }
                Mode::Pending { .. } => {
                    let _ = tx.send_blocking(Cmd::Cancel);
                }
                Mode::Local => {}
            },
            _ => {}
        }
    }
    Ok(())
}

// ======================================================================== injection (client)

fn token_path() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join("borderless").join("remote-desktop-token"))
}

/// Ask the desktop for a virtual mouse and keyboard. Shows a permission prompt the first time;
/// after that the saved token lets it start quietly.
async fn remote_desktop_session(
    fd_tx: mpsc::Sender<Result<OwnedFd, String>>,
    stop: async_channel::Receiver<()>,
) -> Result<(), String> {
    let rd = RemoteDesktop::new().await.map_err(|e| portal_error("remote control", e))?;
    let session = rd
        .create_session(ashpd::desktop::CreateSessionOptions::default())
        .await
        .map_err(|e| portal_error("remote control", e))?;
    let token = token_path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| t.trim().to_string());
    let opts = SelectDevicesOptions::default()
        .set_devices(DeviceType::Keyboard | DeviceType::Pointer)
        .set_persist_mode(PersistMode::ExplicitlyRevoked)
        .set_restore_token(token.as_deref().filter(|t| !t.is_empty()));
    rd.select_devices(&session, opts)
        .await
        .and_then(|r| r.response())
        .map_err(|e| portal_error("remote control", e))?;
    let started = rd
        .start(&session, None, StartOptions::default())
        .await
        .and_then(|r| r.response())
        .map_err(|e| portal_error("remote control", e))?;
    if let (Some(t), Some(p)) = (started.restore_token(), token_path()) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, t);
    }
    let fd = rd
        .connect_to_eis(&session, remote_desktop::ConnectToEISOptions::default())
        .await
        .map_err(|e| portal_error("remote control input stream", e))?;
    let _ = fd_tx.send(Ok(fd));
    let _ = stop.recv().await;
    let _ = session.close().await;
    Ok(())
}

struct Dev {
    dev: reis::event::Device,
    resumed: bool,
    emulating: bool,
}

#[derive(Default)]
struct InjState {
    devices: Vec<Dev>,
    keymap: Option<Keymap>,
    sequence: u32,
}

struct WaylandInjector {
    state: Arc<Mutex<InjState>>,
    conn: reis::event::Connection,
    stop: async_channel::Sender<()>,
    held_keys: HashMap<u32, u32>,
    held_buttons: Vec<u32>,
    last_screen: ScreenRect,
}

pub fn new_injector() -> Result<Box<dyn Injector>, String> {
    let (fd_tx, fd_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = async_channel::bounded(1);
    {
        let fd_tx2 = fd_tx.clone();
        thread::Builder::new()
            .name("wayland-remote-desktop".into())
            .spawn(move || {
                if let Err(e) = pollster::block_on(remote_desktop_session(fd_tx, stop_rx)) {
                    let _ = fd_tx2.send(Err(e));
                }
            })
            .map_err(|e| e.to_string())?;
    }
    // Waits while the permission prompt is open.
    let fd = fd_rx.recv().map_err(|_| "remote control stopped unexpectedly".to_string())??;

    let state = Arc::new(Mutex::new(InjState::default()));
    let (conn_tx, conn_rx) = mpsc::channel();
    {
        let state = state.clone();
        thread::Builder::new()
            .name("wayland-remote-desktop-ei".into())
            .spawn(move || {
                let hs = ei::Context::new(UnixStream::from(fd)).map_err(|e| e.to_string()).and_then(|ctx| {
                    ctx.handshake_blocking(APP_NAME, ei::handshake::ContextType::Sender)
                        .map_err(|e| format!("remote control handshake failed: {e:?}"))
                });
                let (conn, events) = match hs {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = conn_tx.send(Err(e));
                        return;
                    }
                };
                let _ = conn_tx.send(Ok(conn.clone()));
                for ev in events {
                    let Ok(ev) = ev else { break };
                    let Ok(mut st) = state.lock() else { break };
                    match ev {
                        EiEvent::SeatAdded(s) => {
                            s.seat.bind_capabilities(
                                DeviceCapability::Pointer
                                    | DeviceCapability::PointerAbsolute
                                    | DeviceCapability::Keyboard
                                    | DeviceCapability::Button
                                    | DeviceCapability::Scroll,
                            );
                            let _ = conn.flush();
                        }
                        EiEvent::DeviceAdded(d) => {
                            if d.device.has_capability(DeviceCapability::Keyboard) {
                                if let Some(k) = keymap_of(&d.device) {
                                    st.keymap = Some(k);
                                }
                            }
                            st.devices.push(Dev { dev: d.device, resumed: false, emulating: false });
                        }
                        EiEvent::DeviceRemoved(d) => st.devices.retain(|x| x.dev != d.device),
                        EiEvent::DeviceResumed(d) => {
                            if let Some(x) = st.devices.iter_mut().find(|x| x.dev == d.device) {
                                x.resumed = true;
                            }
                        }
                        EiEvent::DevicePaused(d) => {
                            if let Some(x) = st.devices.iter_mut().find(|x| x.dev == d.device) {
                                x.resumed = false;
                                x.emulating = false;
                            }
                        }
                        EiEvent::Disconnected(_) => {
                            st.devices.clear();
                            break;
                        }
                        _ => {}
                    }
                }
            })
            .map_err(|e| e.to_string())?;
    }
    let conn = conn_rx.recv().map_err(|_| "remote control stopped unexpectedly".to_string())??;

    // Wait briefly for the virtual mouse and keyboard to come up.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let ready = state
            .lock()
            .map(|st| {
                let has = |c| st.devices.iter().any(|d| d.resumed && d.dev.has_capability(c));
                has(DeviceCapability::PointerAbsolute) && has(DeviceCapability::Keyboard)
            })
            .unwrap_or(false);
        if ready || Instant::now() > deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let mut inj = WaylandInjector {
        state,
        conn,
        stop: stop_tx,
        held_keys: HashMap::new(),
        held_buttons: Vec::new(),
        last_screen: super::x11::display_rect().unwrap_or(ScreenRect { x: 0, y: 0, w: 1920, h: 1080 }),
    };
    if inj.regions().is_empty() {
        return Err("the desktop didn't provide a virtual mouse".into());
    }
    let _ = inj.screen();
    Ok(Box::new(inj))
}

impl WaylandInjector {
    fn regions(&self) -> Vec<ScreenRect> {
        let Ok(st) = self.state.lock() else { return Vec::new() };
        st.devices
            .iter()
            .filter(|d| d.dev.has_capability(DeviceCapability::PointerAbsolute))
            .flat_map(|d| d.dev.regions().iter())
            .map(|r| ScreenRect { x: r.x as i32, y: r.y as i32, w: r.width as i32, h: r.height as i32 })
            .collect()
    }

    /// Send one input frame on the first ready device that can do `cap`.
    fn send(&self, cap: DeviceCapability, f: impl FnOnce(&reis::event::Device)) {
        let Ok(mut st) = self.state.lock() else { return };
        let st = &mut *st;
        let serial = self.conn.serial();
        let Some(d) = st.devices.iter_mut().find(|d| d.resumed && d.dev.has_capability(cap)) else { return };
        if !d.emulating {
            d.dev.device().start_emulating(serial, st.sequence);
            st.sequence = st.sequence.wrapping_add(1);
            d.emulating = true;
        }
        f(&d.dev);
        d.dev.device().frame(serial, now_us());
        let _ = self.conn.flush();
    }

    fn keycode(&self, ks: u32) -> Option<u32> {
        let st = self.state.lock().ok()?;
        let km = st.keymap.as_ref()?;
        let code = km
            .keycode(ks)
            .or_else(|| km.keycode(crate::keys::normalize(ks)))
            .or_else(|| if (0x41..=0x5a).contains(&ks) { km.keycode(ks + 0x20) } else { None })?;
        (code >= 8).then(|| code as u32 - 8)
    }

    fn key_code(&self, code: u32, down: bool) {
        let state = if down { ei::keyboard::KeyState::Press } else { ei::keyboard::KeyState::Released };
        self.send(DeviceCapability::Keyboard, |d| {
            if let Some(k) = d.interface::<ei::Keyboard>() {
                k.key(code, state);
            }
        });
    }

    fn button_code(&self, code: u32, down: bool) {
        let state = if down { ei::button::ButtonState::Press } else { ei::button::ButtonState::Released };
        // Prefer the absolute pointer, so clicks land where the pointer is.
        let cap = if self.has(DeviceCapability::PointerAbsolute, DeviceCapability::Button) {
            DeviceCapability::PointerAbsolute
        } else {
            DeviceCapability::Button
        };
        self.send(cap, |d| {
            if let Some(b) = d.interface::<ei::Button>() {
                b.button(code, state);
            }
        });
    }

    fn has(&self, a: DeviceCapability, b: DeviceCapability) -> bool {
        self.state
            .lock()
            .map(|st| st.devices.iter().any(|d| d.resumed && d.dev.has_capability(a) && d.dev.has_capability(b)))
            .unwrap_or(false)
    }
}

impl Injector for WaylandInjector {
    fn screen(&mut self) -> ScreenRect {
        if let Some(r) = union(self.regions()) {
            self.last_screen = r;
        }
        self.last_screen
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        // Keep the point inside a monitor (the desktop may not be a full rectangle).
        let regions = self.regions();
        let (mut px, mut py) = (x, y);
        if !regions.iter().any(|r| x >= r.x && x <= r.right() && y >= r.y && y <= r.bottom()) {
            let best = regions.iter().map(|r| (x.clamp(r.x, r.right()), y.clamp(r.y, r.bottom()))).min_by_key(|(cx, cy)| {
                let (dx, dy) = ((cx - x) as i64, (cy - y) as i64);
                dx * dx + dy * dy
            });
            if let Some(p) = best {
                (px, py) = p;
            }
        }
        self.send(DeviceCapability::PointerAbsolute, |d| {
            if let Some(p) = d.interface::<ei::PointerAbsolute>() {
                p.motion_absolute(px as f32, py as f32);
            }
        });
    }

    fn mouse_push(&mut self, dx: i32, dy: i32) {
        // The relative virtual mouse, so the desktop sees a real push against the edge.
        self.send(DeviceCapability::Pointer, |d| {
            if let Some(p) = d.interface::<ei::Pointer>() {
                p.motion_relative(dx as f32, dy as f32);
            }
        });
    }

    fn button(&mut self, button: u8, down: bool) {
        let Some(code) = evdev_button(button) else { return };
        if down {
            if !self.held_buttons.contains(&code) {
                self.held_buttons.push(code);
            }
        } else {
            self.held_buttons.retain(|b| *b != code);
        }
        self.button_code(code, down);
    }

    fn wheel(&mut self, dx: i32, dy: i32) {
        // Ours: +y is up. libei: +y is down, in 1/120ths of a click.
        self.send(DeviceCapability::Scroll, |d| {
            if let Some(s) = d.interface::<ei::Scroll>() {
                s.scroll_discrete(dx, -dy);
            }
        });
    }

    fn key(&mut self, keysym: u32, down: bool) {
        if down {
            let Some(code) = self.keycode(keysym) else { return };
            self.held_keys.insert(keysym, code);
            self.key_code(code, true);
        } else {
            let Some(code) = self.held_keys.remove(&keysym).or_else(|| self.keycode(keysym)) else { return };
            self.key_code(code, false);
        }
    }

    fn release_all(&mut self) {
        let keys: Vec<u32> = self.held_keys.drain().map(|(_, c)| c).collect();
        for c in keys {
            self.key_code(c, false);
        }
        for b in std::mem::take(&mut self.held_buttons) {
            self.button_code(b, false);
        }
    }
}

impl Drop for WaylandInjector {
    fn drop(&mut self) {
        self.release_all();
        let _ = self.stop.try_send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, w: i32, h: i32) -> ScreenRect {
        ScreenRect { x, y, w, h }
    }

    #[test]
    fn barriers_only_on_outer_edges_and_requested_sides() {
        // Two monitors side by side.
        let zones = [r(0, 0, 1920, 1080), r(1920, 0, 1280, 1024)];
        let (b, map) = make_barriers(&zones, &[Side::Right, Side::Left]);
        let pos: Vec<_> = b.iter().map(|b| b.position().as_tuple()).collect();
        assert_eq!(pos, vec![(0, 0, 0, 1079), (3200, 0, 3200, 1023)]);
        assert_eq!(map.values().filter(|s| **s == Side::Right).count(), 1);
        let (b, _) = make_barriers(&zones, &[Side::Top]);
        assert_eq!(b.len(), 2);
        let (b, _) = make_barriers(&zones, &[]);
        assert!(b.is_empty());
    }

    #[test]
    fn edge_positions() {
        let s = r(0, 0, 1920, 1080);
        assert_eq!(on_edge(Side::Right, s, 1920, 500), (1919, 500));
        assert_eq!(on_edge(Side::Top, s, 50, -1), (50, 0));
        assert_eq!(nearest_side(s, 1919, 400), Side::Right);
        assert_eq!(nearest_side(s, 400, 1), Side::Top);
    }

    #[test]
    fn buttons_round_trip() {
        for b in [1u8, 2, 3, 8, 9] {
            assert_eq!(x_button(evdev_button(b).unwrap()), Some(b));
        }
        assert_eq!(evdev_button(4), None);
    }
}
