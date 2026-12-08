//! Keys travel as X11 keysyms of the unshifted key. Windows maps its virtual-key codes to and
//! from them here (US layout for punctuation; other characters fall back to Unicode typing).
#![allow(dead_code)]

pub const XK_BACKSPACE: u32 = 0xff08;
pub const XK_TAB: u32 = 0xff09;
pub const XK_RETURN: u32 = 0xff0d;
pub const XK_PAUSE: u32 = 0xff13;
pub const XK_SCROLL_LOCK: u32 = 0xff14;
pub const XK_ESCAPE: u32 = 0xff1b;
pub const XK_DELETE: u32 = 0xffff;
pub const XK_HOME: u32 = 0xff50;
pub const XK_LEFT: u32 = 0xff51;
pub const XK_UP: u32 = 0xff52;
pub const XK_RIGHT: u32 = 0xff53;
pub const XK_DOWN: u32 = 0xff54;
pub const XK_PRIOR: u32 = 0xff55;
pub const XK_NEXT: u32 = 0xff56;
pub const XK_END: u32 = 0xff57;
pub const XK_PRINT: u32 = 0xff61;
pub const XK_INSERT: u32 = 0xff63;
pub const XK_MENU: u32 = 0xff67;
pub const XK_NUM_LOCK: u32 = 0xff7f;
pub const XK_KP_ENTER: u32 = 0xff8d;
pub const XK_KP_HOME: u32 = 0xff95;
pub const XK_KP_DELETE: u32 = 0xff9f;
pub const XK_KP_MULTIPLY: u32 = 0xffaa;
pub const XK_KP_ADD: u32 = 0xffab;
pub const XK_KP_SEPARATOR: u32 = 0xffac;
pub const XK_KP_SUBTRACT: u32 = 0xffad;
pub const XK_KP_DECIMAL: u32 = 0xffae;
pub const XK_KP_DIVIDE: u32 = 0xffaf;
pub const XK_KP_0: u32 = 0xffb0;
pub const XK_F1: u32 = 0xffbe;
pub const XK_SHIFT_L: u32 = 0xffe1;
pub const XK_SHIFT_R: u32 = 0xffe2;
pub const XK_CONTROL_L: u32 = 0xffe3;
pub const XK_CONTROL_R: u32 = 0xffe4;
pub const XK_CAPS_LOCK: u32 = 0xffe5;
pub const XK_META_L: u32 = 0xffe7;
pub const XK_META_R: u32 = 0xffe8;
pub const XK_ALT_L: u32 = 0xffe9;
pub const XK_ALT_R: u32 = 0xffea;
pub const XK_SUPER_L: u32 = 0xffeb;
pub const XK_SUPER_R: u32 = 0xffec;
pub const XK_ISO_LEVEL3_SHIFT: u32 = 0xfe03;
pub const XF86_AUDIO_LOWER: u32 = 0x1008ff11;
pub const XF86_AUDIO_MUTE: u32 = 0x1008ff12;
pub const XF86_AUDIO_RAISE: u32 = 0x1008ff13;
pub const XF86_AUDIO_PLAY: u32 = 0x1008ff14;
pub const XF86_AUDIO_STOP: u32 = 0x1008ff15;
pub const XF86_AUDIO_PREV: u32 = 0x1008ff16;
pub const XF86_AUDIO_NEXT: u32 = 0x1008ff17;

/// Fixed pairs of (Windows virtual-key code, keysym).
const VK_TABLE: &[(u16, u32)] = &[
    (0x08, XK_BACKSPACE),
    (0x09, XK_TAB),
    (0x0D, XK_RETURN),
    (0x13, XK_PAUSE),
    (0x14, XK_CAPS_LOCK),
    (0x1B, XK_ESCAPE),
    (0x20, 0x20),
    (0x21, XK_PRIOR),
    (0x22, XK_NEXT),
    (0x23, XK_END),
    (0x24, XK_HOME),
    (0x25, XK_LEFT),
    (0x26, XK_UP),
    (0x27, XK_RIGHT),
    (0x28, XK_DOWN),
    (0x2C, XK_PRINT),
    (0x2D, XK_INSERT),
    (0x2E, XK_DELETE),
    (0x5B, XK_SUPER_L),
    (0x5C, XK_SUPER_R),
    (0x5D, XK_MENU),
    (0x6A, XK_KP_MULTIPLY),
    (0x6B, XK_KP_ADD),
    (0x6C, XK_KP_SEPARATOR),
    (0x6D, XK_KP_SUBTRACT),
    (0x6E, XK_KP_DECIMAL),
    (0x6F, XK_KP_DIVIDE),
    (0x90, XK_NUM_LOCK),
    (0x91, XK_SCROLL_LOCK),
    (0xA0, XK_SHIFT_L),
    (0xA1, XK_SHIFT_R),
    (0xA2, XK_CONTROL_L),
    (0xA3, XK_CONTROL_R),
    (0xA4, XK_ALT_L),
    (0xA5, XK_ALT_R),
    (0xAD, XF86_AUDIO_MUTE),
    (0xAE, XF86_AUDIO_LOWER),
    (0xAF, XF86_AUDIO_RAISE),
    (0xB0, XF86_AUDIO_NEXT),
    (0xB1, XF86_AUDIO_PREV),
    (0xB2, XF86_AUDIO_STOP),
    (0xB3, XF86_AUDIO_PLAY),
    (0xBA, 0x3b), // ;
    (0xBB, 0x3d), // =
    (0xBC, 0x2c), // ,
    (0xBD, 0x2d), // -
    (0xBE, 0x2e), // .
    (0xBF, 0x2f), // /
    (0xC0, 0x60), // `
    (0xDB, 0x5b), // [
    (0xDC, 0x5c), // backslash
    (0xDD, 0x5d), // ]
    (0xDE, 0x27), // '
    (0xE2, 0x3c), // < (102nd key)
];

/// Windows virtual key (plus "extended" flag) -> keysym.
pub fn vk_to_keysym(vk: u16, extended: bool) -> Option<u32> {
    match vk {
        0x0D if extended => Some(XK_KP_ENTER),
        0x41..=0x5A => Some(vk as u32 + 0x20), // letters -> lowercase
        0x30..=0x39 => Some(vk as u32),
        0x60..=0x69 => Some(XK_KP_0 + (vk as u32 - 0x60)),
        0x70..=0x87 => Some(XK_F1 + (vk as u32 - 0x70)),
        0x10 => Some(XK_SHIFT_L),
        0x11 => Some(if extended { XK_CONTROL_R } else { XK_CONTROL_L }),
        0x12 => Some(if extended { XK_ALT_R } else { XK_ALT_L }),
        _ => VK_TABLE.iter().find(|(v, _)| *v == vk).map(|(_, k)| *k),
    }
}

/// keysym -> (Windows virtual key, needs "extended" flag).
pub fn keysym_to_vk(ks: u32) -> Option<(u16, bool)> {
    let ks = normalize(ks);
    let vk = match ks {
        XK_KP_ENTER => return Some((0x0D, true)),
        0x61..=0x7a => (ks - 0x20) as u16,
        0x41..=0x5a => ks as u16,
        0x30..=0x39 => ks as u16,
        0xffb0..=0xffb9 => (0x60 + (ks - XK_KP_0)) as u16,
        0xffbe..=0xffd5 => (0x70 + (ks - XK_F1)) as u16,
        XK_META_L => 0xA4,
        XK_META_R | XK_ISO_LEVEL3_SHIFT => 0xA5,
        _ => VK_TABLE.iter().find(|(_, k)| *k == ks).map(|(v, _)| *v)?,
    };
    Some((vk, is_extended_vk(vk)))
}

fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 | 0x2C | 0x2D | 0x2E | 0x5B | 0x5C | 0x5D | 0x6F | 0x90 | 0xA3 | 0xA5 | 0xAD..=0xB3
    )
}

/// Numpad keys without Num Lock arrive from X11 as KP_Home etc; map them to the digit keys.
pub fn normalize(ks: u32) -> u32 {
    match ks {
        0xff95 => 0xffb7, // KP_Home -> KP_7
        0xff96 => 0xffb4, // KP_Left -> KP_4
        0xff97 => 0xffb8, // KP_Up -> KP_8
        0xff98 => 0xffb6, // KP_Right -> KP_6
        0xff99 => 0xffb2, // KP_Down -> KP_2
        0xff9a => 0xffb9, // KP_Prior -> KP_9
        0xff9b => 0xffb3, // KP_Next -> KP_3
        0xff9c => 0xffb1, // KP_End -> KP_1
        0xff9d => 0xffb5, // KP_Begin -> KP_5
        0xff9e => 0xffb0, // KP_Insert -> KP_0
        0xff9f => XK_KP_DECIMAL,
        _ => ks,
    }
}

/// The Unicode character a keysym types, when it is a plain character.
pub fn keysym_to_char(ks: u32) -> Option<char> {
    match ks {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(ks),
        0x0100_0000..=0x0110_ffff => char::from_u32(ks - 0x0100_0000),
        _ => None,
    }
}

pub fn is_modifier(ks: u32) -> bool {
    matches!(ks, 0xffe1..=0xffee | XK_ISO_LEVEL3_SHIFT)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_common_keys() {
        for vk in [0x41u16, 0x5A, 0x30, 0x0D, 0x25, 0xA0, 0xA3, 0x70, 0xBA, 0x60] {
            let ks = vk_to_keysym(vk, false).unwrap();
            assert_eq!(keysym_to_vk(ks).unwrap().0, vk, "vk {vk:#x}");
        }
        assert_eq!(vk_to_keysym(0x0D, true), Some(XK_KP_ENTER));
        assert_eq!(keysym_to_vk(0xff95).unwrap().0, 0x67);
    }
}
