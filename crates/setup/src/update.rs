//! The installed client's side of an update: it finds, downloads and checks a newer setup program,
//! starts that, and ends. The setup program then installs itself and starts the client again.

use crate::files::{check_folder, remove_file_if_there, remove_if_empty, replace, retry};
use crate::install::{Places, current, new_file, refused, trial, tried, write_and_replace};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use wr_connect_keeper::update::{Download, Fetch, Release, Verify, could_not_write};
use wr_connect_keeper::win::http;
use wr_connect_update::client::{MAX_CUT_OFF, Tried, UPDATE_WORD};
use wr_connect_update::layout::{CONTENTS_FILE, ClientLayout};
use wr_connect_update::manifest::{CLIENT_PACKAGE, verify_manifest, verify_package};
use wr_connect_update::source::CLIENT_SETUP_FILE;
use wr_connect_update::{Outcome, PRODUCT, VERSION, Version};

/// Other programs may read it, but not write, replace or delete it.
const SHARE_READ: u32 = 1;

pub struct Limits {
    /// For the list of files and its signature together.
    pub answer: Duration,
    /// Longest time without anything while the setup program is downloaded.
    pub silence: Duration,
}

pub const LIMITS: Limits = Limits {
    answer: Duration::from_secs(5),
    silence: Duration::from_secs(20),
};

/// The client that is running, if it was installed. One in a build folder never updates itself.
pub struct Installed {
    layout: ClientLayout,
    version: Version,
    /// Held as long as this client is open, see [`Installed::alone`].
    open: Mutex<Option<File>>,
    /// Held while the files of an update are written or deleted.
    busy: Mutex<()>,
}

impl Installed {
    pub fn find() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        Self::at(Places::real().ok()?.layout, VERSION, &exe)
    }

    /// `exe` is the running program.
    pub fn at(layout: ClientLayout, version: Version, exe: &Path) -> Option<Self> {
        let installed = fs::canonicalize(layout.client_exe(version)).ok()?;
        if current(&layout) != Some(version) || fs::canonicalize(exe).ok()? != installed {
            return None;
        }
        let open = Mutex::new(open_list(&layout, version, SHARE_READ).ok());
        Some(Self {
            layout,
            version,
            open,
            busy: Mutex::new(()),
        })
    }

    /// Whether the starter still waits for [`Self::prove`].
    pub fn on_trial(&self) -> bool {
        trial(&self.layout).is_some_and(|trial| trial.version == self.version)
    }

    /// Call it once the window was drawn. A version on trial first shows that it can also look for an
    /// update, because one that cannot would never be replaced. Then it is kept. It takes as long as
    /// the server may, and downloads nothing.
    pub fn prove(&self, fetch: &Arc<dyn Fetch>, verify: Verify, limits: &Limits) {
        if self.on_trial() {
            if let Ok(Answer::None(why)) | Err(why) = ask(fetch, verify, limits) {
                eprintln!("{why}");
            }
            self.end_trial();
        }
        let _busy = held(&self.busy);
        // The setup program that started this one may still be ending. The next update tries again.
        let _ = retry(|| remove_download(&self.layout));
    }

    fn end_trial(&self) {
        if self.on_trial()
            && let Err(why) = retry(|| remove_file_if_there(&self.layout.trial_file()))
        {
            eprintln!("{why}");
        }
    }

    /// Whether no other client is open. Another one may have a session, and the setup program would
    /// refuse. Each client has its version's list of files open, and nobody can have it alone then.
    fn alone(&self) -> bool {
        let mut open = held(&self.open);
        *open = None;
        let alone = open_list(&self.layout, self.version, 0).is_ok();
        *open = open_list(&self.layout, self.version, SHARE_READ).ok();
        alone
    }

    /// Only what is newer than this version, and than one that did not start here.
    fn wants(&self, version: Version) -> bool {
        version > self.version && refused(&self.layout).is_none_or(|refused| version > refused)
    }
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn open_list(layout: &ClientLayout, version: Version, share: u32) -> io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .share_mode(share)
        .open(layout.version_folder(version).join(CONTENTS_FILE))
}

/// Downloads from the real place, in this program itself: it has only the user's own rights.
pub struct Web;

impl Fetch for Web {
    fn fetch(&self, what: &Download, out: &mut dyn Write) -> Outcome<()> {
        let url = what.url().ok_or("Updates are turned off.")?;
        match http::get(&url, what.max_bytes(), out) {
            Ok(()) => Ok(()),
            Err(code) => http::explain(code),
        }
    }
}

/// The check for the real releases. Tests have no key for it, and give another.
pub fn verified(manifest: &[u8], signature: &[u8]) -> Outcome<Release> {
    let manifest = verify_manifest(manifest, signature)?;
    Ok(Release {
        version: manifest.version(),
        package: manifest.package(CLIENT_PACKAGE)?.clone(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Checking,
    Downloading { version: Version, percent: u8 },
}

pub enum Found {
    Nothing,
    /// There was no usable answer from the server, and why. Go on without it.
    NoAnswer(String),
    Ready(Ready),
}

/// A setup program that was downloaded and checked, and cannot be changed while this exists.
pub struct Ready {
    layout: ClientLayout,
    version: Version,
    _held: File,
}

impl Ready {
    /// Starts it. This program must end right after, or nothing can be installed. The client starts
    /// again with these words.
    pub fn start(self, words: &[OsString]) -> Outcome<()> {
        let now = Tried {
            version: self.version,
            times: cut_off(&self.layout, self.version) + 1,
        };
        // If this cannot be written, nothing would stop it from being tried for ever.
        write_and_replace(&self.layout.tried_file(), now.to_string().as_bytes())?;
        // `Command` starts it by its full path, and it loads DLLs only from System32.
        Command::new(self.layout.update_exe())
            .arg(UPDATE_WORD)
            .args(words)
            .spawn()
            .map(|_| ())
            .map_err(|e| {
                let _ = remove_file_if_there(&self.layout.tried_file());
                format!("The update could not be started: {e}.")
            })
    }
}

/// How often the setup program of this version ended without saying that it was done.
fn cut_off(layout: &ClientLayout, version: Version) -> u32 {
    tried(layout)
        .filter(|tried| tried.version == version)
        .map_or(0, |tried| tried.times)
}

enum Answer {
    Release(Release),
    None(String),
}

/// What the latest release is. An error means that it cannot be trusted or read.
fn ask(fetch: &Arc<dyn Fetch>, verify: Verify, limits: &Limits) -> Outcome<Answer> {
    let end = Instant::now() + limits.answer;
    // Both at once, because the time is short.
    let texts = [Download::Manifest, Download::Signature].map(|what| Incoming::new(fetch, what));
    let mut answers = [Vec::new(), Vec::new()];
    for (text, answer) in texts.into_iter().zip(&mut answers) {
        let received = text.and_then(|text| text.receive(end, limits.answer, answer));
        if let Err(why) = received {
            return Ok(Answer::None(why));
        }
    }
    verify(&answers[0], &answers[1]).map(Answer::Release)
}

/// Looks for a newer version, and downloads it. An error means that there was one that cannot be
/// used, and that nothing was changed.
pub fn look(
    installed: &Installed,
    fetch: &Arc<dyn Fetch>,
    verify: Verify,
    limits: &Limits,
    show: &dyn Fn(Step),
) -> Outcome<Found> {
    if Download::Manifest.url().is_none() || !installed.alone() {
        return Ok(Found::Nothing);
    }
    show(Step::Checking);
    let answer = ask(fetch, verify, limits);
    // It could look, and downloading takes longer than the starter waits.
    installed.end_trial();
    let release = match answer? {
        Answer::Release(release) => release,
        Answer::None(why) => return Ok(Found::NoAnswer(why)),
    };
    let version = release.version;
    if !installed.wants(version) {
        return Ok(Found::Nothing);
    }
    let layout = &installed.layout;
    if cut_off(layout, version) >= MAX_CUT_OFF {
        return Err(format!(
            "Installing version {version} was cut off {MAX_CUT_OFF} times, so it is left out. \
             Install it by hand with {CLIENT_SETUP_FILE}, or wait for the next version."
        ));
    }

    let _busy = held(&installed.busy);
    let ready = download(layout, fetch, &release, limits, show);
    match ready {
        // One may have been opened meanwhile.
        Ok(held) if installed.alone() => Ok(Found::Ready(Ready {
            layout: layout.clone(),
            version,
            _held: held,
        })),
        other => {
            // What stays is not used, and is deleted the next time.
            let result = other.map(|_| Found::Nothing);
            let _ = remove_download(layout);
            result
        }
    }
}

/// Saves it under a name that cannot be started, checks it, renames it, and checks what it then
/// holds open.
fn download(
    layout: &ClientLayout,
    fetch: &Arc<dyn Fetch>,
    release: &Release,
    limits: &Limits,
    show: &dyn Fn(Step),
) -> Outcome<File> {
    let (version, package) = (release.version, &release.package);
    show(Step::Downloading {
        version,
        percent: 0,
    });
    remove_download(layout)?;
    // A new folder, so nothing lies beside the program.
    fs::create_dir(layout.update_folder()).map_err(could_not_write)?;
    let exe = layout.update_exe();
    let new = new_file(&exe);
    let mut file = File::create_new(&new).map_err(could_not_write)?;
    // Takes the space now, so that a full disk is noticed before anything is downloaded.
    file.set_len(package.size).map_err(could_not_write)?;
    let what = Download::Package {
        version,
        file: package.file.clone(),
    };
    let mut counted = Counted {
        file: &mut file,
        written: 0,
        size: package.size,
        show: &|percent| show(Step::Downloading { version, percent }),
    };
    let end = Instant::now() + what.time_limit();
    Incoming::new(fetch, what)?.receive(end, limits.silence, &mut counted)?;
    let written = counted.written;
    file.set_len(written).map_err(could_not_write)?;
    file.sync_all().map_err(could_not_write)?;
    drop(file);
    let unreadable = |e| format!("The downloaded update cannot be read: {e}.");
    verify_package(package, File::open(&new).map_err(unreadable)?)?;
    replace(&new, &exe)?;
    let open = || {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(&exe)
    };
    let held = retry(open).map_err(unreadable)?;
    verify_package(package, &held)?;
    Ok(held)
}

struct Counted<'a> {
    file: &'a mut File,
    written: u64,
    size: u64,
    show: &'a dyn Fn(u8),
}

impl Write for Counted<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.file.write(bytes)?;
        let percent = |bytes: u64| (bytes * 100 / self.size.max(1)).min(100) as u8;
        let before = percent(self.written);
        self.written += count as u64;
        if percent(self.written) != before {
            (self.show)(percent(self.written));
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

const NO_ANSWER: &str = "GitHub did not answer in time.";

enum Part {
    Bytes(Vec<u8>),
    End(Outcome<()>),
}

/// A download on a thread of its own, because Windows may wait for a server much longer than the
/// user should. A thread that nobody listens to any more ends by itself.
struct Incoming {
    parts: Receiver<Part>,
    max: u64,
}

struct Sending<'a>(&'a SyncSender<Part>);

impl Write for Sending<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.0.send(Part::Bytes(bytes.to_vec())) {
            Ok(()) => Ok(bytes.len()),
            Err(_) => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Incoming {
    fn new(fetch: &Arc<dyn Fetch>, what: Download) -> Outcome<Self> {
        let (sender, parts) = sync_channel(4);
        let (fetch, max) = (fetch.clone(), what.max_bytes());
        std::thread::Builder::new()
            .spawn(move || {
                let end = fetch.fetch(&what, &mut Sending(&sender));
                // An error means that nobody waits for it.
                let _ = sender.send(Part::End(end));
            })
            .map_err(|e| format!("The download could not be started: {e}."))?;
        Ok(Self { parts, max })
    }

    fn receive(self, end: Instant, silence: Duration, out: &mut dyn Write) -> Outcome<()> {
        let mut left = self.max;
        loop {
            let rest = end.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                return Err(NO_ANSWER.into());
            }
            match self.parts.recv_timeout(silence.min(rest)) {
                Ok(Part::Bytes(bytes)) => {
                    left = left
                        .checked_sub(bytes.len() as u64)
                        .ok_or("The download is larger than allowed.")?;
                    out.write_all(&bytes).map_err(could_not_write)?;
                }
                Ok(Part::End(end)) => return end,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(NO_ANSWER.into());
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("The download stopped working.".into());
                }
            }
        }
    }
}

/// Deletes the downloaded setup program, and what is left of one.
pub fn remove_download(layout: &ClientLayout) -> Outcome<()> {
    let folder = layout.update_folder();
    if !check_folder(&folder)? {
        return Ok(());
    }
    let exe = layout.update_exe();
    remove_file_if_there(&new_file(&exe))?;
    remove_file_if_there(&exe)?;
    remove_if_empty(&folder)
}

/// What the setup program does for the client that started it: `work`, which installs, and then the
/// client is started again. That is done also if installing fails, so that the user can go on with
/// the version that is there. `tell` shows them why.
pub fn update(
    layout: &ClientLayout,
    words: &[OsString],
    work: impl FnOnce() -> Outcome<()>,
    tell: impl Fn(&str),
) -> Outcome<()> {
    let done = catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err("The setup program has an error in it.".into()));
    // Before the message, because it is not cut off any more.
    if let Err(why) = remove_file_if_there(&layout.tried_file()) {
        eprintln!("{why}");
    }
    if let Err(why) = done {
        tell(&format!("The update did not work.\n\n{why}"));
    }
    start_starter(layout, words)
}

pub fn start_starter(layout: &ClientLayout, words: &[OsString]) -> Outcome<()> {
    Command::new(layout.starter_exe())
        .args(words)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start {PRODUCT}: {e}."))
}
