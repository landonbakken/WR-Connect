//! The program itself: its exit codes and what it prints. SDL's dummy video driver keeps its
//! window off the screen.

use std::fs;
use std::process::{Command, Output};
use std::thread;
use std::time::Duration;

use wr_connect_net::{Host, HostEvent};
use wr_connect_protocol::handshake::HostKey;

mod common;
use common::{ANY, clip, frame, key};

fn run(words: &[&str]) -> Output {
    let program = env!("CARGO_BIN_EXE_wr-connect-client");
    let mut command = Command::new(program);
    command.args(words);
    command.env("SDL_VIDEO_DRIVER", "dummy");
    command.env("SDL_AUDIO_DRIVER", "dummy");
    command.env("SDL_RENDER_DRIVER", "software");
    // The settings and key of whoever runs the test are left alone.
    let folder = concat!(env!("CARGO_TARGET_TMPDIR"), "/program");
    command.env("LOCALAPPDATA", folder);
    command.env("XDG_CONFIG_HOME", folder);
    command.output().unwrap()
}

fn text(output: &Output) -> String {
    let (out, err) = (&output.stdout, &output.stderr);
    String::from_utf8([&out[..], err].concat()).unwrap()
}

#[test]
fn exit_codes_and_what_is_printed() {
    assert_eq!(run(&["--help"]).status.code(), Some(0));
    assert_eq!(run(&["--unknown"]).status.code(), Some(2));
    let missing = run(&["127.0.0.1", "--key", "no-such-file"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing).contains("There is no host key"));

    let name = format!("wr-connect-program-{}.key", std::process::id());
    let path = std::env::temp_dir().join(name);
    fs::write(&path, key().to_text()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let (host, mut events) = Host::listen(ANY, key()).unwrap();
    let at = host.address();
    let address = at.to_string();
    // Shows one picture, stops, and comes back with another key.
    let host = thread::spawn(move || {
        while let Some(event) = events.wait() {
            match event {
                HostEvent::Connected => host.send_frame(frame(0, true, 0, &clip()[0])),
                HostEvent::FrameSent { .. } => break,
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(500));
        drop((host, events));
        Host::listen(at, HostKey::from_random([8; 32])).unwrap()
    });
    let key_file = path.to_str().unwrap();
    // The host is newer, and this program was not installed. An older host is not tried here,
    // because the program would then ask GitHub for the newest release.
    let (newer, _events) = Host::listen_as("99.0.0".parse().unwrap(), ANY, key()).unwrap();
    let old = run(&[&newer.address().to_string(), "--key", key_file]);
    assert_eq!(old.status.code(), Some(1));
    let why = text(&old);
    assert!(why.contains("newer version 99.0.0"), "{why}");
    assert!(why.contains("does not update itself"), "{why}");
    let lost = run(&[&address, "--key", key_file, "--stats", "--view-only"]);
    let _other = host.join().unwrap();
    let left = fs::read_to_string(&path);
    fs::remove_file(&path).unwrap();
    assert!(left.unwrap() == key().to_text());

    let text = text(&lost);
    // It connected again by itself, until the host refused the key.
    assert_eq!(lost.status.code(), Some(1), "{text}");
    assert!(text.contains("Reconnecting..."), "{text}");
    assert!(text.contains("pictures a second"), "{text}");
    assert!(text.contains("The connection to the host ended."), "{text}");
    assert!(!text.contains(&address) && !text.contains(&key().to_text()[..8]));
}
