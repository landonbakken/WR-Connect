//! Copied files and folders. Copying sends only names and sizes. What is in the files goes when they
//! are pasted, straight from the disk of one computer to whoever pastes on the other, with never more
//! than [`WINDOW`] bytes of each file in memory on either side.
//!
//! The side where they were copied reads each file on a thread of its own. The side that pastes gets
//! [`Remote`], from which it can open and read each file like an ordinary one. Both work next to the
//! thread of the clipboard, which only passes the messages on, so a slow disk holds up nothing else.

use std::collections::VecDeque;
use std::fs::{File, Metadata, symlink_metadata};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wr_connect_protocol::clipboard::MAX_PIECE_LEN;
use wr_connect_protocol::files::{Entry, MAX_ENTRIES, MAX_TRANSFERS, Offer, Transfer, WINDOW, Why};

use crate::question::{self, Question};
use crate::speed::Speed;

/// How long a paste goes on without a single byte. A lost connection ends it sooner.
const STALLED_AFTER: Duration = Duration::from_secs(30);
/// After something else was copied, a paste that is running may still ask for its next file this long
/// after the last one.
const KEEP: Duration = Duration::from_secs(30);
/// A paste that takes longer than this is only done if the user says so.
const ASK_FROM: Duration = Duration::from_secs(5);
/// The other computer sends nothing while the program that pastes takes this long between two reads,
/// perhaps because the user paused it. That says nothing about the speed.
const PAUSE: Duration = Duration::from_secs(1);
/// Most programs do not say when a paste ends. It has, once nothing was read for this long.
const PASTE_ENDS: Duration = Duration::from_secs(10);
/// How much is read from the disk at a time.
const BLOCK: usize = 64 * 1024;
/// Answers that wait to be sent. Only a program that breaks the rules can cause more.
const MOST_ANSWERS: usize = 1000;

/// What was copied here, which only this computer knows where to find.
pub struct Listing {
    pub entries: Vec<Entry>,
    sources: Vec<Source>,
}

#[derive(Clone)]
struct Source {
    path: PathBuf,
    folder: bool,
    size: u64,
    modified: Option<SystemTime>,
}

/// Some of it cannot be read, or there is too much of it.
pub struct NotListed;

impl Listing {
    /// Looks at everything in these folders too. Links are left out, because they can lead anywhere.
    /// It may take a while.
    pub fn read(paths: Vec<PathBuf>) -> Result<Self, NotListed> {
        let mut listing = Self {
            entries: Vec::new(),
            sources: Vec::new(),
        };
        if !paths.iter().all(|path| path.is_absolute()) {
            return Err(NotListed);
        }
        let mut left: Vec<_> = paths.into_iter().map(|p| (p, String::new())).collect();
        left.reverse();
        while let Some((path, folder)) = left.pop() {
            let about = symlink_metadata(&path).map_err(|_| NotListed)?;
            if !about.is_dir() && !about.is_file() {
                continue;
            }
            let name = path.file_name().and_then(|name| name.to_str());
            let name = folder + name.ok_or(NotListed)?;
            if about.is_dir() {
                for inside in path.read_dir().map_err(|_| NotListed)? {
                    let inside = inside.map_err(|_| NotListed)?;
                    left.push((inside.path(), format!("{name}/")));
                    if listing.entries.len() + left.len() > MAX_ENTRIES {
                        return Err(NotListed);
                    }
                }
            }
            let modified = about.modified().ok();
            let since_1970 = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
            let size = if about.is_dir() { 0 } else { about.len() };
            listing.entries.push(Entry {
                path: name,
                folder: about.is_dir(),
                size,
                modified_ms: since_1970.map(|time| time.as_millis() as u64),
            });
            listing.sources.push(Source {
                path,
                folder: about.is_dir(),
                size,
                modified,
            });
        }
        match listing.entries.is_empty() {
            true => Err(NotListed),
            false => Ok(listing),
        }
    }
}

/// Why a file cannot be pasted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The other computer says why.
    There(Why),
    /// The connection is over.
    Lost,
    /// Nothing came for a long time.
    Stalled,
    /// The other computer sent something other than it had promised.
    Wrong,
    /// Too many files are read at once here.
    Busy,
    /// They are not wanted here any more, perhaps because the user said so.
    Cancelled,
}

/// All transfers of one connection. It ends them when it is dropped.
pub(crate) struct Files(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    /// Something changed that a thread may wait for.
    news: Condvar,
    /// Called when there is something to send.
    wake: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct State {
    over: bool,
    /// What was copied here. The last one is still on the clipboard if `is_current`.
    offers: Vec<Given>,
    is_current: bool,
    last_offer: u64,
    /// How many threads read files, and the serial of the newest.
    readers: usize,
    last_serial: u64,
    sending: VecDeque<Sending>,
    taking: Vec<Taking>,
    last_id: u32,
    /// Of what comes from there.
    speed: Speed,
    /// Everything to send but the contents of files.
    messages: VecDeque<Transfer>,
}

struct Given {
    id: u64,
    sources: Arc<Vec<Source>>,
    used: Option<Instant>,
}

/// A file that goes to the other computer.
struct Sending {
    /// From the other computer, which can use it again after a stop.
    id: u32,
    /// Our own, by which the thread that reads the file knows it.
    serial: u64,
    offer: u64,
    /// How much may still be sent, with what is in `bytes`.
    allowed: usize,
    bytes: VecDeque<u8>,
    end: Option<Result<(), Why>>,
}

/// A file that comes from there.
struct Taking {
    id: u32,
    /// How much is still to come.
    missing: u64,
    /// How much may still come before we allow more.
    allowed: usize,
    /// How much was read since then.
    read: u32,
    bytes: VecDeque<u8>,
    end: Option<Result<(), Trouble>>,
    asked: Instant,
    /// When the first bytes came, when the last ones, and how many there were after the first.
    came: Option<(Instant, Instant, u64)>,
    /// When somebody last read here, and how long nothing came since the last bytes because nobody did.
    left: Instant,
    paused: Duration,
}

impl Shared {
    /// Never held while anything waits. A panic elsewhere cannot leave it half changed.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn sending(&mut self, id: u32) -> Option<&mut Sending> {
        self.sending.iter_mut().find(|sending| sending.id == id)
    }

    fn read_by(&mut self, serial: u64) -> Option<&mut Sending> {
        let mut sending = self.sending.iter_mut();
        sending.find(|sending| sending.serial == serial)
    }

    fn taking(&mut self, id: u32) -> Option<&mut Taking> {
        self.taking.iter_mut().find(|taking| taking.id == id)
    }

    /// The other computer has answered.
    fn answered(&mut self, id: u32, bytes: usize) {
        let now = Instant::now();
        let mut taking = self.taking.iter_mut();
        let Some(taking) = taking.find(|taking| taking.id == id) else {
            return;
        };
        match &mut taking.came {
            Some((first, last, count)) => {
                *first += std::mem::take(&mut taking.paused);
                *last = now;
                *count += bytes as u64;
            }
            None => {
                taking.came = Some((now, now, 0));
                self.speed.answered(now - taking.asked);
            }
        }
    }

    /// Forgets what was copied here before, except for a paste that is running.
    fn forget_old(&mut self) {
        let current = self.is_current.then_some(self.last_offer);
        let sending = &self.sending;
        self.offers.retain(|offer| {
            Some(offer.id) == current
                || offer.used.is_some_and(|used| used.elapsed() < KEEP)
                || sending.iter().any(|sending| sending.offer == offer.id)
        });
    }
}

impl Files {
    pub fn new(wake: Box<dyn Fn() + Send + Sync>) -> Self {
        Self(Arc::new(Shared {
            state: Mutex::default(),
            news: Condvar::new(),
            wake,
        }))
    }

    /// The other computer may ask for these from now on.
    pub fn offer(&self, listing: Listing) -> Offer {
        // From the time, so that a new helper never gives the number of an old one again.
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |now| now.as_nanos() as u64);
        let mut state = self.0.lock();
        let id = now.max(state.last_offer + 1);
        (state.last_offer, state.is_current) = (id, true);
        state.offers.push(Given {
            id,
            sources: Arc::new(listing.sources),
            used: None,
        });
        state.forget_old();
        let entries = listing.entries;
        Offer { id, entries }
    }

    /// What was offered last is not on the clipboard any more.
    pub fn withdraw(&self) {
        let mut state = self.0.lock();
        state.is_current = false;
        state.forget_old();
    }

    pub fn remote(&self, offer: Offer) -> Remote {
        Remote {
            shared: self.0.clone(),
            offer: Arc::new(offer),
            stopped: Arc::default(),
            paste: None,
        }
    }

    /// The other computer sends this much now, of everything together.
    pub fn carries(&self, kbps: u32) {
        self.0.lock().speed.carries(kbps);
    }

    /// The next message to send, if there is one.
    pub fn next(&self) -> Option<Transfer> {
        let mut state = self.0.lock();
        if let Some(message) = state.messages.pop_front() {
            return Some(message);
        }
        let ready = |sending: &Sending| !sending.bytes.is_empty() || sending.end.is_some();
        let index = state.sending.iter().position(ready)?;
        // At the end again, so that each gets its turn.
        let mut sending = state.sending.remove(index)?;
        let id = sending.id;
        if let Some(Err(why)) = sending.end {
            return Some(Transfer::Failed { id, why });
        }
        if sending.bytes.is_empty() {
            let mut offers = state.offers.iter_mut();
            if let Some(given) = offers.find(|given| given.id == sending.offer) {
                given.used = Some(Instant::now());
            }
            return Some(Transfer::Done { id });
        }
        let mut bytes = vec![0; sending.bytes.len().min(MAX_PIECE_LEN)];
        take(&mut sending.bytes, &mut bytes);
        sending.allowed = sending.allowed.saturating_sub(bytes.len());
        state.sending.push_back(sending);
        Some(Transfer::Data { id, bytes })
    }

    pub fn heard(&self, message: Transfer) {
        let mut state = self.0.lock();
        match message {
            Transfer::Ask {
                id,
                offer,
                file,
                from,
            } => {
                if let Err(why) = self.ask(&mut state, id, offer, file, from)
                    && state.messages.len() < MOST_ANSWERS
                {
                    state.messages.push_back(Transfer::Failed { id, why });
                }
            }
            Transfer::More { id, bytes } => {
                if let Some(sending) = state.sending(id) {
                    sending.allowed = (sending.allowed + bytes as usize).min(WINDOW as usize);
                }
            }
            Transfer::Stop { id } => state.sending.retain(|sending| sending.id != id),
            Transfer::Data { id, bytes } => {
                state.answered(id, bytes.len());
                if let Some(taking) = state.taking(id)
                    && taking.end.is_none()
                {
                    let count = bytes.len();
                    if count as u64 > taking.missing || count > taking.allowed {
                        taking.end = Some(Err(Trouble::Wrong));
                        state.messages.push_back(Transfer::Stop { id });
                    } else {
                        taking.missing -= count as u64;
                        taking.allowed -= count;
                        taking.bytes.extend(bytes);
                    }
                }
            }
            Transfer::Done { id } => {
                state.answered(id, 0);
                if let Some(taking) = state.taking(id) {
                    let end = match taking.missing {
                        0 => Ok(()),
                        _ => Err(Trouble::Wrong),
                    };
                    taking.end.get_or_insert(end);
                }
            }
            Transfer::Failed { id, why } => {
                if let Some(taking) = state.taking(id) {
                    taking.end.get_or_insert(Err(Trouble::There(why)));
                }
            }
        }
        drop(state);
        self.0.news.notify_all();
    }

    /// Starts to read a file for the other computer.
    fn ask(&self, state: &mut State, id: u32, offer: u64, file: u32, from: u64) -> Result<(), Why> {
        state.forget_old();
        // One that was stopped can still hang in the disk, so the threads count too.
        if state.sending.len() >= MAX_TRANSFERS
            || state.readers >= 2 * MAX_TRANSFERS
            || state.sending(id).is_some()
        {
            return Err(Why::Busy);
        }
        let given = state.offers.iter_mut().find(|given| given.id == offer);
        let given = given.ok_or(Why::NotOffered)?;
        let source = given.sources.get(file as usize).ok_or(Why::NotOffered)?;
        if source.folder || from > source.size {
            return Err(Why::NotOffered);
        }
        let source = source.clone();
        given.used = Some(Instant::now());
        let shared = self.0.clone();
        let serial = state.last_serial + 1;
        thread::Builder::new()
            .spawn(move || {
                // If this panics, the file was not read to its end.
                let end = Err(Why::Unreadable);
                let mut reader = Reader {
                    shared,
                    serial,
                    end,
                };
                reader.end = send(&reader.shared, serial, &source, from);
            })
            .map_err(|_| Why::Busy)?;
        state.last_serial = serial;
        state.readers += 1;
        state.sending.push_back(Sending {
            id,
            serial,
            offer,
            allowed: WINDOW as usize,
            bytes: VecDeque::new(),
            end: None,
        });
        Ok(())
    }
}

/// A thread that reads a file. It says how that ended when it is dropped.
struct Reader {
    shared: Arc<Shared>,
    serial: u64,
    end: Result<(), Why>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.readers = state.readers.saturating_sub(1);
        if let Some(sending) = state.read_by(self.serial) {
            sending.end = Some(self.end);
        }
        drop(state);
        (self.shared.wake)();
    }
}

impl Files {
    /// Ends all transfers, and waits until no program here holds any of the files, but not longer than
    /// `limit`. Before this program ends, that lets a paste hear why it failed.
    pub fn end(self, limit: Duration) {
        self.close();
        let end = Instant::now() + limit;
        while Arc::strong_count(&self.0) > 1 && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn close(&self) {
        let mut state = self.0.lock();
        state.over = true;
        state.offers.clear();
        state.sending.clear();
        state.messages.clear();
        for taking in &mut state.taking {
            taking.end.get_or_insert(Err(Trouble::Lost));
        }
        drop(state);
        self.0.news.notify_all();
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        self.close();
    }
}

/// Fills `room` from the front of `bytes`, as far as there are any, and returns how many that were.
fn take(bytes: &mut VecDeque<u8>, room: &mut [u8]) -> usize {
    let count = room.len().min(bytes.len());
    let (first, second) = bytes.as_slices();
    let split = count.min(first.len());
    room[..split].copy_from_slice(&first[..split]);
    room[split..count].copy_from_slice(&second[..count - split]);
    bytes.drain(..count);
    count
}

/// Reads one file as fast as the other side takes it, until all is ready or it was stopped.
fn send(shared: &Shared, serial: u64, source: &Source, from: u64) -> Result<(), Why> {
    let cannot = |error: std::io::Error| match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => Why::Changed,
        _ => Why::Unreadable,
    };
    let same = |about: Metadata| {
        let same = about.is_file()
            && about.len() == source.size
            && about.modified().ok() == source.modified;
        if same { Ok(()) } else { Err(Why::Changed) }
    };
    same(symlink_metadata(&source.path).map_err(cannot)?)?;
    let mut file = File::open(&source.path).map_err(cannot)?;
    file.seek(SeekFrom::Start(from)).map_err(cannot)?;
    let mut left = source.size - from;
    let mut block = vec![0; BLOCK];
    while left > 0 {
        let room = {
            let mut state = shared.lock();
            loop {
                let Some(sending) = state.read_by(serial) else {
                    return Ok(());
                };
                let room = sending.allowed.saturating_sub(sending.bytes.len());
                if room > 0 {
                    break room;
                }
                let waited = shared.news.wait(state);
                state = waited.unwrap_or_else(PoisonError::into_inner);
            }
        };
        let most = room.min(BLOCK).min(left.min(BLOCK as u64) as usize);
        let count = file.read(&mut block[..most]).map_err(cannot)?;
        if count == 0 {
            return Err(Why::Changed);
        }
        left -= count as u64;
        if let Some(sending) = shared.lock().read_by(serial) {
            sending.bytes.extend(&block[..count]);
        }
        (shared.wake)();
    }
    same(file.metadata().map_err(cannot)?)
}

/// Files on the other computer, which can be read here while the connection lasts and nothing else is
/// copied there.
#[derive(Clone)]
pub struct Remote {
    shared: Arc<Shared>,
    offer: Arc<Offer>,
    /// By [`Self::stop`].
    stopped: Arc<AtomicBool>,
    /// `None` if nobody is asked.
    paste: Option<Arc<Paste>>,
}

/// Whether the user wants the paste that is running, or the last one.
struct Paste {
    question: Box<dyn Question>,
    /// Only used while [`Shared::state`] is locked, so that nobody misses the answer.
    asked: Mutex<Asked>,
}

struct Asked {
    /// `None` before the first file of a paste is read.
    answer: Option<Answer>,
    /// The program has said that a paste began, and will say when it ends.
    running: bool,
    /// The files that are being read, and when that last changed.
    reading: usize,
    used: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Awaited,
    Yes,
    No,
}

impl Paste {
    fn lock(&self) -> MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Asked {
    /// The next file that is read belongs to another paste. A question that is open is for both.
    fn forget(&mut self) {
        self.answer.take_if(|answer| *answer != Answer::Awaited);
    }
}

impl Remote {
    /// Their names are checked: none leads out of the folder where they are pasted.
    pub fn entries(&self) -> &[Entry] {
        &self.offer.entries
    }

    /// About how long it takes to get all of them.
    pub fn time(&self) -> Duration {
        self.shared.lock().speed.time(self.entries())
    }

    /// The same files, which can be stopped without the others.
    pub(crate) fn separate(&self) -> Self {
        Self {
            stopped: Arc::default(),
            ..self.clone()
        }
    }

    /// The same files, but the first [`RemoteFile::read`] of a paste that takes long waits for the user.
    /// Or already the first [`Self::allowed`].
    pub fn with_question(self, question: impl Question + 'static) -> Self {
        let asked = Mutex::new(Asked {
            answer: None,
            running: false,
            reading: 0,
            used: Instant::now(),
        });
        let question = Box::new(question);
        let paste = Some(Arc::new(Paste { question, asked }));
        Self { paste, ..self }
    }

    /// The program that pastes says that it begins or ends. Not all of them do.
    pub fn pasting(&self, running: bool) {
        let _state = self.shared.lock();
        if let Some(paste) = &self.paste {
            let mut asked = paste.lock();
            asked.running = running;
            asked.forget();
        }
    }

    /// Waits until the user has allowed this paste, if it takes long.
    pub fn allowed(&self) -> Result<(), Trouble> {
        self.wait_for_answer(|_| {})
    }

    fn wait_for_answer(&self, on_yes: impl FnOnce(&mut Asked)) -> Result<(), Trouble> {
        let Some(paste) = &self.paste else {
            return Ok(());
        };
        let mut state = self.shared.lock();
        loop {
            if state.over {
                return Err(Trouble::Lost);
            }
            let mut asked = paste.lock();
            if !asked.running && asked.reading == 0 && asked.used.elapsed() > PASTE_ENDS {
                asked.forget();
            }
            match asked.answer {
                Some(Answer::Awaited) => {}
                Some(Answer::Yes) => {
                    on_yes(&mut asked);
                    return Ok(());
                }
                Some(Answer::No) => {
                    asked.used = Instant::now();
                    return Err(Trouble::Cancelled);
                }
                None => {
                    let time = state.speed.time(self.entries());
                    let is_long = time > ASK_FROM;
                    asked.answer = Some(if is_long {
                        Answer::Awaited
                    } else {
                        Answer::Yes
                    });
                    if is_long && !self.ask(paste, time) {
                        asked.answer = None;
                        return Err(Trouble::Busy);
                    }
                    continue;
                }
            }
            drop(asked);
            let waited = self.shared.news.wait(state);
            state = waited.unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Asks on a thread of its own, because more than one program may wait. `false` if there is none.
    fn ask(&self, paste: &Arc<Paste>, time: Duration) -> bool {
        let files = self.entries().iter().filter(|entry| !entry.folder);
        let bytes = files.clone().map(|entry| entry.size).sum();
        let text = question::text(files.count(), bytes, time);
        let (shared, paste) = (self.shared.clone(), paste.clone());
        let thread = thread::Builder::new().spawn(move || {
            let connection = shared.clone();
            let is_over = Box::new(move || connection.lock().over);
            let answer = catch_unwind(AssertUnwindSafe(|| paste.question.ask(&text, is_over)));
            let state = shared.lock();
            let mut asked = paste.lock();
            asked.answer = Some(match answer {
                Ok(true) => Answer::Yes,
                _ => Answer::No,
            });
            asked.used = Instant::now();
            drop(asked);
            drop(state);
            shared.news.notify_all();
        });
        thread.is_ok()
    }

    /// Whoever reads them, now or later, gets [`Trouble::Cancelled`].
    pub(crate) fn stop(&self) {
        // With the lock, so that nobody misses it who is about to wait.
        let state = self.shared.lock();
        self.stopped.store(true, Ordering::Relaxed);
        drop(state);
        self.shared.news.notify_all();
    }

    /// Nothing is asked of the other computer before the first [`RemoteFile::read`]. `None` for a
    /// folder, and for a number that does not exist.
    pub fn open(&self, number: usize) -> Option<RemoteFile> {
        let entry = self.offer.entries.get(number)?;
        (!entry.folder).then(|| RemoteFile {
            remote: self.clone(),
            number: number as u32,
            size: entry.size,
            at: 0,
            id: None,
            finished: false,
            allowed: false,
        })
    }
}

/// One of them, open for reading.
pub struct RemoteFile {
    remote: Remote,
    number: u32,
    size: u64,
    at: u64,
    /// The transfer, once there is one.
    id: Option<u32>,
    /// The other side said that the file is complete and did not change.
    finished: bool,
    /// It belongs to a paste that was allowed.
    allowed: bool,
}

impl RemoteFile {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn position(&self) -> u64 {
        self.at
    }

    /// The next [`Self::read`] begins here, also after an error.
    pub fn seek(&mut self, to: u64) {
        if to != self.at {
            self.stop();
            self.at = to;
        }
    }

    /// Waits until all of `room` is full or the file ends, and returns how many bytes that are. The
    /// last ones come only when the other computer has said that the file did not change, so whoever
    /// got all of them has the whole file.
    pub fn read(&mut self, room: &mut [u8]) -> Result<usize, Trouble> {
        let left = self.size.saturating_sub(self.at);
        let most = room.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        // An empty file has to be asked for once as well.
        if self.finished || room.is_empty() || (left == 0 && self.size > 0) {
            return Ok(0);
        }
        if !self.allowed {
            self.remote.wait_for_answer(|asked| asked.reading += 1)?;
            self.allowed = true;
        }
        let id = match self.id {
            Some(id) => id,
            None => *self.id.insert(self.ask(left)?),
        };
        let is_last = most as u64 == left;
        if let Err(trouble) = self.wait(id, &mut room[..most], is_last) {
            // Some of it may be in `room` already, so another try has to ask for it again.
            self.stop();
            return Err(trouble);
        }
        self.at += most as u64;
        if is_last {
            // Makes room for the next one, also if whoever reads keeps this one.
            self.stop();
            self.finished = true;
        }
        Ok(most)
    }

    fn ask(&self, missing: u64) -> Result<u32, Trouble> {
        let shared = &self.remote.shared;
        let mut state = shared.lock();
        if state.over {
            return Err(Trouble::Lost);
        }
        if state.taking.len() >= MAX_TRANSFERS {
            return Err(Trouble::Busy);
        }
        let id = state.last_id.wrapping_add(1);
        state.last_id = id;
        state.taking.push(Taking {
            id,
            missing,
            allowed: WINDOW as usize,
            read: 0,
            bytes: VecDeque::new(),
            end: None,
            asked: Instant::now(),
            came: None,
            left: Instant::now(),
            paused: Duration::ZERO,
        });
        state.messages.push_back(Transfer::Ask {
            id,
            offer: self.remote.offer.id,
            file: self.number,
            from: self.at,
        });
        drop(state);
        (shared.wake)();
        Ok(id)
    }

    fn wait(&self, id: u32, mut room: &mut [u8], is_last: bool) -> Result<(), Trouble> {
        let shared = &self.remote.shared;
        let mut give_up = Instant::now() + STALLED_AFTER;
        let mut state = shared.lock();
        if let Some(taking) = state.taking(id)
            && let Some((_, last, _)) = taking.came
        {
            let pause = taking.left.max(last).elapsed();
            if pause > PAUSE {
                taking.paused += pause;
            }
        }
        loop {
            if self.remote.stopped.load(Ordering::Relaxed) {
                return Err(Trouble::Cancelled);
            }
            let taking = state.taking(id).ok_or(Trouble::Lost)?;
            if let Some(Err(trouble)) = taking.end {
                return Err(trouble);
            }
            let count = take(&mut taking.bytes, room);
            room = &mut room[count..];
            taking.read += count as u32;
            if taking.read >= WINDOW / 4 && taking.missing > 0 {
                let bytes = std::mem::take(&mut taking.read);
                taking.allowed += bytes as usize;
                state.messages.push_back(Transfer::More { id, bytes });
                (shared.wake)();
            } else if room.is_empty() && (!is_last || taking.end.is_some()) {
                taking.left = Instant::now();
                return Ok(());
            }
            let now = Instant::now();
            if count > 0 {
                give_up = now + STALLED_AFTER;
                continue;
            }
            if now >= give_up {
                return Err(Trouble::Stalled);
            }
            let waited = shared.news.wait_timeout(state, give_up - now);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn stop(&mut self) {
        self.finished = false;
        let Some(id) = self.id.take() else {
            return;
        };
        let shared = &self.remote.shared;
        let mut state = shared.lock();
        let taking = state.taking(id);
        let ended = taking.as_ref().is_none_or(|taking| taking.end.is_some());
        if let Some((first, last, bytes)) = taking.and_then(|taking| taking.came) {
            state.speed.arrived(bytes, last - first);
        }
        state.taking.retain(|taking| taking.id != id);
        if !ended && !state.over {
            state.messages.push_back(Transfer::Stop { id });
            drop(state);
            (shared.wake)();
        }
    }
}

impl Drop for RemoteFile {
    fn drop(&mut self) {
        self.stop();
        if self.allowed
            && let Some(paste) = &self.remote.paste
        {
            let _state = self.remote.shared.lock();
            let mut asked = paste.lock();
            asked.reading = asked.reading.saturating_sub(1);
            asked.used = Instant::now();
        }
    }
}
