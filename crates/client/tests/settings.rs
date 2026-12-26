//! The file that remembers the user's choices.

use std::fs;
use std::path::PathBuf;

use wr_connect_client::settings::{load_immersive, save_immersive};

/// A folder that is removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&folder);
        Self(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_choice_is_remembered() {
    let folder = Folder::new("settings-remembered");
    let file = folder.0.join("new").join("client.txt");
    assert!(load_immersive(&file));
    for on in [false, true, false] {
        save_immersive(&file, on).unwrap();
        assert_eq!(load_immersive(&file), on);
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), "immersive=off\n");
}

#[test]
fn a_damaged_file_means_on() {
    let folder = Folder::new("settings-damaged");
    fs::create_dir_all(&folder.0).unwrap();
    let file = folder.0.join("client.txt");
    let late = [vec![b'\n'; 5000], b"immersive=off".to_vec()].concat();
    let cases: [(&[u8], bool); 6] = [
        (b"", true),
        (b"immersive=perhaps", true),
        (b"\xff\xfe\0\0immersive", true),
        (&late, true),
        (b"other=1\r\n immersive = off \r\n", false),
        (b"\xff\nimmersive=off", false),
    ];
    for (bytes, on) in cases {
        fs::write(&file, bytes).unwrap();
        assert_eq!(load_immersive(&file), on);
    }
    // A folder in its place cannot be read or written.
    assert!(load_immersive(&folder.0));
    assert!(save_immersive(&folder.0, false).is_err());
}
