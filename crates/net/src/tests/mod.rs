//! Real QUIC connections, all on 127.0.0.1. They are in here and not in `tests/` because they need
//! the parts of the connection to play a faulty or hostile computer.

mod checks;
mod clipboard;
mod clipboard_pictures;
mod datagrams;
mod floor;
mod hostile;
mod leftovers;
mod link;
mod quality;
mod rate;
mod relay;
mod session;
mod simulation;
mod sound;
mod take_over;
mod video;

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use quinn::{Connection, ConnectionError, Endpoint};
use wr_connect_protocol::handshake::{HostKey, Request};
use wr_connect_protocol::video::{Frame, FrameInfo};
use wr_connect_update::{VERSION, Version};

use crate::client::{Checked, check};
use crate::host::{Host, HostEvent, HostEvents};
use crate::tls::{SERVER_NAME, client_config, endpoint};
use crate::{ClientEvent, ClientEvents, Connected, Ended, connect};

const ANY: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn key() -> HostKey {
    HostKey::from_random([7; 32])
}

fn wrong_key() -> HostKey {
    HostKey::from_random([8; 32])
}

fn listen() -> (Host, HostEvents) {
    Host::listen(ANY, key()).unwrap()
}

fn join(host: &Host) -> Connected {
    connect(host.address(), &key(), Request::Check).unwrap()
}

/// The next version.
fn newer() -> Version {
    Version {
        patch: VERSION.patch + 1,
        ..VERSION
    }
}

/// The first result of `pick`. Panics after about 20 seconds without one.
fn wait_for<T>(events: &mut HostEvents, mut pick: impl FnMut(HostEvent) -> Option<T>) -> T {
    let mut seconds = 0;
    loop {
        let event = events.wait().expect("the host ended");
        seconds += u32::from(matches!(event, HostEvent::Alive));
        assert!(seconds < 20, "it did not happen");
        if let Some(found) = pick(event) {
            return found;
        }
    }
}

fn wait_connected(events: &mut HostEvents) {
    wait_for(events, |e| matches!(e, HostEvent::Connected).then_some(()));
}

fn wait_disconnected(events: &mut HostEvents) -> String {
    wait_for(events, |event| match event {
        HostEvent::Disconnected { why } => Some(why),
        HostEvent::Connected => panic!("another client connected first"),
        _ => None,
    })
}

fn wait_ended(events: &mut ClientEvents) -> Ended {
    loop {
        if let ClientEvent::Ended(ended) = events.wait().expect("it did not say why") {
            assert!(events.wait().is_none());
            return ended;
        }
    }
}

fn frame(id: u32, keyframe: bool, captured_us: u64, length: usize) -> Frame {
    let info = FrameInfo {
        id,
        keyframe,
        captured_us,
    };
    Frame {
        info,
        data: vec![0x5A; length],
    }
}

/// Runs a client or host that a test plays itself.
fn play<T>(work: impl Future<Output = T>) -> T {
    crate::worker::runtime().unwrap().block_on(work)
}

/// A client up to the start of its session, which then does whatever the test wants.
async fn joined(address: SocketAddr) -> (Endpoint, Checked) {
    let endpoint = endpoint(ANY, None).unwrap();
    let checked = check(&endpoint, VERSION, address, &key(), Request::Check).await;
    (endpoint, checked.unwrap())
}

/// A TLS session without any check yet.
async fn session(address: SocketAddr) -> (Endpoint, Connection) {
    session_from(ANY, address).await.unwrap()
}

async fn session_from(
    from: SocketAddr,
    address: SocketAddr,
) -> Result<(Endpoint, Connection), ConnectionError> {
    let endpoint = endpoint(from, None).unwrap();
    let config = client_config().unwrap();
    let connecting = endpoint.connect_with(config, address, SERVER_NAME).unwrap();
    let connection = connecting.await?;
    Ok((endpoint, connection))
}
