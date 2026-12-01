//! HID keyboard usages <-> macOS virtual keycodes, and the two Linux
//! vocabularies that are translated into them.
//!
//! The HID layer speaks USB HID usage ids (page 0x07); the tap and AppKit
//! layers speak `kVK_*` virtual keycodes. Linking the layers needs both
//! directions. The table is the ANSI mapping used by the HID keyboard driver.
//!
//! Remapping (System Settings modifier keys, `hidutil`, Karabiner) happens
//! *between* the two layers, so a mismatch here is not proof of anything on
//! its own: [`crate::correlate`] falls back to timing and records that the key
//! was remapped.
//!
//! On Linux the device layer speaks evdev key codes
//! ([`usage_for_evdev_code`]) and the application layer only has the
//! toolkit's name for the key ([`keycode_for_key_name`]). A name says what
//! the key *produced*, not where it sits, so that lookup assumes a US layout:
//! on another layout some keys come out as a different key, and are then
//! matched by timing exactly as a remapped key is.

/// (HID usage, virtual keycode, display name)
const TABLE: &[(u32, u16, &str)] = &[
    (0x04, 0x00, "A"),
    (0x05, 0x0B, "B"),
    (0x06, 0x08, "C"),
    (0x07, 0x02, "D"),
    (0x08, 0x0E, "E"),
    (0x09, 0x03, "F"),
    (0x0A, 0x05, "G"),
    (0x0B, 0x04, "H"),
    (0x0C, 0x22, "I"),
    (0x0D, 0x26, "J"),
    (0x0E, 0x28, "K"),
    (0x0F, 0x25, "L"),
    (0x10, 0x2E, "M"),
    (0x11, 0x2D, "N"),
    (0x12, 0x1F, "O"),
    (0x13, 0x23, "P"),
    (0x14, 0x0C, "Q"),
    (0x15, 0x0F, "R"),
    (0x16, 0x01, "S"),
    (0x17, 0x11, "T"),
    (0x18, 0x20, "U"),
    (0x19, 0x09, "V"),
    (0x1A, 0x0D, "W"),
    (0x1B, 0x07, "X"),
    (0x1C, 0x10, "Y"),
    (0x1D, 0x06, "Z"),
    (0x1E, 0x12, "1"),
    (0x1F, 0x13, "2"),
    (0x20, 0x14, "3"),
    (0x21, 0x15, "4"),
    (0x22, 0x17, "5"),
    (0x23, 0x16, "6"),
    (0x24, 0x1A, "7"),
    (0x25, 0x1C, "8"),
    (0x26, 0x19, "9"),
    (0x27, 0x1D, "0"),
    (0x28, 0x24, "Return"),
    (0x29, 0x35, "Escape"),
    (0x2A, 0x33, "Backspace"),
    (0x2B, 0x30, "Tab"),
    (0x2C, 0x31, "Space"),
    (0x2D, 0x1B, "-"),
    (0x2E, 0x18, "="),
    (0x2F, 0x21, "["),
    (0x30, 0x1E, "]"),
    (0x31, 0x2A, "\\"),
    (0x33, 0x29, ";"),
    (0x34, 0x27, "'"),
    (0x35, 0x32, "`"),
    (0x36, 0x2B, ","),
    (0x37, 0x2F, "."),
    (0x38, 0x2C, "/"),
    (0x39, 0x39, "Caps Lock"),
    (0x3A, 0x7A, "F1"),
    (0x3B, 0x78, "F2"),
    (0x3C, 0x63, "F3"),
    (0x3D, 0x76, "F4"),
    (0x3E, 0x60, "F5"),
    (0x3F, 0x61, "F6"),
    (0x40, 0x62, "F7"),
    (0x41, 0x64, "F8"),
    (0x42, 0x65, "F9"),
    (0x43, 0x6D, "F10"),
    (0x44, 0x67, "F11"),
    (0x45, 0x6F, "F12"),
    (0x49, 0x72, "Help"),
    (0x4A, 0x73, "Home"),
    (0x4B, 0x74, "Page Up"),
    (0x4C, 0x75, "Delete"),
    (0x4D, 0x77, "End"),
    (0x4E, 0x79, "Page Down"),
    (0x4F, 0x7C, "Right"),
    (0x50, 0x7B, "Left"),
    (0x51, 0x7D, "Down"),
    (0x52, 0x7E, "Up"),
    (0x53, 0x47, "Clear"),
    (0x54, 0x4B, "Keypad /"),
    (0x55, 0x43, "Keypad *"),
    (0x56, 0x4E, "Keypad -"),
    (0x57, 0x45, "Keypad +"),
    (0x58, 0x4C, "Keypad Enter"),
    (0x59, 0x53, "Keypad 1"),
    (0x5A, 0x54, "Keypad 2"),
    (0x5B, 0x55, "Keypad 3"),
    (0x5C, 0x56, "Keypad 4"),
    (0x5D, 0x57, "Keypad 5"),
    (0x5E, 0x58, "Keypad 6"),
    (0x5F, 0x59, "Keypad 7"),
    (0x60, 0x5B, "Keypad 8"),
    (0x61, 0x5C, "Keypad 9"),
    (0x62, 0x52, "Keypad 0"),
    (0x63, 0x41, "Keypad ."),
    (0x64, 0x0A, "Non-US \\"),
    (0x67, 0x51, "Keypad ="),
    (0xE0, 0x3B, "Left Control"),
    (0xE1, 0x38, "Left Shift"),
    (0xE2, 0x3A, "Left Option"),
    (0xE3, 0x37, "Left Command"),
    (0xE4, 0x3E, "Right Control"),
    (0xE5, 0x3C, "Right Shift"),
    (0xE6, 0x3D, "Right Option"),
    (0xE7, 0x36, "Right Command"),
];

/// The HID usage page for keyboard keys.
pub const USAGE_PAGE_KEYBOARD: u32 = 0x07;

/// The keycode of an application-level key event whose key could not be
/// identified. It matches no HID usage.
pub const KEYCODE_UNKNOWN: u16 = 0xFFFF;

/// (evdev key code, HID usage). `KEY_*` from `linux/input-event-codes.h`;
/// the pairs are the kernel's own HID keyboard table, read backwards.
const EVDEV: &[(u16, u32)] = &[
    (1, 0x29),   // KEY_ESC
    (2, 0x1E),   // KEY_1
    (3, 0x1F),   // KEY_2
    (4, 0x20),   // KEY_3
    (5, 0x21),   // KEY_4
    (6, 0x22),   // KEY_5
    (7, 0x23),   // KEY_6
    (8, 0x24),   // KEY_7
    (9, 0x25),   // KEY_8
    (10, 0x26),  // KEY_9
    (11, 0x27),  // KEY_0
    (12, 0x2D),  // KEY_MINUS
    (13, 0x2E),  // KEY_EQUAL
    (14, 0x2A),  // KEY_BACKSPACE
    (15, 0x2B),  // KEY_TAB
    (16, 0x14),  // KEY_Q
    (17, 0x1A),  // KEY_W
    (18, 0x08),  // KEY_E
    (19, 0x15),  // KEY_R
    (20, 0x17),  // KEY_T
    (21, 0x1C),  // KEY_Y
    (22, 0x18),  // KEY_U
    (23, 0x0C),  // KEY_I
    (24, 0x12),  // KEY_O
    (25, 0x13),  // KEY_P
    (26, 0x2F),  // KEY_LEFTBRACE
    (27, 0x30),  // KEY_RIGHTBRACE
    (28, 0x28),  // KEY_ENTER
    (29, 0xE0),  // KEY_LEFTCTRL
    (30, 0x04),  // KEY_A
    (31, 0x16),  // KEY_S
    (32, 0x07),  // KEY_D
    (33, 0x09),  // KEY_F
    (34, 0x0A),  // KEY_G
    (35, 0x0B),  // KEY_H
    (36, 0x0D),  // KEY_J
    (37, 0x0E),  // KEY_K
    (38, 0x0F),  // KEY_L
    (39, 0x33),  // KEY_SEMICOLON
    (40, 0x34),  // KEY_APOSTROPHE
    (41, 0x35),  // KEY_GRAVE
    (42, 0xE1),  // KEY_LEFTSHIFT
    (43, 0x31),  // KEY_BACKSLASH
    (44, 0x1D),  // KEY_Z
    (45, 0x1B),  // KEY_X
    (46, 0x06),  // KEY_C
    (47, 0x19),  // KEY_V
    (48, 0x05),  // KEY_B
    (49, 0x11),  // KEY_N
    (50, 0x10),  // KEY_M
    (51, 0x36),  // KEY_COMMA
    (52, 0x37),  // KEY_DOT
    (53, 0x38),  // KEY_SLASH
    (54, 0xE5),  // KEY_RIGHTSHIFT
    (55, 0x55),  // KEY_KPASTERISK
    (56, 0xE2),  // KEY_LEFTALT
    (57, 0x2C),  // KEY_SPACE
    (58, 0x39),  // KEY_CAPSLOCK
    (59, 0x3A),  // KEY_F1
    (60, 0x3B),  // KEY_F2
    (61, 0x3C),  // KEY_F3
    (62, 0x3D),  // KEY_F4
    (63, 0x3E),  // KEY_F5
    (64, 0x3F),  // KEY_F6
    (65, 0x40),  // KEY_F7
    (66, 0x41),  // KEY_F8
    (67, 0x42),  // KEY_F9
    (68, 0x43),  // KEY_F10
    (69, 0x53),  // KEY_NUMLOCK
    (70, 0x47),  // KEY_SCROLLLOCK
    (71, 0x5F),  // KEY_KP7
    (72, 0x60),  // KEY_KP8
    (73, 0x61),  // KEY_KP9
    (74, 0x56),  // KEY_KPMINUS
    (75, 0x5C),  // KEY_KP4
    (76, 0x5D),  // KEY_KP5
    (77, 0x5E),  // KEY_KP6
    (78, 0x57),  // KEY_KPPLUS
    (79, 0x59),  // KEY_KP1
    (80, 0x5A),  // KEY_KP2
    (81, 0x5B),  // KEY_KP3
    (82, 0x62),  // KEY_KP0
    (83, 0x63),  // KEY_KPDOT
    (86, 0x64),  // KEY_102ND
    (87, 0x44),  // KEY_F11
    (88, 0x45),  // KEY_F12
    (96, 0x58),  // KEY_KPENTER
    (97, 0xE4),  // KEY_RIGHTCTRL
    (98, 0x54),  // KEY_KPSLASH
    (99, 0x46),  // KEY_SYSRQ (Print Screen)
    (100, 0xE6), // KEY_RIGHTALT
    (102, 0x4A), // KEY_HOME
    (103, 0x52), // KEY_UP
    (104, 0x4B), // KEY_PAGEUP
    (105, 0x50), // KEY_LEFT
    (106, 0x4F), // KEY_RIGHT
    (107, 0x4D), // KEY_END
    (108, 0x51), // KEY_DOWN
    (109, 0x4E), // KEY_PAGEDOWN
    (110, 0x49), // KEY_INSERT
    (111, 0x4C), // KEY_DELETE
    (117, 0x67), // KEY_KPEQUAL
    (119, 0x48), // KEY_PAUSE
    (125, 0xE3), // KEY_LEFTMETA
    (126, 0xE7), // KEY_RIGHTMETA
    (127, 0x65), // KEY_COMPOSE (Menu)
    // Keys only some keyboards have (Brazilian, Japanese, Korean; F13-F24).
    // The keycode table has no name for them, so they are matched by timing,
    // but a key press on one must not look like it came from no keyboard.
    (85, 0x94),  // KEY_ZENKAKUHANKAKU
    (89, 0x87),  // KEY_RO
    (90, 0x92),  // KEY_KATAKANA
    (91, 0x93),  // KEY_HIRAGANA
    (92, 0x8A),  // KEY_HENKAN
    (93, 0x88),  // KEY_KATAKANAHIRAGANA
    (94, 0x8B),  // KEY_MUHENKAN
    (95, 0x8C),  // KEY_KPJPCOMMA
    (121, 0x85), // KEY_KPCOMMA
    (122, 0x90), // KEY_HANGEUL
    (123, 0x91), // KEY_HANJA
    (124, 0x89), // KEY_YEN
    (183, 0x68), // KEY_F13
    (184, 0x69), // KEY_F14
    (185, 0x6A), // KEY_F15
    (186, 0x6B), // KEY_F16
    (187, 0x6C), // KEY_F17
    (188, 0x6D), // KEY_F18
    (189, 0x6E), // KEY_F19
    (190, 0x6F), // KEY_F20
    (191, 0x70), // KEY_F21
    (192, 0x71), // KEY_F22
    (193, 0x72), // KEY_F23
    (194, 0x73), // KEY_F24
];

/// The HID usage of an evdev key code (`EV_KEY` event code), for the keys a
/// keyboard types with. Buttons, media keys and the like have none.
pub fn usage_for_evdev_code(code: u16) -> Option<u32> {
    EVDEV.iter().find(|(c, _)| *c == code).map(|(_, u)| *u)
}

/// Every evdev key code [`usage_for_evdev_code`] knows.
pub fn evdev_codes() -> impl Iterator<Item = u16> {
    EVDEV.iter().map(|(c, _)| *c)
}

/// The keycode for a key as a UI toolkit names it: the character an
/// unmodified or shifted key produces on a US layout (`"a"`, `"1"`, `"!"`,
/// `";"`), or a lower-case name (`"enter"`, `"backspace"`, `"pageup"`,
/// `"f5"`). These are GPUI's names; `None` for anything else.
pub fn keycode_for_key_name(name: &str) -> Option<u16> {
    let mut chars = name.chars();
    let usage = match (chars.next(), chars.next()) {
        (Some(ch), None) => usage_for_us_char(ch)?,
        _ => match name {
            "enter" | "return" => 0x28,
            "escape" => 0x29,
            "backspace" => 0x2A,
            "tab" => 0x2B,
            "space" => 0x2C,
            "capslock" => 0x39,
            "insert" => 0x49,
            "home" => 0x4A,
            "pageup" => 0x4B,
            "delete" => 0x4C,
            "end" => 0x4D,
            "pagedown" => 0x4E,
            "right" => 0x4F,
            "left" => 0x50,
            "down" => 0x51,
            "up" => 0x52,
            _ => {
                let n: u32 = name.strip_prefix('f')?.parse().ok()?;
                if !(1..=12).contains(&n) {
                    return None;
                }
                0x3A + n - 1
            }
        },
    };
    keycode_for_usage(usage)
}

/// The HID usage of the key that produces `ch` on a US layout, shifted or not.
fn usage_for_us_char(ch: char) -> Option<u32> {
    const DIGIT_ROW: &str = "1234567890";
    const DIGIT_ROW_SHIFTED: &str = "!@#$%^&*()";
    // From usage 0x2D on; usage 0x32 (the non-US '#' key) has no US character.
    const PUNCTUATION: &str = "-=[]\\\0;'`,./";
    const PUNCTUATION_SHIFTED: &str = "_+{}|\0:\"~<>?";

    let ch = ch.to_ascii_lowercase();
    if ch.is_ascii_lowercase() {
        return Some(0x04 + (ch as u32 - 'a' as u32));
    }
    if ch == ' ' {
        return Some(0x2C);
    }
    if ch == '\0' {
        return None;
    }
    let at = |row: &str| row.chars().position(|c| c == ch).map(|i| i as u32);
    if let Some(i) = at(DIGIT_ROW).or_else(|| at(DIGIT_ROW_SHIFTED)) {
        return Some(0x1E + i);
    }
    at(PUNCTUATION)
        .or_else(|| at(PUNCTUATION_SHIFTED))
        .map(|i| 0x2D + i)
}

/// True for usages that are real keys (not the rollover/error codes 0..=3,
/// and not the "no event" filler some keyboards report).
pub fn is_key_usage(usage_page: u32, usage: u32) -> bool {
    usage_page == USAGE_PAGE_KEYBOARD && (0x04..=0xE7).contains(&usage)
}

pub fn keycode_for_usage(usage: u32) -> Option<u16> {
    TABLE
        .iter()
        .find(|(u, _, _)| *u == usage)
        .map(|(_, k, _)| *k)
}

pub fn usage_for_keycode(keycode: u16) -> Option<u32> {
    TABLE
        .iter()
        .find(|(_, k, _)| *k == keycode)
        .map(|(u, _, _)| *u)
}

pub fn usage_name(usage: u32) -> Option<&'static str> {
    TABLE
        .iter()
        .find(|(u, _, _)| *u == usage)
        .map(|(_, _, n)| *n)
}

pub fn keycode_name(keycode: u16) -> Option<&'static str> {
    TABLE
        .iter()
        .find(|(_, k, _)| *k == keycode)
        .map(|(_, _, n)| *n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn table_is_a_bijection() {
        let usages: HashSet<_> = TABLE.iter().map(|(u, _, _)| *u).collect();
        let keycodes: HashSet<_> = TABLE.iter().map(|(_, k, _)| *k).collect();
        assert_eq!(usages.len(), TABLE.len(), "duplicate HID usage");
        assert_eq!(keycodes.len(), TABLE.len(), "duplicate keycode");
        for (usage, keycode, _) in TABLE {
            assert_eq!(keycode_for_usage(*usage), Some(*keycode));
            assert_eq!(usage_for_keycode(*keycode), Some(*usage));
            assert!(is_key_usage(USAGE_PAGE_KEYBOARD, *usage));
        }
    }

    #[test]
    fn spot_checks() {
        assert_eq!(keycode_for_usage(0x04), Some(0x00)); // A
        assert_eq!(keycode_for_usage(0x2C), Some(0x31)); // Space
        assert_eq!(keycode_for_usage(0x2A), Some(0x33)); // Backspace
        assert_eq!(usage_name(0xE1), Some("Left Shift"));
        assert!(!is_key_usage(USAGE_PAGE_KEYBOARD, 0x01)); // ErrorRollOver
        assert!(!is_key_usage(0x0C, 0x04)); // consumer page
    }

    #[test]
    fn evdev_codes_map_one_to_one_onto_key_usages() {
        let codes: HashSet<_> = EVDEV.iter().map(|(c, _)| *c).collect();
        let usages: HashSet<_> = EVDEV.iter().map(|(_, u)| *u).collect();
        assert_eq!(codes.len(), EVDEV.len(), "duplicate evdev code");
        assert_eq!(usages.len(), EVDEV.len(), "duplicate HID usage");
        for (code, usage) in EVDEV {
            assert!(is_key_usage(USAGE_PAGE_KEYBOARD, *usage), "code {code}");
        }
        // Every key the keycode table knows can be reported by a Linux keyboard.
        for (usage, _, name) in TABLE {
            assert!(usages.contains(usage), "no evdev code for {name}");
        }

        assert_eq!(usage_for_evdev_code(30), Some(0x04)); // KEY_A
        assert_eq!(usage_for_evdev_code(16), Some(0x14)); // KEY_Q
        assert_eq!(usage_for_evdev_code(57), Some(0x2C)); // KEY_SPACE
        assert_eq!(usage_for_evdev_code(14), Some(0x2A)); // KEY_BACKSPACE
        assert_eq!(usage_for_evdev_code(42), Some(0xE1)); // KEY_LEFTSHIFT
        assert_eq!(usage_for_evdev_code(89), Some(0x87)); // KEY_RO (ABNT2 "/")
        assert_eq!(usage_for_evdev_code(124), Some(0x89)); // KEY_YEN
        assert_eq!(usage_for_evdev_code(0x110), None); // BTN_LEFT
        assert_eq!(usage_for_evdev_code(113), None); // KEY_MUTE
        assert_eq!(evdev_codes().count(), EVDEV.len());
    }

    #[test]
    fn toolkit_key_names_resolve_to_the_key_that_types_them() {
        let name_of = |key: &str| keycode_for_key_name(key).and_then(keycode_name);
        for (key, expected) in [
            ("a", "A"),
            ("z", "Z"),
            ("Q", "Q"),
            ("1", "1"),
            ("0", "0"),
            ("!", "1"),
            (")", "0"),
            ("-", "-"),
            ("_", "-"),
            ("=", "="),
            ("{", "["),
            ("]", "]"),
            ("\\", "\\"),
            ("|", "\\"),
            (":", ";"),
            ("\"", "'"),
            ("~", "`"),
            ("<", ","),
            (".", "."),
            ("?", "/"),
            (" ", "Space"),
            ("space", "Space"),
            ("enter", "Return"),
            ("backspace", "Backspace"),
            ("delete", "Delete"),
            ("tab", "Tab"),
            ("escape", "Escape"),
            ("left", "Left"),
            ("pagedown", "Page Down"),
            ("f1", "F1"),
            ("f12", "F12"),
        ] {
            assert_eq!(name_of(key), Some(expected), "key {key:?}");
        }
        for key in ["", "é", "ș", "f13", "f0", "fn", "shift", "\0", "ab"] {
            assert_eq!(keycode_for_key_name(key), None, "key {key:?}");
        }
        assert_eq!(usage_for_keycode(KEYCODE_UNKNOWN), None);
        assert_eq!(keycode_name(KEYCODE_UNKNOWN), None);
    }
}
