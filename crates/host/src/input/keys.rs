//! Which Windows scancode each key has. The host's layout turns the scancode into a character.
//!
//! The numbers are from Microsoft's table, "Scan 1 Make":
//! <https://learn.microsoft.com/windows/win32/inputdev/about-keyboard-input#scan-codes>.

use wr_connect_protocol::messages::Key;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WindowsKey {
    /// `extended` stands for the 0xE0 byte in front of the code.
    Scancode { code: u8, extended: bool },
    /// Its scancode starts with 0xE1, which `SendInput` has no flag for.
    Pause,
}

const PAUSE: u8 = 0x48;
/// What a keyboard sends for the Pause key while Ctrl is held.
const BREAK: u16 = 0xE046;

/// Scancodes for runs of neighbouring usages, by the first usage of each. 0 is no key.
///
/// The power key (0x66) is left out on purpose, so that it cannot turn this PC off.
#[rustfmt::skip]
const RUNS: [(u8, &[u16]); 6] = [
    (0x04, &[
        // A to Z.
        0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32,
        0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
        // 1 to 9, then 0.
        0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B,
        // Enter, Escape, Backspace, Tab, Space.
        0x1C, 0x01, 0x0E, 0x0F, 0x39,
        // - = [ ] \ and the ISO key beside Enter, then ; ' ` , . /
        0x0C, 0x0D, 0x1A, 0x1B, 0x2B, 0x2B, 0x27, 0x28, 0x29, 0x33, 0x34, 0x35,
        // Caps Lock, F1 to F12.
        0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58,
        // Print Screen, Scroll Lock, Pause (see `windows_key`).
        0xE037, 0x46, 0,
        // Insert, Home, Page Up, Delete, End, Page Down.
        0xE052, 0xE047, 0xE049, 0xE053, 0xE04F, 0xE051,
        // Right, left, down, up.
        0xE04D, 0xE04B, 0xE050, 0xE048,
        // Numpad: Num Lock / * - + Enter, 1 to 9, 0 and the decimal point.
        0x45, 0xE035, 0x37, 0x4A, 0x4E, 0xE01C,
        0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49, 0x52, 0x53,
        // The ISO key beside left Shift, Menu, power, numpad =.
        0x56, 0xE05D, 0, 0x59,
        // F13 to F24.
        0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x76,
    ]),
    // Mute, volume up, volume down. Microsoft lists them on the consumer page only.
    (0x7F, &[0xE020, 0xE030, 0xE02E]),
    // The numpad comma of Brazilian keyboards.
    (0x85, &[0x7E]),
    // International 1 to 6: Ro, Katakana/Hiragana, Yen, Henkan, Muhenkan, numpad comma.
    (0x87, &[0x73, 0x70, 0x7D, 0x79, 0x7B, 0x5C]),
    // Language 1 to 5: Hangul, Hanja, Katakana, Hiragana, Zenkaku/Hankaku. The table gives 0x72
    // and 0x71 for the first two on the wire, and 0xF2 and 0xF1 inside Windows. The layouts of
    // Windows know them only as the second, with the 0xE0 flag.
    (0x90, &[0xE0F2, 0xE0F1, 0x78, 0x77, 0x76]),
    // Left Ctrl, Shift, Alt and Win, then the right ones.
    (0xE0, &[0x1D, 0x2A, 0x38, 0xE05B, 0xE01D, 0x36, 0xE038, 0xE05C]),
];

/// The Windows key for `key`, or `None` if Windows has none. `ctrl` is whether Ctrl is held.
pub fn windows_key(key: Key, ctrl: bool) -> Option<WindowsKey> {
    let scancode = match key {
        Key::Board(PAUSE) if ctrl => BREAK,
        Key::Board(PAUSE) => return Some(WindowsKey::Pause),
        Key::Board(usage) => RUNS.iter().find_map(|(first, run)| {
            let place = usage.checked_sub(*first)?;
            run.get(usize::from(place)).copied()
        })?,
        Key::PlayPause => 0xE022,
        Key::Stop => 0xE024,
        Key::NextTrack => 0xE019,
        Key::PreviousTrack => 0xE010,
    };
    let [prefix, code] = scancode.to_be_bytes();
    (code != 0).then_some(WindowsKey::Scancode {
        code,
        extended: prefix != 0,
    })
}

pub fn is_ctrl(key: Key) -> bool {
    matches!(key, Key::Board(0xE0 | 0xE4))
}

/// Ctrl, Shift, Alt and Win.
pub fn is_modifier(key: Key) -> bool {
    matches!(key, Key::Board(0xE0..=0xE7))
}
