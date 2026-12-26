//! Reading the key, finding the host, and what the user is told when connecting fails.

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::thread;

use wr_connect_client::connect::{connect, default_key_file, find, read_key};
use wr_connect_net::Host;
use wr_connect_protocol::handshake::HostKey;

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

#[test]
fn bad_key_files() {
    let text = key().to_text();
    let mistake = text.replacen('0', "1", 1);
    let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let files: [(&str, &[u8], &str); 5] = [
        ("empty", b"", "not complete"),
        ("short", &text.as_bytes()[..40], "not complete"),
        ("mistake", mistake.as_bytes(), "a mistake in it"),
        ("utf16", &[&[0xFF, 0xFE], &utf16[..]].concat(), "UTF-8"),
        ("long", &text.as_bytes().repeat(1000), "too long"),
    ];
    for (name, bytes, reason) in files {
        let file = TempFile::new(name, bytes);
        let why = problem(read_key(&file.0));
        assert!(why.contains(reason), "{why}");
        assert!(!why.contains(&text[..8]), "it shows the key");
        assert!(fs::read(&file.0).unwrap() == bytes);
    }
    let why = problem(read_key(Path::new("no-such-file")));
    assert!(
        why.contains("There is no host key in no-such-file."),
        "{why}"
    );
}

#[test]
fn the_usual_place_is_absolute() {
    let path = default_key_file().unwrap();
    assert!(path.is_absolute() && path.ends_with("WR-Connect/host.key"));
}

#[test]
fn finding() {
    assert_eq!(
        find("127.0.0.1", 5).unwrap(),
        ["127.0.0.1:5".parse().unwrap()]
    );
    let local = find("localhost", 5).unwrap();
    assert!(local[0].is_ipv4() && local.iter().all(|a| a.ip().is_loopback()));
    // This ending never exists.
    assert!(
        find("wr-connect.invalid", 5)
            .unwrap_err()
            .contains("No computer")
    );
}

#[test]
fn a_wrong_key_and_a_host_in_use() {
    let (host, mut events) = Host::listen(ANY, key()).unwrap();
    thread::spawn(move || while events.wait().is_some() {});
    let address = [host.address()];

    let wrong = HostKey::from_random([8; 32]);
    let why = problem(connect(&address, &wrong, false));
    let wanted = "The host says that the host key is wrong. The key file was not changed.";
    assert_eq!(why, wanted);

    let first = connect(&address, &key(), false).unwrap();
    let why = problem(connect(&address, &key(), false));
    assert!(why.contains("--take-over"), "{why}");
    let second = connect(&address, &key(), true);
    assert!(second.is_ok());
    drop(first);
}

#[test]
fn the_next_address_is_tried() {
    // Nothing answers here.
    let silent = std::net::UdpSocket::bind(ANY).unwrap();
    let silent = silent.local_addr().unwrap();
    let (host, _events) = Host::listen(ANY, key()).unwrap();
    assert!(connect(&[silent, host.address()], &key(), false).is_ok());
}
