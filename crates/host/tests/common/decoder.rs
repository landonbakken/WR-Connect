//! Microsoft's software H.264 decoder, to look at what the encoders made.

use super::common::Nv12;
use std::mem::ManuallyDrop;
use windows::Win32::Media::MediaFoundation::*;
use wr_connect_host::video::encode::Encoded;
use wr_connect_host::video::media::{Media, sample_bytes};

pub struct Decoder {
    media: &'static Media,
    transform: IMFTransform,
    size: (u32, u32),
    /// Rows in the decoder's buffer, which may be more than the picture has.
    rows: u32,
    row_size: u32,
    /// What the stream says about its colours: matrix and range, as Media Foundation numbers.
    pub colours: Option<(u32, u32)>,
}

impl Decoder {
    pub fn new(size: (u32, u32)) -> Self {
        let media = Media::get().unwrap();
        let transform = media.microsoft(&CLSID_MSH264DecoderMFT).unwrap();
        let input = media.video_type(&MFVideoFormat_H264).unwrap();
        // SAFETY: COM calls on live objects.
        unsafe {
            transform
                .GetAttributes()
                .unwrap()
                .SetUINT32(&MF_LOW_LATENCY, 1)
                .unwrap();
            transform.SetInputType(0, &input, 0).unwrap();
        }
        let mut new = Self {
            media,
            transform,
            size,
            rows: 0,
            row_size: 0,
            colours: None,
        };
        new.choose_output();
        new
    }

    fn choose_output(&mut self) {
        // SAFETY: COM calls on live objects.
        unsafe {
            let format = (0..)
                .map(|i| self.transform.GetOutputAvailableType(0, i).unwrap())
                .find(|t| t.GetGUID(&MF_MT_SUBTYPE).unwrap() == MFVideoFormat_NV12)
                .unwrap();
            self.transform.SetOutputType(0, &format, 0).unwrap();
            let size = format.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
            self.rows = size as u32;
            self.row_size = format
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .unwrap_or((size >> 32) as u32);
            self.colours = format
                .GetUINT32(&MF_MT_YUV_MATRIX)
                .and_then(|m| Ok((m, format.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE)?)))
                .ok();
        }
    }

    /// Decodes one frame. Returns every picture that comes out at once.
    pub fn decode(&mut self, frame: &Encoded) -> Vec<Nv12> {
        let media = self.media;
        let buffer = media.memory(frame.data.len() as u32).unwrap();
        let mut pictures = Vec::new();
        // SAFETY: the buffer is as long as the data copied into it. The sample and events are
        // moved out of the output structure once.
        unsafe {
            let mut to = std::ptr::null_mut();
            buffer.Lock(&mut to, None, None).unwrap();
            std::ptr::copy_nonoverlapping(frame.data.as_ptr(), to, frame.data.len());
            buffer.Unlock().unwrap();
            buffer.SetCurrentLength(frame.data.len() as u32).unwrap();
            let sample = media.sample(&buffer).unwrap();
            sample.SetSampleTime(frame.captured_us as i64 * 10).unwrap();
            self.transform.ProcessInput(0, &sample, 0).unwrap();
            loop {
                let size = self.transform.GetOutputStreamInfo(0).unwrap().cbSize;
                let sample = media.sample(&media.memory(size).unwrap()).unwrap();
                let mut output = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: ManuallyDrop::new(Some(sample)),
                    ..Default::default()
                }];
                let result = self.transform.ProcessOutput(0, &mut output, &mut 0);
                drop(ManuallyDrop::take(&mut output[0].pEvents));
                let sample = ManuallyDrop::take(&mut output[0].pSample).unwrap();
                match result {
                    Ok(()) => pictures.push(self.crop(&sample_bytes(&sample).unwrap())),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.choose_output(),
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return pictures,
                    Err(e) => panic!("{e}"),
                }
            }
        }
    }

    fn crop(&self, data: &[u8]) -> Nv12 {
        let (w, h) = self.size;
        let rows = (0..h).chain(self.rows..self.rows + h / 2);
        let data = rows
            .flat_map(|row| {
                let start = (row * self.row_size) as usize;
                &data[start..start + w as usize]
            })
            .copied()
            .collect();
        Nv12 {
            size: self.size,
            data,
        }
    }
}
