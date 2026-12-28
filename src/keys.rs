//! Where each key sits and which family of sound it gets. Key codes are macOS virtual key codes.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Letter,
    Space,
    Enter,
    Backspace,
    /// Tab, Caps Lock and both Shifts: wide keys on stabilisers.
    Wide,
    /// Fn, Control, Option, Command.
    Modifier,
    /// Escape, arrows, function row, anything unknown.
    Small,
}

#[derive(Clone, Copy, Debug)]
pub struct Key {
    /// 0 is the left edge of the keyboard, 1 the right edge.
    pub x: f32,
    /// 0 is the function row, 5 the space bar row.
    pub row: u8,
    pub group: Group,
}

/// Number of areas of the keyboard that `Key::zone` can return.
pub const ZONES: usize = 18;

impl Key {
    /// The area of the chassis this key shakes: a third of the width in one of six rows. A key's
    /// position changes how strongly the sensor feels it, so each area gets its own correction.
    pub fn zone(&self) -> usize {
        let third = (self.x >= 0.36) as usize + (self.x >= 0.7) as usize;
        self.row as usize * 3 + third
    }
}

const WIDTH: f32 = 13.5;

/// Left edge position in key widths, row by row, as on a MacBook.
const ROWS: [(u8, f32, &[u8]); 5] = [
    (1, 0.0, &[50, 18, 19, 20, 21, 23, 22, 26, 28, 25, 29, 27, 24]),
    (2, 1.5, &[12, 13, 14, 15, 17, 16, 32, 34, 31, 35, 33, 30, 42]),
    (3, 1.75, &[0, 1, 2, 3, 5, 4, 38, 40, 37, 41, 39]),
    (4, 2.25, &[6, 7, 8, 9, 11, 45, 46, 43, 47, 44]),
    (0, 1.4, &[122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111]),
];

pub fn key(code: u8) -> Key {
    use Group::*;
    let at = |x: f32, row: u8, group: Group| Key { x: x / WIDTH, row, group };
    match code {
        49 => at(6.5, 5, Space),
        36 => at(13.1, 3, Enter),
        76 => at(13.5, 5, Enter),
        51 => at(13.2, 1, Backspace),
        117 => at(13.5, 1, Backspace),
        48 => at(0.3, 2, Wide),
        57 => at(0.4, 3, Wide),
        56 => at(0.6, 4, Wide),
        60 => at(12.9, 4, Wide),
        63 => at(0.0, 5, Modifier),
        59 => at(1.0, 5, Modifier),
        58 => at(2.0, 5, Modifier),
        55 => at(3.1, 5, Modifier),
        54 => at(9.9, 5, Modifier),
        61 => at(11.0, 5, Modifier),
        62 => at(11.6, 5, Modifier),
        53 => at(0.1, 0, Small),
        123 => at(12.0, 5, Small),
        125 | 126 => at(12.8, 5, Small),
        124 => at(13.5, 5, Small),
        10 => at(1.2, 4, Letter),
        // Number pad of an external keyboard.
        65 | 67 | 69 | 71 | 75 | 78 | 81..=89 | 91 | 92 => at(13.5, 3, Letter),
        _ => {
            for (row, start, codes) in ROWS {
                if let Some(i) = codes.iter().position(|&c| c == code) {
                    return at(start + i as f32, row, if row == 0 { Small } else { Letter });
                }
            }
            at(WIDTH / 2.0, 0, Small)
        }
    }
}

/// Codes that a Mac keyboard can send.
pub fn is_real(code: u8) -> bool {
    code == 63 || NAMES.iter().any(|&(_, c)| c == code)
}

/// Key names used by Mechvibes "V2" packs, with the matching macOS key code.
#[rustfmt::skip]
const NAMES: &[(&str, u8)] = &[
    ("KeyA", 0), ("KeyS", 1), ("KeyD", 2), ("KeyF", 3), ("KeyH", 4), ("KeyG", 5), ("KeyZ", 6), ("KeyX", 7),
    ("KeyC", 8), ("KeyV", 9), ("KeyB", 11), ("KeyQ", 12), ("KeyW", 13), ("KeyE", 14), ("KeyR", 15), ("KeyY", 16),
    ("KeyT", 17), ("KeyO", 31), ("KeyU", 32), ("KeyI", 34), ("KeyP", 35), ("KeyL", 37), ("KeyJ", 38), ("KeyK", 40),
    ("KeyN", 45), ("KeyM", 46),
    ("Digit1", 18), ("Digit2", 19), ("Digit3", 20), ("Digit4", 21), ("Digit6", 22), ("Digit5", 23),
    ("Digit9", 25), ("Digit7", 26), ("Digit8", 28), ("Digit0", 29),
    ("Equal", 24), ("Minus", 27), ("BracketRight", 30), ("BracketLeft", 33), ("Quote", 39), ("Semicolon", 41),
    ("Backslash", 42), ("Comma", 43), ("Slash", 44), ("Period", 47), ("Backquote", 50), ("IntlBackslash", 10),
    ("Enter", 36), ("Tab", 48), ("Space", 49), ("Backspace", 51), ("Escape", 53),
    ("MetaRight", 54), ("MetaLeft", 55), ("ShiftLeft", 56), ("CapsLock", 57), ("AltLeft", 58), ("ControlLeft", 59),
    ("ShiftRight", 60), ("AltRight", 61), ("ControlRight", 62), ("ContextMenu", 110),
    ("F1", 122), ("F2", 120), ("F3", 99), ("F4", 118), ("F5", 96), ("F6", 97), ("F7", 98), ("F8", 100), ("F9", 101),
    ("F10", 109), ("F11", 103), ("F12", 111), ("PrintScreen", 105), ("ScrollLock", 107), ("Pause", 113),
    ("Insert", 114), ("Home", 115), ("PageUp", 116), ("Delete", 117), ("End", 119), ("PageDown", 121),
    ("ArrowLeft", 123), ("ArrowRight", 124), ("ArrowDown", 125), ("ArrowUp", 126),
    ("NumLock", 71), ("NumpadDecimal", 65), ("NumpadMultiply", 67), ("NumpadAdd", 69), ("NumpadDivide", 75),
    ("NumpadEnter", 76), ("NumpadSubtract", 78), ("Numpad0", 82), ("Numpad1", 83), ("Numpad2", 84), ("Numpad3", 85),
    ("Numpad4", 86), ("Numpad5", 87), ("Numpad6", 88), ("Numpad7", 89), ("Numpad8", 91), ("Numpad9", 92),
];

/// Classic Mechvibes packs number keys by PC scan code (the values libuiohook reports).
#[rustfmt::skip]
const SCAN_CODES: &[(u16, u8)] = &[
    (1, 53), (2, 18), (3, 19), (4, 20), (5, 21), (6, 23), (7, 22), (8, 26), (9, 28), (10, 25), (11, 29), (12, 27),
    (13, 24), (14, 51), (15, 48), (16, 12), (17, 13), (18, 14), (19, 15), (20, 17), (21, 16), (22, 32), (23, 34),
    (24, 31), (25, 35), (26, 33), (27, 30), (28, 36), (29, 59), (30, 0), (31, 1), (32, 2), (33, 3), (34, 5), (35, 4),
    (36, 38), (37, 40), (38, 37), (39, 41), (40, 39), (41, 50), (42, 56), (43, 42), (44, 6), (45, 7), (46, 8), (47, 9),
    (48, 11), (49, 45), (50, 46), (51, 43), (52, 47), (53, 44), (54, 60), (55, 67), (56, 58), (57, 49), (58, 57),
    (59, 122), (60, 120), (61, 99), (62, 118), (63, 96), (64, 97), (65, 98), (66, 100), (67, 101), (68, 109), (69, 71),
    (70, 107), (71, 89), (72, 91), (73, 92), (74, 78), (75, 86), (76, 87), (77, 88), (78, 69), (79, 83), (80, 84),
    (81, 85), (82, 82), (83, 65), (87, 103), (88, 111), (3612, 76), (3613, 62), (3637, 75), (3639, 105), (3640, 61),
    (3653, 113), (3655, 115), (3657, 116), (3663, 119), (3665, 121), (3666, 114), (3667, 117), (3675, 55), (3676, 54),
    (3677, 110), (57416, 126), (57419, 123), (57421, 124), (57424, 125), (61000, 126), (61003, 123), (61005, 124),
];

/// The macOS key code for a key in a Mechvibes config, by name ("KeyA") or scan code ("30").
pub fn from_mechvibes(key: &str) -> Option<u8> {
    if let Ok(scan) = key.parse::<u16>() {
        let scan = if scan == 61008 { 57424 } else { scan };
        return SCAN_CODES.iter().find(|(s, _)| *s == scan).map(|&(_, c)| c);
    }
    NAMES.iter().find(|(n, _)| *n == key).map(|&(_, c)| c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_follow_the_keyboard() {
        // A left of J left of Return; Q above A.
        assert!(key(0).x < key(38).x && key(38).x < key(36).x);
        assert!(key(12).row < key(0).row);
        for code in 0..=255u8 {
            let k = key(code);
            assert!((0.0..=1.0).contains(&k.x), "code {code} x {}", k.x);
            assert!(k.zone() < ZONES, "code {code}");
        }
    }

    #[test]
    fn families_match_the_keys() {
        assert_eq!(key(49).group, Group::Space);
        assert_eq!(key(36).group, Group::Enter);
        assert_eq!(key(51).group, Group::Backspace);
        assert_eq!(key(56).group, Group::Wide);
        assert_eq!(key(55).group, Group::Modifier);
        assert_eq!(key(53).group, Group::Small);
        assert_eq!(key(0).group, Group::Letter);
        assert_eq!(key(29).group, Group::Letter);
    }

    #[test]
    fn mechvibes_names_and_scan_codes_agree() {
        for (name, scan) in
            [("KeyA", "30"), ("Space", "57"), ("Enter", "28"), ("ArrowUp", "57416"), ("ShiftRight", "54"), ("Digit5", "6"), ("Digit6", "7"), ("F10", "68")]
        {
            assert_eq!(from_mechvibes(name), from_mechvibes(scan), "{name} vs {scan}");
            assert!(from_mechvibes(name).is_some());
        }
        assert_eq!(from_mechvibes("61008"), Some(125));
        assert_eq!(from_mechvibes("NoSuchKey"), None);
        assert_eq!(from_mechvibes("99999999"), None);
    }

    #[test]
    fn tables_have_no_duplicates() {
        for (i, a) in NAMES.iter().enumerate() {
            assert!(!NAMES[..i].iter().any(|b| b.0 == a.0 || b.1 == a.1), "{}", a.0);
        }
        for (i, a) in SCAN_CODES.iter().enumerate() {
            assert!(!SCAN_CODES[..i].iter().any(|b| b.0 == a.0), "{}", a.0);
        }
    }
}
