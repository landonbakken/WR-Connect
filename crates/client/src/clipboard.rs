//! Joins this computer's clipboard to the connection.
//!
//! The clipboard has a thread of its own, because another program that hangs can hold up whoever
//! uses it. For the same reason nothing waits long for that thread, also not at the end.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use wr_connect_clipboard::{Clipboard, Order, Say, run};
use wr_connect_net::Clips;
use wr_connect_protocol::clipboard::{Clip, Kind};

use crate::window::Window;

pub const TOO_LARGE_HERE: &str = "The copied text is too large to send to the host (1 MB at most).";
pub const TOO_LARGE_THERE: &str =
    "The text copied on the host is too large to send (1 MB at most).";
pub const PICTURE_TOO_LARGE_HERE: &str =
    "The copied picture is too large to send to the host (20 MB or 67 megapixels at most).";
pub const PICTURE_TOO_LARGE_THERE: &str =
    "The picture copied on the host is too large to send (20 MB or 67 megapixels at most).";
pub const FILES_NOT_SENT_HERE: &str = "The copied files cannot be sent to the host (at most 10,000, all readable, with usual names and no two the same).";
pub const FILES_NOT_SENT_THERE: &str = "The files copied on the host cannot be sent (at most 10,000, all readable, with usual names and no two the same).";

/// For the thread that hears what the host sends.
pub struct Copies {
    clips: Clips,
    /// `None` if this computer's clipboard is left alone.
    orders: Option<Sender<Order>>,
}

impl Copies {
    /// Something was copied on the host.
    pub fn heard(&self, clip: Clip) {
        let orders = self.orders.as_ref();
        if orders.is_none_or(|orders| orders.send(Order::Heard(clip)).is_err()) {
            self.clips.taken();
        }
    }

    /// There is room for the next piece.
    pub fn sent(&self) {
        if let Some(orders) = &self.orders {
            // An error means that the thread has ended.
            let _ = orders.send(Order::Next(0));
        }
    }

    /// The host sends this much now, of everything together.
    pub fn carries(&self, kbps: u32) {
        if let Some(orders) = &self.orders {
            let _ = orders.send(Order::Carries { kbps });
        }
    }
}

/// Shares the clipboard until the connection is over. The other result is what to show the user. It
/// closes once [`Copies`] is gone and the clipboard is done with.
///
/// With `view_only` it is left alone in both directions: nothing goes to the host, and nobody who
/// only watches wants to lose what they copied. The same goes for the dummy window of a test.
pub fn start(window: &Window, view_only: bool, clips: Clips) -> (Copies, Receiver<&'static str>) {
    #[cfg(windows)]
    if !view_only && window.is_real() {
        return share(clips, wr_connect_clipboard::SystemClipboard::new);
    }
    // There is no code for the clipboard of other systems yet.
    #[cfg(not(windows))]
    let _ = (window, view_only);
    let orders = None;
    (Copies { clips, orders }, mpsc::channel().1)
}

/// The same with any clipboard, which is made on the thread that uses it.
pub fn share<C: Clipboard>(
    clips: Clips,
    clipboard: impl FnOnce() -> C + Send + 'static,
) -> (Copies, Receiver<&'static str>) {
    let (orders, for_thread) = mpsc::channel();
    let (show, shown) = mpsc::channel();
    let sender = clips.clone();
    let tell = move |said| {
        let text = match said {
            Say::Send { clip, .. } => return sender.send(clip),
            Say::Taken => return sender.taken(),
            Say::Problem(why) => return eprintln!("{why}"),
            Say::TooLargeHere(Kind::Text) => TOO_LARGE_HERE,
            Say::TooLargeHere(Kind::Image | Kind::Screenshot) => PICTURE_TOO_LARGE_HERE,
            Say::TooLargeHere(Kind::Files) => FILES_NOT_SENT_HERE,
            Say::TooLargeThere(Kind::Files) => FILES_NOT_SENT_THERE,
            Say::TooLargeThere(Kind::Text) => TOO_LARGE_THERE,
            Say::TooLargeThere(Kind::Image | Kind::Screenshot) => PICTURE_TOO_LARGE_THERE,
        };
        // An error means that the window is closing.
        let _ = show.send(text);
    };
    // They wait in the channel until the thread is there.
    for order in [Order::Begin, Order::Next(0)] {
        let _ = orders.send(order);
    }
    thread::spawn(move || run(for_thread, &mut clipboard(), tell, |_| {}));
    let orders = Some(orders);
    (Copies { clips, orders }, shown)
}
