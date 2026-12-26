//! Opus with the settings that both sides use: 48 kHz stereo in packets of 10 ms, as
//! [`wr_connect_protocol::sound`] describes. Samples are between -1 and 1.
//!
//! The settings leave only CELT, the part of Opus for music, which adds 2.5 ms of delay.

use std::ptr::{NonNull, null};

use unsafe_libopus::{
    OPUS_APPLICATION_RESTRICTED_LOWDELAY, OPUS_OK, OPUS_SET_BITRATE_REQUEST, OPUS_SET_VBR_REQUEST,
    OpusDecoder, OpusEncoder, opus_decode_float, opus_decoder_create, opus_decoder_destroy,
    opus_encode_float, opus_encoder_create, opus_encoder_ctl, opus_encoder_destroy,
};
use wr_connect_protocol::sound::{CHANNELS, MAX_DATA_LEN, PACKET_VALUES, RATE, data_len};

/// The sound of one packet: left, right, left and so on.
pub type Samples = [f32; PACKET_VALUES];

const SAMPLES_EACH: i32 = (PACKET_VALUES / CHANNELS) as i32;

pub struct Encoder(NonNull<OpusEncoder>);

// SAFETY: it is plain memory that nothing else points to, and changing it takes `&mut`.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new(kbps: u32) -> Result<Self, String> {
        let mut error = OPUS_OK;
        // SAFETY: a valid out pointer.
        let encoder = unsafe {
            opus_encoder_create(
                RATE as i32,
                CHANNELS as i32,
                OPUS_APPLICATION_RESTRICTED_LOWDELAY,
                &mut error,
            )
        };
        let encoder = NonNull::new(encoder).ok_or_else(|| failed("start encoding", error))?;
        let mut encoder = Self(encoder);
        // Always the same size, so that the video can leave exact room for it.
        // SAFETY: the encoder is alive, and this request takes one `i32`.
        let result = unsafe { opus_encoder_ctl!(encoder.0.as_ptr(), OPUS_SET_VBR_REQUEST, 0) };
        check("start encoding", result)?;
        encoder.set_kbps(kbps)?;
        Ok(encoder)
    }

    /// Can change at any time. The decoder needs to know nothing about it.
    pub fn set_kbps(&mut self, kbps: u32) -> Result<(), String> {
        let bits = data_len(kbps) as i32 * 8 * 100;
        // SAFETY: the encoder is alive, and this request takes one `i32`.
        let result = unsafe { opus_encoder_ctl!(self.0.as_ptr(), OPUS_SET_BITRATE_REQUEST, bits) };
        check("change the sound's bitrate", result).map(drop)
    }

    pub fn encode(&mut self, samples: &Samples) -> Result<Vec<u8>, String> {
        let mut data = vec![0; MAX_DATA_LEN];
        // SAFETY: the encoder is alive. It reads as many samples as one packet has, and writes no
        // more than the length it is given.
        let length = unsafe {
            opus_encode_float(
                self.0.as_ptr(),
                samples.as_ptr(),
                SAMPLES_EACH,
                data.as_mut_ptr(),
                MAX_DATA_LEN as i32,
            )
        };
        data.truncate(check("encode sound", length)? as usize);
        Ok(data)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: it is not used after this.
        unsafe { opus_encoder_destroy(self.0.as_ptr()) }
    }
}

pub struct Decoder(NonNull<OpusDecoder>);

// SAFETY: it is plain memory that nothing else points to, and changing it takes `&mut`.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Result<Self, String> {
        let mut error = OPUS_OK;
        // SAFETY: a valid out pointer.
        let decoder = unsafe { opus_decoder_create(RATE as i32, CHANNELS as i32, &mut error) };
        let decoder = NonNull::new(decoder).ok_or_else(|| failed("start decoding", error))?;
        Ok(Self(decoder))
    }

    /// Call it once for each number, in order: with the data of that packet, or with `None` if it was
    /// lost or comes too late, which makes up something that hides the gap. After an error do that too.
    /// Do not call it for silence. A packet that is not only CELT is an error, which also keeps what
    /// hides a gap to CELT.
    pub fn decode(&mut self, data: Option<&[u8]>) -> Result<Samples, String> {
        // The first byte of a packet says what it is, and its top bit is set for CELT alone (RFC 6716,
        // section 3.1).
        if data.is_some_and(|data| data.first().is_none_or(|first| first & 0x80 == 0)) {
            return Err("A sound packet was not of the kind that the host sends.".into());
        }
        let mut samples = [0.0; PACKET_VALUES];
        let (start, length) = data.map_or((null(), 0), |data| (data.as_ptr(), data.len()));
        let length = i32::try_from(length).map_err(|_| "The sound packet is too long.")?;
        // SAFETY: the decoder is alive. It reads only the data, checks it, and writes no more than
        // this many samples for each channel.
        let count = unsafe {
            opus_decode_float(
                self.0.as_ptr(),
                start,
                length,
                samples.as_mut_ptr(),
                SAMPLES_EACH,
                0,
            )
        };
        match check("decode sound", count)? {
            SAMPLES_EACH => Ok(samples),
            _ => Err("A sound packet did not hold 10 ms.".into()),
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: it is not used after this.
        unsafe { opus_decoder_destroy(self.0.as_ptr()) }
    }
}

fn check(what: &str, result: i32) -> Result<i32, String> {
    if result < OPUS_OK {
        return Err(failed(what, result));
    }
    Ok(result)
}

fn failed(what: &str, error: i32) -> String {
    format!("Opus could not {what} (error {error}).")
}
