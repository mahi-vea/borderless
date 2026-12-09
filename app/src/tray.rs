//! The icon by the clock (system tray), so the app can keep running with its window closed.

use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCmd {
    Show,
    ToggleSharing,
    Quit,
}

/// 32x32 RGBA picture used for the tray icon.
fn icon_rgba() -> (Vec<u8>, u32, u32) {
    let icon = crate::ui::app_icon();
    // Scale the 64x64 window icon down to 32x32 by sampling.
    let (w, h) = (32u32, 32u32);
    let mut out = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let sx = (x * icon.width / w) as usize;
            let sy = (y * icon.height / h) as usize;
            let si = (sy * icon.width as usize + sx) * 4;
            let di = ((y * w + x) * 4) as usize;
            out[di..di + 4].copy_from_slice(&icon.rgba[si..si + 4]);
        }
    }
    (out, w, h)
}

pub struct Tray {
    /// False when the desktop has no tray area to show the icon in.
    pub visible: bool,
    #[cfg(target_os = "linux")]
    handle: ksni::blocking::Handle<LinuxTray>,
    #[cfg(windows)]
    _icon: tray_icon::TrayIcon,
    #[cfg(windows)]
    toggle: tray_icon::menu::MenuItem,
}

#[cfg(target_os = "linux")]
impl Drop for Tray {
    /// Take the icon away (Windows removes it when the icon itself is dropped).
    fn drop(&mut self) {
        let _ = self.handle.shutdown();
    }
}

impl Tray {
    /// Change the "Start/Stop sharing" label.
    pub fn set_running(&self, running: bool) {
        #[cfg(target_os = "linux")]
        {
            self.handle.update(|t| t.running = running);
        }
        #[cfg(windows)]
        {
            self.toggle.set_text(if running { "Stop sharing" } else { "Start sharing" });
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = running;
    }
}

// ------------------------------------------------------------------ Ubuntu (StatusNotifierItem)

#[cfg(target_os = "linux")]
pub struct LinuxTray {
    tx: Sender<TrayCmd>,
    wake: Box<dyn Fn() + Send>,
    running: bool,
}

#[cfg(target_os = "linux")]
impl LinuxTray {
    fn send(&self, c: TrayCmd) {
        let _ = self.tx.send(c);
        (self.wake)();
    }
}

#[cfg(target_os = "linux")]
impl ksni::Tray for LinuxTray {
    fn id(&self) -> String {
        "borderless".into()
    }
    fn title(&self) -> String {
        "Borderless".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let (rgba, w, h) = icon_rgba();
        let mut argb = Vec::with_capacity(rgba.len());
        for p in rgba.chunks(4) {
            argb.extend_from_slice(&[p[3], p[0], p[1], p[2]]);
        }
        vec![ksni::Icon { width: w as i32, height: h as i32, data: argb }]
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Borderless".into(),
            description: if self.running { "Sharing is on".into() } else { "Sharing is off".into() },
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayCmd::Show);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem { label: "Open Borderless".into(), activate: Box::new(|t: &mut Self| t.send(TrayCmd::Show)), ..Default::default() }.into(),
            StandardItem {
                label: if self.running { "Stop sharing".into() } else { "Start sharing".into() },
                activate: Box::new(|t: &mut Self| t.send(TrayCmd::ToggleSharing)),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem { label: "Quit".into(), activate: Box::new(|t: &mut Self| t.send(TrayCmd::Quit)), ..Default::default() }.into(),
        ]
    }
}

/// Create the tray icon. Must be called on the main (window) thread on Windows.
pub fn start(tx: Sender<TrayCmd>, wake: impl Fn() + Send + Sync + Clone + 'static, running: bool) -> Result<Tray, String> {
    #[cfg(target_os = "linux")]
    {
        use ksni::blocking::TrayMethods;
        let t = LinuxTray { tx: tx.clone(), wake: Box::new(wake.clone()), running };
        match t.spawn() {
            Ok(handle) => Ok(Tray { handle, visible: true }),
            Err(e) => {
                // No tray area right now (e.g. the dock extension is off). Register anyway so the
                // icon appears if one shows up later, but tell the caller it isn't visible yet.
                let t = LinuxTray { tx, wake: Box::new(wake), running };
                let handle = t.assume_sni_available(true).spawn().map_err(|e2| format!("{e}; {e2}"))?;
                let _ = e;
                Ok(Tray { handle, visible: false })
            }
        }
    }
    #[cfg(windows)]
    {
        use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
        use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};
        let open = MenuItem::new("Open Borderless", true, None);
        let toggle = MenuItem::new(if running { "Stop sharing" } else { "Start sharing" }, true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append(&open).map_err(|e| e.to_string())?;
        menu.append(&toggle).map_err(|e| e.to_string())?;
        menu.append(&PredefinedMenuItem::separator()).map_err(|e| e.to_string())?;
        menu.append(&quit).map_err(|e| e.to_string())?;
        let (rgba, w, h) = icon_rgba();
        let icon = Icon::from_rgba(rgba, w, h).map_err(|e| e.to_string())?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("Borderless")
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .build()
            .map_err(|e| e.to_string())?;
        let (open_id, toggle_id, quit_id) = (open.id().clone(), toggle.id().clone(), quit.id().clone());
        let tx_menu = std::sync::Mutex::new(tx.clone());
        let wake_menu = wake.clone();
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
            let cmd = if e.id == open_id {
                TrayCmd::Show
            } else if e.id == toggle_id {
                TrayCmd::ToggleSharing
            } else if e.id == quit_id {
                TrayCmd::Quit
            } else {
                return;
            };
            if let Ok(t) = tx_menu.lock() {
                let _ = t.send(cmd);
            }
            wake_menu();
        }));
        let tx_icon = std::sync::Mutex::new(tx);
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::DoubleClick { .. } = e {
                if let Ok(t) = tx_icon.lock() {
                    let _ = t.send(TrayCmd::Show);
                }
                wake();
            }
        }));
        Ok(Tray { visible: true, _icon: tray, toggle })
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (tx, wake, running);
        Err("no tray on this system".into())
    }
}
