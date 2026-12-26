//! The whole host in a terminal, with the real agent. Nothing here presses a key or moves the
//! mouse, and no picture is kept or shown: the frames are only counted.
//!
//! Not in `roles.rs`, because it moves this program to the console of the host.
#![cfg(windows)]

#[path = "common/processes.rs"]
mod processes;

use std::fs;
use std::io::Read;
use std::net::UdpSocket;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::{Duration, Instant};

use processes::{running, until};
use windows::Win32::System::Console::{
    AttachConsole, CTRL_BREAK_EVENT, FreeConsole, GenerateConsoleCtrlEvent,
};
use windows::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
use wr_connect_host::key;
use wr_connect_net::{ClientEvent, Connected, connect};
use wr_connect_protocol::handshake::{HostKey, Request};
use wr_connect_protocol::messages::Cursor;

const LIMIT: Duration = Duration::from_secs(20);

struct Host {
    folder: PathBuf,
    port: u16,
    program: Child,
    output: Option<JoinHandle<String>>,
}

impl Host {
    fn start(name: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("wr-connect-console-{name}-{}", std::process::id()));
        let data = folder.join("new").join("data");
        fs::create_dir_all(&data).unwrap();
        let exe = folder.join("wr-connect-host.exe");
        fs::copy(env!("CARGO_BIN_EXE_wr-connect-host"), &exe).unwrap();
        let port = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        fs::write(data.join("host.json"), format!("{{\"port\": {port}}}")).unwrap();
        let mut program = Command::new(exe)
            .arg("console")
            .arg(&data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            // A console of its own that nobody sees, where it is the only group.
            .creation_flags((CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW).0)
            .spawn()
            .unwrap();
        let mut output = program.stdout.take().unwrap();
        let output = spawn(move || {
            let mut text = String::new();
            let _ = output.read_to_string(&mut text);
            text
        });
        Self {
            folder,
            port,
            program,
            output: Some(output),
        }
    }

    fn key(&self) -> HostKey {
        let data = self.folder.join("new").join("data");
        until("the key", LIMIT, || {
            data.join(key::KEY_FILE).exists().then_some(())
        });
        let found = key::load_or_create(&data, &data, "D:P(A;;FA;;;OW)").unwrap();
        assert!(!found.is_new);
        found.key
    }

    /// Presses Ctrl+Break in its console, and returns how long it then took and what it printed.
    fn stop(mut self) -> (Duration, String) {
        // SAFETY: plain values. Every process of the console gets the event, but this one is not
        // in the group.
        unsafe {
            let _ = FreeConsole();
            AttachConsole(self.program.id()).unwrap();
            GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, self.program.id()).unwrap();
        }
        let asked = Instant::now();
        let status = until("the end", LIMIT, || self.program.try_wait().unwrap());
        let took = asked.elapsed();
        assert!(status.success(), "{status}");
        assert!(running(&self.folder).is_empty());
        (took, self.output.take().unwrap().join().unwrap())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
        for _ in 0..50 {
            if fs::remove_dir_all(&self.folder).is_ok() {
                return;
            }
            sleep(Duration::from_millis(100));
        }
    }
}

#[test]
fn starts_all_four_and_ctrl_break_ends_them() {
    let host = Host::start("four");
    let key = host.key();
    until("four processes", LIMIT, || {
        (running(&host.folder).len() == 4).then_some(())
    });
    sleep(Duration::from_secs(1));
    let (took, text) = host.stop();
    println!("{text}\nended after {took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(text.contains("keyboard and mouse do nothing"));
    assert!(text.contains("The session agent works."));
    assert!(text.contains("The user helper works."));
    assert!(!text.contains(&key.to_text()));
}

/// Needs a monitor. Move something on the screen to get more than a few frames. Run it alone:
/// `cargo test -p wr-connect-host --test console -- --ignored --nocapture`
#[test]
#[ignore = "needs a monitor and a graphics card"]
fn real_video_cursor_and_sound_for_each_client() {
    let host = Host::start("real");
    let key = host.key();
    let address = ([127, 0, 0, 1], host.port).into();
    // The second one gets everything again, though nothing changed for the host.
    for seconds in [10, 3] {
        let began = Instant::now();
        let Connected {
            client,
            mut video,
            mut sound,
            mut events,
        } = until("a connection", LIMIT, || {
            connect(address, &key, Request::Check).ok()
        });
        let connected = began.elapsed();
        let frames = spawn(move || {
            let mut frames = Vec::new();
            while let Some(frame) = video.wait() {
                frames.push((began.elapsed(), frame.info.keyframe, frame.data.len()));
            }
            frames
        });
        let sound = spawn(move || {
            let (mut sounds, mut silences) = (0, 0);
            while let Some(packet) = sound.wait() {
                match packet.data {
                    Some(_) => sounds += 1,
                    None => silences += 1,
                }
            }
            (sounds, silences)
        });
        let cursor = spawn(move || {
            let (mut shapes, mut places) = (0, 0);
            while let Some(event) = events.wait() {
                match event {
                    ClientEvent::Cursor(Cursor::Shape(_)) => shapes += 1,
                    ClientEvent::Cursor(Cursor::Place(_)) => places += 1,
                    _ => {}
                }
            }
            (shapes, places)
        });
        sleep(Duration::from_secs(seconds));
        drop(client);
        let (frames, (shapes, places)) = (frames.join().unwrap(), cursor.join().unwrap());
        let bytes: usize = frames.iter().map(|(_, _, bytes)| bytes).sum();
        let first = frames.first().expect("no frame came");
        println!(
            "connected after {connected:?}, first frame after {:?}, {} frames, {bytes} bytes, \
             {shapes} cursor shapes, {places} places",
            first.0,
            frames.len()
        );
        assert!(first.1, "the first must be a keyframe");
        assert!(places > 0, "the cursor did not come");
        let (sounds, silences) = sound.join().unwrap();
        println!("{sounds} packets of sound, {silences} of silence");
        assert!(sounds + silences > 0, "no word about the sound came");
    }
    let (_, text) = host.stop();
    println!("{text}");
}
