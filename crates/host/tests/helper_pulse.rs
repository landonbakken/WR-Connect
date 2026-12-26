//! When a sound thread counts as hung, with made-up times.
#![cfg(windows)]

use std::time::{Duration, Instant};

use wr_connect_host::roles::helper::pulse::{HUNG_AFTER, Pulse, Watch};

const SECOND: Duration = Duration::from_secs(1);

struct Test {
    pulse: Pulse,
    watch: Watch,
    now: Instant,
}

impl Test {
    fn new() -> Self {
        let (pulse, now) = (Pulse::default(), Instant::now());
        let watch = Watch::new(pulse.clone(), now);
        Self { pulse, watch, now }
    }

    /// Looks every second, and says after how many it counts as hung.
    fn look(&mut self, seconds: u32, works: bool) -> Option<u32> {
        (1..=seconds).find(|_| {
            self.now += SECOND;
            if works {
                self.pulse.beat();
            }
            self.watch.is_hung(self.now)
        })
    }
}

#[test]
fn only_one_that_stops_while_it_works_is_hung() {
    let limit = HUNG_AFTER.as_secs() as u32;
    let mut test = Test::new();
    // Without a client, however long.
    assert_eq!(test.look(3600, false), None);
    assert_eq!(test.look(3600, true), None);
    // A slow call.
    assert_eq!(test.look(limit - 1, false), None);
    assert_eq!(test.look(1, true), None);
    // Waiting for the next client is no hang.
    test.pulse.rest();
    assert_eq!(test.look(3600, false), None);
    test.pulse.beat();
    assert_eq!(test.look(3600, false), Some(limit + 1));
}

#[test]
fn a_pause_of_the_whole_pc_is_no_hang() {
    let mut test = Test::new();
    test.pulse.beat();
    assert_eq!(test.look(10, false), None);
    test.now += Duration::from_secs(3600);
    assert_eq!(test.look(HUNG_AFTER.as_secs() as u32, false), None);
    assert_eq!(test.look(1, false), Some(1));
}
