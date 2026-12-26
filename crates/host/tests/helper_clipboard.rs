//! What is copied, between the user helper and the network process: one piece at a time, and nothing
//! that hangs holds up the rest. No test here has a real clipboard.
#![cfg(windows)]

use std::thread::{park, spawn};
use std::time::Instant;

use wr_connect_clipboard::Order;
use wr_connect_host::link::messages::{HelperToMain, MainToHelper, MainToNetwork, NetworkToMain};
use wr_connect_host::link::pair;
use wr_connect_host::roles::helper;
use wr_connect_host::roles::main_loop::*;
use wr_connect_protocol::clipboard::{Clip, Kind, MAX_PIECE_LEN};
use wr_connect_protocol::framing::encode;
use wr_connect_protocol::sound::FULL_KBPS;

const NOTHING: [&str; 0] = [];

fn piece(first: u8) -> Clip {
    Clip::Piece(vec![first; MAX_PIECE_LEN])
}

/// Main with the network process as 1, the agent as 2 and the helper as 3.
struct Main(MainLoop, Instant);

impl Main {
    fn new() -> Self {
        let now = Instant::now();
        let mut main = Self(MainLoop::new(now), now);
        main.event(Event::Address(Some(([100, 64, 0, 1], 1000).into())));
        main.event(Event::Console(Some(7)));
        main.event(Event::User(Some(7)));
        main
    }

    /// What it does about the clipboard. A piece is named by its first byte.
    fn event(&mut self, event: Event) -> Vec<String> {
        let name = |clip: &Clip| match clip {
            Clip::Piece(bytes) => bytes[0],
            _ => panic!("another clip"),
        };
        let actions = self.0.handle(event, self.1).into_iter();
        actions
            .filter_map(|action| match action {
                Action::ToHelper(MainToHelper::Begin { .. }) => Some("begin".into()),
                Action::ToHelper(MainToHelper::End) => Some("end".into()),
                Action::ToHelper(MainToHelper::ClipNext { id }) => Some(format!("next {id}")),
                Action::ToHelper(MainToHelper::Clip(clip)) => {
                    Some(format!("to helper {}", name(&clip)))
                }
                Action::ToNetwork(MainToNetwork::Clip(clip)) => {
                    Some(format!("to client {}", name(&clip)))
                }
                Action::ToNetwork(MainToNetwork::ClipTaken) => Some("taken".into()),
                _ => None,
            })
            .collect()
    }

    fn network(&mut self, message: NetworkToMain) -> Vec<String> {
        self.event(Event::Network { run: 1, message })
    }

    fn helper(&mut self, run: u32, message: HelperToMain) -> Vec<String> {
        self.event(Event::Helper { run, message })
    }

    fn copied(&mut self, run: u32, id: u32, first: u8) -> Vec<String> {
        let clip = piece(first);
        self.helper(run, HelperToMain::Clip { id, clip })
    }

    fn ended(&mut self, run: u32) -> Vec<String> {
        let why = "it crashed".into();
        self.event(Event::Ended { run, why })
    }
}

#[test]
fn main_passes_on_only_what_it_gave_permission_for() {
    let mut main = Main::new();
    // Nobody is connected.
    assert_eq!(main.copied(3, 0, 9), NOTHING);
    assert_eq!(main.network(NetworkToMain::Clip(piece(9))), NOTHING);
    assert_eq!(main.network(NetworkToMain::Connected), ["begin", "next 1"]);
    assert_eq!(main.network(NetworkToMain::ClipSent), NOTHING);
    assert_eq!(main.copied(3, 2, 9), NOTHING);
    assert_eq!(main.copied(3, 1, 1), ["to client 1"]);
    assert_eq!(main.copied(3, 1, 9), NOTHING);
    assert_eq!(main.network(NetworkToMain::ClipSent), ["next 2"]);
    assert_eq!(main.network(NetworkToMain::Disconnected), ["end"]);
    assert_eq!(main.copied(3, 2, 9), NOTHING);
    // The permission of the last client does not count for this one.
    assert_eq!(main.network(NetworkToMain::Connected), ["begin", "next 3"]);
    assert_eq!(main.copied(3, 2, 9), NOTHING);
    assert_eq!(main.copied(3, 3, 3), ["to client 3"]);
}

#[test]
fn main_takes_one_piece_at_a_time_from_the_client() {
    let mut main = Main::new();
    main.network(NetworkToMain::Connected);
    assert_eq!(main.helper(3, HelperToMain::ClipTaken), NOTHING);
    let clip = |first| NetworkToMain::Clip(piece(first));
    assert_eq!(main.network(clip(1)), ["to helper 1"]);
    assert_eq!(main.network(clip(2)), NOTHING);
    assert_eq!(main.helper(3, HelperToMain::ClipTaken), ["taken"]);
    assert_eq!(main.helper(3, HelperToMain::ClipTaken), NOTHING);
    assert_eq!(main.network(clip(3)), ["to helper 3"]);
}

/// Neither direction may wait for ever for a helper that is gone.
#[test]
fn it_goes_on_after_the_helper_was_replaced_or_nobody_is_signed_in() {
    let mut main = Main::new();
    main.network(NetworkToMain::Connected);
    let clip = |first| NetworkToMain::Clip(piece(first));
    assert_eq!(main.network(clip(1)), ["to helper 1"]);
    assert_eq!(main.ended(3), ["taken"]);
    assert_eq!(main.network(clip(2)), ["taken"]);
    main.1 += FIRST_WAIT;
    assert_eq!(main.event(Event::Tick), ["begin", "next 2"]);
    // While the network process still has a piece, the next helper has to wait for it.
    assert_eq!(main.copied(4, 2, 5), ["to client 5"]);
    assert_eq!(main.ended(4), NOTHING);
    main.1 += FIRST_WAIT * 2;
    assert_eq!(main.event(Event::Tick), ["begin"]);
    assert_eq!(main.network(NetworkToMain::ClipSent), ["next 3"]);
    // Signed out.
    assert_eq!(main.network(clip(3)), ["to helper 3"]);
    assert_eq!(main.event(Event::SignedOut { run: 5 }), ["taken"]);
    assert_eq!(main.event(Event::User(None)), NOTHING);
    assert_eq!(main.network(clip(4)), ["taken"]);
}

#[test]
fn a_clipboard_that_hangs_does_not_hold_up_the_helper() {
    let (mut to_helper, from_main) = pair().unwrap();
    let (to_main, mut from_helper) = pair().unwrap();
    let work = spawn(move || {
        helper::serve(
            from_main,
            to_main,
            |orders, _, _| {
                let begin = orders.recv();
                assert!(matches!(begin, Ok(MainToHelper::Begin { .. })));
                // Nothing of the clipboard gets here.
                assert!(matches!(orders.recv(), Ok(MainToHelper::End)));
            },
            |orders, mut say, _| {
                assert!(matches!(orders.recv(), Ok(Order::Begin)));
                assert!(matches!(orders.recv(), Ok(Order::Next(7))));
                assert!(matches!(
                    orders.recv(),
                    Ok(Order::Heard(Clip::TooLarge(Kind::Text)))
                ));
                // More than can wait. None may be lost.
                for id in 0..100 {
                    let clip = piece(1);
                    say(HelperToMain::Clip { id, clip });
                }
                loop {
                    park();
                }
            },
        )
    });
    let sound_kbps = FULL_KBPS;
    for message in [
        MainToHelper::Begin { sound_kbps },
        MainToHelper::ClipNext { id: 7 },
        MainToHelper::Clip(Clip::TooLarge(Kind::Text)),
        MainToHelper::End,
    ] {
        to_helper.send(&message).unwrap();
    }
    let (mut alive, mut clips) = (0, 0);
    while alive < 3 {
        match from_helper.next_message().unwrap().unwrap() {
            HelperToMain::Alive => alive += 1,
            HelperToMain::Clip { id, .. } => {
                assert_eq!(id, clips);
                clips += 1;
            }
            _ => panic!("another message"),
        }
    }
    assert_eq!(clips, 100);
    to_helper.send(&MainToHelper::Stop).unwrap();
    work.join().unwrap().unwrap();
}

#[test]
fn the_longest_piece_fits_everywhere_and_a_longer_one_nowhere() {
    let id = u32::MAX;
    let all = |clip: fn() -> Clip| {
        [
            encode(&MainToNetwork::Clip(clip())).is_ok(),
            encode(&NetworkToMain::Clip(clip())).is_ok(),
            encode(&MainToHelper::Clip(clip())).is_ok(),
            encode(&HelperToMain::Clip { id, clip: clip() }).is_ok(),
        ]
    };
    assert_eq!(all(|| piece(1)), [true; 4]);
    assert_eq!(all(|| Clip::Piece(vec![1; MAX_PIECE_LEN + 1])), [false; 4]);
}
