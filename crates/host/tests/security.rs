//! What happens to a folder that was there before the first install.
#![cfg(windows)]

use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use wr_connect_host::security::{is_of_administrators, make_private_folder};

/// Signed-in users keep full control, so the test can clean up. No owner, because the real one
/// needs administrator rights.
const OPEN: &str = "D:P(A;OICI;FA;;;AU)";

#[test]
fn a_folder_of_somebody_else_is_renamed_and_never_used() {
    let top = std::env::temp_dir().join(format!("wr-security-{}", std::process::id()));
    let folder = top.join("data");
    fs::create_dir(&top).unwrap();
    assert_eq!(make_private_folder(&folder, OPEN).unwrap(), None);
    fs::write(folder.join("host.key"), "planted").unwrap();
    // A second name of another file, which would be refused in a folder that is kept.
    fs::write(top.join("other"), "x").unwrap();
    fs::hard_link(top.join("other"), folder.join("host.json")).unwrap();

    if is_of_administrators(&folder).unwrap() {
        // As on GitHub's runners, where this test cannot be somebody else.
        fs::remove_file(folder.join("host.json")).unwrap();
        assert_eq!(make_private_folder(&folder, OPEN).unwrap(), None);
        assert!(folder.join("host.key").exists());
    } else {
        // Held in a way that stops the rename: an error, and nothing changes.
        let held = fs::File::options()
            .read(true)
            .share_mode(1)
            .open(folder.join("host.key"))
            .unwrap();
        let why = make_private_folder(&folder, OPEN).unwrap_err();
        assert!(why.contains("cannot be moved"), "{why}");
        assert!(folder.join("host.key").exists());
        drop(held);

        let aside = make_private_folder(&folder, OPEN).unwrap().unwrap();
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        assert_eq!(fs::read(aside.join("host.key")).unwrap(), b"planted");
        assert_eq!(fs::read(top.join("other")).unwrap(), b"x");
    }
    fs::remove_dir_all(&top).unwrap();
}
