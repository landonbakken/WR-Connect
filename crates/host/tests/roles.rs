//! Main with the real network role and user helper, a pretend session agent and a real client, all on this PC.
//!
//! A copy of this test program plays the agent, as in `start.rs`: it is started with the agent's
//! words, which the test runner takes as the names of the tests to do. So no other test may have
//! `agent` in its name.
#![cfg(windows)]

#[path = "common/processes.rs"]
mod processes;

use std::fs::{self, File};
use std::io::{self, Write};
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::{Duration, Instant};

use processes::{running, until};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::Threading::{
    OpenProcess, OpenThread, PROCESS_TERMINATE, SuspendThread, THREAD_SUSPEND_RESUME,
    TerminateProcess,
};
use wr_connect_host::key;
use wr_connect_host::link::messages::{AgentToMain, Frame, MainToAgent};
use wr_connect_host::link::pipes;
use wr_connect_host::roles::log::Log;
use wr_connect_host::roles::running::Programs;
use wr_connect_host::roles::start::{LinkWords, Mode};
use wr_connect_host::roles::watch::Home;
use wr_connect_host::roles::{leftovers, main_loop::SILENT_FOR};
use wr_connect_host::run::{Setup, run};
use wr_connect_net::{ClientEvent, Connected, Ended, NotConnected, connect};
use wr_connect_protocol::handshake::{HostKey, Request};
use wr_connect_protocol::messages::Input;
use wr_connect_update::contract::{ALIVE_EVERY, Receiver, STOP_WITHIN, ToKeeper};
use wr_connect_winproc::{own, raw};

const SECOND: Duration = Duration::from_secs(1);
const LIMIT: Duration = Duration::from_secs(20);
/// How soon a role that failed is replaced. The goal is 10 seconds, and a PC that builds and tests
/// at the same time gets some more.
const SOON: Duration = Duration::from_secs(15);
const SLACK: Duration = Duration::from_secs(3);
/// The largest frame there may be, nearly.
const LARGE: usize = 4 * 1024 * 1024 - 100;

fn beside_exe(name: &str) -> PathBuf {
    std::env::current_exe().unwrap().with_file_name(name)
}

/// Not a test unless started as the agent. Sends a frame of the size in `size.txt` for each
/// permission, and writes down what input it gets.
#[test]
fn agent() {
    if !beside_exe("copy.txt").exists() {
        return;
    }
    let mut words: Vec<String> = std::env::args().skip(2).collect();
    fs::write(beside_exe("words.txt"), words[2..].join(" ")).unwrap();
    words.truncate(2);
    let words = LinkWords::parse(&words).unwrap();
    let (to_main, mut from_main) = pipes::connect(&words.pipe, words.main).unwrap();
    let to_main = Arc::new(Mutex::new(to_main));
    let alive = to_main.clone();
    spawn(move || {
        while alive.lock().unwrap().send(&AgentToMain::Alive).is_ok() {
            sleep(SECOND / 5);
        }
    });
    let mut keyframe = true;
    while let Ok(Some(message)) = from_main.next_message() {
        match message {
            MainToAgent::Begin { .. } | MainToAgent::Keyframe => keyframe = true,
            MainToAgent::SendNext { id } => {
                let size = fs::read_to_string(beside_exe("size.txt")).unwrap();
                // Not faster than a screen.
                sleep(SECOND / 100);
                let frame = Frame {
                    id,
                    keyframe: std::mem::take(&mut keyframe),
                    captured_us: 1,
                    data: vec![id as u8; size.parse().unwrap()],
                };
                let sent = to_main.lock().unwrap().send(&AgentToMain::Frame(frame));
                if sent.is_err() {
                    break;
                }
            }
            MainToAgent::Input(input) => {
                let place = match input {
                    Input::MouseMove { x, .. } => format!("move {x}"),
                    Input::Scroll { x, .. } => format!("scroll {x}"),
                    Input::ReleaseAll => "release".into(),
                    Input::Heartbeat { .. } => continue,
                    Input::Key { .. } | Input::Button { .. } => "press".into(),
                };
                let mut file = File::options()
                    .create(true)
                    .append(true)
                    .open(beside_exe("input.txt"))
                    .unwrap();
                writeln!(file, "{place}").unwrap();
            }
            MainToAgent::Stop => break,
            MainToAgent::End | MainToAgent::Bitrate { .. } => {}
        }
    }
    exit(0)
}

fn kill(id: u32) {
    // SAFETY: the handle is owned at once.
    unsafe {
        let process = own(OpenProcess(PROCESS_TERMINATE, false, id).unwrap());
        TerminateProcess(raw(&process), 9).unwrap();
    }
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
            if entry.th32OwnerProcessID == id
                && let Ok(thread) = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID)
            {
                let thread = own(thread);
                assert_ne!(SuspendThread(raw(&thread)), u32::MAX);
            }
            next = Thread32Next(raw(&snapshot), &mut entry);
        }
    }
}

/// Main on a thread, with everything it needs in a folder of its own.
struct Test {
    folder: PathBuf,
    address: SocketAddr,
    key: HostKey,
    keeper: Option<io::PipeWriter>,
    said: mpsc::Receiver<(ToKeeper, Instant)>,
    log: Arc<Mutex<Vec<String>>>,
    main: Option<JoinHandle<io::Result<()>>>,
}

fn copy_programs(folder: &Path) {
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("copy.txt"), "").unwrap();
    fs::write(folder.join("size.txt"), "1000").unwrap();
    let host = env!("CARGO_BIN_EXE_wr-connect-host");
    fs::copy(host, folder.join("network.exe")).unwrap();
    fs::copy(host, folder.join("helper.exe")).unwrap();
    fs::copy(std::env::current_exe().unwrap(), folder.join("agent.exe")).unwrap();
}

impl Test {
    fn new(name: &str) -> Self {
        Self::with_input(name, true)
    }

    fn with_input(name: &str, input: bool) -> Self {
        let folder =
            std::env::temp_dir().join(format!("wr-connect-roles-{name}-{}", std::process::id()));
        copy_programs(&folder);
        // Free now, and hardly anybody else takes it.
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        drop(socket);
        let config = format!("{{\"port\": {}}}", address.port());
        fs::write(folder.join("host.json"), config).unwrap();
        let key = key::load_or_create(&folder, &folder, "D:P(A;;FA;;;OW)").unwrap();
        assert!(key.is_new);

        let log = Arc::new(Mutex::new(Vec::new()));
        let lines = log.clone();
        let write = move |line: &str| lines.lock().unwrap().push(line.to_owned());
        let (to_log, _) = Log::new(write).unwrap();
        let (input_of_main, keeper) = io::pipe().unwrap();
        let (output, output_of_main) = io::pipe().unwrap();
        let setup = Setup {
            programs: Programs {
                network: folder.join("network.exe"),
                agent: folder.join("agent.exe"),
                helper: folder.join("helper.exe"),
            },
            home: Home::Console {
                folder: folder.clone(),
                input,
            },
        };
        let main = spawn(move || run(Some(setup), input_of_main, output_of_main, &to_log));
        let (send, said) = mpsc::channel();
        spawn(move || {
            let mut words = Receiver::<_, ToKeeper>::new(output);
            while let Ok(Some(word)) = words.next_message() {
                let _ = send.send((word, Instant::now()));
            }
        });
        assert_eq!(said.recv_timeout(LIMIT).unwrap().0, ToKeeper::Ready);
        Self {
            folder,
            address,
            key: key.key,
            keeper: Some(keeper),
            said,
            log,
            main: Some(main),
        }
    }

    fn is_logged(&self, text: &str) -> bool {
        let log = self.log.lock().unwrap();
        log.iter().any(|line| line.contains(text))
    }

    fn until_logged(&self, text: &str) {
        until(text, LIMIT, || self.is_logged(text).then_some(()));
    }

    fn connect(&self, request: Request) -> Connected {
        self.until_logged("Clients can connect.");
        // One that was just started again may not listen yet.
        until("a connection", LIMIT, || {
            match connect(self.address, &self.key, request) {
                Ok(connected) => Some(connected),
                Err(NotConnected::Unreachable(_)) => None,
                Err(why) => panic!("{why}"),
            }
        })
    }

    fn role(&self, name: &str) -> u32 {
        let exe = self.folder.join(name);
        until(name, LIMIT, || running(&exe).first().copied())
    }

    /// Another process than `old`, which must then be gone.
    fn next_role(&self, name: &str, old: u32) -> u32 {
        let exe = self.folder.join(name);
        until(name, LIMIT, || match running(&exe)[..] {
            [new] if new != old => Some(new),
            _ => None,
        })
    }

    fn input(&self) -> String {
        fs::read_to_string(self.folder.join("input.txt")).unwrap_or_default()
    }

    /// Everything that the keeper heard until now. It must never have waited too long for it.
    fn words(&self) -> Vec<ToKeeper> {
        self.said.try_iter().map(|(word, _)| word).collect()
    }

    fn stop(&mut self) -> Duration {
        let asked = Instant::now();
        self.keeper.take().unwrap().write_all(b"STOP\n").unwrap();
        self.main.take().unwrap().join().unwrap().unwrap();
        asked.elapsed()
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        drop(self.keeper.take());
        if let Some(main) = self.main.take() {
            let _ = main.join();
        }
        for _ in 0..50 {
            if fs::remove_dir_all(&self.folder).is_ok() {
                return;
            }
            sleep(SECOND / 10);
        }
    }
}

fn frames(connected: &mut Connected, count: usize) -> Vec<u32> {
    (0..count)
        .map(|_| {
            let frame = connected.video.wait().expect("the connection ended");
            assert!(frame.data.iter().all(|byte| *byte == frame.data[0]));
            frame.info.id
        })
        .collect()
}

#[test]
fn video_goes_out_and_input_comes_in_order() {
    let mut test = Test::new("video");
    let mut client = test.connect(Request::Check);
    let ids = frames(&mut client, 50);
    assert!(ids.is_sorted(), "{ids:?}");
    assert_eq!(test.words(), [ToKeeper::Busy]);
    for x in 0..200 {
        client.client.input(Input::Scroll { x, y: 0 });
    }
    let wanted: String = (0..200).map(|x| format!("scroll {x}\n")).collect();
    until("the input", LIMIT, || {
        (test.input() == wanted).then_some(())
    });
    drop(client);
    test.until_logged("The client left: ");
    test.until_logged("The client is disconnected.");
    assert!(test.is_logged("A client connected."));
    assert_eq!(test.words(), [ToKeeper::Alive]);
    let took = test.stop();
    assert!(took < STOP_WITHIN / 2, "{took:?}");
    assert!(running(&test.folder).is_empty());
    let key = test.key.to_text();
    let log = test.log.lock().unwrap().join("\n");
    println!("{log}");
    assert!(!log.contains(&key));
}

#[test]
fn another_client_can_take_over() {
    let test = Test::new("take");
    let mut first = test.connect(Request::Check);
    frames(&mut first, 3);
    let refused = connect(test.address, &test.key, Request::Check).err();
    assert_eq!(refused, Some(NotConnected::InUse));
    let mut second = test.connect(Request::TakeOver);
    frames(&mut second, 3);
    let end = std::iter::from_fn(|| first.events.wait()).find_map(|event| match event {
        ClientEvent::Ended(why) => Some(why),
        _ => None,
    });
    assert_eq!(end, Some(Ended::TakenOver));
}

#[test]
fn a_wrong_key_is_refused_and_logged() {
    let test = Test::new("key");
    test.until_logged("Clients can connect.");
    let other = HostKey::from_random([7; 32]);
    let refused = connect(test.address, &other, Request::Check).err().unwrap();
    assert!(matches!(refused, NotConnected::Refused(_)), "{refused}");
    until("the log", LIMIT, || test.is_logged("key").then_some(()));
    assert_eq!(test.words(), []);
    // The right one still works.
    frames(&mut test.connect(Request::Check), 1);
}

#[test]
fn a_killed_role_is_started_again_and_the_keeper_hears_nothing_of_it() {
    let test = Test::new("killed");
    let mut client = test.connect(Request::Check);
    frames(&mut client, 3);

    let old = test.role("agent.exe");
    let killed = Instant::now();
    kill(old);
    // The same client goes on with the new one.
    test.next_role("agent.exe", old);
    until("input", LIMIT, || {
        client.client.input(Input::ReleaseAll);
        (!test.input().is_empty()).then_some(())
    });
    frames(&mut client, 3);
    println!("agent again after {:?}", killed.elapsed());
    assert!(killed.elapsed() < SOON);

    let old = test.role("network.exe");
    let killed = Instant::now();
    kill(old);
    test.next_role("network.exe", old);
    drop(client);
    frames(&mut test.connect(Request::Check), 3);
    println!("network again after {:?}", killed.elapsed());
    assert!(test.is_logged("It ended with code 0x9."));
    // Then the client that connects again.
    let words = test.words();
    assert_eq!(
        words[..3],
        [ToKeeper::Busy, ToKeeper::Alive, ToKeeper::Busy]
    );
}

/// The network process stops reading while the largest frame is on its way to it.
#[test]
fn a_role_that_hangs_holds_up_nothing() {
    let mut test = Test::new("hangs");
    fs::write(test.folder.join("size.txt"), LARGE.to_string()).unwrap();
    let mut client = test.connect(Request::Check);
    frames(&mut client, 2);
    let old = test.role("network.exe");
    let hung = Instant::now();
    hang(old);
    test.next_role("network.exe", old);
    let took = hung.elapsed();
    println!("network that hung was replaced after {took:?}");
    assert!(took > SILENT_FOR - 2 * SECOND && took < SOON, "{took:?}");
    drop(client);
    let mut client = test.connect(Request::Check);
    frames(&mut client, 2);

    let old = test.role("agent.exe");
    hang(old);
    test.next_role("agent.exe", old);
    // A frame that was on its way to main may be lost, but the next ones come.
    frames(&mut client, 2);

    // And with both hung, main still hears the keeper and ends both.
    hang(test.role("network.exe"));
    hang(test.role("agent.exe"));
    sleep(SECOND / 2);
    let took = test.stop();
    println!("stopped with both hung after {took:?}");
    assert!(took < STOP_WITHIN - 2 * SECOND, "{took:?}");
    assert!(running(&test.folder).is_empty());
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn DebugActiveProcess(id: u32) -> i32;
    fn DebugActiveProcessStop(id: u32) -> i32;
}

/// As a graphics driver can do it: a program that is being debugged is not gone before its debugger
/// allows it.
#[test]
fn a_role_that_cannot_be_ended_is_not_replaced_until_it_is_gone() {
    let test = Test::new("stuck");
    let old = test.role("agent.exe");
    // Its pipes are open now, for which main waits longer.
    test.until_logged("The session agent works.");
    // SAFETY: a plain number, of a process that this test has started.
    assert_ne!(unsafe { DebugActiveProcess(old) }, 0);
    test.until_logged("Windows cannot end the last one.");
    // Long enough for more tries.
    sleep(2 * SECOND);
    assert_eq!(running(&test.folder.join("agent.exe")), [old]);
    // SAFETY: as above.
    assert_ne!(unsafe { DebugActiveProcessStop(old) }, 0);
    test.next_role("agent.exe", old);
    // And the keeper noticed nothing.
    assert!(test.words().iter().all(|word| *word == ToKeeper::Alive));
}

#[test]
fn the_keeper_hears_on_time_with_roles_that_cannot_start() {
    let test = Test::new("broken");
    let network = test.role("network.exe");
    let screen = test.role("agent.exe");
    // A program that runs cannot be changed, but it can be renamed.
    for name in ["network.exe", "agent.exe"] {
        fs::rename(
            test.folder.join(name),
            test.folder.join(format!("old {name}")),
        )
        .unwrap();
        fs::write(test.folder.join(name), "not a program").unwrap();
    }
    kill(network);
    kill(screen);
    let started = Instant::now();
    let (word, at) = test.said.recv_timeout(ALIVE_EVERY + SLACK).unwrap();
    assert_eq!(word, ToKeeper::Alive);
    let next = test.said.recv_timeout(ALIVE_EVERY + SLACK).unwrap();
    let between = next.1 - at;
    assert!(between < ALIVE_EVERY + SLACK, "{between:?}");
    assert!(started.elapsed() > ALIVE_EVERY);
    test.until_logged("Failed while starting a program");
}

#[test]
fn the_keepers_end_ends_everything() {
    let mut test = Test::new("gone");
    test.role("network.exe");
    test.role("agent.exe");
    drop(test.keeper.take());
    test.main.take().unwrap().join().unwrap().unwrap();
    assert!(running(&test.folder).is_empty());
}

#[test]
fn only_console_without_input_says_so() {
    for (input, words) in [(true, ""), (false, "no-input")] {
        let test = Test::with_input(if input { "with" } else { "without" }, input);
        let file = test.folder.join("words.txt");
        let found = until("the words", LIMIT, || {
            // It may be half written.
            sleep(SECOND / 10);
            fs::read_to_string(&file).ok()
        });
        assert_eq!(found, words);
    }
}

/// The program is started without a job, as an agent that outlived its main.
#[test]
fn leftovers_of_other_versions_are_ended_and_nothing_else() {
    if Mode::Console.session() == Some(0) {
        // Without a desktop, these programs do not look like one that has it.
        return;
    }
    let folder = std::env::temp_dir().join(format!("wr-connect-left-{}", std::process::id()));
    let versions = folder.join("versions");
    let mut programs = Vec::new();
    for place in [
        versions.join("0.0.1"),
        versions.join("0.0.2"),
        folder.join("mine"),
    ] {
        fs::create_dir_all(&place).unwrap();
        let exe = place.join("wr-connect-host.exe");
        fs::copy(env!("CARGO_BIN_EXE_wr-connect-host"), &exe).unwrap();
        // The menu, which waits for an answer.
        let program = std::process::Command::new(exe)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        programs.push(program);
    }
    assert_eq!(leftovers::end_agents(&versions), 2);
    assert_eq!(leftovers::end_agents(&versions), 0);
    let mut other = programs.pop().unwrap();
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
    for mut program in programs {
        assert_eq!(program.wait().unwrap().code(), Some(1));
    }
    let _ = fs::remove_dir_all(&folder);
}
