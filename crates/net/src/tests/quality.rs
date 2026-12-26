//! How the video follows what the network can carry, over whole simulated connections.
//!
//! Before it followed anything, the same path at a steady 1 Mbps gave 3 to 4 pictures a second that
//! were up to 7 s late: everything of the first 75 ms went into the queue, the round trip then
//! included that queue, and so ever more was allowed.

use super::link::Conditions;
use super::ms;
use super::simulation::{Second, run};

/// Of some seconds together.
#[derive(Debug)]
struct Seen {
    /// In the second with the fewest.
    fewest: usize,
    mean: usize,
    median: u128,
    p95: u128,
    lowest_kbps: u32,
    last_kbps: u32,
    cursor: u128,
    input: u128,
}

fn seen(seconds: &[Second]) -> Seen {
    let mut delays: Vec<_> = seconds.iter().flat_map(|s| s.delays.clone()).collect();
    delays.sort_unstable();
    let pictures = || seconds.iter().map(|second| second.delays.len());
    Seen {
        fewest: pictures().min().unwrap(),
        mean: pictures().sum::<usize>() / seconds.len(),
        median: delays[delays.len() / 2],
        p95: delays[delays.len() * 95 / 100],
        lowest_kbps: seconds.iter().map(|s| s.target_kbps).min().unwrap(),
        last_kbps: seconds.last().unwrap().target_kbps,
        cursor: seconds.iter().map(|s| s.cursor).max().unwrap(),
        input: seconds.iter().map(|s| s.input).max().unwrap(),
    }
}

/// All seconds from this one on.
fn steady(conditions: Conditions, from: usize, seconds: usize) -> Seen {
    seen(&run(&[(0.0, conditions)], seconds, 7)[from..])
}

#[test]
fn slow_links() {
    for (mbps, pictures, p95) in [(1.0, 10, 300), (0.5, 8, 300), (0.35, 5, 350)] {
        let seen = steady(Conditions::deep(mbps), 4, 24);
        assert!(seen.fewest >= pictures, "{mbps}: {seen:?}");
        assert!(seen.p95 < p95, "{mbps}: {seen:?}");
        // They share the link with the video.
        assert!(seen.cursor < 300 && seen.input < 100, "{mbps}: {seen:?}");
        // It does not hunt.
        let carried = (mbps * 1000.0) as u32;
        assert!(seen.lowest_kbps >= carried * 6 / 10, "{mbps}: {seen:?}");
    }
}

#[test]
fn falls_and_recovers() {
    let (fast, slow) = (Conditions::deep(20.0), Conditions::deep(1.0));
    let seconds = run(&[(0.0, fast), (6.0, slow), (16.0, fast)], 32, 7);
    let before = seen(&seconds[3..6]);
    assert!(before.fewest >= 58 && before.p95 < 60, "{before:?}");
    let slow = seen(&seconds[8..16]);
    assert!(slow.fewest >= 10 && slow.p95 < 250, "{slow:?}");
    let after = seen(&seconds[29..]);
    assert!(after.fewest >= 55 && after.p95 < 80, "{after:?}");
    assert_eq!(after.last_kbps, 15_000);
}

/// None of this is a sign of a slow network.
#[test]
fn good_links_stay_at_the_limit() {
    let lossy = |loss, bursty| Conditions {
        bursty,
        ..Conditions::new(20, loss)
    };
    let uneven = Conditions {
        jitter: ms(50),
        ..Conditions::deep(20.0)
    };
    for conditions in [
        lossy(0.0, false),
        lossy(0.02, false),
        lossy(0.05, true),
        uneven,
    ] {
        let seen = steady(conditions, 4, 16);
        assert_eq!(seen.lowest_kbps, 15_000, "{seen:?}");
        assert!(seen.fewest >= 50 && seen.p95 < 150, "{seen:?}");
    }
}

#[test]
fn bad_wifi() {
    let slow = Conditions::deep(2.0);
    let with_jitter = |jitter| Conditions {
        jitter: ms(jitter),
        ..slow
    };
    let stalls = Conditions {
        stall: ms(400),
        ..slow
    };
    let lossy = Conditions { loss: 0.05, ..slow };
    let bursts = Conditions {
        loss: 0.1,
        bursty: true,
        ..slow
    };
    for (what, conditions, p95) in [
        ("50 ms of jitter", with_jitter(50), 300),
        ("200 ms of jitter", with_jitter(200), 900),
        ("stalls", stalls, 900),
        ("losses", lossy, 500),
        ("bursts of losses", bursts, 700),
    ] {
        let seen = steady(conditions, 5, 25);
        assert!(seen.mean >= 8 && seen.p95 < p95, "{what}: {seen:?}");
        assert!(seen.last_kbps >= 600, "{what}: {seen:?}");
    }
}

/// A longer way is not a queue, so the rate comes back.
#[test]
fn another_route() {
    let near = Conditions::deep(20.0);
    let far = Conditions {
        delay: ms(100),
        ..near
    };
    let seconds = run(&[(0.0, near), (6.0, far)], 30, 7);
    let after = seen(&seconds[8..]);
    assert!(after.fewest >= 20 && after.p95 < 200, "{after:?}");
    assert_eq!(after.last_kbps, 15_000);
}

/// A download that fills every queue leaves little, but the video does not stop.
#[test]
fn a_download_next_to_it() {
    let with_queue = |mbps, queue| Conditions {
        queue,
        competing: true,
        ..Conditions::deep(mbps)
    };
    let short = steady(with_queue(20.0, 250_000), 5, 25);
    assert!(short.fewest >= 10 && short.p95 < 300, "{short:?}");
    // Its queue alone is 2 s long.
    let long = steady(with_queue(4.0, 1 << 20), 5, 30);
    assert!(long.mean >= 5 && long.median < 1000, "{long:?}");
}

#[test]
#[ignore = "only prints a table, for changes to `rate`: run it by hand with --release --nocapture"]
fn table() {
    let deep = Conditions::deep;
    let good = |loss| Conditions::new(20, loss);
    let jitter = |mbps, jitter| Conditions {
        jitter: ms(jitter),
        ..deep(mbps)
    };
    let stalls = |mbps| Conditions {
        stall: ms(400),
        ..deep(mbps)
    };
    let queue = |mbps, queue| Conditions {
        queue,
        ..deep(mbps)
    };
    let loss = |loss, bursty| Conditions {
        loss,
        bursty,
        ..deep(2.0)
    };
    let shared = |mbps, bytes| Conditions {
        competing: true,
        ..queue(mbps, bytes)
    };
    for (name, conditions) in [
        ("40 Mbps, 20 ms", good(0.0)),
        ("  2% lost", good(0.02)),
        ("  15% lost", good(0.15)),
        ("20 Mbps", deep(20.0)),
        ("  jitter 100", jitter(20.0, 100)),
        ("  jitter 200", jitter(20.0, 200)),
        ("  jitter 400", jitter(20.0, 400)),
        ("  stalls", stalls(20.0)),
        ("  download, 250 KB queue", shared(20.0, 250_000)),
        ("4 Mbps, 30 KB queue", queue(4.0, 30_000)),
        ("  download, 100 KB queue", shared(4.0, 100_000)),
        ("  download, 1 MB queue", shared(4.0, 1 << 20)),
        ("2 Mbps", deep(2.0)),
        ("  jitter 50", jitter(2.0, 50)),
        ("  jitter 100", jitter(2.0, 100)),
        ("  jitter 200", jitter(2.0, 200)),
        ("  jitter 400", jitter(2.0, 400)),
        ("  stalls", stalls(2.0)),
        ("  5% lost", loss(0.05, false)),
        ("  10% lost in bursts", loss(0.1, true)),
        ("  8 KB queue", queue(2.0, 8_000)),
        ("1 Mbps", deep(1.0)),
        ("  stalls", stalls(1.0)),
        ("0.5 Mbps", deep(0.5)),
        ("0.35 Mbps", deep(0.35)),
    ] {
        for seed in [1, 2] {
            let seen = seen(&run(&[(0.0, conditions)], 30, seed)[5..]);
            println!("{name:25} {seen:?}");
        }
    }
    println!("20 Mbps, 1 from 8 s, 20 from 20 s");
    let script = [(0.0, deep(20.0)), (8.0, deep(1.0)), (20.0, deep(20.0))];
    for (number, second) in run(&script, 36, 7).chunks(1).enumerate() {
        println!("{number:3} s {:?}", seen(second));
    }
}
