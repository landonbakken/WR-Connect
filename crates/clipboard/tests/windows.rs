//! The real Windows clipboard. It cannot be tried on one that nobody uses: a window station of its own
//! has one too, but Windows does not let ordinary programs open that.
#![cfg(windows)]

use std::thread;

use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_TEXT, CF_UNICODETEXT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{HSTRING, PCWSTR, w};
use wr_connect_clipboard::{Busy, Clipboard, Found, SystemClipboard};
use wr_connect_protocol::clipboard::MAX_TEXT_LEN;

/// Copies as another program does.
fn copy(formats: &[(u32, Vec<u8>)]) {
    // SAFETY: the clipboard takes the memory, and the window is destroyed at the end.
    unsafe {
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .unwrap();
        OpenClipboard(Some(window)).unwrap();
        EmptyClipboard().unwrap();
        for (format, bytes) in formats {
            let memory: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).unwrap();
            let start = GlobalLock(memory).cast::<u8>();
            start.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            let _ = GlobalUnlock(memory);
            SetClipboardData(*format, Some(HANDLE(memory.0))).unwrap();
        }
        CloseClipboard().unwrap();
        DestroyWindow(window).unwrap();
    }
}

fn unicode(text: &str) -> (u32, Vec<u8>) {
    let units = text.encode_utf16().chain([0]);
    let bytes = units.flat_map(u16::to_le_bytes).collect();
    (u32::from(CF_UNICODETEXT.0), bytes)
}

fn found(clipboard: &mut SystemClipboard) -> String {
    match clipboard.read() {
        Ok((Found::Text(text), _)) => text,
        Ok((Found::TooLarge, _)) => "(too large)".into(),
        Ok((Found::Ours, _)) => "(ours)".into(),
        Ok((Found::Nothing, _)) => "(nothing)".into(),
        Err(Busy) => "(busy)".into(),
    }
}

/// Copy nothing while it runs, and copy something else afterwards, because it replaces what is there:
/// `cargo test -p wr-connect-clipboard --test windows -- --ignored`
#[test]
#[ignore = "replaces what is on the clipboard of whoever runs it"]
fn reads_and_writes() {
    let clipboard = &mut SystemClipboard::new();
    let text = "Zeile 1\r\nline 2\n𝄞";
    copy(&[unicode(text)]);
    assert_eq!(found(clipboard), text);
    copy(&[(u32::from(CF_TEXT.0), b"old\0".to_vec())]);
    assert_eq!(found(clipboard), "old");
    copy(&[unicode(&"x".repeat(MAX_TEXT_LEN))]);
    assert_eq!(found(clipboard).len(), MAX_TEXT_LEN);
    copy(&[unicode(&"x".repeat(MAX_TEXT_LEN + 1))]);
    assert_eq!(found(clipboard), "(too large)");

    // What password managers do, and the same formats when they allow it.
    let named = |name: &str, bytes: &[u8]| {
        // SAFETY: the name ends in zero.
        let format = unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) };
        (format, bytes.to_vec())
    };
    for (name, bytes, wanted) in [
        (
            "ExcludeClipboardContentFromMonitorProcessing",
            &[1][..],
            "(nothing)",
        ),
        ("Clipboard Viewer Ignore", &[1], "(nothing)"),
        ("CanIncludeInClipboardHistory", &[0; 4], "(nothing)"),
        ("CanUploadToCloudClipboard", &[0; 4], "(nothing)"),
        ("CanIncludeInClipboardHistory", &[1, 0, 0, 0], "secret"),
        ("CanUploadToCloudClipboard", &[1, 0, 0, 0], "secret"),
    ] {
        copy(&[unicode("secret"), named(name, bytes)]);
        assert_eq!(found(clipboard), wanted, "{name}");
    }

    // Writing leaves the text for everybody, with our mark.
    let before = clipboard.number();
    let Ok(after) = clipboard.write(text, before) else {
        panic!("it was busy");
    };
    assert_ne!(before, after);
    assert_eq!(found(clipboard), "(ours)");
    // Somebody was faster.
    copy(&[unicode("mine")]);
    assert!(clipboard.write("late", after).is_err());
    assert_eq!(found(clipboard), "mine");
    // Another program has it open.
    // SAFETY: it is closed below.
    unsafe { OpenClipboard(None) }.unwrap();
    let other = thread::spawn(|| found(&mut SystemClipboard::new()));
    assert_eq!(other.join().unwrap(), "(busy)");
    // SAFETY: opened above.
    unsafe { CloseClipboard() }.unwrap();
    assert_eq!(found(clipboard), "mine");
}
