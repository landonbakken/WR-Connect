//! Starting and ending the roles for real, with the rights of whoever runs the tests.
//!
//! This test program also plays the roles. A copy of it is started with their arguments, which
//! the test runner takes as the names of the tests to do: [`network`], [`agent`] or [`play_main`].
//! So no other test may have one of these words in its name. A file beside the copy says that it
//! is one.
#![cfg(windows)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::sync::mpsc;
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use windows::Win32::System::JobObjects::JOB_OBJECT_LIMIT_BREAKAWAY_OK;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, TerminateProcess};
use wr_connect_host::roles::start::{self, Agent, AgentWords, Mode};
use wr_connect_winproc::{Inherited, Process, Start, own, pipe, raw};

const SECOND: Duration = Duration::from_secs(1);
const LIMIT: Option<Duration> = Some(Duration::from_secs(20));

fn beside_exe(name: &str) -> PathBuf {
    std::env::current_exe().unwrap().with_file_name(name)
}

fn is_a_copy() -> bool {
    beside_exe("copy.txt").exists()
}

fn write_whole(name: &str, text: &str) {
    fs::write(beside_exe("new.tmp"), text).unwrap();
    fs::rename(beside_exe("new.tmp"), beside_exe(name)).unwrap();
}

/// Not a test unless started as the network role. Answers one line, then ends with its input.
#[test]
fn network() {
    if !is_a_copy() {
        return;
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    let starts = Command::new(std::env::current_exe().unwrap())
        .spawn()
        .is_ok();
    // The test runner has begun a line of its own, and would keep what `println!` prints.
    let mut output = std::io::stdout();
    writeln!(
        output,
        "\nanswer: {} id {} starts others {starts}",
        line.trim(),
        std::process::id()
    )
    .unwrap();
    std::io::stdin().read_line(&mut line).unwrap();
    exit(7)
}

/// Not a test unless started as the agent. Ends when main does.
#[test]
fn agent() {
    if !is_a_copy() {
        return;
    }
    let words: Vec<String> = std::env::args().skip(2).collect();
    let words = AgentWords::parse(&words).unwrap();
    let main = words.open_main().unwrap();
    write_whole(
        "agent.txt",
        &format!("{} {}", words.to_agent, words.to_main),
    );
    main.wait(None);
    exit(8)
}

/// Not a test unless started as main, which has both roles and never ends by itself.
#[test]
fn play_main() {
    if !is_a_copy() {
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let (_child, mut input, output) = start::network(&exe, Mode::Console).unwrap();
    writeln!(input, "hello").unwrap();
    let answer = answer(output);
    let agent = start_agent(&exe, std::process::id());
    until("the agent to look for main", || {
        beside_exe("agent.txt").exists()
    });
    let network = answer.split(' ').nth(3).unwrap();
    write_whole("ids.txt", &format!("{network} {}", agent.id()));
    sleep(60 * SECOND);
    exit(9)
}

/// A folder with a copy of this program, removed at the end.
struct Copy(PathBuf);

impl Copy {
    fn new(name: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("wr-connect-start-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::copy(std::env::current_exe().unwrap(), folder.join("copy.exe")).unwrap();
        fs::write(folder.join("copy.txt"), "").unwrap();
        Self(folder)
    }

    fn exe(&self) -> PathBuf {
        self.0.join("copy.exe")
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        // Windows may hold a program for a moment after its process has ended.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            sleep(SECOND / 10);
        }
    }
}

fn until(what: &str, mut look: impl FnMut() -> bool) {
    let end = Instant::now() + 20 * SECOND;
    while !look() {
        assert!(Instant::now() < end, "waited too long for {what}");
        sleep(SECOND / 50);
    }
}

fn answer(output: File) -> String {
    BufReader::new(output)
        .lines()
        .map(|line| line.unwrap())
        .find(|line| line.starts_with("answer: "))
        .unwrap()
}

fn start_agent(exe: &Path, main: u32) -> Agent {
    let words = AgentWords {
        to_agent: r"\\.\pipe\test.one".into(),
        to_main: r"\\.\pipe\test.two".into(),
        main,
    };
    let session = Mode::Console.session().unwrap();
    Agent::start(exe, Mode::Console, session, &words).unwrap()
}

fn process(id: &str) -> Process {
    // SAFETY: plain values; the handle is owned at once.
    unsafe { own(OpenProcess(PROCESS_SYNCHRONIZE, false, id.parse().unwrap()).unwrap()) }.into()
}

#[test]
fn piped_role_talks_both_ways_and_its_exit_is_noticed() {
    let copy = Copy::new("talk");
    let (child, mut input, output) = start::network(&copy.exe(), Mode::Console).unwrap();
    assert_eq!(child.process().wait(Some(Duration::ZERO)), None);
    writeln!(input, "hello").unwrap();
    let answer = answer(output);
    assert!(answer.starts_with("answer: hello id "), "{answer}");
    assert!(answer.ends_with(" starts others false"), "{answer}");
    drop(input);
    assert_eq!(child.process().wait(LIMIT), Some(7));
}

#[test]
fn screen_role_gets_its_words_and_its_exit_is_noticed() {
    let copy = Copy::new("words");
    let mut main = Command::new("cmd.exe")
        .args(["/c", "pause"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let running = start_agent(&copy.exe(), main.id());
    assert_eq!(running.id(), {
        // SAFETY: the handle is open.
        unsafe { windows::Win32::System::Threading::GetProcessId(raw(running.process())) }
    });
    let report = copy.0.join("agent.txt");
    until("the report", || report.exists());
    assert_eq!(
        fs::read_to_string(report).unwrap(),
        r"\\.\pipe\test.one \\.\pipe\test.two"
    );
    assert_eq!(running.process().wait(Some(Duration::ZERO)), None);
    main.kill().unwrap();
    main.wait().unwrap();
    assert_eq!(running.process().wait(LIMIT), Some(8));
}

#[test]
fn both_roles_are_gone_when_ended_or_dropped() {
    let copy = Copy::new("end");
    let own_id = std::process::id();
    for drop_it in [false, true] {
        let (child, _input, _output) = start::network(&copy.exe(), Mode::Console).unwrap();
        let running = start_agent(&copy.exe(), own_id);
        let (first, second) = (child.process().clone(), running.process().clone());
        if drop_it {
            drop(child);
            drop(running);
            assert!(first.wait(LIMIT).is_some());
            assert!(second.wait(LIMIT).is_some());
        } else {
            child.end();
            running.end();
            assert_eq!(first.wait(Some(Duration::ZERO)), Some(1));
            assert_eq!(second.wait(Some(Duration::ZERO)), Some(1));
        }
    }
}

#[test]
fn neither_role_gets_a_handle_it_was_not_given() {
    let copy = Copy::new("handles");
    // Open for inheriting, like something that another part of main is about to give away.
    let (reader, writer) = pipe(Inherited::Writer).unwrap();
    let (_child, _input, _output) = start::network(&copy.exe(), Mode::Console).unwrap();
    let _running = start_agent(&copy.exe(), std::process::id());
    drop(writer);
    // Reading ends only when nobody has the other end any more.
    let (sender, received) = mpsc::channel();
    spawn(move || sender.send(File::from(reader).read(&mut [0]).unwrap_or(0)));
    assert_eq!(received.recv_timeout(10 * SECOND), Ok(0));
}

/// Main is in a job like the one that the keeper makes, and is killed without its job.
#[test]
fn both_roles_end_when_the_program_that_started_them_is_killed() {
    let copy = Copy::new("kill");
    let (_reader, writer) = pipe(Inherited::Writer).unwrap();
    let main = wr_connect_winproc::start(&Start {
        exe: &copy.exe(),
        arguments: "play_main",
        token: None,
        input: None,
        output: &writer,
        error: None,
        limits: JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    })
    .unwrap();
    let ids = copy.0.join("ids.txt");
    until("both roles", || ids.exists());
    let ids = fs::read_to_string(ids).unwrap();
    let roles: Vec<Process> = ids.split(' ').map(process).collect();
    assert_eq!(roles.len(), 2);
    for role in &roles {
        assert_eq!(role.wait(Some(Duration::ZERO)), None);
    }
    // SAFETY: the handle is open.
    unsafe { TerminateProcess(raw(main.process()), 1) }.unwrap();
    for role in &roles {
        assert!(role.wait(LIMIT).is_some());
    }
}

#[test]
fn command_line_words_are_checked() {
    let words = |list: &[&str]| -> Vec<String> { list.iter().map(|w| w.to_string()).collect() };
    let good = AgentWords::parse(&words(&["a-1", r"\\.\pipe\b_2", "77"])).unwrap();
    assert_eq!(
        (good.to_agent.as_str(), good.to_main.as_str(), good.main),
        ("a-1", r"\\.\pipe\b_2", 77)
    );
    let long = "x".repeat(201);
    for bad in [
        &[][..],
        &["a", "b"],
        &["a", "b", "1", "c"],
        &["a", "b", "-1"],
        &["a", "b", "4294967296"],
        &["", "b", "1"],
        &["a", "", "1"],
        &["a b", "b", "1"],
        &["a", "b\"", "1"],
        &["a", "\u{e9}", "1"],
        &[&long, "b", "1"],
    ] {
        assert!(AgentWords::parse(&words(bad)).is_err(), "{bad:?}");
    }
    // Checked before anything is started, too.
    let bad = AgentWords {
        to_agent: "a\" b".into(),
        ..good
    };
    let why = Agent::start(Path::new("none.exe"), Mode::Console, 0, &bad).err();
    assert!(why.unwrap().contains("name of a pipe"));
}

#[test]
fn a_missing_program_is_explained() {
    let exe = std::env::temp_dir().join("wr-connect-no-such-program.exe");
    let why = start::network(&exe, Mode::Console).err().unwrap();
    assert!(
        why.starts_with("Failed while starting a program: "),
        "{why}"
    );
}

#[test]
fn console_mode_stays_in_its_own_session() {
    let session = Mode::Console.session();
    assert!(session.is_some());
    assert_eq!(session, Mode::Console.session());
}
