//! The messages about the clipboard.

use wr_connect_protocol::clipboard::*;
use wr_connect_protocol::framing::{Error, Message, decode, encode};

fn text(length: u32) -> Clip {
    let kind = Kind::Text;
    Clip::Begin { kind, length }
}

fn image(length: u32) -> Clip {
    let kind = Kind::Image;
    Clip::Begin { kind, length }
}

#[test]
fn there_and_back() {
    for clip in [
        text(1),
        text(MAX_TEXT_LEN as u32),
        image(1),
        image(MAX_IMAGE_LEN as u32),
        Clip::Piece(vec![0xFF; MAX_PIECE_LEN]),
        Clip::TooLarge(Kind::Text),
        Clip::TooLarge(Kind::Image),
        Clip::TooLarge(Kind::Screenshot),
        Clip::Changed,
    ] {
        let bytes = encode(&clip).unwrap();
        assert!(decode::<Clip>(&bytes[4..]).unwrap() == clip);
    }
}

#[test]
fn malformed_ones_are_refused() {
    for clip in [
        text(0),
        text(MAX_TEXT_LEN as u32 + 1),
        text(u32::MAX),
        image(0),
        image(MAX_IMAGE_LEN as u32 + 1),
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
    assert!(decode::<Clip>(&[2, 4]).err() == Some(Error::Malformed));
    assert!(decode::<Clip>(&[2, 1, 2]).err() == Some(Error::LeftOver));
    assert!(decode::<Clip>(&vec![1; Clip::LIMIT + 1]).err() == Some(Error::TooLong));
}
