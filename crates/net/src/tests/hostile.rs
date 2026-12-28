//! Computers that break the rules, stop half way or are gone.

use std::thread;
use std::time::Instant;

use quinn::{Connection, SendStream};
use tokio::time::timeout;
use wr_connect_protocol::clipboard::Clip;
use wr_connect_protocol::framing::{Message, encode};
use wr_connect_protocol::handshake::{
    HostCheck, MAX_TEXT, PROOF_BYTES, RESULT_OK, SlowDown, VERSION_BYTES, check_client,
    start_client,
};
use wr_connect_protocol::messages::{ClientControl, Cursor, HostControl, Input, Opening, Welcome};
use wr_connect_protocol::video::{HEADER_LEN, MAX_FRAME_LEN};

use super::relay::{Conditions, Random, Relay};
use super::*;
use crate::client::say_goodbye;
use crate::host::{MAX_WAITING, MAX_WAITING_EACH};
use crate::tls::{allow_streams, exported, server_config};
use crate::wire::{read, read_bytes};

/// Sends `bytes` first, then nothing, and says how long the host put up with it.
async fn stay_silent(from: SocketAddr, address: SocketAddr, bytes: &[u8]) -> Duration {
    let (_endpoint, connection) = session_from(from, address).await.unwrap();
    let start = Instant::now();
    let (mut send, _receive) = connection.open_bi().await.unwrap();
    send.write_all(bytes).await.unwrap();
    connection.closed().await;
    start.elapsed()
}

#[test]
fn silent_clients() {
    let (host, mut events) = listen();
    let address = host.address();
    let from = |last| SocketAddr::from(([127, 0, 0, last], 0));
    // As many as one address may have, half of them after part of a proof.
    let fill = |last| {
        (0..MAX_WAITING_EACH).map(move |index| {
            let bytes = &[0; 31][..index % 2 * 31];
            thread::spawn(move || play(stay_silent(from(last), address, bytes)))
        })
    };
    let mut silent: Vec<_> = fill(1).collect();
    thread::sleep(ms(300));
    // One more from there takes the place of the oldest.
    let connected = join(&host);
    wait_connected(&mut events);
    // So does one from anywhere else, once there are too many in total.
    let others = (MAX_WAITING / MAX_WAITING_EACH) as u8;
    silent.extend((2..=others).flat_map(fill));
    silent.extend(fill(5).take(1));
    thread::sleep(ms(300));
    play(async {
        let (endpoint, _connection) = session_from(from(9), address).await.unwrap();
        say_goodbye(&endpoint).await;
    });

    let mut early = Vec::new();
    for (index, silent) in silent.into_iter().enumerate() {
        let time = silent.join().unwrap();
        assert!(time < ms(7000), "{time:?}");
        if time < ms(4000) {
            early.push(index);
        }
    }
    assert_eq!(early.len(), 2, "{early:?}");
    assert!(early.iter().all(|index| *index < MAX_WAITING_EACH));
    drop(connected);
    wait_disconnected(&mut events);
    let _connected = join(&host);
    wait_connected(&mut events);
}

fn version_bytes() -> [u8; VERSION_BYTES] {
    let mut bytes = [0; VERSION_BYTES];
    bytes[..4].copy_from_slice(&VERSION.major.to_be_bytes());
    bytes[4..8].copy_from_slice(&VERSION.minor.to_be_bytes());
    bytes[8..].copy_from_slice(&VERSION.patch.to_be_bytes());
    bytes
}

/// Something that is not a message of type `M`, in one of the ways that can go wrong.
fn garbage<M: Message>(random: &mut Random, round: usize) -> Vec<u8> {
    let length = match round % 3 {
        // Too long, and only the length comes.
        0 => return (M::LIMIT as u32 + 1).to_be_bytes().to_vec(),
        // A variant that does not exist.
        1 => return [0, 0, 0, 1, 0x7F].to_vec(),
        _ => 1 + random.next() as usize % M::LIMIT.min(600),
    };
    let mut bytes = (length as u32).to_be_bytes().to_vec();
    bytes.extend((0..length).map(|_| random.next() as u8));
    // Random bytes could be a message, but not if they begin like this.
    bytes[4] |= 0x70;
    bytes
}

#[test]
fn garbage_for_the_host() {
    let (host, mut events) = listen();
    let mut random = Random(1);
    for round in 0..18 {
        let kind = round % 3;
        play(async {
            let (_endpoint, (connection, mut control, _receive)) = joined(host.address()).await;
            let mut input = connection.open_uni().await.unwrap();
            let mut clip = connection.open_uni().await.unwrap();
            let round = round / 3;
            let (stream, bytes) = match kind {
                0 => (&mut control, garbage::<ClientControl>(&mut random, round)),
                1 => (&mut input, garbage::<Input>(&mut random, round)),
                _ => (&mut clip, garbage::<Clip>(&mut random, round)),
            };
            stream.write_all(&bytes).await.unwrap();
            timeout(ms(2000), connection.closed()).await.unwrap();
        });
        wait_connected(&mut events);
        let why = wait_disconnected(&mut events);
        assert!(why.contains("broke the rules"), "{why}");
    }
    // Anything can also come instead of the checks.
    for length in [32, 44, 60, 5000] {
        play(async {
            let (endpoint, connection) = session(host.address()).await;
            let (mut send, mut receive) = connection.open_bi().await.unwrap();
            let bytes: Vec<_> = (0..length).map(|_| random.next() as u8).collect();
            send.write_all(&bytes).await.unwrap();
            let [result] = read_bytes(&mut receive).await.unwrap();
            assert!(result != RESULT_OK);
            say_goodbye(&endpoint).await;
        });
    }
    let _connected = join(&host);
    wait_connected(&mut events);
}

/// The right key and another version: it gets one answer, whatever else it sends.
#[test]
fn another_version_cannot_do_anything_else() {
    let (host, mut events) = listen();
    // Up to the point where the host waits for the request.
    let other_version = async || {
        let (endpoint, connection) = session(host.address()).await;
        let (proof, _) = start_client(&key(), &exported(&connection).unwrap());
        let (mut send, mut receive) = connection.open_bi().await.unwrap();
        send.write_all(&proof).await.unwrap();
        let reply: [u8; 1 + PROOF_BYTES] = read_bytes(&mut receive).await.unwrap();
        assert_eq!(reply[0], RESULT_OK);
        send.write_all(&[9; VERSION_BYTES]).await.unwrap();
        let _: [u8; VERSION_BYTES] = read_bytes(&mut receive).await.unwrap();
        (endpoint, connection, send, receive)
    };
    let input = encode(&Input::ReleaseAll).unwrap();
    let opening = Opening {
        take_over: true,
        name: "Anna".into(),
    };
    let opening = encode(&opening).unwrap();
    play(async {
        // Messages of a session, also after a good request, are never read as such.
        for bytes in [&opening[..], &input, &[1], &[4], &[0], &[255], &[2; 5000]] {
            let bytes = [bytes, &opening, &input].concat();
            let (endpoint, connection, mut send, mut receive) = other_version().await;
            // No stream for input, video, what is copied or files, and QUIC ends it for a datagram.
            assert!(timeout(ms(50), connection.open_uni()).await.is_err());
            // The host may answer before it has all of it.
            let _ = send.write_all(&bytes).await;
            let header: [u8; 3] = read_bytes(&mut receive).await.unwrap();
            let length = u16::from_be_bytes([header[1], header[2]]);
            let answer = receive.read_to_end(MAX_TEXT).await.unwrap();
            assert_eq!(answer.len(), usize::from(length));
            say_goodbye(&endpoint).await;
        }
        // One that asks for nothing does not stay.
        let (_endpoint, connection, _send, _receive) = other_version().await;
        timeout(ms(7000), connection.closed()).await.unwrap();
    });
    // Only requests came out of it, and the host is free for others.
    let _connected = join(&host);
    wait_for(&mut events, |event| match event {
        HostEvent::Connected => Some(()),
        HostEvent::Check | HostEvent::Alive => None,
        _ => panic!("something else came of it"),
    });
}

/// A real client on a host that passes the checks, and then does what the test wants.
fn with_faulty_host<F: Future<Output = ()>>(
    act: impl FnOnce(Connection, SendStream) -> F,
) -> Ended {
    let runtime = crate::worker::runtime().unwrap();
    let inside = runtime.enter();
    let host = endpoint(ANY, Some(server_config().unwrap())).unwrap();
    let address = host.local_addr().unwrap();
    drop(inside);
    let client = thread::spawn(move || {
        let mut connected = connect(address, &key(), Request::Check).unwrap();
        wait_ended(&mut connected.events)
    });
    runtime.block_on(async {
        let connection = host.accept().await.unwrap().await.unwrap();
        let (mut send, mut receive) = connection.accept_bi().await.unwrap();
        let check = check_client(
            &key(),
            &exported(&connection).unwrap(),
            &read_bytes(&mut receive).await.unwrap(),
            &mut SlowDown::default(),
            connection.remote_address().ip(),
            Instant::now(),
        );
        let HostCheck::Proved { reply, .. } = check else {
            panic!("the client has the right key");
        };
        send.write_all(&reply).await.unwrap();
        send.write_all(&version_bytes()).await.unwrap();
        let _: [u8; VERSION_BYTES] = read_bytes(&mut receive).await.unwrap();
        let _: Opening = read(&mut receive).await.unwrap();
        let welcome = encode(&Welcome::Started).unwrap();
        send.write_all(&welcome).await.unwrap();
        allow_streams(&connection, 2);
        act(connection.clone(), send).await;
        timeout(ms(3000), connection.closed()).await.unwrap();
    });
    client.join().unwrap()
}

#[test]
fn garbage_for_the_client() {
    let mut random = Random(2);
    let mut ends = Vec::new();
    for round in 0..3 {
        let bytes = garbage::<HostControl>(&mut random, round);
        ends.push(with_faulty_host(async |_connection, mut send| {
            send.write_all(&bytes).await.unwrap();
        }));
        let bytes = garbage::<Cursor>(&mut random, round);
        ends.push(with_faulty_host(async |connection, _send| {
            let mut cursor = connection.open_uni().await.unwrap();
            cursor.write_all(&bytes).await.unwrap();
            connection.closed().await;
        }));
    }
    let bytes = garbage::<Clip>(&mut random, 0);
    ends.push(with_faulty_host(async |connection, _send| {
        let _cursor = connection.open_uni().await.unwrap();
        let mut clip = connection.open_uni().await.unwrap();
        clip.write_all(&bytes).await.unwrap();
        connection.closed().await;
    }));
    // Part of a header, flags that do not exist, no frame after the header, and one too long.
    let too_long = HEADER_LEN + MAX_FRAME_LEN + 1;
    for (length, flags) in [(5, 1), (HEADER_LEN + 9, 2), (HEADER_LEN, 1), (too_long, 1)] {
        ends.push(with_faulty_host(async |connection, _send| {
            let _cursor = connection.open_uni().await.unwrap();
            let _clip = connection.open_uni().await.unwrap();
            let mut video = connection.open_uni().await.unwrap();
            let mut bytes = vec![0; length];
            bytes[4] = flags;
            // The client may close before it has all of it.
            let _ = video.write_all(&bytes).await;
            let _ = video.finish();
            connection.closed().await;
        }));
    }
    for ended in ends {
        assert!(matches!(ended, Ended::Lost(_)), "{ended:?}");
    }
}

#[test]
fn client_that_vanishes() {
    let (host, mut events) = listen();
    let relay = Relay::start(host.address(), Conditions::new(5, 0.0), 1);
    let mut gone = connect(relay.address, &key(), Request::Check).unwrap();
    wait_connected(&mut events);
    relay.set_loss(1.0);
    let start = Instant::now();
    let why = wait_disconnected(&mut events);
    assert_eq!(why, "The other computer stopped answering.");
    assert!(start.elapsed() < ms(13_000));
    assert_eq!(wait_ended(&mut gone.events), Ended::Lost(why));
    let _connected = join(&host);
    wait_connected(&mut events);
}
