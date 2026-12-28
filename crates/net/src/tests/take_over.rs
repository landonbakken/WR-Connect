//! Several computers that take over at once, while main is too busy to read the events.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;

use super::*;
use crate::NotConnected;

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

#[test]
fn all_get_their_turn() {
    let (host, mut events) = listen();
    let old = join(&host);
    wait_connected(&mut events);
    stall(&host);
    let address = host.address();
    let done = AtomicUsize::new(0);
    let (mut connected, mut disconnected) = (1, 0);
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
                HostEvent::Alive => {
                    seconds += 1;
                    assert!(seconds < 20, "somebody is stuck");
                    quiet += usize::from(done.load(Relaxed) == 3);
                }
                _ => {}
            }
        }
        clients.extend(takers.into_iter().map(|taker| taker.join().unwrap()));
    });
    assert_eq!(connected, 4);
    // All but the last one were told why.
    drop(host);
    let ends = clients
        .iter_mut()
        .map(|client| wait_ended(&mut client.events));
    let told = ends
        .filter(|end| matches!(end, Ended::TakenOver(_)))
        .count();
    assert_eq!(told, disconnected);
}
