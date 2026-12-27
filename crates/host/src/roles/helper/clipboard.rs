//! The clipboard of the signed-in user, which the client gets a copy of and can change.

use std::sync::mpsc::Receiver;

use wr_connect_clipboard::{Order, SystemClipboard, run as exchange};

use super::Say;
use super::pulse::Pulse;
use crate::link::messages::HelperToMain;

/// Works until there are no more orders. `say` waits while there is no room, because a message that
/// is lost would be the last one.
pub fn run(orders: Receiver<Order>, mut say: Say, pulse: Pulse) {
    let tell = |said| {
        use wr_connect_clipboard::Say::*;
        say(match said {
            Send { id, clip } => HelperToMain::Clip { id, clip },
            Taken => HelperToMain::ClipTaken,
            Problem(text) => HelperToMain::Problem(text.into()),
            // The client says so, where somebody sees it.
            TooLargeHere(_) | TooLargeThere(_) => return,
        });
    };
    let works = |works| match works {
        true => pulse.beat(),
        false => pulse.rest(),
    };
    exchange(orders, &mut SystemClipboard::of_host(), tell, works);
}
