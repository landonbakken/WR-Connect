//! The real Windows clipboard. It cannot be tried on one that nobody uses: a window station of its own
//! has one too, but Windows does not let ordinary programs open that.
#![cfg(windows)]

use std::sync::Mutex;
use std::thread;

use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_TEXT, CF_UNICODETEXT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{HSTRING, PCWSTR, w};
use wr_connect_clipboard::picture::{Picture, Raw};
use wr_connect_clipboard::{Busy, Clipboard, Content, Found, SystemClipboard, copy_secret};
use wr_connect_protocol::clipboard::MAX_TEXT_LEN;

/// There is only one clipboard.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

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
        Ok((Found::TooLarge(_), _)) => "(too large)".into(),
        Ok((Found::Picture(Raw::Png(_)), _)) => "(a PNG)".into(),
        Ok((Found::Picture(Raw::Dib(dib)), _)) => format!("(a bitmap with {} bytes)", dib.len()),
        Ok((Found::Screenshot(_), _)) => "(a screenshot)".into(),
        Ok((Found::Files(paths), _)) => format!("{paths:?}"),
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
    let _one = ONE_AT_A_TIME.lock();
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

    assert!(copy_secret("secret"));
    assert_eq!(found(clipboard), "(nothing)");
    // SAFETY: it only takes a number.
    assert!(unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT.0.into()) }.is_ok());

    // Writing leaves the text for everybody, with our mark.
    let before = clipboard.number();
    let Ok(after) = clipboard.write(&Content::Text(text.into()), before) else {
        panic!("it was busy");
    };
    assert_ne!(before, after);
    assert_eq!(found(clipboard), "(ours)");
    // Somebody was faster.
    copy(&[unicode("mine")]);
    assert!(
        clipboard
            .write(&Content::Text("late".into()), after)
            .is_err()
    );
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

/// The same for pictures, and with the same warning: it replaces what is on the clipboard and does not
/// bring it back. Afterwards there is a picture, half red and half see-through. Look how it pastes
/// in the usual programs: it should be white where they know no transparency.
#[test]
#[ignore = "replaces what is on the clipboard of whoever runs it"]
fn reads_and_writes_pictures() {
    let _one = ONE_AT_A_TIME.lock();
    let clipboard = &mut SystemClipboard::new();
    let named = |name: &str| {
        // SAFETY: the name ends in zero.
        unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
    };
    let header = |length: u32, numbers: [u32; 4]| {
        let mut bytes = Vec::new();
        for number in [length, 200, 100, 1 | 32 << 16] {
            bytes.extend(number.to_le_bytes());
        }
        bytes.resize(length as usize, 0);
        if length > 40 {
            bytes[16] = 3;
            for (number, to) in numbers.iter().zip(bytes[40..].as_chunks_mut().0) {
                *to = number.to_le_bytes();
            }
        }
        bytes
    };
    // Blue, green, red and how opaque it is.
    let pixels = [[0, 0, 255, 255].repeat(100), [0; 4].repeat(100)].concat();
    let pixels = pixels.repeat(100);
    let plain = (
        u32::from(CF_DIB.0),
        [header(40, [0; 4]), pixels.clone()].concat(),
    );
    let masks = [0xFF_0000, 0xFF00, 0xFF, 0xFF00_0000];
    let clear = (u32::from(CF_DIBV5.0), [header(124, masks), pixels].concat());

    copy(std::slice::from_ref(&plain));
    assert_eq!(found(clipboard), "(a bitmap with 80040 bytes)");
    // Not the one that Windows makes from it.
    copy(std::slice::from_ref(&clear));
    assert_eq!(found(clipboard), "(a bitmap with 80124 bytes)");
    let Ok((Found::Picture(raw), _)) = clipboard.read() else {
        panic!("it was busy");
    };
    let (png, _) = raw.read().unwrap();
    let png_format = (named("PNG"), png.clone());
    copy(&[plain.clone(), png_format.clone()]);
    assert_eq!(found(clipboard), "(a PNG)");
    copy(&[plain.clone(), (png_format.0, b"no PNG".to_vec())]);
    assert_eq!(found(clipboard), "(a bitmap with 80040 bytes)");

    // A list of no files, which begins after 20 bytes.
    let files = (u32::from(CF_HDROP.0), [vec![20], vec![0; 23]].concat());
    // With text, as from a table. Without any, with files, and private.
    copy(&[plain.clone(), png_format.clone(), unicode("1\t2")]);
    assert_eq!(found(clipboard), "1\t2");
    copy(&[plain.clone(), unicode("")]);
    assert_eq!(found(clipboard), "(a bitmap with 80040 bytes)");
    copy(&[plain.clone(), files]);
    assert_eq!(found(clipboard), "(nothing)");
    let private = named("ExcludeClipboardContentFromMonitorProcessing");
    copy(&[plain, png_format.clone(), (private, vec![1])]);
    assert_eq!(found(clipboard), "(nothing)");

    let before = clipboard.number();
    let picture = Content::Picture(Picture::open(png).unwrap());
    assert!(clipboard.write(&picture, before).is_ok());
    assert_eq!(found(clipboard), "(ours)");
    let others = [CF_DIB, CF_DIBV5, CF_BITMAP].map(|format| u32::from(format.0));
    for format in others.into_iter().chain([png_format.0]) {
        // SAFETY: it only takes a number.
        let is_there = unsafe { IsClipboardFormatAvailable(format) }.is_ok();
        assert!(is_there, "{format}");
    }
}
