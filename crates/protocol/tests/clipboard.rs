//! The messages about the clipboard.

use wr_connect_protocol::clipboard::*;
use wr_connect_protocol::framing::{Error, Message, decode, encode};

#[test]
fn there_and_back() {
    for clip in [
        Clip::Text { length: 1 },
        Clip::Text {
            length: MAX_TEXT_LEN as u32,
        },
        Clip::Piece(vec![0xFF; MAX_PIECE_LEN]),
        Clip::TooLarge,
        Clip::Changed,
    ] {
        let bytes = encode(&clip).unwrap();
        assert!(decode::<Clip>(&bytes[4..]).unwrap() == clip);
    }
}

#[test]
fn malformed_ones_are_refused() {
    for clip in [
        Clip::Text { length: 0 },
        Clip::Text {
            length: MAX_TEXT_LEN as u32 + 1,
        },
        Clip::Text { length: u32::MAX },
        Clip::Piece(Vec::new()),
        Clip::Piece(vec![0; MAX_PIECE_LEN + 1]),
    ] {
        assert_eq!(encode(&clip), Err(Error::OutOfRange));
    }
    let good = encode(&Clip::Piece(vec![7; 100])).unwrap();
    for length in 0..good.len() - 4 {
        let cut = decode::<Clip>(&good[4..4 + length]);
        assert!(cut.err() == Some(Error::Malformed), "{length}");
    }
    // A piece that claims to be far longer than what there is, a kind that does not exist, and
    // more than one message.
    let huge = [1, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F, 7];
    assert!(decode::<Clip>(&huge).err() == Some(Error::Malformed));
    assert!(decode::<Clip>(&[4]).err() == Some(Error::Malformed));
    assert!(decode::<Clip>(&[2, 2]).err() == Some(Error::LeftOver));
    assert!(decode::<Clip>(&vec![1; Clip::LIMIT + 1]).err() == Some(Error::TooLong));
}
