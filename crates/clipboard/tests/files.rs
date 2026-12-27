//! Files that are copied on one computer and read on the other, without a real clipboard.

mod common;

use std::fs;

use common::{Pair, folder, large};
use wr_connect_clipboard::files::{Remote, Trouble};
use wr_connect_protocol::files::Why;

fn read(remote: &Remote, number: usize) -> Result<Vec<u8>, Trouble> {
    let mut file = remote.open(number).unwrap();
    let mut all = Vec::new();
    // Not a divisor of anything.
    let mut block = vec![0; 77_777];
    loop {
        match file.read(&mut block)? {
            0 => return Ok(all),
            count => all.extend(&block[..count]),
        }
    }
}

#[test]
fn files_and_folders_arrive() {
    let from = folder("arrive");
    fs::create_dir_all(from.join("folder/empty")).unwrap();
    fs::write(from.join("folder/large"), large()).unwrap();
    fs::write(from.join("folder/nothing"), "").unwrap();
    fs::write(from.join("small.txt"), "small").unwrap();
    let pair = Pair::new();
    let remote = pair.offer(&[from.join("small.txt"), from.join("folder")]);
    let mut found = Vec::new();
    for (number, entry) in remote.entries().iter().enumerate() {
        match entry.folder {
            true => assert!(remote.open(number).is_none()),
            false => {
                assert!(read(&remote, number).unwrap() == fs::read(from.join(&entry.path)).unwrap())
            }
        }
        found.push(entry.path.as_str());
    }
    found.sort_unstable();
    let all = [
        "folder",
        "folder/empty",
        "folder/large",
        "folder/nothing",
        "small.txt",
    ];
    assert_eq!(found, all);

    // Once something else is copied, they cannot be pasted any more.
    pair.copy(&[]);
    pair.wait(|| !pair.can_paste());
    let one = pair.offer(&[from.join("small.txt")]);
    assert!(read(&one, 0).unwrap() == b"small");
}

#[test]
fn a_file_that_changed_is_an_error() {
    let from = folder("changed");
    let paths = ["changed", "removed", "in the middle"].map(|name| from.join(name));
    for path in &paths {
        fs::write(path, large()).unwrap();
    }
    let pair = Pair::new();
    let remote = pair.offer(&paths);
    let changed = Trouble::There(Why::Changed);
    fs::write(&paths[0], "new").unwrap();
    assert_eq!(read(&remote, 0), Err(changed));
    fs::remove_file(&paths[1]).unwrap();
    assert_eq!(read(&remote, 1), Err(changed));

    let mut file = remote.open(2).unwrap();
    assert_eq!(file.read(&mut [0; 1000]), Ok(1000));
    fs::write(&paths[2], "new").unwrap();
    let rest = &mut vec![0; large().len()];
    assert_eq!(file.read(rest), Err(changed));
}

#[test]
fn a_lost_connection_ends_the_paste() {
    let from = folder("lost").join("large");
    fs::write(&from, large()).unwrap();
    let pair = Pair::new();
    let remote = pair.offer(&[from]);
    let mut file = remote.open(0).unwrap();
    assert_eq!(file.read(&mut [0; 1000]), Ok(1000));
    pair.disconnect();
    pair.wait(|| !pair.can_paste());
    let rest = &mut vec![0; large().len()];
    assert_eq!(file.read(rest), Err(Trouble::Lost));
    assert_eq!(read(&remote, 0), Err(Trouble::Lost));
}

/// It could lead to files that nobody meant to copy.
#[cfg(windows)]
#[test]
fn links_in_a_folder_are_left_out() {
    let from = folder("links");
    let (copied, secret) = (from.join("copied"), from.join("secret"));
    for folder in [&copied, &secret] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("file"), "x").unwrap();
    }
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([copied.join("link"), secret])
        .output()
        .unwrap();
    assert!(made.status.success());
    let remote = Pair::new().offer(&[copied]);
    let paths: Vec<_> = remote.entries().iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["copied", "copied/file"]);
}
