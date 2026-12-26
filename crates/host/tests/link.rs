//! The messages between the host's processes, through a pipe inside the test.

use std::io::{ErrorKind, Read};

use wr_connect_host::link::messages::{
    AgentToMain, Frame, MAX_FRAME_LEN, MainToAgent, MainToNetwork, NetworkToMain,
};
use wr_connect_host::link::{Receiver, pair};
use wr_connect_protocol::framing::{Error, Message, decode, encode};
use wr_connect_protocol::handshake::HostKey;
use wr_connect_protocol::messages::{ClientControl, Cursor, Input, Key, Place};
use wr_connect_update::VERSION;
use wr_connect_update::state::{Failure, MAX_REASON_BYTES};

fn frame(data: Vec<u8>) -> Frame {
    Frame {
        id: u32::MAX,
        keyframe: true,
        captured_us: u64::MAX,
        data,
    }
}

fn start(port: u16) -> MainToNetwork {
    MainToNetwork::Start {
        address: ([100, 64, 0, 1], port).into(),
        key: HostKey::from_random([7; 32]),
    }
}

fn rolled_back(length: usize) -> MainToNetwork {
    MainToNetwork::UpdateStatus(Some(Failure {
        version: VERSION,
        reason: "x".repeat(length),
    }))
}

/// Gives its bytes one at a time, as a slow pipe may.
struct Slowly<'a>(&'a [u8]);

impl Read for Slowly<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = buffer.len().min(1);
        self.0.read(&mut buffer[..count])
    }
}

/// The error for `bytes`, which must be about the message and not repeat it.
fn refused<M: Message>(bytes: &[u8]) -> Error {
    let error = Receiver::<_, M>::new(bytes).next_message().err().unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    *error.get_ref().unwrap().downcast_ref().unwrap()
}

/// Whether both sides refuse a message with a value out of range.
fn out_of_range<M: Message>(message: M) -> bool {
    encode(&message) == Err(Error::OutOfRange)
}

#[test]
fn the_largest_frame_arrives_whole() {
    let data: Vec<u8> = (0..MAX_FRAME_LEN).map(|index| index as u8).collect();
    let (mut sender, mut receiver) = pair().unwrap();
    let expected = data.clone();
    let writer = std::thread::spawn(move || {
        sender.send(&AgentToMain::Frame(frame(data))).unwrap();
        sender.send(&AgentToMain::Alive).unwrap();
    });
    let Some(AgentToMain::Frame(frame)) = receiver.next_message().unwrap() else {
        panic!("not a frame");
    };
    assert_eq!((frame.id, frame.captured_us), (u32::MAX, u64::MAX));
    assert!(frame.keyframe && frame.data == expected);
    let next = receiver.next_message().unwrap();
    assert!(matches!(next, Some(AgentToMain::Alive)));
    // The sender is gone.
    assert!(receiver.next_message().unwrap().is_none());
    writer.join().unwrap();
}

#[test]
fn messages_arrive_from_pieces_of_any_size() {
    let mut bytes = encode(&start(1000)).unwrap();
    bytes.extend(encode(&rolled_back(MAX_REASON_BYTES)).unwrap());
    bytes.extend(encode(&MainToNetwork::Stop).unwrap());
    let mut receiver = Receiver::<_, MainToNetwork>::new(Slowly(&bytes));
    let Some(MainToNetwork::Start { address, key }) = receiver.next_message().unwrap() else {
        panic!("not a start");
    };
    assert_eq!(address, ([100, 64, 0, 1], 1000).into());
    assert!(key.to_text() == HostKey::from_random([7; 32]).to_text());
    let Some(MainToNetwork::UpdateStatus(Some(failure))) = receiver.next_message().unwrap() else {
        panic!("not a status");
    };
    assert_eq!(failure.version, VERSION);
    assert_eq!(failure.reason.len(), MAX_REASON_BYTES);
    let next = receiver.next_message().unwrap();
    assert!(matches!(next, Some(MainToNetwork::Stop)));
    assert!(receiver.next_message().unwrap().is_none());
}

#[test]
fn values_out_of_range_are_not_sent() {
    let bad_input = || Input::Key {
        key: Key::Board(1),
        down: true,
    };
    let bad_cursor = || Cursor::Place(Some(Place { x: i16::MAX, y: 0 }));
    assert!(out_of_range(start(0)));
    assert!(out_of_range(rolled_back(MAX_REASON_BYTES + 1)));
    for data in [Vec::new(), vec![0; MAX_FRAME_LEN + 1]] {
        assert!(out_of_range(MainToNetwork::Frame(frame(data.clone()))));
        assert!(out_of_range(AgentToMain::Frame(frame(data))));
    }
    assert!(out_of_range(MainToNetwork::Cursor(bad_cursor())));
    assert!(out_of_range(AgentToMain::Cursor(bad_cursor())));
    let encode_us = u32::MAX;
    assert!(out_of_range(MainToNetwork::Stats { encode_us }));
    assert!(out_of_range(AgentToMain::Stats { encode_us }));
    assert!(out_of_range(NetworkToMain::Input(bad_input())));
    assert!(out_of_range(MainToAgent::Input(bad_input())));
    let settings = ClientControl::Settings { bitrate_kbps: 1 };
    assert!(out_of_range(NetworkToMain::Control(settings)));
    assert!(out_of_range(MainToAgent::Begin { bitrate_kbps: 1 }));
    assert!(out_of_range(MainToAgent::Bitrate { kbps: u32::MAX }));
    for text in ["x".repeat(513), "a\nfalse line".into()] {
        assert!(out_of_range(NetworkToMain::Problem(text.clone())));
        assert!(out_of_range(AgentToMain::Problem(text)));
    }
}

#[test]
fn malformed_messages_are_refused() {
    // Too long, before the rest arrives and before any room is made for it.
    assert_eq!(
        refused::<NetworkToMain>(&4097u32.to_be_bytes()),
        Error::TooLong
    );
    assert_eq!(refused::<AgentToMain>(&[0xFF; 4]), Error::TooLong);
    // Ends in the length, and in the message.
    assert_eq!(refused::<MainToAgent>(&[0, 0]), Error::CutOff);
    assert_eq!(refused::<MainToAgent>(&[0, 0, 0, 2, 1]), Error::CutOff);
    // Empty, an unknown message, and one byte too many.
    assert_eq!(refused::<MainToAgent>(&[0; 4]), Error::Malformed);
    assert_eq!(refused::<MainToAgent>(&[0, 0, 0, 1, 99]), Error::Malformed);
    let mut long = encode(&MainToAgent::Stop).unwrap();
    long[3] += 1;
    long.push(0);
    assert_eq!(refused::<MainToAgent>(&long), Error::LeftOver);
    // The receiver checks the range itself: this input has the key 1.
    assert!(encode(&NetworkToMain::Input(Input::ReleaseAll)).unwrap()[..5] == [0, 0, 0, 2, 3]);
    assert_eq!(
        refused::<NetworkToMain>(&[0, 0, 0, 5, 3, 0, 0, 1, 1]),
        Error::OutOfRange
    );
    // A key with a wrong checksum.
    let mut key = encode(&start(1000)).unwrap();
    let last = key.last_mut().unwrap();
    *last = if *last == b'0' { b'1' } else { b'0' };
    assert_eq!(refused::<MainToNetwork>(&key), Error::Malformed);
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

#[test]
fn random_bytes_never_panic() {
    fn every_kind(bytes: &[u8]) {
        let _ = decode::<MainToNetwork>(bytes);
        let _ = decode::<NetworkToMain>(bytes);
        let _ = decode::<MainToAgent>(bytes);
        let _ = decode::<AgentToMain>(bytes);
    }
    let samples = [
        encode(&start(1000)).unwrap(),
        encode(&rolled_back(20)).unwrap(),
        encode(&AgentToMain::Frame(frame(vec![1; 20]))).unwrap(),
        encode(&NetworkToMain::Problem("text".into())).unwrap(),
    ];
    let mut random = Random(0x9E37_79B9);
    for _ in 0..20_000 {
        let length = random.next() % 40;
        let mut bytes: Vec<u8> = (0..length).map(|_| random.next() as u8).collect();
        // Often a known message.
        if let Some(first) = bytes.first_mut() {
            *first %= 12;
        }
        every_kind(&bytes);
        for sample in &samples {
            let mut body = sample[4..].to_vec();
            let place = random.next() as usize % body.len();
            body[place] = random.next() as u8;
            every_kind(&body);
        }
    }
}
