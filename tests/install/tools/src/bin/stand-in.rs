//! Plays a host with a fault, or a keeper that keeps crashing. The shipped programs have no
//! switches for this. What it plays is written at the end of its own file.

use std::io;
use std::path::Path;
use std::process::{Command, Stdio, exit};
use std::sync::mpsc;
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use windows::Win32::System::Services::*;
use windows::core::{HSTRING, PWSTR};
use wr_connect_install_test::{read_note, roles};
use wr_connect_update::PRODUCT;
use wr_connect_update::contract::{ALIVE_EVERY, Receiver, ToHost, ToKeeper, send};
use wr_connect_update::layout::SERVICE_NAME;

const FOREVER: Duration = Duration::from_secs(24 * 60 * 60);

fn main() {
    let program = std::env::current_exe().and_then(std::fs::read);
    let program = program.expect("cannot read this program");
    let behaviour = read_note(&program).unwrap_or("none").to_string();
    let word = std::env::args().nth(1).unwrap_or_default();
    match (word.as_str(), behaviour.as_str()) {
        ("run", "good") => work(FOREVER, true),
        ("run", "crash-at-start") => {}
        // Ready, but gone before it counts as healthy, with the test's short times.
        ("run", "crash-soon") => work(Duration::from_secs(5), true),
        // Healthy first.
        ("run", "crash-late") => work(Duration::from_secs(30), true),
        ("run", "never-ready") => sleep(FOREVER),
        ("run", "hang") => {
            let _ = send(io::stdout(), ToKeeper::Ready);
            sleep(FOREVER);
        }
        ("run", "ignores-stop") => work(FOREVER, false),
        ("run", "leaves-child") => {
            let exe = std::env::current_exe().expect("cannot find this program");
            let mut child = Command::new(exe);
            child.arg("child").stdin(Stdio::null());
            // It keeps this program's output open, as a careless host would. Never waited for.
            std::mem::forget(child.spawn().expect("cannot start a child"));
        }
        ("run", "roles") => {
            let data = std::env::var_os("ProgramData").expect("cannot find the data folder");
            let report = Path::new(&data).join(PRODUCT).join("roles.txt");
            // A failure is in the report, or there is none, which install.ps1 notices.
            let _roles = roles::start(&report);
            work(FOREVER, true);
        }
        ("network", "roles") => roles::play_network(),
        ("agent", "roles") => roles::play_agent(),
        ("child", "leaves-child") => sleep(FOREVER),
        ("service", "crashing-keeper") => play_keeper(),
        _ => println!("This is a stand-in for the install test. It plays: {behaviour}"),
    }
    exit(3)
}

/// Reports like a real host. Returns after `time`, and exits when told to stop if it `listens`.
fn work(time: Duration, listens: bool) {
    let (stop, stopped) = mpsc::channel();
    spawn(move || {
        let _ = Receiver::<_, ToHost>::new(io::stdin()).next_message();
        if listens {
            let _ = stop.send(());
        } else {
            sleep(FOREVER);
        }
    });
    let end = Instant::now() + time;
    let _ = send(io::stdout(), ToKeeper::Ready);
    while Instant::now() < end {
        let left = end.saturating_duration_since(Instant::now());
        if stopped.recv_timeout(left.min(ALIVE_EVERY)).is_ok() {
            exit(0);
        }
        let _ = send(io::stdout(), ToKeeper::Alive);
    }
}

/// A service that starts properly and crashes a second later, every time.
fn play_keeper() {
    let mut name: Vec<u16> = SERVICE_NAME.encode_utf16().chain([0]).collect();
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    // SAFETY: the table ends with an empty entry, and it and the name outlive the call.
    let _ = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    let running = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: SERVICE_RUNNING,
        dwControlsAccepted: SERVICE_ACCEPT_STOP,
        ..Default::default()
    };
    // SAFETY: the handler is a plain function, and the structure outlives the call.
    unsafe {
        let name = HSTRING::from(SERVICE_NAME);
        if let Ok(status) = RegisterServiceCtrlHandlerW(&name, Some(ignore)) {
            let _ = SetServiceStatus(status, &running);
        }
    }
    sleep(Duration::from_secs(1));
    exit(3)
}

unsafe extern "system" fn ignore(_: u32) {}
