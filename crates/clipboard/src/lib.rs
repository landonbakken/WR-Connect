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
//! A picture can take a minute to send, so it is only sent again if the other side has said since
//! that something changed there.
//!
//! What was copied last on this computer wins over what is still arriving from the other one, and
//! what begins to arrive wins over a picture that is still being prepared or sent.
//!
//! # Pictures
//!
//! They are read and written as in [`picture`]. That takes a while, so it is done by a [`Job`] on
//! a thread of its own, one at a time, and the clipboard is not open then.
//!
//! What has text is text, also if there is a picture of it: programs for documents and tables add
//! one to whatever is copied there.

pub mod picture;
#[cfg(windows)]
mod windows;

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use wr_connect_protocol::clipboard::{Clip, Kind, MAX_PIECE_LEN, MAX_TEXT_LEN};

use self::picture::{Bad, Picture, Raw};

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
    Picture(Raw),
    TooLarge(Kind),
    /// It has our mark.
    Ours,
    /// Nothing that can be sent, or something private.
    Nothing,
}

/// What goes onto the clipboard. No `Debug` here either.
pub enum Content {
    Text(String),
    Picture(Picture),
}

pub type Hash = [u8; 32];

/// Another program uses the clipboard, or has just changed it. Try again later.
pub struct Busy;

/// The clipboard of this computer.
pub trait Clipboard {
    /// A number that changes with every change of the clipboard. 0 if there is no access to it.
    fn number(&mut self) -> u32;
    /// What is there now, and its number.
    fn read(&mut self) -> Result<(Found, u32), Busy>;
    /// Puts this there with our mark, and returns the new number. If the number is not `seen`
    /// any more, somebody copied something in the meantime, and nothing is changed.
    fn write(&mut self, content: &Content, seen: u32) -> Result<u32, Busy>;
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
    TooLargeHere(Kind),
    /// The same on the other computer.
    TooLargeThere(Kind),
    /// Something for the log.
    Problem(&'static str),
}

const NOT_READ: &str =
    "Another program kept the clipboard busy, so what was copied here was not sent.";
const NOT_WRITTEN: &str = "Another program kept the clipboard busy, so what was copied on the other computer was left out.";
const NOT_OPENED: &str = "A picture that was copied on the other computer could not be read.";

/// Works until there are no more orders. `works` hears again and again that all is well, and `false`
/// before a wait that can take any time.
pub fn run(
    orders: &Receiver<Order>,
    clipboard: &mut impl Clipboard,
    mut tell: impl FnMut(Say),
    mut works: impl FnMut(bool),
) {
    let mut exchange: Option<(Exchange, Worker)> = None;
    let mut look_at = Instant::now();
    loop {
        let order = match &mut exchange {
            None => {
                works(false);
                orders.recv().map_err(|_| RecvTimeoutError::Disconnected)
            }
            Some((exchange, worker)) => {
                works(true);
                let now = Instant::now();
                if now >= look_at {
                    look_at = now + LOOK_EVERY;
                    exchange.look(clipboard, &mut tell);
                }
                worker.go_on(exchange, &mut tell);
                orders.recv_timeout(look_at.saturating_duration_since(now))
            }
        };
        match (order, &mut exchange) {
            (Ok(Order::Begin), _) => {
                exchange = Some((Exchange::new(clipboard), Worker::default()));
            }
            (Ok(Order::End), _) => exchange = None,
            (Ok(Order::Next(id)), Some((exchange, _))) => exchange.next(id, &mut tell),
            (Ok(Order::Heard(clip)), Some((exchange, _))) => exchange.heard(clip, &mut tell),
            (Ok(Order::Next(_) | Order::Heard(_)), None) => {}
            (Err(RecvTimeoutError::Timeout), _) => {}
            (Err(RecvTimeoutError::Disconnected), _) => return,
        }
    }
}

/// Does the jobs, each on a new thread. After the connection a job that has begun still ends, and
/// what it made is thrown away.
#[derive(Default)]
struct Worker(Option<(u32, Receiver<Done>)>);

impl Worker {
    fn go_on(&mut self, exchange: &mut Exchange, tell: &mut impl FnMut(Say)) {
        loop {
            if let Some((id, done)) = &self.0 {
                let id = *id;
                let done = match done.try_recv() {
                    Ok(done) => done,
                    Err(TryRecvError::Empty) => return,
                    // It panicked, or there never was a thread.
                    Err(TryRecvError::Disconnected) => Done::failed(id),
                };
                exchange.done(done, tell);
                self.0 = None;
            }
            let Some(job) = exchange.job() else {
                return;
            };
            let (tell, done) = mpsc::channel();
            self.0 = Some((job.id, done));
            // An error of either shows as a channel that is closed.
            let _ = thread::Builder::new().spawn(move || tell.send(job.run()));
        }
    }
}

/// Something about a picture that takes time.
pub struct Job {
    id: u32,
    work: Work,
}

enum Work {
    Read(Raw),
    Open(Vec<u8>),
}

/// What became of a [`Job`].
pub struct Done {
    id: u32,
    made: Result<Made, Bad>,
}

enum Made {
    /// The PNG to send.
    Read(Vec<u8>, Hash),
    Opened(Picture),
}

impl Job {
    pub fn run(self) -> Done {
        let made = match self.work {
            Work::Read(raw) => raw.read().map(|(png, hash)| Made::Read(png, hash)),
            Work::Open(png) => Picture::open(png).map(Made::Opened),
        };
        Done { id: self.id, made }
    }
}

impl Done {
    fn failed(id: u32) -> Self {
        let made = Err(Bad::Unreadable);
        Self { id, made }
    }
}

/// What is decided during one connection.
pub struct Exchange {
    /// The number of the clipboard when it was last looked at.
    seen: u32,
    /// How often that failed since then, for reading and for writing.
    tries: u32,
    /// The hashes of what came last, if the other side still has it. A picture has two.
    received: Vec<Hash>,
    /// The same of what is still on the clipboard here while something newer arrives.
    replaced: Vec<Hash>,
    /// The other side has said that what arrives is gone there.
    gone: bool,
    outgoing: Option<Outgoing>,
    /// The hash of the picture that was sent last, if the other side still has it.
    sent: Option<Hash>,
    /// Something was copied here that is not sent, and the other side has not been told.
    changed: bool,
    /// Something new came from the other computer since something was last copied here, so it may
    /// have given up what is being sent.
    interrupted: bool,
    /// The number of the next message, once it may be sent.
    permit: Option<u32>,
    arriving: Option<Arriving>,
    /// A picture that was copied here. Until it is known which one it is, nothing is written.
    reading: Option<Waiting<Raw>>,
    /// All of a picture is here, but it is not opened yet.
    opening: Option<Waiting<Vec<u8>>>,
    last_job: u32,
    /// Ready, but not on the clipboard yet.
    arrived: Option<Content>,
}

/// For the job with this number, which has begun if there is nothing in it.
struct Waiting<T> {
    id: u32,
    input: Option<T>,
}

enum Outgoing {
    Bytes {
        kind: Kind,
        bytes: Vec<u8>,
        hash: Hash,
        /// How many bytes were sent, or `None` before the beginning was.
        sent: Option<usize>,
    },
    TooLarge(Kind),
}

struct Arriving {
    kind: Kind,
    length: usize,
    bytes: Vec<u8>,
}

fn hash(text: &str) -> Hash {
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
            received: Vec::new(),
            replaced: Vec::new(),
            gone: false,
            outgoing: None,
            sent: None,
            // The host's helper can be a new one, also for another user, in the middle of a
            // connection. Then the client must not think that a picture is still there.
            changed: true,
            interrupted: false,
            permit: None,
            arriving: None,
            reading: None,
            opening: None,
            last_job: 0,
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
                    (self.seen, self.reading) = (number, None);
                    tell(Say::Problem(NOT_READ));
                    self.tell_of_change(tell);
                }
            }
        }
        if self.reading.is_none()
            && let Some(arrived) = &self.arrived
        {
            match clipboard.write(arrived, self.seen) {
                Ok(number) => (self.seen, self.tries) = (number, 0),
                Err(Busy) if self.may_try_again() => return,
                Err(Busy) => {
                    tell(Say::Problem(NOT_WRITTEN));
                    // Or a picture would not be sent when it is copied again.
                    self.tell_of_change(tell);
                }
            }
            self.arrived = None;
            self.replaced.clear();
        }
    }

    fn may_try_again(&mut self) -> bool {
        self.tries = (self.tries + 1) % TRIES;
        self.tries > 0
    }

    fn tell_of_change(&mut self, tell: &mut impl FnMut(Say)) {
        self.changed = true;
        self.send(tell);
    }

    /// The clipboard has changed.
    fn copied(&mut self, found: Found, tell: &mut impl FnMut(Say)) {
        self.reading = None;
        match found {
            Found::Ours => {}
            Found::Text(text) => {
                let hash = hash(&text);
                self.copied_bytes(Kind::Text, text.into_bytes(), hash, tell);
            }
            Found::Picture(raw) => self.reading = Some(self.waiting(raw)),
            Found::TooLarge(kind) => self.copied_too_much(kind, tell),
            Found::Nothing => self.copied_nothing(tell),
        }
    }

    fn copied_bytes(&mut self, kind: Kind, bytes: Vec<u8>, hash: Hash, tell: &mut impl FnMut(Say)) {
        if self.received.contains(&hash) || self.replaced.contains(&hash) {
            return;
        }
        // Many programs change the clipboard several times for one copy. That must not start
        // something long again and again.
        let is_same =
            |old: &Outgoing| matches!(old, Outgoing::Bytes { hash: old, .. } if *old == hash);
        let interrupted = std::mem::take(&mut self.interrupted);
        if self.sent == Some(hash) {
            // Whatever waits here has not begun.
            self.outgoing = None;
        } else if interrupted || !self.outgoing.as_ref().is_some_and(is_same) {
            self.outgoing = Some(Outgoing::Bytes {
                kind,
                bytes,
                hash,
                sent: None,
            });
        }
        self.received.clear();
        self.changed = false;
        self.drop_theirs();
        self.send(tell);
    }

    fn copied_too_much(&mut self, kind: Kind, tell: &mut impl FnMut(Say)) {
        self.outgoing = Some(Outgoing::TooLarge(kind));
        self.received.clear();
        self.changed = false;
        self.drop_theirs();
        tell(Say::TooLargeHere(kind));
        self.send(tell);
    }

    /// The hashes stay: a program that puts something back may empty the clipboard first.
    fn copied_nothing(&mut self, tell: &mut impl FnMut(Say)) {
        self.drop_theirs();
        self.tell_of_change(tell);
    }

    /// What was copied here is newer.
    fn drop_theirs(&mut self) {
        (self.arriving, self.opening, self.arrived) = (None, None, None);
        self.replaced.clear();
    }

    fn waiting<T>(&mut self, input: T) -> Waiting<T> {
        self.last_job = self.last_job.wrapping_add(1);
        Waiting {
            id: self.last_job,
            input: Some(input),
        }
    }

    /// What to do next, elsewhere and one after the other. [`Self::done`] wants to know how it went.
    pub fn job(&mut self) -> Option<Job> {
        if let Some(Waiting { id, input }) = &mut self.reading
            && let Some(raw) = input.take()
        {
            let work = Work::Read(raw);
            return Some(Job { id: *id, work });
        }
        let Waiting { id, input } = self.opening.as_mut()?;
        let work = Work::Open(input.take()?);
        Some(Job { id: *id, work })
    }

    pub fn done(&mut self, Done { id, made }: Done, tell: &mut impl FnMut(Say)) {
        // Otherwise something newer has taken its place.
        if self.reading.take_if(|reading| reading.id == id).is_some() {
            match made {
                Ok(Made::Read(png, hash)) => self.copied_bytes(Kind::Image, png, hash, tell),
                Err(Bad::TooLarge) => self.copied_too_much(Kind::Image, tell),
                Ok(Made::Opened(_)) | Err(Bad::Unreadable) => self.copied_nothing(tell),
            }
        } else if self.opening.take_if(|opening| opening.id == id).is_some() {
            if let Ok(Made::Opened(picture)) = made {
                let hashes = picture.hashes.clone();
                self.arrived(Content::Picture(picture), hashes);
            } else {
                self.replaced.clear();
                tell(Say::Problem(NOT_OPENED));
                self.tell_of_change(tell);
            }
        }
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
            // Only after anything else, which the other side remembers once it is all there.
            None if std::mem::take(&mut self.changed) => (Clip::Changed, true),
            None => return,
            Some(Outgoing::TooLarge(kind)) => (Clip::TooLarge(*kind), true),
            Some(Outgoing::Bytes {
                kind,
                bytes,
                sent: sent @ None,
                ..
            }) => {
                *sent = Some(0);
                self.sent = None;
                let (kind, length) = (*kind, bytes.len() as u32);
                (Clip::Begin { kind, length }, false)
            }
            Some(Outgoing::Bytes {
                kind,
                bytes,
                hash,
                sent: Some(sent),
            }) => {
                let end = bytes.len().min(*sent + MAX_PIECE_LEN);
                let piece = bytes[*sent..end].to_vec();
                *sent = end;
                let is_last = end == bytes.len();
                if is_last && *kind == Kind::Image && !self.interrupted {
                    self.sent = Some(*hash);
                }
                (Clip::Piece(piece), is_last)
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
        if !matches!(clip, Clip::Piece(_)) {
            (self.interrupted, self.sent) = (true, None);
        }
        match clip {
            Clip::Begin { kind, length } => {
                (self.gone, self.opening) = (false, None);
                if !self.received.is_empty() {
                    self.replaced = std::mem::take(&mut self.received);
                }
                self.arriving = Some(Arriving {
                    kind,
                    length: length as usize,
                    bytes: Vec::new(),
                });
                // The other side ignores the rest of a picture now, and one that is not on its way
                // yet would only change places with the new one.
                self.reading = None;
                let is_picture = |old: &mut Outgoing| {
                    let kind = Kind::Image;
                    matches!(old, Outgoing::Bytes { kind: old, .. } if *old == kind)
                };
                self.outgoing.take_if(is_picture);
            }
            Clip::Piece(piece) => self.piece(&piece),
            Clip::TooLarge(kind) => {
                self.arriving = None;
                self.forget();
                tell(Say::TooLargeThere(kind));
            }
            // What came from there may be gone there, so it can be sent back. Nothing is written,
            // and what is arriving goes on.
            Clip::Changed => self.forget(),
        }
        tell(Say::Taken);
    }

    fn forget(&mut self) {
        self.received.clear();
        self.replaced.clear();
        self.gone = true;
    }

    fn piece(&mut self, piece: &[u8]) {
        // Without a beginning, it belongs to something that was given up.
        let Some(mut arriving) = self.arriving.take() else {
            return;
        };
        arriving.bytes.extend_from_slice(piece);
        if arriving.bytes.len() < arriving.length {
            self.arriving = Some(arriving);
            return;
        }
        match arriving.kind {
            _ if arriving.bytes.len() > arriving.length => self.replaced.clear(),
            Kind::Text => self.text(arriving.bytes),
            Kind::Image => self.opening = Some(self.waiting(arriving.bytes)),
        }
    }

    fn text(&mut self, bytes: Vec<u8>) {
        let mut text = String::from_utf8(bytes).unwrap_or_default();
        // Windows ends text at the first zero.
        text.truncate(text.find('\0').unwrap_or(text.len()));
        if text.is_empty() {
            self.replaced.clear();
        } else {
            let hashes = vec![hash(&text)];
            self.arrived(Content::Text(text), hashes);
        }
    }

    fn arrived(&mut self, content: Content, hashes: Vec<Hash>) {
        self.arrived = Some(content);
        self.tries = 0;
        if !self.gone {
            self.received = hashes;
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
        return Found::TooLarge(Kind::Text);
    }
    let text = String::from_utf16_lossy(start);
    match text.len() {
        0 => Found::Nothing,
        1..=MAX_TEXT_LEN => Found::Text(text),
        _ => Found::TooLarge(Kind::Text),
    }
}
