//! Video over the simulated network, with a host that captures 60 times a second, and an encoder that does as it is told.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::thread;
use std::time::Instant;

use super::relay::{Conditions, Relay};
use super::simulation::frame_bytes;
use super::*;
use crate::START_KBPS;

/// The connection starts with less than the limit.
const WARM_UP: Duration = Duration::from_secs(2);

#[derive(Debug)]
struct Shown {
    /// Of all captures, in percent.
    shown: f64,
    median: u128,
    p99: u128,
    /// The longest time without a new picture. All times are in milliseconds.
    freeze: u128,
}

/// The network is gone for `outage` half way.
fn measure(conditions: Conditions, seconds: u64, outage: Duration, seed: u64) -> Shown {
    let (host, mut events) = listen();
    let calm = Conditions {
        loss: 0.0,
        ..conditions
    };
    let relay = Relay::start(host.address(), calm, seed);
    let connected = connect(relay.address, &key(), Request::Check).unwrap();
    wait_connected(&mut events);
    let start = Instant::now();
    let length = Duration::from_secs(seconds);
    let captures = AtomicU32::new(0);
    let done = AtomicBool::new(false);
    let mut frames = Vec::new();
    thread::scope(|scope| {
        scope.spawn(|| {
            // Skipped captures count too.
            let ticks = |time: Duration| (time.as_secs_f64() * 60.0) as u32;
            let (mut id, mut kbps) = (0, START_KBPS);
            while !done.load(Relaxed) {
                let next = start + Duration::from_secs(1) * (ticks(start.elapsed()) + 1) / 60;
                thread::sleep(next.saturating_duration_since(Instant::now()));
                let captured = start.elapsed().as_micros() as u64;
                let length = frame_bytes(kbps) * if id == 0 { 4 } else { 1 };
                host.send_frame(frame(id, id == 0, captured, length));
                let sent = wait_for(&mut events, |event| match event {
                    HostEvent::FrameSent { id: sent } => Some(sent),
                    HostEvent::Bitrate { kbps: new } => {
                        kbps = new;
                        None
                    }
                    HostEvent::Disconnected { why } => panic!("{why}"),
                    _ => None,
                });
                assert_eq!(sent, id);
                id += 1;
            }
            captures.store(ticks(length - WARM_UP), Relaxed);
        });
        scope.spawn(|| {
            relay.set_loss(conditions.loss);
            if !outage.is_zero() {
                thread::sleep(length / 2);
                relay.set_loss(1.0);
                thread::sleep(outage);
                relay.set_loss(conditions.loss);
            }
        });
        let mut video = connected.video;
        let mut id = 0;
        while start.elapsed() < length {
            let frame = video.wait().unwrap();
            let captured = Duration::from_micros(frame.info.captured_us);
            assert_eq!(frame.info.id, id);
            id += 1;
            let now = start.elapsed();
            if now > WARM_UP {
                frames.push((now, now - captured));
            }
        }
        done.store(true, Relaxed);
    });
    let gaps = frames.windows(2).map(|pair| pair[1].0 - pair[0].0);
    let freeze = gaps.max().unwrap().as_millis();
    let mut delays: Vec<_> = frames.iter().map(|(_, delay)| delay.as_millis()).collect();
    delays.sort();
    Shown {
        shown: delays.len() as f64 * 100.0 / f64::from(captures.load(Relaxed)),
        median: delays[delays.len() / 2],
        p99: delays[delays.len() * 99 / 100],
        freeze,
    }
}

/// Measured before: all shown, median 55 ms, p99 116 ms, freeze 118 ms.
#[test]
fn two_percent_lost() {
    let result = measure(Conditions::new(20, 0.02), 8, Duration::ZERO, 7);
    println!("{result:?}");
    assert!(result.shown > 95.0, "{result:?}");
    assert!(result.median < 90, "{result:?}");
    assert!(result.p99 < 250, "{result:?}");
    assert!(result.freeze < 300, "{result:?}");
}

/// Measured before: 1.2 s without a new picture, and 1.7 s without the heartbeat.
#[test]
fn gone_for_a_second() {
    let result = measure(Conditions::new(20, 0.0), 8, ms(1000), 7);
    println!("{result:?}");
    assert!(result.freeze > 900 && result.freeze < 1600, "{result:?}");
    assert!(result.median < 60, "{result:?}");
    // It catches up instead of staying behind.
    assert!(result.shown > 75.0, "{result:?}");
}

#[test]
#[ignore = "takes minutes: run it by hand with --release --nocapture"]
fn longer_measurements() {
    for (delay, loss) in [(5, 0.0), (5, 0.02), (20, 0.02), (50, 0.02), (50, 0.05)] {
        let result = measure(Conditions::new(delay, loss), 32, Duration::ZERO, 7);
        println!("{delay} ms, {loss}: {result:?}");
    }
    let bursty = Conditions {
        bursty: true,
        ..Conditions::new(20, 0.02)
    };
    println!("bursts: {:?}", measure(bursty, 32, Duration::ZERO, 7));
    let slow = Conditions {
        bits_per_second: 10e6,
        ..Conditions::new(20, 0.0)
    };
    println!("10 Mbps: {:?}", measure(slow, 32, Duration::ZERO, 7));
    for outage in [300, 1000, 3000] {
        let result = measure(Conditions::new(20, 0.0), 16, ms(outage), 7);
        println!("gone for {outage} ms: {result:?}");
    }
}
