//! The real pipes, jobs and processes, without administrator rights.
//!
//! This test program also plays the host and the download helper. A copy of it is started with
//! their arguments, which the test runner takes as the name of the test to do: [`run`] or
//! [`play_helper`]. A file beside the copy says how to behave.
#![cfg(windows)]

mod common;

use common::sim::{Sim, good, minutes};
use common::{Server, TestInstall, version};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio, exit};
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0,
};
use windows::Win32::Security::{
    TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
};
use windows::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use wr_connect_keeper::log::{LOG_FILE, Log};
use wr_connect_keeper::supervisor::{Event, Supervisor, World};
use wr_connect_keeper::win::child::{limited, start_host};
use wr_connect_keeper::win::fetch::{Limits, read_from};
use wr_connect_keeper::win::world::Windows;
use wr_connect_keeper::win::{folders, http};
use wr_connect_update::Outcome;
use wr_connect_update::contract::{Receiver, ToHost, ToKeeper, send};

const SECOND: Duration = Duration::from_secs(1);

fn beside_exe(name: &str) -> PathBuf {
    std::env::current_exe().unwrap().with_file_name(name)
}

fn mode() -> Option<String> {
    fs::read_to_string(beside_exe("mode.txt")).ok()
}

/// Not a test unless started as a host.
#[test]
fn run() {
    let Some(mode) = mode() else { return };
    // The test runner's own output comes first, and is ignored like any stray line.
    match mode.as_str() {
        "good" => {
            send(io::stdout(), ToKeeper::Ready).unwrap();
            send(io::stdout(), ToKeeper::Busy).unwrap();
            // Children of the keeper get only their own handles, and no console.
            let mut input = Receiver::<_, ToHost>::new(io::stdin());
            if input.next_message().unwrap() == Some(ToHost::Stop) {
                fs::write(beside_exe("stopped.txt"), "").unwrap();
            }
            exit(0)
        }
        "leaves child" | "leaves free child" => {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child.arg("play_child");
            if mode == "leaves free child" {
                child.creation_flags(CREATE_BREAKAWAY_FROM_JOB.0);
            }
            // It gets this host's output, and so keeps the pipe open.
            let child = child.stdin(Stdio::null()).spawn().unwrap();
            fs::write(beside_exe("child.tmp"), child.id().to_string()).unwrap();
            fs::rename(beside_exe("child.tmp"), beside_exe("child.txt")).unwrap();
            exit(5)
        }
        _ => panic!("unknown mode"),
    }
}

#[test]
fn play_child() {
    if mode().is_some() {
        sleep(60 * SECOND);
        exit(0)
    }
}

/// Not a test unless started as a helper.
#[test]
fn play_helper() {
    let Some(mode) = mode() else { return };
    let mut out = io::stdout();
    match mode.as_str() {
        "works" => out.write_all(b"the file").unwrap(),
        "fails" => exit(404),
        "endless" => while out.write_all(&[b'x'; 10_000]).is_ok() {},
        "stalls" => {
            write!(out, "id {}", std::process::id()).unwrap();
            out.flush().unwrap();
            sleep(60 * SECOND)
        }
        "drips" => loop {
            out.write_all(b"x").unwrap();
            out.flush().unwrap();
            sleep(SECOND / 10);
        },
        "rights" => {
            let write = fs::write(beside_exe("written.txt"), "").is_ok();
            let start = Command::new(std::env::current_exe().unwrap())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok();
            write!(out, "can write: {write}, can start: {start}").unwrap();
        }
        "https" => match http::get("https://example.com/", 100_000, &mut out) {
            Ok(()) => {}
            Err(code) => exit(code as i32),
        },
        _ => panic!("unknown mode"),
    }
    out.flush().unwrap();
    exit(0)
}

/// An install whose host is a copy of this program.
fn install(mode: &str) -> TestInstall {
    let install = TestInstall::new(&[]);
    install.add(
        "1.0.0",
        &fs::read(std::env::current_exe().unwrap()).unwrap(),
    );
    let folder = install.version_folder(version("1.0.0"));
    fs::write(folder.join("mode.txt"), mode).unwrap();
    install
}

fn world(install: &TestInstall) -> Windows {
    let log = Log::new(&install.logs_folder());
    let server = Server::default();
    server.0.lock().unwrap().down = Some("No network.".into());
    Windows::new((**install).clone(), log, Arc::new(server), common::verify)
}

/// Waits up to 20 seconds.
fn until<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + 20 * SECOND;
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < end, "waited too long for {what}");
        sleep(SECOND / 50);
    }
}

#[test]
fn whole_keeper_starts_and_stops_a_real_host() {
    let install = install("good");
    let world = world(&install);
    let stopper = world.stopper();
    let layout = (*install).clone();
    let keeper = std::thread::spawn(move || {
        Supervisor::new(world, layout).run().1.unwrap();
    });
    let log = install.logs_folder().join(LOG_FILE);
    until("a ready host", || {
        let text = fs::read_to_string(&log).ok()?;
        text.contains("Version 1.0.0 is ready.").then_some(())
    });
    let begin = Instant::now();
    stopper.stop();
    keeper.join().unwrap();
    assert!(begin.elapsed() < 5 * SECOND);
    let folder = install.version_folder(version("1.0.0"));
    // It was asked, not just ended.
    assert!(folder.join("stopped.txt").exists());
    assert_eq!(install.saved().attempts, 0);
}

fn next_end(world: &mut Windows) -> (u64, u32) {
    until("the host to end", || match world.wait(SECOND) {
        Some(Event::Ended { start, code }) => Some((start, code)),
        _ => None,
    })
}

/// A process handle, or `None` if there is no such process any more.
fn process(id: u32) -> Option<OwnedHandle> {
    // SAFETY: plain values; the handle is owned at once.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, id).ok()?;
        Some(OwnedHandle::from_raw_handle(handle.0))
    }
}

fn ended(process: &OwnedHandle, within: Duration) -> bool {
    // SAFETY: valid handle.
    let result =
        unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), within.as_millis() as u32) };
    result == WAIT_OBJECT_0
}

#[test]
fn end_of_host_is_seen_although_a_child_holds_the_pipe_and_the_child_is_ended() {
    let install = install("leaves child");
    let mut world = world(&install);
    let exe = install.host_exe(version("1.0.0"));
    world.start_host(9, &exe).unwrap();
    assert_eq!(next_end(&mut world), (9, 5));
    let id = fs::read_to_string(exe.with_file_name("child.txt")).unwrap();
    let child = process(id.parse().unwrap()).unwrap();
    assert!(!ended(&child, Duration::ZERO));
    world.end_host();
    assert!(ended(&child, 5 * SECOND));
}

#[test]
fn dropping_a_child_ends_it() {
    let install = install("good");
    // Its input stays open, or it would end by itself.
    let (child, _input, _output) = start_host(&install.host_exe(version("1.0.0"))).unwrap();
    let process = child.process().clone();
    assert_eq!(process.wait(Some(SECOND)), None);
    drop(child);
    assert!(process.wait(Some(5 * SECOND)).is_some());
}

#[test]
fn child_that_leaves_the_job_survives_for_replacing_the_keeper() {
    let install = install("leaves free child");
    let mut world = world(&install);
    let exe = install.host_exe(version("1.0.0"));
    world.start_host(1, &exe).unwrap();
    assert_eq!(next_end(&mut world), (1, 5));
    let id = fs::read_to_string(exe.with_file_name("child.txt")).unwrap();
    let child = process(id.parse().unwrap()).unwrap();
    world.end_host();
    let survived = !ended(&child, SECOND / 2);
    // SAFETY: valid handle of the process that this test started.
    let _ = unsafe { TerminateProcess(HANDLE(child.as_raw_handle()), 0) };
    assert!(ended(&child, 5 * SECOND));
    assert!(survived);
}

#[test]
fn host_gets_no_other_handles() {
    let install = install("good");
    let mut world = world(&install);
    let (mut reader, writer) = io::pipe().unwrap();
    let writer = OwnedHandle::from(writer);
    // SAFETY: valid handle.
    unsafe {
        let handle = HANDLE(writer.as_raw_handle());
        SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT).unwrap();
    }
    world
        .start_host(1, &install.host_exe(version("1.0.0")))
        .unwrap();
    drop(writer);
    // Ends at once only if the host, which still runs, did not get the other end.
    let begin = Instant::now();
    assert_eq!(reader.read(&mut [0]).unwrap(), 0);
    assert!(begin.elapsed() < 5 * SECOND);
    until("READY", || match world.wait(SECOND) {
        Some(Event::Message { start: 1, message }) => (message == ToKeeper::Ready).then_some(()),
        Some(other) => panic!("{other:?}"),
        None => None,
    });
    world.end_host();
}

/// Runs a pretend helper with this program's own rights, limited the way LocalService is.
fn help(mode: &str, limits: &Limits) -> (Outcome<()>, String) {
    let install = install(mode);
    let mut token = HANDLE::default();
    let access = TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    // SAFETY: valid out pointer; the handle is owned at once.
    let token = unsafe {
        OpenProcessToken(GetCurrentProcess(), access, &mut token).unwrap();
        OwnedHandle::from_raw_handle(token.0)
    };
    let mut out = Vec::new();
    let result = read_from(
        &install.host_exe(version("1.0.0")),
        "play_helper",
        &limited(&token).unwrap(),
        limits,
        &mut out,
    );
    assert!(
        !install
            .version_folder(version("1.0.0"))
            .join("written.txt")
            .exists()
    );
    (result, String::from_utf8(out).unwrap())
}

const LIMITS: Limits = Limits {
    bytes: 100_000,
    time: Duration::from_secs(60),
    silence: Duration::from_secs(60),
};

#[test]
fn helper_output_arrives_whole_and_its_exit_code_counts() {
    let (result, text) = help("works", &LIMITS);
    assert_eq!(result, Ok(()));
    assert!(text.ends_with("the file"), "{text}");
    let why = help("fails", &LIMITS).0.unwrap_err();
    assert!(why.contains("error 404"), "{why}");
}

#[test]
fn helper_can_neither_write_files_nor_start_programs() {
    let (result, text) = help("rights", &LIMITS);
    assert_eq!(result, Ok(()));
    assert!(
        text.ends_with("can write: false, can start: false"),
        "{text}"
    );
}

#[test]
fn endless_stalled_and_dripping_downloads_are_given_up() {
    let (result, text) = help("endless", &LIMITS);
    assert!(result.unwrap_err().contains("larger"));
    assert!(text.len() <= 100_000);

    let begin = Instant::now();
    let limits = Limits {
        silence: 3 * SECOND,
        ..LIMITS
    };
    let (result, text) = help("stalls", &limits);
    let why = result.unwrap_err();
    assert!(why.contains("stopped making progress"), "{why}");
    let id = text.rsplit("id ").next().unwrap().parse().unwrap();
    assert!(process(id).is_none_or(|helper| ended(&helper, 5 * SECOND)));
    let limits = Limits {
        time: 3 * SECOND,
        ..LIMITS
    };
    let why = help("drips", &limits).0.unwrap_err();
    assert!(why.contains("took too long"), "{why}");
    assert!(begin.elapsed() < 30 * SECOND);
}

#[test]
fn plain_http_is_refused_without_asking_the_server() {
    let code = http::get("http://127.0.0.1:1/", 1000, &mut io::sink()).unwrap_err();
    let why = http::explain(code).unwrap_err();
    assert!(why.contains("does not use HTTPS"), "{why}");
}

#[test]
#[ignore = "needs the internet; run it by hand"]
fn https_works_with_almost_no_rights() {
    let (result, text) = help("https", &LIMITS);
    assert_eq!(result, Ok(()));
    assert!(text.contains("Example Domain"), "{text}");
}

#[test]
fn folders_of_others_and_links_are_not_trusted() {
    let install = TestInstall::new(&[]);
    let missing = install.data_folder.join("missing");
    assert_eq!(folders::untrusted(&missing), Ok(None));
    let link = install.data_folder.join("link");
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([&link, &install.logs_folder()])
        .output()
        .unwrap();
    assert!(made.status.success());
    assert!(folders::untrusted(&link).unwrap().unwrap().contains("link"));
    fs::remove_dir(&link).unwrap();
    let file = install.data_folder.join("file");
    File::create(&file).unwrap();
    assert!(folders::untrusted(&file).unwrap().is_some());

    // Belongs to SYSTEM, and to TrustedInstaller.
    let layout = folders::layout().unwrap();
    let program_data = layout.data_folder.parent().unwrap();
    assert_eq!(folders::untrusted(program_data), Ok(None));
    let program_files = layout.program_folder.parent().unwrap();
    assert!(folders::untrusted(program_files).unwrap().is_some());
}

#[test]
fn data_folder_that_cannot_be_used_does_not_stop_the_keeper() {
    let install = TestInstall::new(&["1.0.0"]);
    // Neither a folder nor, while it is held open, movable.
    fs::remove_dir_all(&install.data_folder).unwrap();
    let mut held = File::options();
    held.write(true).create_new(true).share_mode(0);
    let held = held.open(&install.data_folder).unwrap();

    let places = folders::places((*install).clone());
    let spare = install.program_folder.join("data");
    assert_eq!(places.layout.data_folder, spare);
    assert_eq!(places.logs, spare.join("logs"));
    let notes = places.notes.join(" ");
    assert!(notes.contains("cannot be moved"), "{notes}");
    // Hosts run and updates arrive as usual.
    let server = Server::default();
    server.publish("1.1.0", b"new");
    let sim = Sim::new_in(places.layout.clone(), &server, |_, _| good());
    let story = sim.run_for(minutes(10));
    assert_eq!(story.starts().last().unwrap().1, "1.1.0");
    assert!(places.layout.state_file().exists());

    // The file is renamed as soon as it can be, and nothing in it is lost. Making the new folder
    // needs administrator rights, so only then is the spare one no longer used.
    drop(held);
    let places = folders::places((*install).clone());
    let notes = places.notes.join(" ");
    assert!(notes.contains("was renamed"), "{notes}");
    let repaired = places.layout.data_folder == install.data_folder;
    assert_ne!(repaired, spare.join("state.json").exists());
}

#[test]
fn other_command_lines_only_explain() {
    let keeper = |words: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_wr-connect-keeper"))
            .args(words)
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let title = wr_connect_update::title("keeper");
    assert_eq!(keeper(&["version"]), (Some(0), format!("{title}\n")));
    // "service" by hand is refused by Windows, and changes nothing.
    let others: [&[&str]; 5] = [
        &[],
        &["service"],
        &["install"],
        &["fetch", "https://example.com/"],
        &["version", "more"],
    ];
    for words in others {
        let (code, text) = keeper(words);
        assert_eq!(code, Some(1), "{words:?}");
        assert!(text.contains("nothing to do here"), "{words:?}: {text}");
    }
}
