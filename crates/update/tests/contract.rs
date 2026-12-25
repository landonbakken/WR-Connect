use std::fmt::Debug;
use std::io::Read;
use wr_connect_update::contract::{MAX_LINE, Message, Receiver, ToHost, ToKeeper, send};

fn read_all<M: Message>(input: impl Read) -> Vec<M> {
    let mut receiver = Receiver::new(input);
    std::iter::from_fn(|| receiver.next_message().unwrap()).collect()
}

/// Gives one byte at a time, as a slow pipe can.
struct Slowly<'a>(&'a [u8]);

impl Read for Slowly<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = buffer.len().min(1);
        self.0.read(&mut buffer[..count])
    }
}

fn round_trip<M: Message + PartialEq + Debug>() {
    let mut pipe = Vec::new();
    for message in M::ALL {
        send(&mut pipe, *message).unwrap();
        assert!(message.word().len() <= MAX_LINE);
    }
    assert_eq!(read_all::<M>(&pipe[..]), M::ALL);
    assert_eq!(read_all::<M>(Slowly(&pipe)), M::ALL);
}

#[test]
fn every_message_survives_a_round_trip() {
    round_trip::<ToKeeper>();
    round_trip::<ToHost>();
}

/// Installed keepers depend on these exact bytes.
#[test]
fn the_words_never_change() {
    let words: Vec<_> = ToKeeper::ALL.iter().map(|m| m.word()).collect();
    assert_eq!(words, ["READY", "ALIVE", "BUSY", "CHECK", "RETRY"]);
    let mut pipe = Vec::new();
    send(&mut pipe, ToHost::Stop).unwrap();
    assert_eq!(pipe, b"STOP\n");
}

#[test]
fn unknown_and_malformed_lines_are_ignored() {
    let junk: &[&[u8]] = &[
        b"",
        b"\r",
        b"ready",
        b" READY",
        b"READY ",
        b"READY\r\r",
        b"READY\0",
        b"READYALIVE",
        b"STOP",
        b"LATER 1 2 3",
        b"\xff\xfe\x00\x80",
    ];
    let mut input = Vec::new();
    for line in junk {
        input.extend_from_slice(line);
        input.push(b'\n');
    }
    input.extend_from_slice(b"ALIVE\r\n");
    assert_eq!(read_all::<ToKeeper>(&input[..]), [ToKeeper::Alive]);
    assert_eq!(read_all::<ToKeeper>(Slowly(&input)), [ToKeeper::Alive]);
}

#[test]
fn a_line_that_is_too_long_is_skipped_whole() {
    for length in [MAX_LINE, MAX_LINE + 1, 100_000] {
        // Ends in a real word, which must not be taken as a message of its own.
        let mut input = vec![b'x'; length - 5];
        input.extend_from_slice(b"READY\nBUSY\n");
        assert_eq!(read_all::<ToKeeper>(&input[..]), [ToKeeper::Busy]);
        assert_eq!(read_all::<ToKeeper>(Slowly(&input)), [ToKeeper::Busy]);
    }
}

#[test]
fn a_line_cut_off_by_a_closed_pipe_does_not_count() {
    assert_eq!(
        read_all::<ToKeeper>(&b"ALIVE\nREADY"[..]),
        [ToKeeper::Alive]
    );
    assert!(read_all::<ToHost>(&b""[..]).is_empty());
}

#[test]
fn random_bytes_never_panic() {
    let mut seed = 1u32;
    let bytes: Vec<u8> = (0..200_000)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        })
        .collect();
    read_all::<ToKeeper>(&bytes[..]);
    read_all::<ToHost>(&bytes[..]);
}
