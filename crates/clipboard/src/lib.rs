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
//!
//! A picture of the host's Snipping Tool is a screenshot. The client saves it too and puts picture and
//! file on its clipboard.
//!
//! # Files
//!
//! Only their names and sizes are sent when they are copied, and [`files`] sends the rest when they are
//! pasted. The other side cannot paste them any more once something else is copied here or the connection
//! is over, so then they are taken off its clipboard.
//!
//! What takes less than a second is sent at once, and real files go on the clipboard instead, which every
//! program can paste. They are [`saved`] by a thread of their own and stay after the connection. Before a
//! paste that takes more than five seconds there is a [`question`].

pub mod files;
pub mod picture;
pub mod question;
pub mod saved;
mod speed;
#[cfg(windows)]
mod windows;

use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};
use wr_connect_protocol::clipboard::{Clip, Kind, MAX_PIECE_LEN, MAX_TEXT_LEN};
use wr_connect_protocol::files::Offer;
use wr_connect_protocol::framing::{decode, encode};

use self::files::{Files, Listing, Remote};
use self::picture::{Bad, Picture, Raw};
use self::saved::{Folder, Saved};

#[cfg(windows)]
pub use self::windows::{SystemClipboard, copy_secret, data_object, new_private_file};

/// How often to look whether something was copied. It is also the shortest time between two changes
/// of the clipboard that the other computer can cause.
pub const LOOK_EVERY: Duration = Duration::from_millis(100);
/// How often to try while other programs use the clipboard, which takes two seconds.
pub const TRIES: u32 = 20;
/// Copied files that take less than this are sent at once.
const SHORT: Duration = Duration::from_secs(1);
/// If they are still not all here after this, they are sent when they are pasted.
const TOO_LONG: Duration = Duration::from_secs(3);
/// The most to send at once, however fast it is. Nobody may ever paste it.
const MOST_AT_ONCE: u64 = 100 * 1024 * 1024;
const MOST_ENTRIES_AT_ONCE: usize = 1000;
/// At the very end, how long programs that paste files here have to hear that it failed.
const LAST_WAIT: Duration = Duration::from_millis(500);

/// What is on the clipboard. No `Debug`, because it holds what somebody copied.
pub enum Found {
    /// Never empty, and not longer than [`MAX_TEXT_LEN`].
    Text(String),
    Picture(Raw),
    /// One that was taken of the screen.
    Screenshot(Raw),
    /// Files and folders.
    Files(Vec<PathBuf>),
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
    /// The same, and as a real file.
    Screenshot(Picture, Saved),
    Files(Remote),
    /// The same as real files.
    Saved(Saved),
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
    /// Takes away the [`Content::Files`] that [`Self::write`] put there, and returns the new number.
    /// `None` if that was not possible, or if somebody copied something after `seen`.
    fn clear(&mut self, _seen: u32) -> Option<u32> {
        None
    }
    /// Where real files are saved. `None` if they never are.
    fn folder(&mut self) -> Option<Folder> {
        None
    }
    /// What names the file of a screenshot that arrives. `None` if it stays a picture only.
    fn screenshot_name(&mut self) -> Option<fn() -> String> {
        None
    }
    /// The real files that are there now, also with our mark.
    fn files(&mut self) -> Result<Vec<PathBuf>, Busy> {
        Ok(Vec::new())
    }
}

/// What the thread is told.
pub enum Order {
    /// The other computer is connected.
    Begin,
    /// Permission to send one message, which carries this number.
    Next(u32),
    /// From the other computer. It is answered with [`Say::Taken`].
    Heard(Clip),
    /// The connection carries this much to here now, of everything together.
    Carries { kbps: u32 },
    /// The other computer is gone.
    End,
}

/// What the thread says.
pub enum Say {
    /// For the other computer.
    Send { id: u32, clip: Clip },
    /// There is room for the next [`Order::Heard`].
    Taken,
    /// Something was copied here that is too large for the other computer, or files that cannot be
    /// sent.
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
const NOT_ALLOWED: &str =
    "The files that were copied on the other computer have names that are not allowed here.";

/// What the thread waits for.
enum Step {
    Told(Order),
    /// There is something to send about files.
    Files,
    NoMore,
}

/// Works until there are no more orders. `works` hears again and again that all is well, and `false`
/// before a wait that can take any time.
pub fn run(
    orders: Receiver<Order>,
    clipboard: &mut impl Clipboard,
    mut tell: impl FnMut(Say),
    mut works: impl FnMut(bool),
) {
    // A thread can only wait for one channel, and files need it too.
    let (sender, steps) = mpsc::channel();
    let wake = sender.clone();
    thread::spawn(move || {
        for order in orders {
            if sender.send(Step::Told(order)).is_err() {
                return;
            }
        }
        let _ = sender.send(Step::NoMore);
    });
    delete_surplus(clipboard);
    let mut exchange: Option<(Exchange, Worker)> = None;
    let mut look_at = Instant::now();
    loop {
        let step = match &mut exchange {
            None => {
                works(false);
                steps.recv().map_err(|_| RecvTimeoutError::Disconnected)
            }
            Some((exchange, worker)) => {
                works(true);
                let now = Instant::now();
                if now >= look_at {
                    look_at = now + LOOK_EVERY;
                    exchange.look(clipboard, &mut tell);
                }
                worker.go_on(exchange, &mut tell);
                steps.recv_timeout(look_at.saturating_duration_since(now))
            }
        };
        let is_last = matches!(step, Ok(Step::NoMore) | Err(RecvTimeoutError::Disconnected));
        let order = match step {
            Ok(Step::Told(order)) => order,
            Ok(Step::Files) => {
                if let Some((exchange, _)) = &mut exchange {
                    exchange.send(&mut tell);
                }
                continue;
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Ok(Step::NoMore) | Err(RecvTimeoutError::Disconnected) => Order::End,
        };
        match (order, &mut exchange) {
            (order @ (Order::Begin | Order::End), _) => {
                if let Some((exchange, _)) = exchange.take() {
                    exchange.end(clipboard, if is_last { LAST_WAIT } else { Duration::ZERO });
                }
                // The channel never closes by itself, because `wake` belongs to it.
                if is_last {
                    return;
                }
                let wake = wake.clone();
                let wake = Box::new(move || {
                    // An error means that this thread has ended.
                    let _ = wake.send(Step::Files);
                });
                if matches!(order, Order::Begin) {
                    delete_surplus(clipboard);
                    exchange = Some((Exchange::with(clipboard, wake), Worker::default()));
                }
            }
            (Order::Next(id), Some((exchange, _))) => exchange.next(id, &mut tell),
            (Order::Heard(clip), Some((exchange, _))) => exchange.heard(clip, &mut tell),
            (Order::Carries { kbps }, Some((exchange, _))) => exchange.files.carries(kbps),
            (Order::Next(_) | Order::Heard(_) | Order::Carries { .. }, None) => {}
        }
    }
}

/// Deletes the real files of copies that are old or too many, but not what is on the clipboard.
fn delete_surplus(clipboard: &mut impl Clipboard) {
    let folder = clipboard.folder();
    let surplus = folder.map(|folder| folder.surplus(SystemTime::now()));
    // If the clipboard is busy, there is another time.
    if let Some(surplus) = surplus.filter(|surplus| !surplus.is_empty())
        && let Ok(used) = clipboard.files()
    {
        // An error leaves them for another time too.
        let _ = thread::Builder::new().spawn(move || saved::delete(surplus, &used));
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
            let _ = thread::Builder::new().spawn(move || {
                let _ = tell.send(job.run());
            });
        }
    }
}

/// Something about a picture or files that takes time.
pub struct Job {
    id: u32,
    work: Work,
}

enum Work {
    /// Of this kind.
    Read(Raw, Kind),
    List(Vec<PathBuf>),
    /// A picture from the other computer, and where to save it, if it is a screenshot.
    Open(Vec<u8>, Option<(Folder, fn() -> String)>),
}

/// What became of a [`Job`].
pub struct Done {
    id: u32,
    made: Result<Made, Bad>,
}

enum Made {
    /// The PNG to send.
    Read(Vec<u8>, Hash, Kind),
    /// `None` if they cannot be sent.
    Listed(Option<Listing>),
    Opened(Picture, Option<Saved>),
}

impl Job {
    pub fn run(self) -> Done {
        let made = match self.work {
            Work::Read(raw, kind) => raw.read().map(|(png, hash)| Made::Read(png, hash, kind)),
            Work::List(paths) => Ok(Made::Listed(Listing::read(paths).ok())),
            Work::Open(png, to) => Picture::open(png).map(|picture| {
                // Without a file, it is still a picture.
                let saved = to.and_then(|(folder, name)| save(&folder, &name(), &picture.png));
                Made::Opened(picture, saved)
            }),
        };
        Done { id: self.id, made }
    }
}

/// A picture as a file, in a folder of its own.
fn save(folder: &Folder, name: &str, bytes: &[u8]) -> Option<Saved> {
    let mut saved = folder.start([bytes.len() as u64]).ok()?;
    saved.add_file(name).ok()?.write_all(bytes).ok()?;
    Some(saved)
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
    /// A picture or files that were copied here. Until it is known what that is, nothing is written.
    reading: Option<Waiting>,
    /// All of a picture is here, but it is not opened yet.
    opening: Option<Waiting>,
    last_job: u32,
    /// Ready, but not on the clipboard yet.
    arrived: Option<Content>,
    files: Files,
    folder: Option<Folder>,
    screenshot_name: Option<fn() -> String>,
    fetching: Option<Fetching>,
    /// The last message was about files, so the next piece of something else goes first.
    file_went: bool,
    /// Files of the other side are on the clipboard here.
    theirs: bool,
    /// They cannot be pasted any more.
    outdated: bool,
}

/// For the job with this number, which has begun if there is nothing in it.
struct Waiting {
    id: u32,
    work: Option<Work>,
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

/// Copied files that are being saved here before they go on the clipboard. Dropping it stops that, and
/// then nothing of them is left.
struct Fetching {
    remote: Remote,
    /// The same, for the thread.
    separate: Remote,
    saved: Receiver<Option<Saved>>,
    until: Instant,
}

impl Fetching {
    /// `None` if that would take too long.
    fn start(remote: &Remote, folder: Folder) -> Option<Self> {
        let entries = remote.entries();
        if entries.len() > MOST_ENTRIES_AT_ONCE
            || entries.iter().map(|entry| entry.size).sum::<u64>() > MOST_AT_ONCE
            || remote.time() >= SHORT
        {
            return None;
        }
        let (tell, saved) = mpsc::channel();
        let separate = remote.separate();
        let for_thread = separate.clone();
        thread::Builder::new()
            .spawn(move || {
                // If nobody wants them any more, this drops them.
                let _ = tell.send(saved::fetch(&folder, &for_thread));
            })
            .ok()?;
        Some(Self {
            remote: remote.clone(),
            separate,
            saved,
            until: Instant::now() + TOO_LONG,
        })
    }
}

impl Drop for Fetching {
    fn drop(&mut self) {
        self.separate.stop();
    }
}

struct Arriving {
    kind: Kind,
    length: usize,
    bytes: Vec<u8>,
}

fn is_picture(kind: Kind) -> bool {
    matches!(kind, Kind::Image | Kind::Screenshot)
}

/// Of real files, by where they are.
fn hash_paths(paths: &[PathBuf]) -> Hash {
    let mut hash = Sha256::new();
    for path in paths {
        hash.update(path.as_os_str().as_encoded_bytes());
        // Not in any path, and the start of no text.
        hash.update([0]);
    }
    hash.finalize().into()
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
        Self::with(clipboard, Box::new(|| {}))
    }

    /// `wake` is called on any thread when [`Self::send`] may have something new about files.
    fn with(clipboard: &mut impl Clipboard, wake: Box<dyn Fn() + Send + Sync>) -> Self {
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
            files: Files::new(wake),
            folder: clipboard.folder(),
            screenshot_name: clipboard.screenshot_name(),
            fetching: None,
            file_went: false,
            theirs: false,
            outdated: false,
        }
    }

    /// The connection is over. Files that are being pasted fail at once, but real ones stay.
    pub fn end(mut self, clipboard: &mut impl Clipboard, limit: Duration) {
        (self.arrived, self.fetching) = (None, None);
        self.files.close();
        if self.theirs {
            clipboard.clear(self.seen);
        }
        self.files.end(limit);
    }

    /// Call it every [`LOOK_EVERY`].
    pub fn look(&mut self, clipboard: &mut impl Clipboard, tell: &mut impl FnMut(Say)) {
        let number = clipboard.number();
        if number != self.seen && number != 0 {
            match clipboard.read() {
                Ok((found, number)) => {
                    (self.seen, self.tries) = (number, 0);
                    // A program that reads a format for the first time can change the number too.
                    if !matches!(found, Found::Ours) {
                        self.changed_here(false);
                    }
                    self.copied(without_secrets(found), tell);
                }
                Err(Busy) if self.may_try_again() => return,
                Err(Busy) => {
                    (self.seen, self.reading) = (number, None);
                    self.changed_here(false);
                    tell(Say::Problem(NOT_READ));
                    self.tell_of_change(tell);
                }
            }
        }
        if self.theirs
            && self.outdated
            && let Some(number) = clipboard.clear(self.seen)
        {
            self.seen = number;
            self.changed_here(false);
        }
        self.fetched();
        if self.reading.is_none()
            && let Some(arrived) = &mut self.arrived
        {
            match clipboard.write(arrived, self.seen) {
                Ok(number) => {
                    let theirs = matches!(arrived, Content::Files(_));
                    if let Content::Saved(saved) | Content::Screenshot(_, saved) = arrived {
                        saved.keep();
                        delete_surplus(clipboard);
                    }
                    (self.seen, self.tries) = (number, 0);
                    self.changed_here(theirs);
                }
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

    /// There is something else on the clipboard now, perhaps files of the other side.
    fn changed_here(&mut self, theirs: bool) {
        self.files.withdraw();
        (self.theirs, self.outdated) = (theirs, false);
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
            Found::Picture(raw) => {
                self.reading = Some(self.waiting(Work::Read(raw, Kind::Image)));
            }
            Found::Screenshot(raw) => {
                self.reading = Some(self.waiting(Work::Read(raw, Kind::Screenshot)));
            }
            // Another program has put back what came from there.
            Found::Files(paths) if self.came_from_there(&hash_paths(&paths)) => {}
            Found::Files(paths) => self.reading = Some(self.waiting(Work::List(paths))),
            Found::TooLarge(kind) => self.copied_too_much(kind, tell),
            Found::Nothing => self.copied_nothing(tell),
        }
    }

    fn came_from_there(&self, hash: &Hash) -> bool {
        self.received.contains(hash) || self.replaced.contains(hash)
    }

    fn copied_bytes(&mut self, kind: Kind, bytes: Vec<u8>, hash: Hash, tell: &mut impl FnMut(Say)) {
        if self.came_from_there(&hash) {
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

    fn copied_files(&mut self, listing: Option<Listing>, tell: &mut impl FnMut(Say)) {
        let offer = listing.map(|listing| encode(&self.files.offer(listing)));
        // This is where unusual names are refused, and too many of them.
        let Some(Ok(offer)) = offer else {
            self.files.withdraw();
            return self.copied_too_much(Kind::Files, tell);
        };
        // Without its length, which goes ahead anyway.
        let bytes = offer[4..].to_vec();
        let hash = Sha256::digest(&bytes).into();
        self.copied_bytes(Kind::Files, bytes, hash, tell);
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
        self.fetching = None;
        self.replaced.clear();
    }

    fn waiting(&mut self, work: Work) -> Waiting {
        self.last_job = self.last_job.wrapping_add(1);
        Waiting {
            id: self.last_job,
            work: Some(work),
        }
    }

    /// What to do next, elsewhere and one after the other. [`Self::done`] wants to know how it went.
    pub fn job(&mut self) -> Option<Job> {
        let mut waiting = [&mut self.reading, &mut self.opening].into_iter().flatten();
        waiting.find_map(|Waiting { id, work }| {
            let work = work.take()?;
            Some(Job { id: *id, work })
        })
    }

    pub fn done(&mut self, Done { id, made }: Done, tell: &mut impl FnMut(Say)) {
        // Otherwise something newer has taken its place.
        if self.reading.take_if(|reading| reading.id == id).is_some() {
            match made {
                Ok(Made::Read(png, hash, kind)) => self.copied_bytes(kind, png, hash, tell),
                Ok(Made::Listed(listing)) => self.copied_files(listing, tell),
                Err(Bad::TooLarge) => self.copied_too_much(Kind::Image, tell),
                Ok(Made::Opened(..)) | Err(Bad::Unreadable) => self.copied_nothing(tell),
            }
        } else if self.opening.take_if(|opening| opening.id == id).is_some() {
            if let Ok(Made::Opened(picture, saved)) = made {
                let mut hashes = picture.hashes.clone();
                let content = match saved {
                    Some(saved) => {
                        // A program may put back only the file.
                        hashes.push(hash_paths(&saved.paths()));
                        Content::Screenshot(picture, saved)
                    }
                    None => Content::Picture(picture),
                };
                self.arrived(content, hashes);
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
        // In turns with something long, or a paste would wait for all of a picture.
        let begun = matches!(self.outgoing, Some(Outgoing::Bytes { sent: Some(_), .. }));
        if begun
            && !std::mem::take(&mut self.file_went)
            && let Some(transfer) = self.files.next()
        {
            (self.file_went, self.permit) = (true, None);
            let clip = Clip::File(transfer);
            return tell(Say::Send { id, clip });
        }
        let (clip, is_last) = match &mut self.outgoing {
            // Only after anything else, which the other side remembers once it is all there.
            None if std::mem::take(&mut self.changed) => (Clip::Changed, true),
            None => match self.files.next() {
                Some(transfer) => (Clip::File(transfer), true),
                None => return,
            },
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
                if is_last && is_picture(*kind) && !self.interrupted {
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
        if !matches!(clip, Clip::Piece(_) | Clip::File(_)) {
            (self.interrupted, self.sent) = (true, None);
        }
        match clip {
            Clip::Begin { kind, length } => {
                (self.gone, self.opening, self.fetching) = (false, None, None);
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
                let has_picture = |old: &mut Outgoing| matches!(old, Outgoing::Bytes { kind, .. } if is_picture(*kind));
                self.outgoing.take_if(has_picture);
            }
            Clip::Piece(piece) => self.piece(&piece, tell),
            Clip::File(transfer) => {
                self.files.heard(transfer);
                self.send(tell);
            }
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
        self.outdated = true;
        self.fetching = None;
        self.arrived
            .take_if(|arrived| matches!(arrived, Content::Files(_)));
    }

    fn piece(&mut self, piece: &[u8], tell: &mut impl FnMut(Say)) {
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
            Kind::Image => self.opening = Some(self.waiting(Work::Open(arriving.bytes, None))),
            Kind::Screenshot => {
                let to = self.folder.clone().zip(self.screenshot_name);
                self.opening = Some(self.waiting(Work::Open(arriving.bytes, to)));
            }
            Kind::Files => match decode::<Offer>(&arriving.bytes) {
                Ok(offer) => {
                    let remote = self.files.remote(offer);
                    let folder = self.folder.clone();
                    self.fetching = folder.and_then(|folder| Fetching::start(&remote, folder));
                    if self.fetching.is_none() {
                        self.arrived(Content::Files(remote), Vec::new());
                    }
                }
                Err(_) => {
                    self.replaced.clear();
                    tell(Say::Problem(NOT_ALLOWED));
                    self.tell_of_change(tell);
                }
            },
        }
    }

    /// Looks whether copied files are all here, or will not be soon.
    fn fetched(&mut self) {
        let Some(fetching) = &self.fetching else {
            return;
        };
        let saved = match fetching.saved.try_recv() {
            Err(TryRecvError::Empty) if Instant::now() < fetching.until => return,
            saved => saved.ok().flatten(),
        };
        let remote = fetching.remote.clone();
        self.fetching = None;
        match saved {
            Some(saved) => {
                let hash = hash_paths(&saved.paths());
                self.arrived(Content::Saved(saved), vec![hash]);
            }
            None => self.arrived(Content::Files(remote), Vec::new()),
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

/// An invite, or the Tailscale key that one is made of, stays on this computer, however it was copied.
fn without_secrets(found: Found) -> Found {
    // Only with as much after it as no usual text has.
    let is_secret = |text: &str, start: &str| {
        text.match_indices(start).any(|(at, _)| {
            let rest = text[at + start.len()..].bytes();
            let part = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_');
            rest.take_while(part).take(16).count() == 16
        })
    };
    match found {
        Found::Text(text) if ["wrc1-", "tskey-"].iter().any(|it| is_secret(&text, it)) => {
            Found::Nothing
        }
        found => found,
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
