//! Reading the key, finding the host, and what the user is told when connecting fails.

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::thread;

use wr_connect_client::connect::{connect, explain, read_key};
use wr_connect_net::{Host, NotConnected};
use wr_connect_protocol::handshake::{HostKey, Request};

/// Any free port on this PC only.
const ANY: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

fn key() -> HostKey {
    HostKey::from_random([7; 32])
}

/// A file that is deleted at the end.
struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str, bytes: &[u8]) -> Self {
        let name = format!("wr-connect-{}-{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::write(&path, bytes).unwrap();
        #[cfg(unix)]
        set_mode(&path, 0o600);
        Self(path)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_key_file_that_others_can_read_is_refused() {
    let file = TempFile::new("open", key().to_text().as_bytes());
    for mode in [0o640, 0o604, 0o620] {
        set_mode(&file.0, mode);
        let why = problem(read_key(&file.0));
        assert!(why.contains("Run: chmod 600 '"), "{why}");
    }
    set_mode(&file.0, 0o400);
    assert!(read_key(&file.0).is_ok());
}

/// Why it failed. `Connected` has no `Debug`, and neither has the key.
fn problem<T>(result: Result<T, String>) -> String {
    result.err().expect("it worked")
}

#[test]
fn good_key_files() {
    let text = key().to_text();
    for (name, text) in [
        ("plain", text.clone()),
        (
            "lines",
            format!("\u{FEFF}{}\r\n", text.replace(' ', "\r\n")),
        ),
    ] {
        let file = TempFile::new(name, text.as_bytes());
        assert!(read_key(&file.0).unwrap().to_text() == key().to_text());
    }
}

fn refusal<T>(result: Result<T, NotConnected>) -> String {
    problem(result.map_err(|why| explain(&why)))
}

#[test]
fn a_wrong_key_and_a_host_in_use() {
    let (host, mut events) = Host::listen(ANY, key()).unwrap();
    thread::spawn(move || while events.wait().is_some() {});
    let address = [host.address()];

    let wrong = HostKey::from_random([8; 32]);
    let why = refusal(connect(&address, &wrong, Request::Check));
    let wanted = "The host says that the host key is wrong. The key file was not changed.";
    assert_eq!(why, wanted);

    let first = connect(&address, &key(), Request::Check).unwrap();
    let why = refusal(connect(&address, &key(), Request::Check));
    // No message: it names the user of this computer.
    assert!(why.ends_with("To take over, add \"--take-over\"."));
    let second = connect(&address, &key(), Request::TakeOver);
    assert!(second.is_ok());
    drop(first);
}
