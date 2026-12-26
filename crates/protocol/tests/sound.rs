//! The sound packet, and how much sound goes next to how much video.

use wr_connect_protocol::sound::*;

fn packet(data: Option<Vec<u8>>) -> Packet {
    Packet {
        number: 0x0102_0304,
        captured_us: 0x0506_0708_090A_0B0C,
        data,
    }
}

#[test]
fn there_and_back() {
    let sound = packet(Some(vec![0xAA, 0xBB]));
    let bytes = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0xAA, 0xBB];
    assert!(sound.to_bytes() == bytes);
    assert!(Packet::from_bytes(&bytes) == Some(sound));

    let silence = packet(None);
    let bytes = [1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    assert!(silence.to_bytes() == bytes);
    assert!(Packet::from_bytes(&bytes) == Some(silence));

    let largest = packet(Some(vec![7; MAX_DATA_LEN]));
    assert!(Packet::from_bytes(&largest.to_bytes()) == Some(largest));
}

#[test]
fn malformed_ones_are_refused() {
    let good = packet(Some(vec![7; MAX_DATA_LEN])).to_bytes();
    // Cut off anywhere in the header, or without any sound after it.
    for length in 0..=HEADER_LEN {
        assert!(Packet::from_bytes(&good[..length]).is_none(), "{length}");
    }
    let with = |kind| {
        let mut bytes = good.clone();
        bytes[0] = kind;
        bytes
    };
    // Silence with data, and kinds that do not exist.
    for kind in 1..=u8::MAX {
        assert!(Packet::from_bytes(&with(kind)).is_none(), "{kind}");
    }
    let mut long = good.clone();
    long.push(0);
    assert!(Packet::from_bytes(&long).is_none());
    assert!(packet(Some(Vec::new())).check().is_err());
    assert!(packet(Some(vec![0; MAX_DATA_LEN + 1])).check().is_err());
}

#[test]
fn little_video_means_less_sound() {
    assert_eq!(kbps_beside(5_000, FULL_KBPS), FULL_KBPS);
    assert_eq!(kbps_beside(1_000, FULL_KBPS), FULL_KBPS);
    assert_eq!(kbps_beside(999, FULL_KBPS), LOW_KBPS);
    // What less sound leaves to the video does not bring it back at once.
    assert_eq!(kbps_beside(1_100, LOW_KBPS), LOW_KBPS);
    assert_eq!(kbps_beside(1_501, LOW_KBPS), FULL_KBPS);
}
