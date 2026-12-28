//! Starts and ends the program on Windows.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE};
use windows::Win32::System::JobObjects::JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
use wr_connect_winproc::{Child, Inherited, Start, pipe, start_hidden};

use super::Why;

/// It ends at once when nobody can talk to it any more.
const ENDS: Duration = Duration::from_millis(500);

/// It has no window, starts no other program, and ends with this one, also if this one crashes.
pub struct Program {
    child: Option<Child>,
    input: Option<File>,
    /// Two of them with the same folder would be the same computer to Tailscale.
    _alone: File,
}

impl Program {
    /// Also gives what it says.
    pub fn start(program: &Path, folder: &Path) -> Result<(Self, File), Why> {
        if !program.is_absolute() || !program.is_file() {
            return Err(Why::Missing);
        }
        // The program makes the folder itself, but not the one that it is in.
        let above = folder.parent().ok_or(Why::Broken)?;
        fs::create_dir_all(above).map_err(|_| Why::Broken)?;
        // Windows deletes it when it is closed, also after a crash.
        let alone = File::options()
            .access_mode(GENERIC_WRITE.0 | DELETE.0)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
            .open(folder.with_extension("lock"))
            .map_err(|_| Why::Open)?;
        let started = || {
            let (input, to_input) = pipe(Inherited::Reader)?;
            let (from_output, output) = pipe(Inherited::Writer)?;
            let child = start_hidden(&Start {
                exe: program,
                arguments: "",
                token: None,
                input: Some(&input),
                output: &output,
                error: None,
                limits: JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            })?;
            Ok((child, to_input, from_output))
        };
        let (child, input, output) = started().map_err(|why: String| {
            eprintln!("{why}");
            Why::Broken
        })?;
        let program = Self {
            child: Some(child),
            input: Some(input.into()),
            _alone: alone,
        };
        Ok((program, output.into()))
    }

    pub fn say(&mut self, line: &[u8]) -> io::Result<()> {
        match &mut self.input {
            Some(input) => input.write_all(line),
            None => Ok(()),
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.input = None;
        if let Some(child) = self.child.take() {
            child.process().wait(Some(ENDS));
            child.end();
        }
    }
}
