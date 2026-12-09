//! Starting the app automatically when the person logs in.
//! Ubuntu: a file in ~/.config/autostart. Windows: the per-user "Run" list in the registry.

/// Argument the login entry passes, so the app starts hidden and begins sharing.
pub const BACKGROUND_ARG: &str = "--background";

fn exe() -> Result<String, String> {
    std::env::current_exe()
        .map_err(|e| e.to_string())
        .map(|p| p.to_string_lossy().to_string())
}

#[cfg(target_os = "linux")]
fn desktop_file() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join("autostart").join("borderless.desktop"))
}

/// Ubuntu: put the app icon in the person's icon theme, so launchers with Icon=borderless
/// (the app menu, the dock, the login entry) show it. Rewritten only when it has changed.
#[cfg(target_os = "linux")]
pub fn install_icon() {
    let Some(dir) = dirs::data_dir().map(|d| d.join("icons/hicolor/256x256/apps")) else { return };
    let path = dir.join("borderless.png");
    if std::fs::read(&path).is_ok_and(|old| old == crate::ui::ICON_PNG) {
        return;
    }
    let _ = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, crate::ui::ICON_PNG));
}

pub fn set_enabled(on: bool) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let path = desktop_file().ok_or("no settings folder on this computer")?;
        if on {
            let exe = exe()?.replace('\\', "\\\\").replace('"', "\\\"");
            let text = format!(
                "[Desktop Entry]\nType=Application\nName=Borderless\nComment=Share one mouse and keyboard between computers\nIcon=borderless\n\
                 Exec=\"{exe}\" {BACKGROUND_ARG}\nTerminal=false\nX-GNOME-Autostart-enabled=true\nX-GNOME-Autostart-Delay=3\n"
            );
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, text).map_err(|e| e.to_string())
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    }
    #[cfg(windows)]
    {
        win::set(on)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = on;
        Err("starting at login isn't supported on this system".into())
    }
}

pub fn is_enabled() -> bool {
    #[cfg(target_os = "linux")]
    {
        desktop_file().is_some_and(|p| p.exists())
    }
    #[cfg(windows)]
    {
        win::get().is_some()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        false
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };

    const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const NAME: &str = "Borderless";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn set(on: bool) -> Result<(), String> {
        let (key, name) = (wide(KEY), wide(NAME));
        unsafe {
            if on {
                let cmd = format!("\"{}\" {}", super::exe()?, super::BACKGROUND_ARG);
                let data = wide(&cmd);
                let r = RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_SZ,
                    data.as_ptr() as *const _,
                    (data.len() * 2) as u32,
                );
                if r != 0 {
                    return Err(format!("Windows refused to add the start-up entry (code {r})"));
                }
            } else {
                let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr());
                if r != 0 && r != 2 {
                    return Err(format!("Windows refused to remove the start-up entry (code {r})"));
                }
            }
        }
        Ok(())
    }

    pub fn get() -> Option<String> {
        let (key, name) = (wide(KEY), wide(NAME));
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut _,
                &mut size,
            )
        };
        if r != 0 {
            return None;
        }
        let len = (size as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn writes_and_removes_login_entry() {
        // Use a throwaway settings folder so the real one is never touched.
        let dir = std::env::temp_dir().join(format!("borderless-autostart-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        super::set_enabled(true).unwrap();
        assert!(super::is_enabled());
        let text = std::fs::read_to_string(dir.join("autostart").join("borderless.desktop")).unwrap();
        assert!(text.contains("--background"));
        super::set_enabled(false).unwrap();
        assert!(!super::is_enabled());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
