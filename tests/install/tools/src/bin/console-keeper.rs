//! The real supervisor of the keeper in ordinary folders, without a service or any special
//! rights. Only `selftest.ps1` uses it, to try the test's scripts on any PC.
//!
//! ```text
//! console-keeper <program folder> <data folder>
//! ```
//! It starts itself again and again, as Windows does with a service that fails, until the file
//! `stop` appears in the program folder. The PC does not trust the test server's certificate,
//! so curl downloads, without checking it. The service uses WinHTTP, which does check.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::sync::Arc;
use std::thread::{sleep, spawn};
use std::time::Duration;
use wr_connect_keeper::log::Log;
use wr_connect_keeper::supervisor::Supervisor;
use wr_connect_keeper::update::{self, Download, Fetch};
use wr_connect_keeper::win::http;
use wr_connect_keeper::win::world::Windows;
use wr_connect_update::layout::Layout;
use wr_connect_update::{Outcome, title};

struct Curl;

impl Fetch for Curl {
    fn fetch(&self, what: &Download, out: &mut dyn Write) -> Outcome<()> {
        let url = what.url().ok_or("Updates are turned off.")?;
        let mut command = Command::new("curl.exe");
        command.args(["-q", "--silent", "--insecure", "--fail", "--location"]);
        command.args(["--proto", "=https", "--proto-redir", "=https"]);
        command.args(["--speed-limit", "1", "--speed-time", "10"]);
        command.args(["--max-filesize", &what.max_bytes().to_string(), &url]);
        let result = command.output().map_err(|e| e.to_string())?;
        out.write_all(&result.stdout).map_err(|e| e.to_string())?;
        // The same reasons as the real helper gives.
        http::explain(match result.status.code() {
            Some(0) => 0,
            Some(1) => 12156,
            Some(7) => 12029,
            Some(18 | 56) => 12030,
            Some(22) => 404,
            Some(28) => 12002,
            Some(63) => 1,
            _ => 4,
        })
    }
}

fn main() {
    let words: Vec<PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    let (program, data, inner) = match &words[..] {
        [program, data] => (program, data, false),
        [program, data, _] => (program, data, true),
        _ => panic!("give the program folder and the data folder"),
    };
    if inner {
        keep(program, data);
    }
    while !program.join("stop").exists() {
        let own = std::env::current_exe().expect("cannot find this program");
        let _ = Command::new(own)
            .args([program, data])
            .arg("inner")
            .status();
        sleep(Duration::from_secs(1));
    }
}

fn keep(program: &Path, data: &Path) -> ! {
    let layout = Layout {
        program_folder: program.into(),
        data_folder: data.into(),
    };
    let log = Log::new(&layout.logs_folder());
    log.write(&format!("{} started.", title("keeper")));
    let world = Windows::new(layout.clone(), log, Arc::new(Curl), update::verified);
    let stopper = world.stopper();
    let stop = program.join("stop");
    spawn(move || {
        while !stop.exists() {
            sleep(Duration::from_millis(100));
        }
        stopper.stop();
    });
    let result = Supervisor::new(world, layout).run().1;
    exit(result.is_err().into())
}
