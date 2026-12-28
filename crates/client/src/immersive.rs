//! What immersive mode decides: which keys go to the host, and when it is turned on or off.
//! The window does the rest: fullscreen, and holding the mouse and keyboard.

use std::time::Duration;

use sdl3::event::Event;
use sdl3::keyboard::{Mod, Scancode};

/// How long the message about a change stays.
pub const MESSAGE_TIME: Duration = Duration::from_secs(2);

pub fn message(on: bool) -> &'static str {
    match on {
        true => "Ctrl+Shift+M: menu. Ctrl+Shift+I: leave.",
        false => "Immersive mode off. Ctrl+Shift+I to turn it on.",
    }
}

/// Whether this is Ctrl+Shift+I.
pub fn is_toggle(event: &Event) -> bool {
    is_shortcut(event, Scancode::I)
}

/// Whether this is Ctrl+Shift+M, which opens and closes the session's menu.
pub fn is_menu(event: &Event) -> bool {
    is_shortcut(event, Scancode::M)
}

/// With either Ctrl and either Shift. Other modifiers do not matter, so that one that seems held,
/// but is not, can never lock the user in. Holding it counts only once.
fn is_shortcut(event: &Event, key: Scancode) -> bool {
    matches!(
        event,
        Event::KeyDown {
            scancode: Some(scancode),
            keymod,
            repeat: false,
            ..
        } if *scancode == key && has(*keymod, CTRL) && has(*keymod, SHIFT)
    )
}

/// Whether pressing this key belongs to this computer while the mode is off. The host is not told
/// about it then, even if this computer does nothing with it.
pub fn stays_here(scancode: Scancode, keymod: Mod) -> bool {
    match scancode {
        Scancode::LGui
        | Scancode::RGui
        | Scancode::PrintScreen
        | Scancode::MediaPlay
        | Scancode::MediaPause
        | Scancode::MediaPlayPause
        | Scancode::MediaStop
        | Scancode::MediaNextTrack
        | Scancode::MediaPreviousTrack => true,
        _ if has(keymod, WIN) => true,
        Scancode::Tab | Scancode::F4 => has(keymod, ALT),
        Scancode::Escape => has(keymod, ALT) || has(keymod, CTRL),
        _ => false,
    }
}

const CTRL: Mod = Mod::LCTRLMOD.union(Mod::RCTRLMOD);
const SHIFT: Mod = Mod::LSHIFTMOD.union(Mod::RSHIFTMOD);
const ALT: Mod = Mod::LALTMOD.union(Mod::RALTMOD);
const WIN: Mod = Mod::LGUIMOD.union(Mod::RGUIMOD);

fn has(keymod: Mod, either: Mod) -> bool {
    keymod.intersects(either)
}
