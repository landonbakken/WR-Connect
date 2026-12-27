//! Turns encoded video frames into pictures.

use crate::picture::Picture;
use std::ffi::{CStr, c_char, c_int};
use std::ptr::{NonNull, null};
use std::slice;

///
/// The host must send:
/// - each frame complete, in one piece;
/// - SPS and PPS with every keyframe, because decoding starts again from there after an error;
/// - `max_num_reorder_frames = 0` in the SPS, or FFmpeg holds pictures back and gives none at once;
/// - slices made of whole rows of macroblocks;
/// - limited-range 4:2:0 in BT.709 (or no color matrix named), at most 1920x1080.
pub trait Decoder {
    /// Decodes one whole H.264 frame, with start codes (Annex B), and returns the picture of that
    /// same frame. After an error, ask the host for a keyframe: everything before the next one
    /// gives an error too.
    fn decode(&mut self, frame: &[u8]) -> Result<Picture<'_>, String>;

    /// What the statistics call it.
    fn name(&self) -> &'static str;
}

/// The graphics hardware's interface as FFmpeg knows it, and what the statistics call it.
#[cfg(windows)]
const HARDWARE: Option<(&CStr, &str)> = Some((c"d3d11va", "hardware (D3D11VA)"));
#[cfg(not(windows))]
const HARDWARE: Option<(&CStr, &str)> = None;

/// Decodes on the hardware until it fails once, and on the processor from the next keyframe on.
pub struct Fallback<H> {
    hardware: Option<H>,
    failed: bool,
    software: FfmpegDecoder,
}

impl Fallback<FfmpegDecoder> {
    /// Opens the hardware only if it is `wanted`. Without it, the processor does everything.
    pub fn open(wanted: bool) -> Result<Self, String> {
        let hardware = match wanted {
            false => None,
            true => FfmpegDecoder::hardware()
                .inspect_err(|why| eprintln!("{why} The processor does it instead."))
                .ok(),
        };
        Self::new(hardware)
    }
}

impl<H: Decoder> Fallback<H> {
    pub fn new(hardware: Option<H>) -> Result<Self, String> {
        Ok(Self {
            hardware,
            failed: false,
            software: FfmpegDecoder::software()?,
        })
    }
}

impl<H: Decoder> Decoder for Fallback<H> {
    fn decode(&mut self, frame: &[u8]) -> Result<Picture<'_>, String> {
        if self.failed {
            self.hardware = None;
        }
        match &mut self.hardware {
            // Frames come whole and in order, so an error is hardly ever the video's fault. If it
            // is, software says what is wrong at the next keyframe.
            Some(hardware) => hardware.decode(frame).map_err(|why| {
                self.failed = true;
                format!("{why} From now on the processor decodes the video.")
            }),
            None => self.software.decode(frame),
        }
    }

    fn name(&self) -> &'static str {
        match &self.hardware {
            Some(hardware) if !self.failed => hardware.name(),
            _ => self.software.name(),
        }
    }
}

/// Decodes with FFmpeg.
pub struct FfmpegDecoder {
    raw: NonNull<RawDecoder>,
    name: &'static str,
    /// True at the start and after an error.
    needs_keyframe: bool,
}

impl FfmpegDecoder {
    /// On the processor.
    pub fn software() -> Result<Self, String> {
        Self::open(None, "software")
            .ok_or_else(|| "There is not enough memory to decode video.".into())
    }

    /// On the graphics hardware. Whether it can decode this video shows only at the first frame.
    pub fn hardware() -> Result<Self, String> {
        HARDWARE
            .and_then(|(interface, name)| Self::open(Some(interface), name))
            .ok_or_else(|| "The graphics hardware cannot decode video.".into())
    }

    fn open(hardware: Option<&CStr>, name: &'static str) -> Option<Self> {
        // SAFETY: it takes null or text that ends with a zero, which it only reads during the
        // call, and returns null or a decoder that is ours alone.
        let raw = unsafe { wr_decoder_open(hardware.map_or(null(), CStr::as_ptr)) };
        NonNull::new(raw).map(|raw| Self {
            raw,
            name,
            needs_keyframe: true,
        })
    }
}

impl Decoder for FfmpegDecoder {
    fn name(&self) -> &'static str {
        self.name
    }

    fn decode(&mut self, frame: &[u8]) -> Result<Picture<'_>, String> {
        if self.needs_keyframe && !is_keyframe(frame) {
            return Err("The video cannot continue until the next keyframe.".into());
        }
        self.needs_keyframe = true;
        let size = c_int::try_from(frame.len()).map_err(|_| "A video frame is too long.")?;
        let mut raw = RawPicture {
            planes: [null(); 3],
            width: 0,
            height: 0,
            strides: [0; 3],
        };
        // SAFETY: the decoder is open, `frame` has `size` bytes, which are only read during the
        // call, and `raw` has the layout that the C code writes.
        let result =
            unsafe { wr_decoder_decode(self.raw.as_ptr(), frame.as_ptr(), size, &mut raw) };
        explain(result)?;
        self.needs_keyframe = false;

        let (width, height) = (raw.width as u32, raw.height as u32);
        let plane = |i: usize, rows: u32| {
            let length = raw.strides[i] as usize * rows as usize;
            // SAFETY: the C code checked that this many bytes are there. They stay unchanged until
            // the next call, which cannot happen while the picture borrows `self`.
            unsafe { slice::from_raw_parts(raw.planes[i], length) }
        };
        Ok(Picture {
            width,
            height,
            y: plane(0, height),
            u: plane(1, height.div_ceil(2)),
            v: plane(2, height.div_ceil(2)),
            y_stride: raw.strides[0] as usize,
            uv_stride: raw.strides[1] as usize,
        })
    }
}

impl Drop for FfmpegDecoder {
    fn drop(&mut self) {
        // SAFETY: the decoder is open, and nothing uses it after this.
        unsafe { wr_decoder_close(self.raw.as_ptr()) }
    }
}

// SAFETY: FFmpeg lets any thread use a decoder, as long as only one does at a time.
unsafe impl Send for FfmpegDecoder {}

/// Whether the first slice in the frame is part of a keyframe (IDR).
fn is_keyframe(frame: &[u8]) -> bool {
    frame
        .windows(4)
        .filter(|bytes| bytes.starts_with(&[0, 0, 1]))
        .map(|bytes| bytes[3] & 0x1f)
        .find(|kind| (1..=5).contains(kind))
        == Some(5)
}

fn explain(result: c_int) -> Result<(), String> {
    Err(match result {
        0 => return Ok(()),
        1 => "A video frame was damaged.",
        2 => "The video is larger than 1920x1080.",
        3 => {
            "The video's colors are not in the format that WR-Connect uses (limited-range 4:2:0, \
             BT.709)."
        }
        4 => "A video frame did not give a picture straight away.",
        5 => "The video decoder could not start.",
        6 => "The video is set to reorder frames, so pictures would come late.",
        _ => "The graphics hardware could not decode a video frame.",
    }
    .into())
}

/// The C code's `struct wr_decoder`, only ever used through a pointer.
#[repr(C)]
struct RawDecoder {
    _private: [u8; 0],
}

/// The C code's `struct wr_picture`.
#[repr(C)]
struct RawPicture {
    planes: [*const u8; 3],
    width: c_int,
    height: c_int,
    strides: [c_int; 3],
}

unsafe extern "C" {
    fn wr_decoder_open(hardware: *const c_char) -> *mut RawDecoder;
    fn wr_decoder_decode(
        decoder: *mut RawDecoder,
        data: *const u8,
        size: c_int,
        picture: &mut RawPicture,
    ) -> c_int;
    fn wr_decoder_close(decoder: *mut RawDecoder);
}
