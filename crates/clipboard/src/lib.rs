//! Keeps the clipboards of two computers the same while they are connected. The host's user helper
//! and the client run the same code, each on a thread of its own.
//!
//! Only what is copied during a connection is sent. What was on a clipboard before stays there and
//! is not sent, so connecting alone changes nothing.
//!
//! # Why nothing goes round in circles
//!
//! - What comes from the other computer gets a mark of our own on the clipboard, and what has the
//!   mark is never sent.
//! - Some programs that watch the clipboard put the same text back without the mark. So text with the
//!   same hash as what came last is not sent either. Line ends do not count for that, because such
//!   programs change them.
//!
//! Text that is copied twice is sent twice: the other clipboard may have changed in the meantime.
//! For the same reason, a copy of something that is not sent makes the other side forget the hash.
//!
//! What was copied last on this computer wins over what is still arriving from the other one.

#[cfg(windows)]
mod windows;

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use wr_connect_protocol::clipboard::{Clip, MAX_PIECE_LEN, MAX_TEXT_LEN};

#[cfg(windows)]
pub use self::windows::SystemClipboard;

/// How often to look whether something was copied. It is also the shortest time between two changes
/// of the clipboard that the other computer can cause.
pub const LOOK_EVERY: Duration = Duration::from_millis(100);
/// How often to try while other programs use the clipboard, which takes two seconds.
pub const TRIES: u32 = 20;

/// What is on the clipboard. No `Debug`, because it holds what somebody copied.
pub enum Found {
    /// Never empty, and not longer than [`MAX_TEXT_LEN`].
    Text(String),
    TooLarge,
    /// It has our mark.
    Ours,
    /// Nothing that can be sent, or something private.
    Nothing,
}

/// Another program uses the clipboard, or has just changed it. Try again later.
pub struct Busy;

/// The clipboard of this computer.
pub trait Clipboard {
    /// A number that changes with every change of the clipboard. 0 if there is no access to it.
    fn number(&mut self) -> u32;
    /// What is there now, and its number.
    fn read(&mut self) -> Result<(Found, u32), Busy>;
    /// Puts this text there with our mark, and returns the new number. If the number is not `seen`
    /// any more, somebody copied something in the meantime, and nothing is changed.
    fn write(&mut self, text: &str, seen: u32) -> Result<u32, Busy>;
}

/// What the thread is told.
pub enum Order {
    /// The other computer is connected.
    Begin,
    /// Permission to send one message, which carries this number.
    Next(u32),
    /// From the other computer. It is answered with [`Say::Taken`].
    Heard(Clip),
    /// The other computer is gone.
    End,
}

/// What the thread says.
pub enum Say {
    /// For the other computer.
    Send { id: u32, clip: Clip },
    /// There is room for the next [`Order::Heard`].
    Taken,
    /// Something was copied here that is too large for the other computer.
    TooLargeHere,
    /// The same on the other computer.
    TooLargeThere,
    /// Something for the log.
    Problem(&'static str),
}

const NOT_READ: &str =
    "Another program kept the clipboard busy, so what was copied here was not sent.";
const NOT_WRITTEN: &str = "Another program kept the clipboard busy, so what was copied on the other computer was left out.";

/// Works until there are no more orders. `works` hears again and again that all is well, and `false`
/// before a wait that can take any time.
pub fn run(
    orders: &Receiver<Order>,
    clipboard: &mut impl Clipboard,
    mut tell: impl FnMut(Say),
    mut works: impl FnMut(bool),
) {
    let mut exchange: Option<Exchange> = None;
    let mut look_at = Instant::now();
    loop {
        let order = match &mut exchange {
            None => {
                works(false);
                orders.recv().map_err(|_| RecvTimeoutError::Disconnected)
            }
            Some(exchange) => {
                works(true);
                let now = Instant::now();
                if now >= look_at {
                    look_at = now + LOOK_EVERY;
                    exchange.look(clipboard, &mut tell);
                }
                orders.recv_timeout(look_at.saturating_duration_since(now))
            }
        };
        match (order, &mut exchange) {
            (Ok(Order::Begin), _) => exchange = Some(Exchange::new(clipboard)),
            (Ok(Order::End), _) => exchange = None,
            (Ok(Order::Next(id)), Some(exchange)) => exchange.next(id, &mut tell),
            (Ok(Order::Heard(clip)), Some(exchange)) => exchange.heard(clip, &mut tell),
            (Ok(Order::Next(_) | Order::Heard(_)), None) => {}
            (Err(RecvTimeoutError::Timeout), _) => {}
            (Err(RecvTimeoutError::Disconnected), _) => return,
        }
    }
}

/// What is decided during one connection.
pub struct Exchange {
    /// The number of the clipboard when it was last looked at.
    seen: u32,
    /// How often that failed since then, for reading and for writing.
    tries: u32,
    /// The hash of the text that came last.
    received: Option<[u8; 32]>,
    outgoing: Option<Outgoing>,
    /// Something was copied here that is not sent, and the other side has not been told.
    changed: bool,
    /// Something new came from the other computer since a text was last copied here, so it may have
    /// given up what is being sent.
    interrupted: bool,
    /// The number of the next message, once it may be sent.
    permit: Option<u32>,
    arriving: Option<Arriving>,
    /// All of it is here, but not on the clipboard yet.
    arrived: Option<String>,
}

enum Outgoing {
    /// How many bytes were sent, or `None` before the beginning was.
    Text(String, Option<usize>),
    TooLarge,
}

struct Arriving {
    length: usize,
    bytes: Vec<u8>,
}

fn hash(text: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    for part in text.split('\r') {
        hash.update(part);
    }
    hash.finalize().into()
}

impl Exchange {
    pub fn new(clipboard: &mut impl Clipboard) -> Self {
        Self {
            seen: clipboard.number(),
            tries: 0,
            received: None,
            outgoing: None,
            changed: false,
            interrupted: false,
            permit: None,
            arriving: None,
            arrived: None,
        }
    }

    /// Call it every [`LOOK_EVERY`].
    pub fn look(&mut self, clipboard: &mut impl Clipboard, tell: &mut impl FnMut(Say)) {
        let number = clipboard.number();
        if number != self.seen && number != 0 {
            match clipboard.read() {
                Ok((found, number)) => {
                    (self.seen, self.tries) = (number, 0);
                    self.copied(found, tell);
                }
                Err(Busy) if self.may_try_again() => return,
                Err(Busy) => {
                    self.seen = number;
                    tell(Say::Problem(NOT_READ));
                    self.changed = true;
                    self.send(tell);
                }
            }
        }
        if let Some(text) = &self.arrived {
            match clipboard.write(text, self.seen) {
                Ok(number) => (self.seen, self.tries) = (number, 0),
                Err(Busy) if self.may_try_again() => return,
                Err(Busy) => tell(Say::Problem(NOT_WRITTEN)),
            }
            self.arrived = None;
        }
    }

    fn may_try_again(&mut self) -> bool {
        self.tries = (self.tries + 1) % TRIES;
        self.tries > 0
    }

    /// The clipboard has changed.
    fn copied(&mut self, found: Found, tell: &mut impl FnMut(Say)) {
        match found {
            Found::Ours => return,
            Found::Text(text) => {
                if self.received == Some(hash(&text)) {
                    return;
                }
                // Many programs change the clipboard several times for one copy. That must not start
                // a long text again and again.
                let same = |old: &Outgoing| matches!(old, Outgoing::Text(old, _) if *old == text);
                let interrupted = std::mem::take(&mut self.interrupted);
                if interrupted || !self.outgoing.as_ref().is_some_and(same) {
                    self.outgoing = Some(Outgoing::Text(text, None));
                }
                (self.received, self.changed) = (None, false);
            }
            Found::TooLarge => {
                self.outgoing = Some(Outgoing::TooLarge);
                (self.received, self.changed) = (None, false);
                tell(Say::TooLargeHere);
            }
            // The hash stays: a program that puts the text back may empty the clipboard first.
            Found::Nothing => self.changed = true,
        }
        (self.arriving, self.arrived) = (None, None);
        self.send(tell);
    }

    /// Permission to send the message with this number.
    pub fn next(&mut self, id: u32, tell: &mut impl FnMut(Say)) {
        self.permit = Some(id);
        self.send(tell);
    }

    fn send(&mut self, tell: &mut impl FnMut(Say)) {
        let Some(id) = self.permit else {
            return;
        };
        let (clip, is_last) = match &mut self.outgoing {
            // Only after any text, which the other side remembers once it is all there.
            None if std::mem::take(&mut self.changed) => (Clip::Changed, true),
            None => return,
            Some(Outgoing::TooLarge) => (Clip::TooLarge, true),
            Some(Outgoing::Text(text, sent @ None)) => {
                *sent = Some(0);
                let length = text.len() as u32;
                (Clip::Text { length }, false)
            }
            Some(Outgoing::Text(text, Some(sent))) => {
                let end = text.len().min(*sent + MAX_PIECE_LEN);
                let piece = text.as_bytes()[*sent..end].to_vec();
                *sent = end;
                (Clip::Piece(piece), end == text.len())
            }
        };
        if is_last {
            self.outgoing = None;
        }
        self.permit = None;
        tell(Say::Send { id, clip });
    }

    /// Takes a message of the other computer.
    pub fn heard(&mut self, clip: Clip, tell: &mut impl FnMut(Say)) {
        self.interrupted |= !matches!(clip, Clip::Piece(_));
        match clip {
            Clip::Text { length } => {
                self.arriving = Some(Arriving {
                    length: length as usize,
                    bytes: Vec::new(),
                });
            }
            Clip::Piece(piece) => self.piece(&piece),
            Clip::TooLarge => {
                self.arriving = None;
                self.received = None;
                tell(Say::TooLargeThere);
            }
            // What came from there may be gone there, so it can be sent back. Nothing is written,
            // and what is arriving goes on.
            Clip::Changed => self.received = None,
        }
        tell(Say::Taken);
    }

    fn piece(&mut self, piece: &[u8]) {
        // Without a beginning, it belongs to something that was given up.
        let Some(mut arriving) = self.arriving.take() else {
            return;
        };
        arriving.bytes.extend_from_slice(piece);
        if arriving.bytes.len() < arriving.length {
            self.arriving = Some(arriving);
        } else if arriving.bytes.len() == arriving.length
            && let Ok(mut text) = String::from_utf8(arriving.bytes)
        {
            // Windows ends text at the first zero.
            text.truncate(text.find('\0').unwrap_or(text.len()));
            if !text.is_empty() {
                self.received = Some(hash(&text));
                self.arrived = Some(text);
                self.tries = 0;
            }
        }
    }
}

/// Text as Windows keeps it: UTF-16 up to the first zero, or up to the end of its memory. Half
/// characters, which Windows allows, become the sign for an unknown one.
pub fn from_utf16(units: &[u16]) -> Found {
    // UTF-8 never takes fewer bytes than there are units, so more need not be looked at.
    let start = &units[..units.len().min(MAX_TEXT_LEN + 1)];
    let end = start.iter().position(|unit| *unit == 0);
    let start = &start[..end.unwrap_or(start.len())];
    if start.len() > MAX_TEXT_LEN {
        return Found::TooLarge;
    }
    let text = String::from_utf16_lossy(start);
    match text.len() {
        0 => Found::Nothing,
        1..=MAX_TEXT_LEN => Found::Text(text),
        _ => Found::TooLarge,
    }
}
