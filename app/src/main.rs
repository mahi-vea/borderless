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
                match platform::start_capture(Box::new(|_| {})) {
                    Ok(mut c) => {
                        println!("watch: ok, screen {:?}", c.screen());
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        c.stop();
                    }
                    Err(e) => println!("watch: unavailable: {e}"),
                }
                if let Some(w) = platform::environment_warning() {
                    println!("note: {w}");
                }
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

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Borderless")
        .with_inner_size([660.0, 800.0])
        .with_min_inner_size([520.0, 560.0])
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
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, screenshot, background)))),
    )
}
