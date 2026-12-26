//! Which keys the Windows hook takes. The hook itself is not started here, because it would act on
//! the real keyboard.
#![cfg(windows)]

use wr_connect_client::media_keys::{key_message, takes};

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
