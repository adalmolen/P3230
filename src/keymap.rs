//! Keyboard helpers: XT (set 1) scancodes for text typed in headless mode.

/// Scancode and shift state for an ASCII character (US layout).
pub fn ascii_to_scan(c: char) -> Option<(u8, bool)> {
    let lower = "1234567890-=qwertyuiop[]asdfghjkl;'`\\zxcvbnm,./";
    let upper = "!@#$%^&*()_+QWERTYUIOP{}ASDFGHJKL:\"~|ZXCVBNM<>?";
    const CODES: [u8; 47] = [
        0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35,
    ];
    match c {
        ' ' => return Some((0x39, false)),
        '\n' | '\r' => return Some((0x1C, false)),
        '\t' => return Some((0x0F, false)),
        '\x08' => return Some((0x0E, false)),
        '\x1b' => return Some((0x01, false)),
        _ => {}
    }
    if let Some(i) = lower.find(c) {
        return Some((CODES[i], false));
    }
    if let Some(i) = upper.find(c) {
        return Some((CODES[i], true));
    }
    None
}

/// Make/break sequence for typing a character.
pub fn type_char(c: char) -> Vec<u8> {
    let mut v = Vec::new();
    if let Some((sc, shift)) = ascii_to_scan(c) {
        if shift {
            v.push(0x2A);
        }
        v.push(sc);
        v.push(sc | 0x80);
        if shift {
            v.push(0xAA);
        }
    }
    v
}
