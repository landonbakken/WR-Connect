//! The volume keys belong to this computer, whatever else is held and whether or not immersive mode
//! is on. The keys are made up here, so nothing changes the real volume.

use std::time::Instant;

use sdl3::event::Event;
use sdl3::keyboard::{Mod, Scancode};
use wr_connect_client::input::{Controls, key_for};
use wr_connect_protocol::messages::{Input, InputQueue};

const VOLUME: [Scancode; 3] = [Scancode::VolumeUp, Scancode::VolumeDown, Scancode::Mute];

fn event(scancode: Scancode, down: bool, repeat: bool) -> Event {
    let (timestamp, window_id, which, raw) = (0, 0, 0, 0);
    let (keycode, scancode, keymod) = (None, Some(scancode), Mod::NOMOD);
    match down {
        true => Event::KeyDown {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        },
        false => Event::KeyUp {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        },
    }
}

#[test]
fn the_host_never_gets_a_volume_key() {
    for immersive in [true, false] {
        let mut controls = Controls::new(Instant::now());
        let mut queue = InputQueue::default();
        controls.set_immersive(immersive, &mut queue);
        controls.event(&event(Scancode::W, true, false), None, &mut queue);
        assert!(queue.pop() == Some(Input::ReleaseAll));
        assert!(queue.pop().is_some());

        for scancode in VOLUME {
            for (down, repeat) in [(true, false), (true, true), (false, false)] {
                controls.event(&event(scancode, down, repeat), None, &mut queue);
                assert!(queue.pop().is_none(), "{scancode:?}");
            }
            controls.event(&event(scancode, true, false), None, &mut queue);
        }
        // Not as a held key either.
        controls.tick(controls.next_heartbeat(), &mut queue);
        let keys = vec![key_for(Scancode::W).unwrap()];
        let buttons = Vec::new();
        assert!(queue.pop() == Some(Input::Heartbeat { keys, buttons }));
    }
}
