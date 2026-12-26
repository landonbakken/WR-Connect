//! What belongs to which client, and how things end.

use std::thread;

use quinn::{ConnectionClose, ConnectionError, TransportErrorCode, VarInt};
use wr_connect_protocol::messages::{Cursor, Place};

use super::*;
use crate::NotConnected;
use crate::tls::server_config;
use crate::wire::{ended, read_bytes};
use crate::worker::runtime;

/// Nothing that is sent right after `Connected` is lost, and nothing from before it is shown.
#[test]
fn news_for_a_new_client() {
    let (host, mut events) = listen();
    let address = host.address();
    for round in 1..=30 {
        let client = thread::spawn(move || {
            let mut connected = connect(address, &key(), Request::Check).unwrap();
            let (mut cursor, mut stats) = (None, None);
            while cursor.is_none() || stats.is_none() {
                match connected.events.wait().unwrap() {
                    ClientEvent::Cursor(first) => cursor = Some(first),
                    ClientEvent::Stats { encode_us } => stats = Some(encode_us),
                    ClientEvent::Heartbeat { .. } | ClientEvent::Target { .. } => {}
                    ClientEvent::Clip(_) | ClientEvent::ClipSent => panic!("nothing was copied"),
                    ClientEvent::Ended(ended) => panic!("{ended:?}"),
                }
            }
            (cursor, stats)
        });
        wait_connected(&mut events);
        let place = |x| Cursor::Place(Some(Place { x, y: 0 }));
        host.send_stats(round);
        host.send_cursor(place(round as i16));
        let (cursor, stats) = client.join().unwrap();
        assert!(cursor == Some(place(round as i16)), "{round}");
        assert_eq!(stats, Some(round));
        wait_disconnected(&mut events);
        host.send_stats(1000);
        host.send_cursor(place(-1));
    }
}

#[test]
fn frames_of_an_earlier_client() {
    let (host, mut events) = listen();
    for _ in 0..5 {
        // One comes while nobody is connected, and one before main knows of the new client.
        host.send_frame(frame(50, true, 50, 10));
        let mut connected = join(&host);
        host.send_frame(frame(51, true, 51, 10));
        wait_connected(&mut events);
        host.send_frame(frame(52, true, 52, 10));
        for wanted in 50..=52 {
            let sent = wait_for(&mut events, |event| match event {
                HostEvent::FrameSent { id } => Some(id),
                _ => None,
            });
            assert_eq!(sent, wanted);
        }
        assert!(connected.video.wait().unwrap() == frame(0, true, 52, 10));
        drop(connected);
        wait_disconnected(&mut events);
    }
}

/// Then the events end, although the host is still there.
#[test]
fn listening_ends() {
    let runtime = runtime().unwrap();
    let listening = {
        let _inside = runtime.enter();
        endpoint(ANY, Some(server_config().unwrap())).unwrap()
    };
    let (_host, mut events) = Host::start(VERSION, runtime, listening.clone(), key()).unwrap();
    assert!(matches!(events.wait(), Some(HostEvent::Alive)));
    listening.close(VarInt::from_u32(0), b"");
    while events.wait().is_some() {}
}

/// Nobody has proved anything yet, so none of their text may be shown.
#[test]
fn a_strangers_words() {
    let runtime = runtime().unwrap();
    let inside = runtime.enter();
    let host = endpoint(ANY, Some(server_config().unwrap())).unwrap();
    let address = host.local_addr().unwrap();
    drop(inside);
    let client = thread::spawn(move || connect(address, &key(), Request::Check).err());
    runtime.block_on(async {
        let connection = host.accept().await.unwrap().await.unwrap();
        let (_send, mut receive) = connection.accept_bi().await.unwrap();
        let _: [u8; 1] = read_bytes(&mut receive).await.unwrap();
        connection.close(VarInt::from_u32(9), b"Call \x1b[31mthis number");
        host.wait_idle().await;
    });
    let why = "The other computer ended the connection.";
    let error = client.join().unwrap();
    assert_eq!(error, Some(NotConnected::Failed(why.into())));

    let closed = |error_code| {
        ended(ConnectionError::ConnectionClosed(ConnectionClose {
            error_code,
            frame_type: None,
            reason: b"Call \x1b[31mthis number".to_vec().into(),
        }))
    };
    let text = closed(TransportErrorCode::INTERNAL_ERROR);
    assert!(text.ends_with("(error 1)."), "{text}");
    assert!(!text.contains("number") && !text.contains(char::is_control));
    // This is how it looks when the host closes before the TLS handshake is done.
    assert_eq!(closed(TransportErrorCode::APPLICATION_ERROR), why);
}
