//! The keeper's side of a download: starts the helper and reads what it writes. The helper is
//! not trusted. It can only cause a failed download, or bytes that fail the signature check.

use super::child::{local_service, start_helper};
use super::http;
use crate::update::{Download, Fetch, could_not_write};
use std::io::{Read, Write};
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};
use wr_connect_update::Outcome;

/// Longest time without a single byte. Longer than the helper's own timeouts together, so that
/// the helper normally gets to say what is wrong.
const MAX_SILENCE: Duration = Duration::from_secs(100);

/// Downloads through this same program in its helper mode, as LocalService.
pub struct Helper {
    pub exe: PathBuf,
}

impl Fetch for Helper {
    fn fetch(&self, what: &Download, out: &mut dyn Write) -> Outcome<()> {
        let token = local_service()?;
        let limits = Limits {
            bytes: what.max_bytes(),
            time: what.time_limit(),
            silence: MAX_SILENCE,
        };
        read_from(&self.exe, &what.to_words(), &token, &limits, out)
    }
}

pub struct Limits {
    pub bytes: u64,
    pub time: Duration,
    pub silence: Duration,
}

/// Runs a helper program and copies its output to `out`. The helper is always gone afterwards.
pub fn read_from(
    exe: &Path,
    arguments: &str,
    token: &OwnedHandle,
    limits: &Limits,
    out: &mut dyn Write,
) -> Outcome<()> {
    let end = Instant::now() + limits.time;
    let (child, mut pipe) = start_helper(exe, arguments, token)?;
    // Read on a thread of its own, because reading a pipe cannot be given a time limit. The
    // thread ends when the helper does, or when nobody receives any more.
    let (sender, received) = sync_channel(4);
    std::thread::Builder::new()
        .spawn(move || {
            loop {
                let mut part = vec![0; 64 * 1024];
                let count = pipe.read(&mut part).unwrap_or(0);
                part.truncate(count);
                if count == 0 || sender.send(part).is_err() {
                    return;
                }
            }
        })
        .map_err(|e| format!("The download could not be started: {e}."))?;

    let mut left = limits.bytes;
    loop {
        let time = end
            .saturating_duration_since(Instant::now())
            .min(limits.silence);
        let next = received.recv_timeout(time);
        if Instant::now() >= end {
            return Err("The download took too long.".into());
        }
        match next {
            Ok(part) => {
                left = left
                    .checked_sub(part.len() as u64)
                    .ok_or("The download is larger than allowed.")?;
                out.write_all(&part).map_err(could_not_write)?;
            }
            Err(RecvTimeoutError::Timeout) => {
                return Err("The download stopped making progress.".into());
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    match child.process().wait(Some(Duration::from_secs(10))) {
        Some(code) => http::explain(code),
        None => Err("The download helper did not finish.".into()),
    }
}
