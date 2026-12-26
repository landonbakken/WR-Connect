//! Only CELT is decoded, whatever a packet says about itself.

use wr_connect_protocol::sound::{FULL_KBPS, LOW_KBPS, PACKET_VALUES};
use wr_connect_sound::{Decoder, Encoder};

#[test]
fn only_celt_is_decoded() {
    let mut decoder = Decoder::new().unwrap();
    for kbps in [FULL_KBPS, LOW_KBPS] {
        let mut encoder = Encoder::new(kbps).unwrap();
        for loud in [0.0, 0.5] {
            let data = encoder.encode(&[loud; PACKET_VALUES]).unwrap();
            assert!(data[0] >= 0x80);
            decoder.decode(Some(&data)).unwrap();
        }
    }
    // SILK alone and both together, which the decoder itself would take.
    for first in 0..0x80 {
        assert!(decoder.decode(Some(&[first, 0, 0])).is_err(), "{first}");
    }
    assert!(decoder.decode(Some(&[])).is_err());
    decoder.decode(None).unwrap();
}
