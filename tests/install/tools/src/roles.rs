//! Plays the host's three roles, started by the host's own code. Only the real keeper can start
//! this, because it needs to be SYSTEM. install.ps1 reads the report and looks at the programs.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::UdpSocket;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::JobObjects::IsProcessInJob;
use windows::core::BOOL;
use wr_connect_host::roles::start::{self, Agent, AgentWords, Mode};
use wr_connect_update::Outcome;
use wr_connect_update::source::HOST_FILE;
use wr_connect_winproc::Child;

/// The version whose real host program is installed beside this one. See install.ps1.
const REAL_HOST: &str = "0.1.1";
const LIMIT: Duration = Duration::from_secs(5);

/// What main has to keep, because the roles end without it.
pub struct Roles {
    _network: Child,
    _input: File,
    _agent: Agent,
}

/// Starts both roles and writes the report. An error is in the report too.
pub fn start(report: &Path) -> Outcome<Roles> {
    let mut lines = vec![format!("main {}", std::process::id())];
    let result = start_both(&mut lines);
    if let Err(why) = &result {
        lines.push(format!("failed: {why}"));
    }
    // Renamed, so that nobody reads half of it.
    let new = report.with_extension("new");
    fs::write(&new, lines.join("\r\n"))
        .and_then(|()| fs::rename(&new, report))
        .map_err(|e| e.to_string())?;
    result
}

fn start_both(lines: &mut Vec<String>) -> Outcome<Roles> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;

    let (network, mut network_input, output) = start::network(&exe, Mode::Installed)?;
    writeln!(network_input, "go").map_err(|e| format!("Could not write to network: {e}"))?;
    let (sender, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(output).read_line(&mut line);
        let _ = sender.send(line);
    });
    let answer = answer.recv_timeout(LIMIT).unwrap_or_default();
    lines.push(format!("network says: {}", answer.trim()));

    let end = Instant::now() + LIMIT;
    let session = loop {
        match Mode::Installed.session() {
            Some(session) => break session,
            None if Instant::now() > end => return Err("No session is on the monitor.".into()),
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    let words = AgentWords {
        to_agent: r"\\.\pipe\wr-connect-test.1".into(),
        to_main: r"\\.\pipe\wr-connect-test.2".into(),
        main: std::process::id(),
    };
    let agent = Agent::start(&exe, Mode::Installed, session, &words)?;
    let mut in_job = BOOL(1);
    let process = HANDLE(agent.process().as_raw_handle());
    // SAFETY: the handle is open; a valid out pointer. No job means any job.
    unsafe { IsProcessInJob(process, None, &mut in_job) }.map_err(|e| e.to_string())?;
    lines.push(format!(
        "agent {} session {session} in a job: {}",
        agent.id(),
        in_job.as_bool()
    ));

    // The real host loads more DLLs than this program, and some need a desktop to load at all.
    let versions = exe
        .ancestors()
        .nth(2)
        .ok_or("There is no versions folder.")?;
    let (host, input, _output) =
        start::network(&versions.join(REAL_HOST).join(HOST_FILE), Mode::Installed)?;
    drop(input);
    lines.push(match host.process().wait(Some(LIMIT)) {
        Some(code) => format!("real host as network: {code:#x}"),
        None => "real host as network: still running".into(),
    });
    Ok(Roles {
        _network: network,
        _input: network_input,
        _agent: agent,
    })
}

/// The network role: tries a UDP socket on this PC, then waits for its input to close.
pub fn play_network() {
    let _ = io::stdin().read_line(&mut String::new());
    let answer = match try_udp() {
        Ok(()) => "UDP works".into(),
        Err(why) => format!("UDP failed: {why}"),
    };
    let _ = writeln!(io::stdout(), "{answer}");
    let _ = io::stdin().read_to_end(&mut Vec::new());
}

fn try_udp() -> io::Result<()> {
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.send_to(b"hello", socket.local_addr()?)?;
    let mut buffer = [0; 16];
    let (count, _) = socket.recv_from(&mut buffer)?;
    if &buffer[..count] == b"hello" {
        Ok(())
    } else {
        Err(io::Error::other("something else arrived"))
    }
}

/// The agent role: ends when main does.
pub fn play_agent() {
    let words: Vec<String> = std::env::args().skip(2).collect();
    if let Ok(main) = AgentWords::parse(&words).and_then(|words| words.open_main()) {
        main.wait(None);
    }
}
