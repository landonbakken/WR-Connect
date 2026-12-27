//! How the video follows what the network can carry, over whole simulated connections.
//!
//! Before it followed anything, the same path at a steady 1 Mbps gave 3 to 4 pictures a second that
//! were up to 7 s late: everything of the first 75 ms went into the queue, the round trip then
//! included that queue, and so ever more was allowed.

use super::link::Conditions;
use super::ms;
use super::simulation::{Also, Second, run, run_with};

/// Of some seconds together.
#[derive(Debug)]
struct Seen {
    /// In the second with the fewest.
    fewest: usize,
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

#[test]
fn long_pauses_of_the_wifi() {
    let pauses = |mbps| Conditions {
        stall: ms(4_000),
        ..Conditions::deep(mbps)
    };
    for (mbps, least) in [(5.0, 2_500), (2.0, 1_000)] {
        let seconds = run(&[(0.0, pauses(mbps))], 40, 7);
        let kbps: Vec<_> = seconds[5..].iter().map(|s| s.target_kbps).collect();
        assert!(kbps.iter().all(|kbps| *kbps >= least), "{mbps}: {kbps:?}");
    }
}

#[test]
fn a_desktop_with_sudden_changes() {
    // With a rate that also rose while a third of it was used, 2 Mbps gave 4.5 Mbps and 419 ms.
    for (mbps, most_kbps) in [(2.0, 3_800), (20.0, 15_000)] {
        let seconds = run_with(&[(0.0, Conditions::deep(mbps))], 30, 7, Also::Desktop);
        let longest = seconds[4..].iter().flat_map(|s| &s.delays).max();
        let kbps: Vec<_> = seconds[4..].iter().map(|s| s.target_kbps).collect();
        assert!(*longest.unwrap() < 300, "{mbps}: {longest:?} {kbps:?}");
        assert!(
            kbps.iter().all(|kbps| *kbps <= most_kbps),
            "{mbps}: {kbps:?}"
        );
        // A fast network is still found out.
        assert!(mbps < 20.0 || kbps.last() > Some(&10_000), "{kbps:?}");
    }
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
