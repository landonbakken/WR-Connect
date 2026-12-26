//! Several computers that take over at once, while main is too busy to read the events.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;

use wr_connect_protocol::handshake::Status;

use super::*;
use crate::NotConnected;
use crate::client::connect_as;

/// More than the events that can wait, so that the host's work stops.
fn stall(host: &Host) {
    for id in 0..300 {
        host.send_frame(frame(id, false, 0, 1));
    }
    thread::sleep(ms(200));
}

fn take_over(address: SocketAddr) -> Result<Connected, NotConnected> {
    connect(address, &key(), Request::TakeOver)
}

/// One with the next version, which wants the host to update.
fn ask(address: SocketAddr) -> (Option<Status>, String) {
    match connect_as(newer(), address, &key(), Request::TakeOver).err() {
        Some(NotConnected::OtherVersion {
            answer: Some(answer),
            ..
        }) => (answer.status, answer.text),
        other => panic!("{other:?}"),
    }
}

#[test]
fn all_get_their_turn() {
    let (host, mut events) = listen();
    let old = join(&host);
    wait_connected(&mut events);
    stall(&host);
    let address = host.address();
    let done = AtomicUsize::new(0);
    let (mut connected, mut disconnected, mut checks) = (1, 0, 0);
    let mut clients = vec![old];
    thread::scope(|scope| {
        let takers: Vec<_> = (0..3)
            .map(|_| {
                scope.spawn(|| {
                    let client = take_over(address);
                    done.fetch_add(1, Relaxed);
                    client.unwrap()
                })
            })
            .collect();
        scope.spawn(|| {
            let (status, text) = ask(address);
            done.fetch_add(1, Relaxed);
            assert!(status == Some(Status::Fine) || status == Some(Status::InUse));
            assert!(!text.contains("could not"), "{text}");
        });
        thread::sleep(ms(1000));
        // Until nothing can still be on its way.
        let (mut quiet, mut seconds) = (0, 0);
        while quiet < 2 {
            match events.wait().unwrap() {
                HostEvent::Connected => {
                    assert_eq!(connected, disconnected, "two at once");
                    connected += 1;
                }
                HostEvent::Disconnected { .. } => disconnected += 1,
                HostEvent::Check => checks += 1,
                HostEvent::Alive => {
                    seconds += 1;
                    assert!(seconds < 20, "somebody is stuck");
                    quiet += usize::from(done.load(Relaxed) == 4);
                }
                _ => {}
            }
        }
        clients.extend(takers.into_iter().map(|taker| taker.join().unwrap()));
    });
    assert_eq!((connected, checks), (4, 1));
    // All but the last one were told why.
    drop(host);
    let ends = clients
        .iter_mut()
        .map(|client| wait_ended(&mut client.events));
    let told = ends.filter(|end| *end == Ended::TakenOver).count();
    assert_eq!(told, disconnected);
}

#[test]
fn too_late() {
    let (host, mut events) = listen();
    let _old = join(&host);
    wait_connected(&mut events);
    stall(&host);
    let address = host.address();
    let takers = [0; 2].map(|_| thread::spawn(move || take_over(address).err()));
    let asker = thread::spawn(move || ask(address));
    for taker in takers {
        let error = taker.join().unwrap().unwrap().to_string();
        assert!(error.contains("could not disconnect"), "{error}");
    }
    let (status, text) = asker.join().unwrap();
    assert_eq!(status, Some(Status::InUse));
    assert!(text.contains("could not disconnect"), "{text}");

    // Nothing of it happens later.
    let mut seconds = 0;
    while seconds < 3 {
        match events.wait().unwrap() {
            HostEvent::Alive => seconds += 1,
            HostEvent::Connected | HostEvent::Check => panic!("it was given up"),
            _ => {}
        }
    }
    let _new = join(&host);
    wait_connected(&mut events);
}
