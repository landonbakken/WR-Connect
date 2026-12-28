//! The user helper: the process for what belongs to the signed-in user and not to the PC. It has
//! that user's ordinary rights, and exists only while somebody is signed in.
//!
//! One thread reads main's messages, one listens to what the PC plays and one takes care of the
//! clipboard. The first one does the rest and says every second that it is well. If that hangs, main
//! ends this process, and Windows does if main is gone. If only the sound or the clipboard hangs or
//! panics, everything else goes on for half a minute, and then this process ends, so that main starts
//! a new one.

mod clipboard;
pub mod loopback;
pub mod pulse;
pub mod sound;

use std::io::{Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use wr_connect_clipboard::Order;
use wr_connect_update::Outcome;

use self::pulse::{Pulse, Watch};
use crate::link::messages::{HelperToMain, MainToHelper};
use crate::link::{Receiver, Sender, pipes};
use crate::roles::start::LinkWords;

const ALIVE_EVERY: Duration = Duration::from_secs(1);
/// How much may wait for the work: with sound, 160 ms of it. More sound is thrown away, and main's
/// messages wait in the pipe.
const WAITING: usize = 16;

enum Work {
    Told(MainToHelper),
    Say(HelperToMain),
}

/// Runs the helper until main says stop or is gone. `words` are those after `user-helper` on the
/// command line.
pub fn run(words: &[String]) -> Outcome<()> {
    let words = LinkWords::parse(words)?;
    if pipes::parent()? != words.main {
        return Err("The user helper was not started by the host.".into());
    }
    let (to_main, from_main) = pipes::connect_helper(&words.pipe, words.main)?;
    serve(from_main, to_main, sound::run, clipboard::run, lock)
}

/// Locks this user's screen. If it is locked already, nothing changes.
fn lock() -> Outcome<()> {
    // SAFETY: it takes nothing and only asks Windows to lock.
    unsafe { windows::Win32::System::Shutdown::LockWorkStation() }
        .map_err(|e| format!("Could not lock the screen: {e}"))?;
    Ok(())
}

/// Where a thread puts what main should hear. For sound it never waits.
pub type Say = Box<dyn FnMut(HelperToMain) + Send>;

/// The helper with any pipes, sound, clipboard and lock. `sound` and `clipboard` are each called on their
/// own thread, get the messages about the client, and must return when there are no more. While they
/// work they beat their [`Pulse`].
pub fn serve(
    mut from_main: Receiver<impl Read + Send + 'static, MainToHelper>,
    mut to_main: Sender<impl Write, HelperToMain>,
    sound: impl FnOnce(mpsc::Receiver<MainToHelper>, Say, Pulse) + Send + 'static,
    clipboard: impl FnOnce(mpsc::Receiver<Order>, Say, Pulse) + Send + 'static,
    mut lock: impl FnMut() -> Outcome<()>,
) -> Outcome<()> {
    let (sender, work) = mpsc::sync_channel(WAITING);
    let (heard, copied) = (sender.clone(), sender.clone());
    let cannot = |e| format!("Could not start a thread: {e}.");
    thread::Builder::new()
        .spawn(move || {
            while let Ok(Some(message)) = from_main.next_message() {
                if sender.send(Work::Told(message)).is_err() {
                    return;
                }
            }
            // Main is gone, which ends the work too.
            let _ = sender.send(Work::Told(MainToHelper::Stop));
        })
        .map_err(cannot)?;
    // Main sends few of them, so it does not matter if a sound thread that hangs takes none.
    let (orders, for_sound) = mpsc::channel();
    let say: Say = Box::new(move |message| {
        let _ = heard.try_send(Work::Say(message));
    });
    let pulse = Pulse::default();
    let mut sound_watch = Watch::new(pulse.clone(), Instant::now());
    thread::Builder::new()
        .spawn(move || sound(for_sound, say, pulse))
        .map_err(cannot)?;
    // Only a few of these can wait either, because main sends one piece at a time.
    let (clips, for_clipboard) = mpsc::channel();
    let say: Say = Box::new(move |message| {
        // An error means that this process ends.
        let _ = copied.send(Work::Say(message));
    });
    let pulse = Pulse::default();
    let mut clipboard_watch = Watch::new(pulse.clone(), Instant::now());
    thread::Builder::new()
        .spawn(move || clipboard(for_clipboard, say, pulse))
        .map_err(cannot)?;
    let mut alive_at = Instant::now();
    loop {
        let now = Instant::now();
        if now >= alive_at {
            alive_at = now + ALIVE_EVERY;
            // An error means that main is gone, and nobody is left to tell.
            if to_main.send(&HelperToMain::Alive).is_err() {
                return Ok(());
            }
            for (watch, what) in [
                (&mut sound_watch, "Sound"),
                (&mut clipboard_watch, "The clipboard"),
            ] {
                if watch.is_hung(now) {
                    let why =
                        format!("{what} stopped working, so the user helper is started again.");
                    let _ = to_main.send(&HelperToMain::Problem(why.clone()));
                    return Err(why);
                }
            }
        }
        match work.recv_timeout(alive_at.saturating_duration_since(now)) {
            Ok(Work::Told(MainToHelper::Stop)) | Err(RecvTimeoutError::Disconnected) => {
                return Ok(());
            }
            Ok(Work::Told(MainToHelper::Lock)) => {
                if let Err(why) = lock()
                    && to_main.send(&HelperToMain::Problem(why)).is_err()
                {
                    return Ok(());
                }
            }
            // An error of these means that the thread has ended.
            Ok(Work::Told(MainToHelper::ClipNext { id })) => {
                let _ = clips.send(Order::Next(id));
            }
            Ok(Work::Told(MainToHelper::Clip(clip))) => {
                let _ = clips.send(Order::Heard(clip));
            }
            Ok(Work::Told(message)) => {
                let _ = match message {
                    MainToHelper::Begin { .. } => clips.send(Order::Begin),
                    MainToHelper::End => clips.send(Order::End),
                    _ => Ok(()),
                };
                let _ = orders.send(message);
            }
            Ok(Work::Say(message)) => {
                if to_main.send(&message).is_err() {
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
