//! The real user helper, started as the current user. Another user, and a sign-in or sign-out, need
//! an installed host.
#![cfg(windows)]

#[path = "common/processes.rs"]
mod processes;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{sleep, spawn};
use std::time::Duration;

use processes::{running, until};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::Threading::{
    GetProcessId, OpenProcess, OpenThread, PROCESS_TERMINATE, SuspendThread, THREAD_SUSPEND_RESUME,
    TerminateProcess,
};
use windows::core::{HSTRING, PWSTR};
use wr_connect_host::link::messages::{HelperToMain, MainToHelper};
use wr_connect_host::link::pipes::{Pipe, Waiting, connect_helper};
use wr_connect_host::link::{Receiver, Sender, pair};
use wr_connect_host::roles::helper;
use wr_connect_host::roles::log::Log;
use wr_connect_host::roles::running::Programs;
use wr_connect_host::roles::start::{self, LinkWords, Mode};
use wr_connect_host::roles::watch::Home;
use wr_connect_host::run::{Setup, run};
use wr_connect_update::contract::{self, ToKeeper};
use wr_connect_winproc::{Child, own, raw};

const LIMIT: Duration = Duration::from_secs(20);
const HOST: &str = env!("CARGO_BIN_EXE_wr-connect-host");

type Link = (Sender<Pipe, MainToHelper>, Receiver<Pipe, HelperToMain>);

/// As main does it.
fn start_helper() -> (Child, Link) {
    let mode = Mode::Console;
    let session = mode.signed_in().unwrap().unwrap();
    let user = mode.user(session).unwrap().unwrap();
    let waiting = Waiting::for_user(&user).unwrap();
    let words = LinkWords {
        pipe: waiting.name().into(),
        main: std::process::id(),
    };
    let helper = start::helper(Path::new(HOST), mode, &user, &words).unwrap();
    let link = waiting.accept_helper(helper.process(), LIMIT).unwrap();
    (helper, link)
}

/// Makes every thread of a process stand still, as if it hung.
fn hang(id: u32) {
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    // SAFETY: the handles are owned at once, and the size is the real one.
    unsafe {
        let snapshot = own(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).unwrap());
        let mut next = Thread32First(raw(&snapshot), &mut entry);
        while next.is_ok() {
            if entry.th32OwnerProcessID == id {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID);
                assert_ne!(SuspendThread(raw(&own(thread.unwrap()))), u32::MAX);
            }
            next = Thread32Next(raw(&snapshot), &mut entry);
        }
    }
}

fn kill(id: u32) {
    // SAFETY: the handle is owned at once.
    unsafe {
        let process = own(OpenProcess(PROCESS_TERMINATE, false, id).unwrap());
        TerminateProcess(raw(&process), 9).unwrap();
    }
}

#[test]
fn it_says_that_it_is_alive_and_stops_when_told() {
    let (helper, (mut to, mut from)) = start_helper();
    for _ in 0..2 {
        assert!(matches!(
            from.next_message().unwrap(),
            Some(HelperToMain::Alive)
        ));
    }
    to.send(&MainToHelper::Stop).unwrap();
    assert_eq!(helper.process().wait(Some(LIMIT)), Some(0));
}

#[test]
fn it_ends_when_main_closes_its_pipes() {
    let (helper, link) = start_helper();
    drop(link);
    assert_eq!(helper.process().wait(Some(LIMIT)), Some(0));
}

/// Windows closes all of main's handles when main is killed.
#[test]
fn one_that_hangs_ends_with_the_handles_of_main() {
    let (helper, link) = start_helper();
    let process = helper.process().clone();
    // SAFETY: the handle is open.
    hang(unsafe { GetProcessId(raw(&process)) });
    drop(link);
    assert_eq!(process.wait(Some(Duration::from_millis(300))), None);
    drop(helper);
    assert!(process.wait(Some(LIMIT)).is_some());
}

#[test]
fn it_refuses_a_start_by_hand() {
    for words in [&["user-helper"][..], &["user-helper", "abc", "4"]] {
        let program = std::process::Command::new(HOST)
            .args(words)
            .output()
            .unwrap();
        assert_eq!(program.status.code(), Some(1));
        let why = String::from_utf8(program.stderr).unwrap();
        assert!(why.contains("started by the host"), "{why}");
    }
}

#[test]
fn its_work_ends_with_the_pipe() {
    let (to_helper, from_main) = pair().unwrap();
    let (to_main, mut from_helper) = pair().unwrap();
    let work = spawn(move || helper::serve(from_main, to_main, |_, _, _| {}, |_, _, _| {}));
    assert!(from_helper.next_message().unwrap().is_some());
    drop(to_helper);
    work.join().unwrap().unwrap();
}

fn permissions(pipe: &str) -> String {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let mut text = PWSTR::null();
    // SAFETY: valid names and out pointers. The little that Windows allocates is left to the end
    // of the test.
    unsafe {
        GetNamedSecurityInfoW(
            &HSTRING::from(pipe),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &mut descriptor,
        )
        .ok()
        .unwrap();
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            None,
        )
        .unwrap();
        text.to_string().unwrap()
    }
}

/// Here both are the same account, so there are two entries for it.
#[test]
fn the_user_may_use_each_pipe_in_one_direction() {
    let user = Mode::Console.user(0).unwrap().unwrap();
    let waiting = Waiting::for_user(&user).unwrap();
    for (direction, rights) in [("to", "FR"), ("from", "0x100082")] {
        let name = format!(r"\\.\pipe\wr-connect-{}-{direction}-role", waiting.name());
        let text = permissions(&name);
        let entries: Vec<_> = text
            .strip_prefix("D:P")
            .unwrap()
            .split_inclusive(')')
            .collect();
        assert_eq!(entries.len(), 2);
        let account = entries[0].strip_prefix("(A;;FA;;;").unwrap();
        assert!(
            entries[1] == format!("(A;;{rights};;;{account}"),
            "unexpected permissions"
        );
    }
}

#[test]
fn main_refuses_another_program_of_the_same_user() {
    let user = Mode::Console.user(0).unwrap().unwrap();
    let waiting = Waiting::for_user(&user).unwrap();
    // This program is quicker than the one that was started.
    let _link = connect_helper(waiting.name(), std::process::id()).unwrap();
    let (other, _other_link) = start_helper();
    let why = waiting.accept_helper(other.process(), LIMIT).err().unwrap();
    assert!(why.contains("Another program"), "{why}");
}

/// Main without a network process or an agent, which cannot start here.
#[test]
fn main_replaces_one_that_ends_or_hangs_and_the_keeper_hears_nothing_of_it() {
    let folder = std::env::temp_dir().join(format!("wr-connect-helper-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    let exe = folder.join("helper.exe");
    fs::copy(HOST, &exe).unwrap();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let written = lines.clone();
    let (log, _) = Log::new(move |line| written.lock().unwrap().push(line.to_owned())).unwrap();
    let (input, mut keeper) = io::pipe().unwrap();
    let (output, output_of_main) = io::pipe().unwrap();
    let setup = Setup {
        programs: Programs {
            network: PathBuf::from("none.exe"),
            agent: PathBuf::from("none.exe"),
            helper: exe.clone(),
        },
        home: Home::Console {
            folder: folder.clone(),
            input: false,
        },
    };
    let main = spawn(move || run(Some(setup), input, output_of_main, &log));
    let (send, said) = mpsc::channel();
    spawn(move || {
        let mut words = contract::Receiver::<_, ToKeeper>::new(output);
        while let Ok(Some(word)) = words.next_message() {
            let _ = send.send(word);
        }
    });

    let next = |old: u32| {
        until("the helper", LIMIT, || match running(&exe)[..] {
            [new] if new != old => Some(new),
            _ => None,
        })
    };
    let works = |count: usize| {
        until("the helper to work", LIMIT, || {
            let lines = lines.lock().unwrap();
            let works = lines.iter().filter(|l| *l == "The user helper works.");
            (works.count() == count).then_some(())
        });
    };
    let first = next(0);
    works(1);
    kill(first);
    let second = next(first);
    works(2);
    hang(second);
    next(second);
    works(3);
    keeper.write_all(b"STOP\n").unwrap();
    main.join().unwrap().unwrap();
    assert!(running(&folder).is_empty());
    let mut words = said.iter();
    assert_eq!(words.next(), Some(ToKeeper::Ready));
    assert!(words.all(|word| word == ToKeeper::Alive));
    println!("{}", lines.lock().unwrap().join("\n"));
    for _ in 0..50 {
        if fs::remove_dir_all(&folder).is_ok() {
            break;
        }
        sleep(Duration::from_millis(100));
    }
}
