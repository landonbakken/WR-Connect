//! The keeper's messages through real pipes, without any roles. Only `run` is started, never another command.
#![cfg(windows)]

use std::io::{self, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use wr_connect_host::roles::log::Log;
use wr_connect_host::run::run;
use wr_connect_update::contract::{ALIVE_EVERY, Receiver, STOP_WITHIN, ToKeeper};

const SOON: Duration = Duration::from_secs(5);
const JUNK: &[u8] = b"\nstop\nSTOPP\nhello\n\xff\xfe\nSTOP STOP\n";

/// Reads on another thread, so that a silent host fails the test instead of hanging it.
fn messages(output: impl io::Read + Send + 'static) -> mpsc::Receiver<Option<ToKeeper>> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = Receiver::<_, ToKeeper>::new(output);
        loop {
            let next = reader.next_message().unwrap_or(None);
            if send.send(next).is_err() || next.is_none() {
                return;
            }
        }
    });
    receive
}

struct Served {
    input: io::PipeWriter,
    output: mpsc::Receiver<Option<ToKeeper>>,
    host: std::thread::JoinHandle<io::Result<()>>,
}

fn serve(input: io::PipeReader, output: io::PipeWriter) -> io::Result<()> {
    let (log, _) = Log::new(|_| {}).unwrap();
    run(None, input, output, &log)
}

fn served() -> Served {
    let (host_input, input) = io::pipe().unwrap();
    let (output, host_output) = io::pipe().unwrap();
    let host = std::thread::spawn(move || serve(host_input, host_output));
    Served {
        input,
        output: messages(output),
        host,
    }
}

impl Served {
    fn next(&self) -> Option<ToKeeper> {
        self.output.recv_timeout(SOON).unwrap()
    }

    /// Waits for the loop to end by itself and checks that only `ALIVE` was left.
    fn ends(self) {
        while let Some(message) = self.next() {
            assert_eq!(message, ToKeeper::Alive);
        }
        self.host.join().unwrap().unwrap();
    }
}

#[test]
fn junk_is_ignored_and_stop_ends_it() {
    let mut host = served();
    assert_eq!(host.next(), Some(ToKeeper::Ready));
    host.input.write_all(JUNK).unwrap();
    host.input.write_all(&[b'x'; 5000]).unwrap();
    host.input.write_all(b"\n").unwrap();
    let still_running = Duration::from_millis(300);
    assert!(host.output.recv_timeout(still_running).is_err());
    host.input.write_all(b"STOP\r\n").unwrap();
    host.ends();
}

#[test]
fn closed_input_ends_it() {
    let host = served();
    assert_eq!(host.next(), Some(ToKeeper::Ready));
    let Served {
        input,
        output,
        host,
    } = host;
    drop(input);
    while let Some(message) = output.recv_timeout(SOON).unwrap() {
        assert_eq!(message, ToKeeper::Alive);
    }
    host.join().unwrap().unwrap();
}

#[test]
fn a_keeper_that_stops_reading_ends_it() {
    let (host_input, _input) = io::pipe().unwrap();
    let (output, host_output) = io::pipe().unwrap();
    drop(output);
    assert!(serve(host_input, host_output).is_err());
}

fn program() -> Child {
    Command::new(env!("CARGO_BIN_EXE_wr-connect-host"))
        .args(["run", "--added-by-a-later-keeper"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn exits_cleanly(mut host: Child) {
    let asked = Instant::now();
    loop {
        if let Some(status) = host.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            return;
        }
        if asked.elapsed() > STOP_WITHIN {
            host.kill().unwrap();
            panic!("the host did not stop");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The only test that waits for a real `ALIVE`, ten seconds.
#[test]
fn the_program_reports_and_stops_when_told() {
    let mut host = program();
    let output = messages(host.stdout.take().unwrap());
    let mut input = host.stdin.take().unwrap();
    assert_eq!(output.recv_timeout(SOON).unwrap(), Some(ToKeeper::Ready));
    input.write_all(JUNK).unwrap();
    let ready = Instant::now();
    assert_eq!(
        output.recv_timeout(ALIVE_EVERY + SOON).unwrap(),
        Some(ToKeeper::Alive)
    );
    assert!(ready.elapsed() > ALIVE_EVERY - Duration::from_secs(1));
    input.write_all(b"STOP\n").unwrap();
    exits_cleanly(host);
    // Nothing else was written.
    assert_eq!(output.recv_timeout(SOON).unwrap(), None);
}

#[test]
fn the_program_stops_when_its_input_closes() {
    let mut host = program();
    let output = messages(host.stdout.take().unwrap());
    assert_eq!(output.recv_timeout(SOON).unwrap(), Some(ToKeeper::Ready));
    drop(host.stdin.take());
    exits_cleanly(host);
    assert_eq!(output.recv_timeout(SOON).unwrap(), None);
}
