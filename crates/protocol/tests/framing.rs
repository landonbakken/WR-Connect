//! Lengths, limits, pieces and hostile bytes.

use wr_connect_protocol::framing::{Error, Message, Reader, decode, encode};
use wr_connect_protocol::messages::{ClientControl, Cursor, HostControl, Input, Key};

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
fn a_shortened_message_is_refused() {
    let bytes = encode(&inputs()[1]).unwrap();
    for length in 0..bytes.len() - 4 {
        let result = read_all::<Input>(&framed(&bytes[4..4 + length]), 100);
        assert!(result.err() == Some(Error::Malformed));
    }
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
