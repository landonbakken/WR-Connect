//! Starts the two kinds of child process: the host and the download helper.

use std::fs::File;
use std::os::windows::io::OwnedHandle;
use std::path::Path;
use windows::Win32::System::JobObjects::{
    JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
};
use wr_connect_update::Outcome;
use wr_connect_update::contract::HOST_RUN_ARGUMENT;
use wr_connect_winproc::{Child, Inherited, Start, explain, let_inherit, pipe, start};

/// Starts a host the way [`wr_connect_update::contract`] says. Returns it with the keeper's ends
/// of its standard input and output.
pub fn start_host(exe: &Path) -> Outcome<(Child, File, File)> {
    let (their_input, our_input) = pipe(Inherited::Reader)?;
    let (our_output, their_output) = pipe(Inherited::Writer)?;
    let nowhere = OwnedHandle::from(
        File::options()
            .write(true)
            .open("NUL")
            .map_err(|e| format!("Failed while opening NUL: {e}"))?,
    );
    let_inherit(&nowhere)?;
    let child = start(&Start {
        exe,
        arguments: HOST_RUN_ARGUMENT,
        token: None,
        input: Some(&their_input),
        output: &their_output,
        error: Some(&nowhere),
        limits: JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    })?;
    Ok((child, our_input.into(), our_output.into()))
}

/// Starts a program that can do almost nothing but write to the returned pipe, using `token`
/// (see [`limited`]). It cannot start other programs.
pub fn start_helper(exe: &Path, arguments: &str, token: &OwnedHandle) -> Outcome<(Child, File)> {
    let (our_output, their_output) = pipe(Inherited::Writer)?;
    let child = start(&Start {
        exe,
        arguments,
        token: Some(token),
        input: None,
        output: &their_output,
        error: None,
        limits: JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    })?;
    Ok((child, our_output.into()))
}

/// The LocalService account, which has no password and few rights of its own, limited further.
/// Only SYSTEM can do this.
pub fn local_service() -> Outcome<OwnedHandle> {
    let token = wr_connect_winproc::local_service()
        .map_err(explain("signing in the low-privilege download account"))?;
    limited(&token)
}

/// See [`wr_connect_winproc::limited`].
pub fn limited(token: &OwnedHandle) -> Outcome<OwnedHandle> {
    wr_connect_winproc::limited(token).map_err(explain("limiting the download account"))
}
