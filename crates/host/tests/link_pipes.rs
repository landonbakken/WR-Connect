//! The session agent's named pipes, as the current user. Other processes in these tests are this
//! test program itself, doing only `as_another_process`.
#![cfg(windows)]

use std::io::ErrorKind;
use std::os::windows::io::{AsHandle, BorrowedHandle};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
};
use windows::core::{HSTRING, PWSTR};
use wr_connect_host::link::messages::{AgentToMain, Frame, MainToAgent};
use wr_connect_host::link::pipes::{Waiting, connect, parent};

const SOON: Duration = Duration::from_secs(20);
const PIPE: &str = "WR_CONNECT_TEST_PIPE";

/// A process that is ended when the test is over, even if it fails.
struct Other(Child);

impl Other {
    /// Connects to `pipe` as the agent does.
    fn start(pipe: &str) -> Self {
        let program = std::env::current_exe().unwrap();
        let child = Command::new(program)
            .args(["--exact", "as_another_process"])
            .env(PIPE, pipe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        Self(child.unwrap())
    }
}

impl AsHandle for Other {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.0.as_handle()
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn frame(id: u32, length: usize) -> AgentToMain {
    AgentToMain::Frame(Frame {
        id,
        keyframe: false,
        captured_us: 0,
        data: vec![id as u8; length],
    })
}

/// Does nothing as a test. As the other process, it answers each `SendNext` with a large frame and
/// ends on `Stop` or when main is gone.
#[test]
fn as_another_process() {
    let Ok(pipe) = std::env::var(PIPE) else {
        return;
    };
    let (mut sender, mut receiver) = connect(&pipe, parent().unwrap()).unwrap();
    while let Some(message) = receiver.next_message().unwrap() {
        match message {
            MainToAgent::SendNext { id } => sender.send(&frame(id, 1_000_000)).unwrap(),
            MainToAgent::Stop => break,
            _ => {}
        }
    }
}

/// This process, for a test that has both ends.
fn this_process() -> BorrowedHandle<'static> {
    // SAFETY: the pseudo handle for the current process, -1, is always valid.
    unsafe { BorrowedHandle::borrow_raw(-1isize as _) }
}

#[test]
fn another_process_connects_and_answers() {
    let waiting = Waiting::new().unwrap();
    let other = Other::start(waiting.name());
    let (mut sender, mut receiver) = waiting.accept(&other, SOON).unwrap();
    for id in 1..=5 {
        sender.send(&MainToAgent::SendNext { id }).unwrap();
        let Some(AgentToMain::Frame(frame)) = receiver.next_message().unwrap() else {
            panic!("not a frame");
        };
        assert_eq!(frame.id, id);
        assert!(frame.data == vec![id as u8; 1_000_000]);
    }
    sender.send(&MainToAgent::Stop).unwrap();
    assert!(receiver.next_message().unwrap().is_none());
}

#[test]
fn reading_and_writing_end_when_the_other_process_is_killed() {
    let waiting = Waiting::new().unwrap();
    let mut other = Other::start(waiting.name());
    let (mut sender, mut receiver) = waiting.accept(&other, SOON).unwrap();
    let reader = std::thread::spawn(move || receiver.next_message().unwrap().is_none());
    std::thread::sleep(Duration::from_millis(100));
    assert!(!reader.is_finished());
    other.0.kill().unwrap();
    assert!(reader.join().unwrap());
    let error = sender.send(&MainToAgent::End).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
}

#[test]
fn both_directions_work_at_the_same_time() {
    let waiting = Waiting::new().unwrap();
    let agent = connect(waiting.name(), std::process::id()).unwrap();
    let (mut to_agent, mut from_agent) = waiting.accept(this_process(), SOON).unwrap();
    let (mut to_main, mut from_main) = agent;
    std::thread::scope(|scope| {
        // Waits the whole time, which must not hold up the other direction.
        let waits = scope.spawn(move || from_main.next_message());
        scope.spawn(move || {
            for id in 0..50 {
                to_main.send(&frame(id, 100_000)).unwrap();
            }
        });
        for id in 0..50 {
            let next = from_agent.next_message().unwrap();
            assert!(matches!(next, Some(AgentToMain::Frame(frame)) if frame.id == id));
        }
        // Closed by the other side.
        assert!(from_agent.next_message().unwrap().is_none());
        assert!(!waits.is_finished());
        to_agent.send(&MainToAgent::End).unwrap();
        let last = waits.join().unwrap().unwrap();
        assert!(matches!(last, Some(MainToAgent::End)));
    });
}

#[test]
fn main_refuses_a_process_it_did_not_start() {
    let elsewhere = Waiting::new().unwrap();
    let expected = Other::start(elsewhere.name());
    let waiting = Waiting::new().unwrap();
    let _this = connect(waiting.name(), std::process::id()).unwrap();
    let error = waiting.accept(&expected, SOON).err().unwrap();
    assert!(error.contains("Another program"), "{error}");
}

#[test]
fn the_agent_refuses_a_main_that_is_not_its_parent() {
    let waiting = Waiting::new().unwrap();
    let error = connect(waiting.name(), parent().unwrap()).err().unwrap();
    assert!(error.contains("does not belong"), "{error}");
}

#[test]
fn a_pipe_can_be_opened_only_once() {
    let waiting = Waiting::new().unwrap();
    let _first = connect(waiting.name(), std::process::id()).unwrap();
    assert!(connect(waiting.name(), std::process::id()).is_err());
    assert_ne!(waiting.name(), Waiting::new().unwrap().name());
}

#[test]
fn only_this_account_may_open_the_pipes() {
    let waiting = Waiting::new().unwrap();
    for direction in ["to", "from"] {
        let name = format!(r"\\.\pipe\wr-connect-{}-{direction}-agent", waiting.name());
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let mut text = PWSTR::null();
        let parts = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        // SAFETY: valid names and out pointers. The little that Windows allocates is left to the
        // end of the test.
        let text = unsafe {
            GetNamedSecurityInfoW(
                &HSTRING::from(name),
                SE_FILE_OBJECT,
                parts,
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
                parts,
                &mut text,
                None,
            )
            .unwrap();
            text.to_string().unwrap()
        };
        // The owner is this account, and the only entry gives it full access.
        let (owner, entries) = text[2..].split_once("D:P").unwrap();
        assert!(
            entries == format!("(A;;FA;;;{owner})"),
            "unexpected permissions"
        );
    }
}

#[test]
fn main_does_not_wait_for_an_agent_for_ever() {
    let begun = Instant::now();
    let limit = Duration::from_millis(50);
    let error = Waiting::new().unwrap().accept(this_process(), limit);
    assert!(error.err().unwrap().contains("in time"));
    // Windows can end a wait one clock tick early.
    assert!(begun.elapsed() + Duration::from_millis(20) >= limit);

    // One that has ended is noticed at once.
    let mut other = Other::start("no such pipe");
    other.0.wait().unwrap();
    let begun = Instant::now();
    assert!(Waiting::new().unwrap().accept(&other, SOON).is_err());
    assert!(begun.elapsed() < SOON / 2);
}
