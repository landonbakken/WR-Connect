//! One frame at a time, with the real network and a pretend agent, when clients come and go.

use std::time::Instant;

use wr_connect_host::link::messages::{
    AgentToMain, Frame, MainToAgent, MainToNetwork, NetworkToMain,
};
use wr_connect_host::roles::main_loop::{Action, Event, MainLoop};
use wr_connect_net::{Client, Connected, Host, HostEvent, HostEvents, Video, connect};
use wr_connect_protocol::handshake::{HostKey, Request};
use wr_connect_protocol::video;

const NETWORK: u32 = 1;
const AGENT: u32 = 2;

struct Test {
    main: MainLoop,
    host: Host,
    events: HostEvents,
    key: HostKey,
    /// Answers that came while nobody was connected.
    early: Vec<u32>,
}

impl Test {
    fn new() -> Self {
        let key = || HostKey::from_random([3; 32]);
        let (host, events) = Host::listen(([127, 0, 0, 1], 0).into(), key()).unwrap();
        let mut main = MainLoop::new(Instant::now());
        main.handle(Event::Address(Some(host.address())), Instant::now());
        main.handle(Event::Console(Some(1)), Instant::now());
        Self {
            main,
            host,
            events,
            key: key(),
            early: Vec::new(),
        }
    }

    fn client(&self) -> (Client, Video) {
        let Connected { client, video, .. } =
            connect(self.host.address(), &self.key, Request::Check).unwrap();
        (client, video)
    }

    /// Gives main an event and the network what main has for it. Returns the permits.
    fn handle(&mut self, event: Event) -> Vec<u32> {
        let mut permits = Vec::new();
        for action in self.main.handle(event, Instant::now()) {
            match action {
                Action::ToAgent(MainToAgent::SendNext { id }) => permits.push(id),
                Action::ToNetwork(MainToNetwork::Frame(frame)) => {
                    self.host.send_frame(video::Frame {
                        info: video::FrameInfo {
                            id: frame.id,
                            keyframe: frame.keyframe,
                            captured_us: frame.captured_us,
                        },
                        data: frame.data,
                    });
                }
                _ => {}
            }
        }
        permits
    }

    fn network(&mut self, message: NetworkToMain) -> Vec<u32> {
        self.handle(Event::Network {
            run: NETWORK,
            message,
        })
    }

    fn frame(&mut self, id: u32) -> Vec<u32> {
        let frame = AgentToMain::Frame(Frame {
            id,
            keyframe: true,
            captured_us: 1,
            data: vec![0; 1000],
        });
        self.handle(Event::Agent {
            run: AGENT,
            message: frame,
        })
    }

    /// The next event that has to do with frames.
    fn next(&mut self) -> HostEvent {
        loop {
            let event = self.events.wait().unwrap();
            if matches!(
                event,
                HostEvent::Connected | HostEvent::Disconnected { .. } | HostEvent::FrameSent { .. }
            ) {
                return event;
            }
        }
    }

    /// The permits of a new client. An answer that comes before it changes nothing.
    fn connected(&mut self) -> Vec<u32> {
        loop {
            match self.next() {
                HostEvent::Connected => return self.network(NetworkToMain::Connected),
                HostEvent::FrameSent { id } => {
                    self.early.push(id);
                    assert!(self.network(NetworkToMain::FrameSent { id }).is_empty());
                }
                _ => panic!("another event"),
            }
        }
    }

    fn sent(&mut self) -> (u32, Vec<u32>) {
        let HostEvent::FrameSent { id } = self.next() else {
            panic!("another event")
        };
        (id, self.network(NetworkToMain::FrameSent { id }))
    }
}

#[test]
fn an_answer_for_an_earlier_client_is_no_second_permit() {
    let mut test = Test::new();
    let mut last = 0;
    for _ in 0..5 {
        let client = test.client();
        let first = test.connected();
        assert_eq!(first, [last + 1]);
        assert!(test.frame(first[0]).is_empty());
        let (id, second) = test.sent();
        assert_eq!((id, &second[..]), (first[0], &[id + 1][..]));

        drop(client);
        assert!(matches!(test.next(), HostEvent::Disconnected { .. }));
        // The agent's frame comes before main has read that.
        assert!(test.frame(second[0]).is_empty());
        assert!(test.network(NetworkToMain::Disconnected).is_empty());

        let next = test.client();
        let third = test.connected();
        assert_eq!(third, [second[0] + 1], "an ID was used twice");
        assert!(test.frame(third[0]).is_empty());
        // The answers for both, in any order, and only the newest one counts.
        if test.early.pop() != Some(second[0]) {
            let (id, permits) = test.sent();
            assert_eq!((id, permits), (second[0], vec![]));
        }
        let (id, permits) = test.sent();
        assert_eq!((id, permits), (third[0], vec![third[0] + 1]));
        last = third[0] + 1;
        drop(next);
        assert!(matches!(test.next(), HostEvent::Disconnected { .. }));
        assert!(test.network(NetworkToMain::Disconnected).is_empty());
    }
}
