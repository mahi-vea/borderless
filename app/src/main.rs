#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod autostart;
mod client;
mod clip;
mod config;
mod files;
mod instance;
mod keys;
mod net;
mod platform;
mod proto;
mod secure;
mod server;
mod service;
mod shared;
mod tray;
mod ui;
mod updater;

use eframe::egui;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let mut screenshot: Option<std::path::PathBuf> = None;
    let mut background = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--screenshot" => {
                if let Some(p) = args.get(i + 1) {
                    screenshot = Some(p.into());
                    i += 1;
                } else {
                    eprintln!("--screenshot needs a file name, e.g. --screenshot shot.png");
                    std::process::exit(2);
                }
            }
            "--check-input" => {
                // Diagnostics: can this desktop be watched and controlled? Moves nothing.
                match platform::new_injector() {
                    Ok(mut i) => println!("control: ok, screen {:?}", i.screen()),
                    Err(e) => println!("control: unavailable: {e}"),
                }
                match platform::start_capture(Box::new(|ev| match ev {
                    platform::InputEvent::Unavailable(why) => println!("watch: failed: {why}"),
                    platform::InputEvent::LocalPos(..) => {}
                    other => println!("watch: event {other:?}"),
                })) {
                    Ok(mut c) => {
                        // On Wayland the desktop answers asynchronously (and may ask permission).
                        std::thread::sleep(std::time::Duration::from_millis(3000));
                        println!("watch: ok, screen {:?}", c.screen());
                        c.stop();
                        std::thread::sleep(std::time::Duration::from_millis(300));
                    }
                    Err(e) => println!("watch: unavailable: {e}"),
                }
                if let Some(w) = platform::environment_warning() {
                    println!("note: {w}");
                }
                return Ok(());
            }
            "--test-capture" => {
                // Interactive check: push the pointer against the right screen edge; input is
                // borrowed for 3 seconds (move, click, type), then handed back.
                let (tx, rx) = std::sync::mpsc::channel();
                let tx = std::sync::Mutex::new(tx);
                let mut c = match platform::start_capture(Box::new(move |ev| {
                    let _ = tx.lock().map(|t| t.send(ev));
                })) {
                    Ok(c) => c,
                    Err(e) => {
                        println!("watch: unavailable: {e}");
                        return Ok(());
                    }
                };
                if std::env::var_os("BORDERLESS_TEST_CYCLE").is_some() {
                    // Exercise changing the edges after capture is already on.
                    c.set_edges(&[config::Side::Left]);
                    std::thread::sleep(std::time::Duration::from_millis(2500));
                }
                c.set_edges(&[config::Side::Right]);
                std::thread::sleep(std::time::Duration::from_millis(1500));
                println!("screen {:?}. Push the pointer against the RIGHT edge within 20 s...", c.screen());
                let start = std::time::Instant::now();
                let mut entered: Option<std::time::Instant> = None;
                let (mut dx, mut dy) = (0, 0);
                while start.elapsed() < std::time::Duration::from_secs(20) {
                    let Ok(ev) = rx.recv_timeout(std::time::Duration::from_millis(50)) else {
                        if entered.is_some_and(|t| t.elapsed() > std::time::Duration::from_secs(3)) {
                            break;
                        }
                        continue;
                    };
                    match ev {
                        platform::InputEvent::LocalPos(x, y) if entered.is_none() => {
                            println!("edge hit at ({x}, {y}): input borrowed for 3 s - move, click, type");
                            c.enter_remote();
                            entered = Some(std::time::Instant::now());
                        }
                        platform::InputEvent::RelMove(a, b) => {
                            dx += a;
                            dy += b;
                        }
                        platform::InputEvent::Unavailable(why) => {
                            println!("failed: {why}");
                            break;
                        }
                        platform::InputEvent::LocalPos(..) => {}
                        other => println!("  {other:?}"),
                    }
                }
                if entered.is_some() {
                    let r = c.screen();
                    c.leave_remote(r.right() - 100, r.center().1);
                    println!("pointer moved by ({dx}, {dy}) while borrowed; handed back");
                } else {
                    println!("no edge hit");
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
                c.stop();
                std::thread::sleep(std::time::Duration::from_millis(300));
                return Ok(());
            }
            a if a == autostart::BACKGROUND_ARG => background = true,
            "--help" | "-h" => {
                println!("Borderless {}\n\nUsage: borderless [--background] [--screenshot <file.png>]", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            _ => {}
        }
        i += 1;
    }

    // Only one copy runs at a time: opening it again shows the running one.
    if screenshot.is_none() && instance::signal_existing() {
        println!("Borderless is already running; showing its window.");
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    autostart::install_icon();

    #[cfg(target_os = "linux")]
    window_via_xwayland();

    // Linux: started in the background, run with no window at all until one is wanted.
    #[allow(unused_mut)]
    let mut adopted: Option<ui::Background> = None;
    #[cfg(target_os = "linux")]
    if background && screenshot.is_none() {
        match ui::Background::run() {
            Some(b) => {
                adopted = Some(b);
                background = false;
            }
            None => return Ok(()),
        }
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Borderless")
        .with_app_id("borderless")
        .with_inner_size([380.0, 240.0])
        .with_min_inner_size([340.0, 140.0])
        .with_drag_and_drop(true)
        .with_icon(ui::app_icon());

    let mut options = eframe::NativeOptions::default();
    if screenshot.is_some() {
        viewport = viewport.with_active(false);
        #[cfg(windows)]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
        options.run_and_return = true;
    }
    if background && screenshot.is_none() {
        viewport = viewport.with_visible(false);
    }
    options.viewport = viewport;

    eframe::run_native(
        "Borderless",
        options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, screenshot, background, adopted)))),
    )
}

/// Wayland doesn't let an app hide its own window, so a "hidden" Borderless would stay on screen
/// and in the dock. Through Xwayland (present on every Wayland desktop) hiding works, so open the
/// window there. Mouse and keyboard sharing still use the Wayland portals; this only affects the
/// window. `BORDERLESS_WINDOW=wayland` keeps a native Wayland window.
#[cfg(target_os = "linux")]
fn window_via_xwayland() {
    // Settle the input backend first: it looks at the session, not at this window choice.
    let _ = platform::linux_uses_wayland();
    if std::env::var("BORDERLESS_WINDOW").as_deref() == Ok("wayland") {
        return;
    }
    if std::env::var_os("DISPLAY").is_some() && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        // SAFETY: called from main() before any threads are spawned, so no concurrent readers.
        // `remove_var` is deprecated since Rust 1.81 because it is unsound in multi-threaded
        // programs; the single-threaded precondition here makes it safe.
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }
}
