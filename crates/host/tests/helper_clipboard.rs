//! What is copied, between the user helper and the network process: one piece at a time, and nothing
//! that hangs holds up the rest. No test here has a real clipboard.
#![cfg(windows)]

use std::time::Instant;

use wr_connect_host::link::messages::{HelperToMain, MainToHelper, MainToNetwork, NetworkToMain};
use wr_connect_host::roles::main_loop::*;
use wr_connect_protocol::clipboard::{Clip, MAX_PIECE_LEN};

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
