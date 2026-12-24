//! Media Foundation H.264: hardware encoder, Microsoft's software encoder, and the MP4 clip.

use super::capture::{Gpu, HEIGHT, WIDTH};
use super::{Explain, Outcome, wide};
use crate::frame::{luma_is_black, sequence_header};
use crate::results::ClipCheck;
use std::mem::ManuallyDrop;
use std::path::Path;
use std::time::Instant;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface, PWSTR};

pub const FPS: u32 = 60;
const BITRATE: u32 = 15_000_000;
/// One frame in units of 100 nanoseconds.
const FRAME_TIME: i64 = 10_000_000 / FPS as i64;

pub enum Picture<'a> {
    Texture(&'a ID3D11Texture2D),
    /// NV12 without row padding.
    Memory(&'a [u8]),
}

/// One encoded frame.
pub struct Packet {
    pub index: usize,
    pub key: bool,
    pub data: Vec<u8>,
    pub done: Instant,
}

pub struct Encoder {
    pub name: String,
    /// Settings the encoder refused. Not fatal, but worth knowing.
    pub refused: Vec<String>,
    transform: IMFTransform,
    /// Only hardware encoders work through events.
    events: Option<IMFMediaEventGenerator>,
    wanted: u32,
    drained: bool,
    own_samples: bool,
    output_size: u32,
    _manager: Option<IMFDXGIDeviceManager>,
}

fn size(width: u32, height: u32) -> u64 {
    u64::from(width) << 32 | u64::from(height)
}

fn video_type(subtype: &GUID) -> Outcome<IMFMediaType> {
    // SAFETY: plain attribute writes on a new object.
    unsafe {
        (|| -> windows::core::Result<IMFMediaType> {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, size(WIDTH, HEIGHT))?;
            t.SetUINT64(&MF_MT_FRAME_RATE, size(FPS, 1))?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, size(1, 1))?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
            t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
            t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            Ok(t)
        })()
    }
    .explain("describing the video format")
}

fn h264_type() -> Outcome<IMFMediaType> {
    let t = video_type(&MFVideoFormat_H264)?;
    // SAFETY: plain attribute writes.
    unsafe {
        t.SetUINT32(&MF_MT_AVG_BITRATE, BITRATE)
            .and_then(|()| t.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32))
    }
    .explain("describing the H.264 format")?;
    Ok(t)
}

fn friendly_name(activate: &IMFActivate) -> String {
    let mut text = PWSTR::null();
    let mut length = 0;
    // SAFETY: Windows allocates the string; it is copied, then freed once.
    unsafe {
        if activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut text, &mut length)
            .is_err()
        {
            return "unnamed hardware encoder".into();
        }
        let name = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0 as _));
        name
    }
}

/// Hardware H.264 encoders that belong to this graphics card.
fn find_hardware(gpu: &Gpu) -> Outcome<Vec<IMFActivate>> {
    let info = |subtype| MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let (input, output) = (info(MFVideoFormat_NV12), info(MFVideoFormat_H264));
    let mut luid = [0u8; 8];
    luid[..4].copy_from_slice(&gpu.luid.LowPart.to_ne_bytes());
    luid[4..].copy_from_slice(&gpu.luid.HighPart.to_ne_bytes());
    let what = "looking for a hardware encoder";
    // SAFETY: Windows allocates the array. Each entry is moved out once, then it is freed.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1).explain(what)?;
        let attributes = attributes.ok_or("looking for a hardware encoder gave nothing")?;
        attributes
            .SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid)
            .explain(what)?;
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0;
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &attributes,
            &mut list,
            &mut count,
        )
        .explain(what)?;
        if list.is_null() {
            return Ok(Vec::new());
        }
        let found = (0..count as usize)
            .filter_map(|i| std::ptr::read(list.add(i)))
            .collect();
        CoTaskMemFree(Some(list as _));
        Ok(found)
    }
}

impl Encoder {
    pub fn hardware(gpu: &Gpu) -> Outcome<Self> {
        let found = find_hardware(gpu)?;
        let Some(activate) = found.first() else {
            return Err(format!(
                "Windows offers no hardware H.264 encoder for {}",
                gpu.name
            ));
        };
        let name = friendly_name(activate);
        let within = |what: &str| format!("{name}: {what}");
        // SAFETY: COM calls on live objects, in the order the documentation asks for.
        unsafe {
            let transform: IMFTransform = activate
                .ActivateObject()
                .explain(&within("starting the encoder"))?;
            let attributes = transform
                .GetAttributes()
                .explain(&within("reading the encoder's settings"))?;
            attributes
                .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                .explain(&within("unlocking the encoder"))?;
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)
                .explain("sharing the graphics card with the encoder")?;
            let manager = manager.ok_or("sharing the graphics card gave nothing")?;
            manager
                .ResetDevice(&gpu.device, token)
                .explain("sharing the graphics card with the encoder")?;
            transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .explain(&within("giving the encoder the graphics card"))?;
            let events = transform
                .cast()
                .explain(&within("listening to the encoder"))?;
            Self::begin(name.clone(), transform, Some(events), Some(manager))
        }
    }

    pub fn software() -> Outcome<Self> {
        // SAFETY: a documented Windows component.
        let transform: IMFTransform =
            unsafe { CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER) }
                .explain("starting Microsoft's software encoder")?;
        Self::begin(
            "Microsoft software H.264 encoder".into(),
            transform,
            None,
            None,
        )
    }

    fn begin(
        name: String,
        transform: IMFTransform,
        events: Option<IMFMediaEventGenerator>,
        manager: Option<IMFDXGIDeviceManager>,
    ) -> Outcome<Self> {
        let within = |what: &str| format!("{name}: {what}");
        // SAFETY: COM calls on live objects. The output type is set before the input type, and
        // codec settings before both, as the documentation asks.
        unsafe {
            let codec: ICodecAPI = transform
                .cast()
                .explain(&within("opening the encoder's settings"))?;
            let settings: [(&str, GUID, VARIANT); 5] = [
                (
                    "constant bitrate",
                    CODECAPI_AVEncCommonRateControlMode,
                    (eAVEncCommonRateControlMode_CBR.0 as u32).into(),
                ),
                ("bitrate", CODECAPI_AVEncCommonMeanBitRate, BITRATE.into()),
                ("low latency", CODECAPI_AVLowLatencyMode, true.into()),
                (
                    "no B-frames",
                    CODECAPI_AVEncMPVDefaultBPictureCount,
                    0u32.into(),
                ),
                (
                    "a keyframe every 2 seconds",
                    CODECAPI_AVEncMPVGOPSize,
                    (FPS * 2).into(),
                ),
            ];
            let refused = settings
                .iter()
                .filter_map(|(what, id, value)| codec.SetValue(id, value).explain(what).err())
                .collect();
            transform
                .SetOutputType(0, &h264_type()?, 0)
                .explain(&within("choosing 1080p60 H.264"))?;
            transform
                .SetInputType(0, &video_type(&MFVideoFormat_NV12)?, 0)
                .explain(&within("choosing the NV12 input format"))?;
            let info = transform
                .GetOutputStreamInfo(0)
                .explain(&within("reading the output format"))?;
            let own =
                MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
            for message in [
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                transform
                    .ProcessMessage(message, 0)
                    .explain(&within("starting to encode"))?;
            }
            Ok(Self {
                name,
                refused,
                transform,
                events,
                wanted: 0,
                drained: false,
                own_samples: info.dwFlags & own as u32 != 0,
                output_size: info.cbSize.max(WIDTH * HEIGHT * 3 / 2),
                _manager: manager,
            })
        }
    }

    pub fn is_hardware(&self) -> bool {
        self.events.is_some()
    }

    pub fn wants_input(&self) -> bool {
        self.events.is_none() || self.wanted > 0
    }

    /// True once everything has come out after `finish`.
    pub fn is_drained(&self) -> bool {
        self.drained
    }

    pub fn submit(&mut self, picture: Picture, index: usize) -> Outcome<()> {
        let what = "giving the encoder a frame";
        // SAFETY: buffers are sized for what is written into them.
        unsafe {
            let buffer = match picture {
                Picture::Texture(texture) => {
                    let buffer =
                        MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)
                            .explain(what)?;
                    let length = buffer
                        .cast::<IMF2DBuffer>()
                        .and_then(|b| b.GetContiguousLength())
                        .explain(what)?;
                    buffer.SetCurrentLength(length).explain(what)?;
                    buffer
                }
                Picture::Memory(data) => memory_buffer(data).explain(what)?,
            };
            let sample = MFCreateSample().explain(what)?;
            sample.AddBuffer(&buffer).explain(what)?;
            sample
                .SetSampleTime(index as i64 * FRAME_TIME)
                .explain(what)?;
            sample.SetSampleDuration(FRAME_TIME).explain(what)?;
            self.transform.ProcessInput(0, &sample, 0).explain(what)?;
        }
        self.wanted = self.wanted.saturating_sub(1);
        Ok(())
    }

    /// Tells the encoder that no more frames will come.
    pub fn finish(&mut self) -> Outcome<()> {
        // SAFETY: COM calls on a live object.
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)
                .and_then(|()| self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0))
        }
        .explain("finishing the video")?;
        self.wanted = 0;
        Ok(())
    }

    /// Collects everything that is ready, without waiting.
    pub fn collect(&mut self, out: &mut Vec<Packet>) -> Outcome<()> {
        let Some(events) = self.events.clone() else {
            while let Some(packet) = self.take()? {
                out.push(packet);
            }
            return Ok(());
        };
        loop {
            // SAFETY: COM calls on live objects.
            let event = unsafe {
                match events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(event) => event,
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                    Err(e) => return Err(e).explain("listening to the encoder"),
                }
            };
            // SAFETY: as above. The status carries errors from the encoder's own threads.
            let (kind, status) = unsafe {
                (
                    event.GetType().explain("listening to the encoder")?,
                    event.GetStatus().explain("listening to the encoder")?,
                )
            };
            status.ok().explain("encoding")?;
            let kind = MF_EVENT_TYPE(kind as i32);
            if kind == METransformNeedInput {
                self.wanted += 1;
            } else if kind == METransformHaveOutput {
                out.extend(self.take()?);
            } else if kind == METransformDrainComplete {
                self.drained = true;
            }
        }
    }

    /// Takes one encoded frame, or `None` if the encoder needs more input first.
    fn take(&mut self) -> Outcome<Option<Packet>> {
        let what = "taking video from the encoder";
        // SAFETY: the sample and event list in the output structure are taken out exactly once.
        unsafe {
            let sample = if self.own_samples {
                None
            } else {
                let sample = MFCreateSample().explain(what)?;
                let buffer = MFCreateMemoryBuffer(self.output_size).explain(what)?;
                sample.AddBuffer(&buffer).explain(what)?;
                Some(sample)
            };
            let mut output = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(sample),
                ..Default::default()
            }];
            let mut status = 0;
            let result = self.transform.ProcessOutput(0, &mut output, &mut status);
            let done = Instant::now();
            let sample = ManuallyDrop::take(&mut output[0].pSample);
            drop(ManuallyDrop::take(&mut output[0].pEvents));
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let new = self
                        .transform
                        .GetOutputAvailableType(0, 0)
                        .explain("reading the encoder's new format")?;
                    self.transform
                        .SetOutputType(0, &new, 0)
                        .explain("accepting the encoder's new format")?;
                    return Ok(None);
                }
                Err(e) => return Err(e).explain(what),
            }
            let sample = sample.ok_or("the encoder reported a frame but gave nothing")?;
            let time = sample.GetSampleTime().explain(what)?;
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            let data = read_sample(&sample).explain(what)?;
            Ok(Some(Packet {
                index: ((time.max(0) + FRAME_TIME / 2) / FRAME_TIME) as usize,
                key,
                data,
                done,
            }))
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: last use of the encoder. Hardware encoders must be told to shut down.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

unsafe fn memory_buffer(data: &[u8]) -> windows::core::Result<IMFMediaBuffer> {
    // SAFETY: the buffer is created with exactly the length that is copied in.
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut to = std::ptr::null_mut();
        buffer.Lock(&mut to, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        Ok(buffer)
    }
}

unsafe fn read_sample(sample: &IMFSample) -> windows::core::Result<Vec<u8>> {
    // SAFETY: only the reported length is read, while the buffer is locked.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut from, mut length) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut from, None, Some(&mut length))?;
        let data = std::slice::from_raw_parts(from, length as usize).to_vec();
        buffer.Unlock()?;
        Ok(data)
    }
}

/// Saves the packets as an MP4 that ordinary players open. Nothing is encoded again.
pub fn save_clip(path: &Path, packets: &[Packet]) -> Outcome<()> {
    let what = "saving the clip";
    let header = packets
        .first()
        .and_then(|p| sequence_header(&p.data))
        .ok_or("the video does not start with the headers a player needs")?;
    // SAFETY: COM calls on live objects.
    unsafe {
        let writer = MFCreateSinkWriterFromURL(&wide(path), None, None).explain(what)?;
        let format = h264_type()?;
        format
            .SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &header)
            .explain(what)?;
        let stream = writer.AddStream(&format).explain(what)?;
        writer
            .SetInputMediaType(stream, &format, None)
            .explain(what)?;
        writer.BeginWriting().explain(what)?;
        for packet in packets {
            let sample = MFCreateSample().explain(what)?;
            let buffer = memory_buffer(&packet.data).explain(what)?;
            sample.AddBuffer(&buffer).explain(what)?;
            sample
                .SetSampleTime(packet.index as i64 * FRAME_TIME)
                .explain(what)?;
            sample.SetSampleDuration(FRAME_TIME).explain(what)?;
            sample
                .SetUINT32(&MFSampleExtension_CleanPoint, packet.key.into())
                .explain(what)?;
            writer.WriteSample(stream, &sample).explain(what)?;
        }
        writer.Finalize().explain(what)
    }
}

/// Decodes the start of the saved clip and checks that it shows something.
pub fn check_clip(path: &Path) -> ClipCheck {
    /// Enough to be past the first frames.
    const FRAMES: usize = 30;
    let what = "playing the clip back";
    let decoded = || -> Outcome<Vec<u8>> {
        // SAFETY: COM calls on live objects with valid out pointers.
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&wide(path), None).explain(what)?;
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let format = MFCreateMediaType().explain(what)?;
            format
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .explain(what)?;
            format
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .explain(what)?;
            reader
                .SetCurrentMediaType(stream, None, &format)
                .explain(what)?;
            let mut last = None;
            let mut frames = 0;
            while frames < FRAMES {
                let (mut flags, mut sample) = (0, None);
                reader
                    .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .explain(what)?;
                if let Some(sample) = sample {
                    last = Some(sample);
                    frames += 1;
                } else if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            let last = last.ok_or("the clip holds no picture")?;
            read_sample(&last).explain(what)
        }
    };
    match decoded() {
        Err(why) => ClipCheck::NotChecked(why),
        // The brightness plane comes first.
        Ok(data) => match data.get(..(WIDTH * HEIGHT) as usize) {
            None => ClipCheck::NotChecked("the decoded picture is too small".into()),
            Some(luma) if luma_is_black(luma) => ClipCheck::Black,
            Some(_) => ClipCheck::ShowsPicture,
        },
    }
}
