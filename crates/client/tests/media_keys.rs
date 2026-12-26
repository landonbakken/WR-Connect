//! Which keys the Windows hook takes, and which are passed on to this computer. The hook is not
//! started here, because it would act on the real keyboard, and nothing is passed on, because it
//! would reach the media player.
#![cfg(windows)]

use sdl3::event::Event;
use sdl3::keyboard::{Mod, Scancode};
use wr_connect_client::media_keys::{app_command, command, key_message, takes};

const MEDIA: [(Scancode, u16); 4] = [
    (Scancode::MediaNextTrack, 11),
    (Scancode::MediaPreviousTrack, 12),
    (Scancode::MediaStop, 13),
    (Scancode::MediaPlayPause, 14),
];

fn key(scancode: Scancode, down: bool, repeat: bool) -> Event {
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
fn media_keys_have_windows_commands() {
    for (scancode, number) in MEDIA {
        assert_eq!(command(scancode), Some(number));
    }
    for other in [Scancode::A, Scancode::VolumeUp, Scancode::Mute] {
        assert_eq!(command(other), None);
    }
}

#[test]
fn a_media_key_going_down_is_passed_on_while_the_mode_is_off() {
    for (scancode, number) in MEDIA {
        // The command in the high half, from a key, with nothing else held.
        let message = isize::from(number as i16) << 16;
        assert_eq!(
            app_command(&key(scancode, true, false), false),
            Some(message)
        );
        // With the mode on, only the host acts.
        assert_eq!(app_command(&key(scancode, true, false), true), None);
        assert_eq!(app_command(&key(scancode, true, true), false), None);
        assert_eq!(app_command(&key(scancode, false, false), false), None);
    }
    assert_eq!(app_command(&key(Scancode::A, true, false), false), None);
}

#[test]
fn only_real_media_keys_are_taken() {
    for key in 0..=0xFF {
        // Next, previous, stop and play/pause.
        let media = (0xB0..=0xB3).contains(&key);
        assert_eq!(takes(key, false, false, false), media);
        assert_eq!(takes(key, false, true, false), media);
        assert!(!takes(key, true, false, false));
        // Windows saw this one go down before the mode was turned on.
        assert!(!takes(key, false, true, true));
    }
}

#[test]
fn key_messages_look_like_those_of_windows() {
    assert_eq!(key_message(0x22, true, false), 0x0122_0001);
    assert_eq!(key_message(0x22, true, true) as u32, 0xC122_0001);
    assert_eq!(key_message(0, false, false), 1);
}
