//! What the installer and Status say about Tailscale. Without "Run unattended" it stops when
//! nobody is signed in to Windows, and an expired key takes the PC off the network.
//!
//! What Tailscale answers names accounts and computers, so nothing of it is shown or kept but a
//! date. Nothing here can fail: whatever cannot be read is said to be unknown.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::security::only_administrators_can_write;

/// The longest that one call may take.
pub const PATIENCE: Duration = Duration::from_secs(5);
/// The longest answer that is read, in bytes. A large network's is a few hundred kilobytes.
pub const LONGEST: u64 = 4 * 1024 * 1024;

const UNATTENDED: &str =
    "right-click the Tailscale icon by the clock > Preferences > Run unattended";
const EXPIRY: &str = "admin console (https://login.tailscale.com/admin/machines) > the menu at \
                      the far right of this PC > Disable Key Expiry";
const QUESTION: &str = "Turn on \"Run unattended\" now, so that Tailscale keeps running when \
                        nobody is signed in?";

#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    Missing,
    /// Its folder, which others than administrators could change, so nothing in it is run.
    Unsafe(PathBuf),
    Unknown,
    Program(PathBuf),
}

/// Looks only where Tailscale's installer puts it, never on PATH or in the current folder.
/// `program_files` is what Windows says, not what an environment variable does.
pub fn find(program_files: &Path) -> Found {
    let folder = program_files.join("Tailscale");
    let program = folder.join("tailscale.exe");
    if !program.is_absolute() {
        return Found::Unknown;
    }
    match program.try_exists() {
        Ok(false) => Found::Missing,
        Err(_) => Found::Unknown,
        Ok(true) => {
            if only_administrators_can_write(&folder) && only_administrators_can_write(&program) {
                Found::Program(program)
            } else {
                Found::Unsafe(folder)
            }
        }
    }
}

/// Tells how Tailscale is set up, a line or two at a time. `agree` asks the person, and is `None`
/// if nothing may be changed or there is nobody to answer.
pub fn check(
    found: &Found,
    tell: &mut dyn FnMut(&str),
    agree: Option<&mut dyn FnMut(&str) -> bool>,
    now: SystemTime,
    patience: Duration,
) {
    let program = match found {
        Found::Program(program) => program,
        Found::Missing => {
            tell("Tailscale: NOT installed. Get it from https://tailscale.com/download, sign in,");
            tell("then run \"Status\" again.");
            return;
        }
        Found::Unsafe(folder) => {
            tell("Tailscale: not checked, because others than administrators may be able to");
            tell(&format!("change its program in {}.", folder.display()));
            return check_by_hand(tell);
        }
        Found::Unknown => {
            tell("Tailscale: could not be checked.");
            return check_by_hand(tell);
        }
    };
    let Some(status) = ask(program, &["status", "--json"], patience)
        .and_then(|text| object(&text))
        .filter(|status| status["BackendState"].is_string())
    else {
        tell("Tailscale: installed, but it gave no answer that can be read. Is it running?");
        return check_by_hand(tell);
    };
    let state = status["BackendState"].as_str().unwrap_or_default();
    tell(match state {
        "Running" => "Tailscale: installed, running and signed in.",
        "Stopped" => {
            "Tailscale: installed, but DISCONNECTED. Right-click its icon by the clock > Connect."
        }
        "NeedsLogin" => {
            "Tailscale: installed, but NOT signed in. Sign in from its icon by the clock."
        }
        "NeedsMachineAuth" => {
            "Tailscale: signed in, but this PC still needs approval in the admin console."
        }
        "NoState" | "Starting" => "Tailscale: still starting. Run \"Status\" again in a minute.",
        _ => "Tailscale: installed, but its state is not one that is known here.",
    });
    match unattended(program, patience) {
        Some(true) => tell("  Run unattended: on."),
        Some(false) => {
            tell("  Run unattended: OFF. Tailscale stops when nobody is signed in to Windows.");
            let may_offer = matches!(state, "Running" | "Stopped");
            if may_offer && agree.is_some_and(|agree| agree(QUESTION)) {
                // Its answer is not trusted: the setting is read again.
                let _ = ask(program, &["set", "--unattended=true"], patience);
                if unattended(program, patience) == Some(true) {
                    tell("  Run unattended: on now.");
                } else {
                    tell(&format!("  It could not be turned on here: {UNATTENDED}."));
                }
            } else {
                tell(&format!("  Turn it on: {UNATTENDED}."));
            }
        }
        None => tell(&format!(
            "  Run unattended: could not be checked: {UNATTENDED}."
        )),
    }
    key_expiry(&status, state, tell, now);
}

fn check_by_hand(tell: &mut dyn FnMut(&str)) {
    tell(&format!("  Check that it is on: {UNATTENDED}."));
    tell(&format!("  Check that the key does not expire: {EXPIRY}."));
}

fn key_expiry(status: &Value, state: &str, tell: &mut dyn FnMut(&str), now: SystemTime) {
    let me = &status["Self"];
    let given = &me["KeyExpiry"];
    let date = given.as_str().and_then(date);
    let today = now.duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs()) / 86_400;
    let left = date.map(|(_, day)| day - today as i64);
    if me["Expired"].as_bool() == Some(true) || left.is_some_and(|days| days < 0) {
        tell("  Key expiry: this PC's key HAS EXPIRED. Sign in again, then turn expiry off:");
        tell(&format!("  {EXPIRY}."));
    } else if let (Some((date, _)), Some(days)) = (date, left) {
        tell(&format!(
            "  Key expiry: this PC's key expires on {date} (in {days} days). Then it drops off \
             the network."
        ));
        tell(&format!("  Turn expiry off: {EXPIRY}."));
    } else if state == "Running" && me.is_object() && given.is_null() {
        tell("  Key expiry: off (Tailscale gives no expiry date).");
    } else {
        tell(&format!("  Key expiry: could not be checked: {EXPIRY}."));
    }
}

/// The date at the start of a time such as `2027-06-25T12:00:00Z`, and its day since 1970.
fn date(time: &str) -> Option<(&str, i64)> {
    let date = time.get(..10)?;
    let shaped = date.bytes().enumerate().all(|(at, byte)| match at {
        4 | 7 => byte == b'-',
        _ => byte.is_ascii_digit(),
    });
    if !shaped || time.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let number = |from, to| date[from..to].parse::<i64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    // A year before 1970 stands for no time at all.
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days from the civil calendar, with years that begin in March.
    let year = if month <= 2 { year - 1 } else { year };
    let in_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = year * 365 + year / 4 - year / 100 + year / 400 + in_year;
    Some((date, days - 719_468))
}

/// Whether "Run unattended" is on. Its preference is left out when it is off.
fn unattended(program: &Path, patience: Duration) -> Option<bool> {
    let prefs = object(&ask(program, &["debug", "prefs"], patience)?)?;
    // Only an answer that looks like the preferences says anything by leaving one out.
    prefs["WantRunning"].as_bool()?;
    match &prefs["ForceDaemon"] {
        Value::Null => Some(false),
        on => on.as_bool(),
    }
}

fn object(text: &[u8]) -> Option<Value> {
    serde_json::from_slice(text).ok().filter(Value::is_object)
}

/// What the program printed, if it ended well, in time and without saying too much.
fn ask(program: &Path, words: &[&str], patience: Duration) -> Option<Vec<u8>> {
    let until = Instant::now() + patience;
    let mut command = Command::new(program);
    command
        .args(words)
        .current_dir(program.parent()?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);
    let mut child = command.spawn().ok()?;
    let answer = child.stdout.take()?;
    let (tell, told) = mpsc::channel();
    // Read on another thread, so that a program that hangs can be stopped.
    thread::spawn(move || {
        let mut text = Vec::new();
        let read = answer.take(LONGEST + 1).read_to_end(&mut text);
        let _ = tell.send(read.map(|_| text));
    });
    let text = told
        .recv_timeout(patience)
        .ok()
        .and_then(Result::ok)
        .filter(|text| text.len() as u64 <= LONGEST);
    let mut ended = None;
    while text.is_some() && ended.is_none() && Instant::now() < until {
        ended = child.try_wait().ok()?;
        thread::sleep(Duration::from_millis(10));
    }
    if ended.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    text.filter(|_| ended.is_some_and(|status| status.success()))
}
