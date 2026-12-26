//! Lengths, limits, pieces and hostile bytes.

use wr_connect_protocol::framing::{Error, Message, Reader, decode, encode};
use wr_connect_protocol::messages::{ClientControl, Cursor, CursorShape, HostControl, Input, Key};

/// Every message in `bytes`, fed `step` bytes at a time.
fn read_all<M: Message>(bytes: &[u8], step: usize) -> Result<Vec<M>, Error> {
    let mut reader = Reader::<M>::default();
    let mut messages = Vec::new();
    for mut piece in bytes.chunks(step) {
        while let Some(message) = reader.read(&mut piece)? {
            messages.push(message);
        }
        assert!(piece.is_empty());
    }
    reader.finish()?;
    Ok(messages)
}

fn framed(body: &[u8]) -> Vec<u8> {
    let mut bytes = (body.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(body);
    bytes
}

fn inputs() -> Vec<Input> {
    vec![
        Input::Key {
            key: Key::Board(4),
            down: true,
        },
        Input::MouseMove { x: 0, y: 65535 },
        Input::ReleaseAll,
    ]
}

#[test]
fn pieces_of_any_size() {
    let sent = inputs();
    let bytes: Vec<u8> = sent.iter().flat_map(|m| encode(m).unwrap()).collect();
    for step in 1..=bytes.len() {
        assert!(read_all::<Input>(&bytes, step).ok().as_ref() == Some(&sent));
    }
}

#[test]
fn a_stream_that_ends_early() {
    let bytes = encode(&inputs()[0]).unwrap();
    for length in 1..bytes.len() {
        assert!(read_all::<Input>(&bytes[..length], 3).err() == Some(Error::CutOff));
    }
    assert!(read_all::<Input>(&[], 1).is_ok_and(|messages| messages.is_empty()));
}

#[test]
fn a_shortened_message_is_refused() {
    let bytes = encode(&inputs()[1]).unwrap();
    for length in 0..bytes.len() - 4 {
        let result = read_all::<Input>(&framed(&bytes[4..4 + length]), 100);
        assert!(result.err() == Some(Error::Malformed));
    }
}

#[test]
fn extra_bytes_are_an_error() {
    let mut body = encode(&ClientControl::KeyframeRequest).unwrap()[4..].to_vec();
    body.push(0);
    assert_eq!(decode::<ClientControl>(&body), Err(Error::LeftOver));
    assert_eq!(
        read_all::<ClientControl>(&framed(&body), 100),
        Err(Error::LeftOver)
    );
}

fn length_limit<M: Message>() {
    // At the limit the reader waits for the bytes. One past it, or at the largest length there
    // is, the length alone is enough to refuse.
    let at = (M::LIMIT as u32).to_be_bytes();
    let mut reader = Reader::<M>::default();
    assert!(matches!(reader.read(&mut &at[..]), Ok(None)));
    for length in [M::LIMIT as u32 + 1, u32::MAX] {
        let mut reader = Reader::<M>::default();
        let bytes = length.to_be_bytes();
        assert!(reader.read(&mut &bytes[..]).err() == Some(Error::TooLong));
        // And it stays refused.
        assert!(reader.read(&mut &[0u8; 8][..]).err() == Some(Error::TooLong));
        assert_eq!(reader.finish(), Err(Error::TooLong));
    }
    assert!(decode::<M>(&vec![0; M::LIMIT + 1]).err() == Some(Error::TooLong));
}

#[test]
fn each_stream_has_its_limit() {
    assert_eq!(Input::LIMIT, 1024);
    assert_eq!(ClientControl::LIMIT, 4096);
    assert_eq!(HostControl::LIMIT, 4096);
    assert_eq!(Cursor::LIMIT, 300 * 1024);
    length_limit::<Input>();
    length_limit::<ClientControl>();
    length_limit::<HostControl>();
    length_limit::<Cursor>();
}

#[test]
fn a_hostile_length_inside_a_message() {
    // A heartbeat and a cursor shape that claim billions of entries and carry none.
    let huge = [0xff, 0xff, 0xff, 0xff, 0x0f];
    let heartbeat = [&[5u8][..], &huge].concat();
    assert!(decode::<Input>(&heartbeat).err() == Some(Error::Malformed));
    let shape = [&[0u8, 1, 1, 0, 0][..], &huge].concat();
    assert_eq!(decode::<Cursor>(&shape), Err(Error::Malformed));
}

#[test]
fn the_largest_shape_fits_its_stream() {
    let shape = Cursor::Shape(CursorShape {
        width: 256,
        height: 256,
        hot_x: 255,
        hot_y: 255,
        picture: (1920, 1080),
        rgba: vec![0xff; 256 * 256 * 4],
    });
    let bytes = encode(&shape).unwrap();
    assert_eq!(read_all::<Cursor>(&bytes, 1500), Ok(vec![shape]));
}

/// A small fixed-seed generator, so a failure can be repeated.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn survives<M: Message>(random: &mut Random) {
    for _ in 0..20_000 {
        let length = random.next() % 64;
        // Small numbers are chosen often, so that many bodies get past the first fields.
        let body: Vec<u8> = (0..length)
            .map(|_| {
                let value = random.next();
                if value & 0x100 == 0 {
                    value as u8 % 8
                } else {
                    value as u8
                }
            })
            .collect();
        if let Ok(message) = decode::<M>(&body) {
            assert!(message.check().is_ok());
        }
        let _ = read_all::<M>(&framed(&body), 1 + body.len() % 7);
        let _ = read_all::<M>(&body, 5);
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    survives::<Input>(&mut random);
    survives::<ClientControl>(&mut random);
    survives::<HostControl>(&mut random);
    survives::<Cursor>(&mut random);
}
