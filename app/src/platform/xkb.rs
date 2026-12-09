//! Turning the keyboard layout a Wayland desktop sends us (an XKB keymap) into a keycode/keysym
//! table. libxkbcommon is loaded at run time; every Ubuntu desktop has it.

use super::x11::Keymap;
use std::io::Read;
use std::os::fd::OwnedFd;
use xkbcommon_dl::{xkb_context_flags, xkb_keymap_compile_flags, xkb_keymap_format, xkbcommon_option};

/// Read an XKB keymap from the file descriptor the compositor gave us.
pub(super) fn keymap_from_fd(fd: OwnedFd, size: u32) -> Result<Keymap, String> {
    let mut text = Vec::with_capacity(size as usize);
    std::fs::File::from(fd)
        .take(size as u64)
        .read_to_end(&mut text)
        .map_err(|e| format!("couldn't read the keyboard layout: {e}"))?;
    keymap_from_text(&text)
}

pub(super) fn keymap_from_text(text: &[u8]) -> Result<Keymap, String> {
    let text = match text.iter().rposition(|b| *b != 0) {
        Some(end) => &text[..=end],
        None => return Err("the keyboard layout was empty".into()),
    };
    let xkb = xkbcommon_option().ok_or("libxkbcommon isn't installed, so keys can't be translated")?;
    // SAFETY: plain libxkbcommon calls; every pointer is checked before use and released once.
    unsafe {
        let ctx = (xkb.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
        if ctx.is_null() {
            return Err("couldn't start libxkbcommon".into());
        }
        let km = (xkb.xkb_keymap_new_from_buffer)(
            ctx,
            text.as_ptr().cast(),
            text.len(),
            xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
            xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
        );
        (xkb.xkb_context_unref)(ctx);
        if km.is_null() {
            return Err("couldn't understand the keyboard layout".into());
        }
        let min = (xkb.xkb_keymap_min_keycode)(km).max(8);
        let max = (xkb.xkb_keymap_max_keycode)(km).min(255);
        const PER: usize = 2; // unshifted and shifted
        let mut syms = Vec::new();
        for code in min..=max {
            for level in 0..PER as u32 {
                let mut p: *const u32 = std::ptr::null();
                let n = (xkb.xkb_keymap_key_get_syms_by_level)(km, code, 0, level, &mut p);
                syms.push(if n > 0 && !p.is_null() { *p } else { 0 });
            }
        }
        (xkb.xkb_keymap_unref)(km);
        if syms.is_empty() {
            return Err("the keyboard layout has no keys".into());
        }
        Ok(Keymap::from_table(min as u8, PER, syms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_us_layout() {
        let Some(xkb) = xkbcommon_option() else { return };
        // Build the system's US layout and round-trip it through text, like the compositor sends it.
        let text = unsafe {
            let ctx = (xkb.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
            let names = xkbcommon_dl::xkb_rule_names {
                rules: std::ptr::null(),
                model: std::ptr::null(),
                layout: c"us".as_ptr(),
                variant: std::ptr::null(),
                options: std::ptr::null(),
            };
            let km = (xkb.xkb_keymap_new_from_names)(ctx, &names, xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS);
            if km.is_null() {
                (xkb.xkb_context_unref)(ctx);
                return; // no XKB data files on this machine
            }
            let s = (xkb.xkb_keymap_get_as_string)(km, xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1);
            let out = std::ffi::CStr::from_ptr(s).to_bytes_with_nul().to_vec();
            libc_free(s as *mut _);
            (xkb.xkb_keymap_unref)(km);
            (xkb.xkb_context_unref)(ctx);
            out
        };
        let km = keymap_from_text(&text).unwrap();
        // evdev KEY_A = 30 -> XKB keycode 38 -> 'a'; KEY_LEFTSHIFT = 42 -> Shift_L.
        assert_eq!(km.keysym(38), 0x61);
        assert_eq!(km.keysym(50), 0xffe1);
        assert_eq!(km.keycode(0x61), Some(38));
        assert_eq!(km.keycode(0x41), Some(38)); // 'A' is the shifted level of the same key
    }

    extern "C" {
        #[link_name = "free"]
        fn libc_free(p: *mut std::ffi::c_void);
    }
}
