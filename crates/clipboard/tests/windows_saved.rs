//! Real files on the real Windows clipboard.
#![cfg(windows)]

mod common;

use std::fs;

use common::folder;
use wr_connect_clipboard::saved::Folder;
use wr_connect_clipboard::{Clipboard, Content, Found, SystemClipboard};

#[test]
#[ignore = "replaces what is on the clipboard of whoever runs it"]
fn real_files_go_on_the_real_clipboard() {
    let mut saved = Folder::new(&folder("real-saved")).start([0, 0]).unwrap();
    for name in ["one.txt", "zwei é 😀.txt"] {
        saved.add_file(name).unwrap();
    }
    saved.keep();
    let paths = saved.paths();
    let clipboard = &mut SystemClipboard::new();
    let seen = clipboard.number();
    let number = clipboard.write(&Content::Saved(saved), seen).ok().unwrap();
    assert!(matches!(clipboard.read(), Ok((Found::Ours, same)) if same == number));
    assert!(clipboard.files().ok().unwrap() == paths);
    assert!(paths.iter().all(|path| fs::read(path).is_ok()));
}
