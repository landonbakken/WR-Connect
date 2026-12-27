//! Offers of files, whose names come from another computer, and the messages that carry the files.

use wr_connect_protocol::clipboard::{Clip, MAX_PIECE_LEN};
use wr_connect_protocol::files::*;
use wr_connect_protocol::framing::{Error, decode, encode};

fn entry(path: &str, folder: bool) -> Entry {
    Entry {
        path: path.into(),
        folder,
        size: 0,
        modified_ms: Some(1),
    }
}

fn check(entries: Vec<Entry>) -> Result<Vec<u8>, Error> {
    encode(&Offer { id: 1, entries })
}

#[test]
fn ordinary_files_and_folders_are_offered() {
    let entries = || {
        vec![
            entry("a.txt", false),
            entry("Fotos ä 𝄞", true),
            entry("Fotos ä 𝄞/.hidden", false),
            entry("Fotos ä 𝄞/console.log", false),
            entry("COM10", false),
        ]
    };
    let bytes = check(entries()).unwrap();
    let offer: Offer = decode(&bytes[4..]).unwrap();
    assert!(offer.id == 1 && offer.entries == entries());
    for length in 0..bytes.len() - 4 {
        assert!(decode::<Offer>(&bytes[4..4 + length]).is_err());
    }
}

#[test]
fn names_that_are_unsafe_are_refused() {
    for path in [
        "",
        ".",
        "..",
        "/a",
        "a/",
        "a//b",
        "a/../b",
        "../a",
        r"..\a",
        r"C:\a",
        "C:a",
        "a:stream",
        r"\\server\a",
        "nul",
        "CON.txt",
        "com1",
        "LPT¹",
        "aux .x",
        "CONIN$",
        "a.",
        "a ",
        "a\n",
        "a\0",
        "a?",
        "a/NUL",
    ] {
        let entries = vec![entry("a", true), entry(path, false)];
        assert_eq!(check(entries), Err(Error::OutOfRange), "{path:?}");
    }
    let long = "a".repeat(200);
    let entries = vec![entry(&long, true), entry(&format!("{long}/{long}"), false)];
    assert_eq!(check(entries), Err(Error::OutOfRange));
    // A folder that was not offered, or that is a file.
    assert_eq!(check(vec![entry("b/a", false)]), Err(Error::OutOfRange));
    let entries = vec![entry("b", false), entry("b/a", false)];
    assert_eq!(check(entries), Err(Error::OutOfRange));
    let same = vec![entry("Ä", true), entry("ä", false)];
    assert_eq!(check(same), Err(Error::OutOfRange));
}

#[test]
fn offers_that_are_too_large_are_refused() {
    assert_eq!(check(Vec::new()), Err(Error::OutOfRange));
    let many = vec![entry("a", false); MAX_ENTRIES + 1];
    assert_eq!(check(many), Err(Error::OutOfRange));
    let mut huge = entry("a", false);
    huge.size = u64::MAX;
    assert_eq!(check(vec![huge]), Err(Error::OutOfRange));
}

#[test]
fn transfers_are_checked() {
    let data = |length| {
        let bytes = vec![7; length];
        Clip::File(Transfer::Data {
            id: u32::MAX,
            bytes,
        })
    };
    let bytes = encode(&data(MAX_PIECE_LEN)).unwrap();
    assert!(decode::<Clip>(&bytes[4..]).unwrap() == data(MAX_PIECE_LEN));
    let more = |bytes| Clip::File(Transfer::More { id: 1, bytes });
    for clip in [data(0), data(MAX_PIECE_LEN + 1), more(0), more(WINDOW + 1)] {
        assert_eq!(encode(&clip), Err(Error::OutOfRange));
    }
}
