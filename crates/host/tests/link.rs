//! The messages between the host's processes, through a pipe inside the test.

use std::io::ErrorKind;

use wr_connect_host::link::Receiver;
use wr_connect_host::link::messages::{
    AgentToMain, Frame, MainToAgent, MainToNetwork, NetworkToMain,
};
use wr_connect_protocol::framing::{Error, Message, decode, encode};
use wr_connect_protocol::handshake::HostKey;
use wr_connect_protocol::messages::Input;
use wr_connect_update::VERSION;
use wr_connect_update::state::Failure;
use wr_connect_update::status::{CheckResult, UpdateStatus};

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
    MainToNetwork::UpdateStatus(UpdateStatus {
        rolled_back: Some(Failure {
            version: VERSION,
            reason: "x".repeat(length),
        }),
        check: CheckResult::Nothing,
    })
}

/// The error for `bytes`, which must be about the message and not repeat it.
fn refused<M: Message>(bytes: &[u8]) -> Error {
    let error = Receiver::<_, M>::new(bytes).next_message().err().unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    *error.get_ref().unwrap().downcast_ref().unwrap()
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
