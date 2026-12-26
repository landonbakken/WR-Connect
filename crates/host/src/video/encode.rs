//! H.264 encoding: the trait, and Media Foundation behind it, in hardware or in software.

use super::fallback::Fallback;
use super::h264::Headers;
use super::media::{Media, sample_bytes};
use super::{Explain, convert, gpu};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface, PWSTR};
use wr_connect_update::Outcome;

pub const START_BITRATE: u32 = 15_000_000;
const FPS: u32 = 60;

/// Frames that may be inside the encoder at once. One texture must stay free to draw on.
const MAX_INSIDE: usize = convert::TEXTURES - 1;

/// An encoder that takes no picture for this long has failed. That includes one that wants more
/// than [`MAX_INSIDE`] pictures before it gives a frame: the software encoder has less delay.
const STUCK: Duration = Duration::from_secs(1);

/// The first keyframe is made with no more than this, which halves it. The frames after it get the
/// real bitrate and sharpen it.
const KEYFRAME_BITRATE: u32 = 300_000;
/// Microsoft's encoder starts again only for a bitrate that differs by more than this factor.
const WORTH_A_START: f64 = 1.5;
/// The finest that a coarse picture may be, from 0 to 51. Text can just be read.
const COARSE: u32 = 40;

/// Parts of a frame that the client can decode at the same time.
const SLICES: u32 = 4;

/// One frame of H.264 with start codes (Annex B).
#[derive(Debug)]
pub struct Encoded {
    pub data: Vec<u8>,
    /// A decoder can start here: the headers (SPS and PPS) are included.
    pub keyframe: bool,
    /// The capture time that was given with the picture.
    pub captured_us: u64,
    pub encode_time: Duration,
}

/// Turns NV12 textures into H.264 without B-frames, so each frame can be shown at once.
///
/// The client's decoder depends on two things. Every keyframe carries the headers (SPS and PPS).
/// And the SPS says that no picture is shown later than its place in the stream
/// (`max_num_reorder_frames` is 0), or the decoder would never give a picture at once.
///
/// The first frame is a keyframe, and so is the first after another size or graphics card.
/// After an error the next picture starts the encoder again, with a keyframe.
pub trait Encoder {
    /// Starts encoding a picture. The texture must stay as it is until the frame is received or
    /// three more pictures have been submitted.
    fn submit(&mut self, picture: &ID3D11Texture2D, captured_us: u64) -> Outcome<()>;

    /// The next finished frame, in order. Waits up to `wait` if one is being encoded, and
    /// returns `None` at once if not.
    fn receive(&mut self, wait: Duration) -> Outcome<Option<Encoded>>;

    /// Makes the next submitted picture a keyframe.
    fn request_keyframe(&mut self);

    /// In bits per second, from the next picture on. Each picture gets a 60th of it, however many
    /// there are. An encoder that cannot change while running starts again, with a keyframe, but not
    /// for a small difference.
    fn set_bitrate(&mut self, bitrate: u32);

    /// Whether pictures stay coarse even if there are bits to spare. A change starts the encoder
    /// again, with a keyframe.
    fn set_coarse(&mut self, coarse: bool);

    /// Which encoder is in use and anything unusual about it, for the log.
    fn describe(&self) -> String;
}

/// The graphics card's own encoder, or Microsoft's software encoder while that does not work.
pub struct MediaFoundation {
    bitrate: u32,
    coarse: bool,
    keyframe: bool,
    running: Option<Running>,
    fallback: Fallback,
    /// The graphics card that `fallback` is about. Another one gets a new chance.
    card: Option<LUID>,
    never_hardware: bool,
    /// The hardware does not take another bitrate while it runs.
    no_small_start: bool,
}

impl MediaFoundation {
    pub fn new() -> Self {
        Self {
            bitrate: START_BITRATE,
            coarse: false,
            keyframe: false,
            running: None,
            fallback: Fallback::default(),
            card: None,
            never_hardware: false,
            no_small_start: false,
        }
    }

    /// Never uses the graphics card's encoder.
    pub fn software() -> Self {
        Self {
            never_hardware: true,
            ..Self::new()
        }
    }

    /// Whether Microsoft's encoder is running. After pictures that were hard to encode it sends
    /// almost nothing for seconds, even if the picture is still, so only a keyframe sharpens it.
    pub fn is_software(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.events.is_none())
    }

    /// Lets go of the encoder. The next picture starts one, but not the graphics card's if that
    /// failed a short time ago.
    pub fn stop(&mut self) {
        self.running = None;
        self.keyframe = false;
    }

    fn wanted(&self) -> Wanted {
        Wanted {
            bitrate: self.bitrate,
            small_start: !self.no_small_start,
            coarse: self.coarse,
        }
    }

    /// `None` if it is not its turn or it does not start.
    fn start_hardware(&mut self, device: &ID3D11Device, size: (u32, u32)) -> Option<Running> {
        let card = card_of(device).ok();
        if self.card != card {
            self.card = card;
            self.fallback = Fallback::default();
        }
        if self.never_hardware || !self.fallback.may_try_hardware(Instant::now()) {
            return None;
        }
        Running::hardware(device, size, self.wanted())
            .map_err(|why| self.fallback.hardware_failed(why, Instant::now()))
            .ok()
    }

    fn start(&mut self, device: &ID3D11Device, size: (u32, u32)) -> Outcome<Running> {
        match self.start_hardware(device, size) {
            Some(running) => Ok(running),
            None => Running::software(device, size, self.wanted()),
        }
    }

    /// Stops an encoder that failed.
    fn check<T>(&mut self, result: Outcome<T>) -> Outcome<T> {
        let Some(running) = &self.running else {
            return result;
        };
        let result = result.map_err(|why| running.with_refused(why));
        let error = result.as_ref().err().map(|why| &why[..]);
        if running.events.is_some() {
            self.fallback
                .hardware_ran(running.frames, error, Instant::now());
        }
        if error.is_some() {
            self.running = None;
        }
        result
    }

    fn try_submit(&mut self, picture: &ID3D11Texture2D, captured_us: u64) -> Outcome<()> {
        let desc = gpu::describe(picture);
        // SAFETY: a live texture.
        let device = unsafe { picture.GetDevice() }.explain("Using the graphics card")?;
        let size = (desc.Width, desc.Height);
        let mut running = match self.running.take() {
            Some(running) if running.size == size && running.device == device => {
                // The software encoder goes on undisturbed if hardware still does not start.
                let hardware = match running.events {
                    Some(_) => None,
                    None => self.start_hardware(&device, size),
                };
                hardware.unwrap_or(running)
            }
            _ => self.start(&device, size)?,
        };
        if running.has_input
            && let Some(bitrate) = running.next_bitrate.take()
            && !running.set_bitrate(bitrate)
        {
            self.no_small_start = true;
            drop(running);
            running = self.start(&device, size)?;
        }
        if self.keyframe && running.has_input && !running.set(&CODECAPI_AVEncVideoForceKeyFrame, 1)
        {
            // It cannot do that, but a new one always starts with a keyframe.
            drop(running);
            running = self.start(&device, size)?;
        }
        self.keyframe = false;
        self.running.insert(running).submit(picture, captured_us)
    }
}

impl Default for MediaFoundation {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoder for MediaFoundation {
    fn submit(&mut self, picture: &ID3D11Texture2D, captured_us: u64) -> Outcome<()> {
        let result = self.try_submit(picture, captured_us);
        self.check(result)
    }

    fn receive(&mut self, wait: Duration) -> Outcome<Option<Encoded>> {
        let Some(running) = &mut self.running else {
            return Ok(None);
        };
        let result = running.receive(wait);
        self.check(result)
    }

    fn request_keyframe(&mut self) {
        self.keyframe = true;
    }

    fn set_bitrate(&mut self, bitrate: u32) {
        self.bitrate = bitrate.max(1);
        if let Some(running) = &mut self.running
            && !running.set_bitrate(self.bitrate)
        {
            // A new one starts with the next picture.
            self.running = None;
        }
    }

    fn set_coarse(&mut self, coarse: bool) {
        if coarse != self.coarse {
            self.coarse = coarse;
            self.running = None;
        }
    }

    fn describe(&self) -> String {
        let (mut text, hardware) = match &self.running {
            Some(running) => (
                running.with_refused(running.name.clone()),
                running.events.is_some(),
            ),
            None => ("no encoder is running".into(), false),
        };
        if !hardware && let Some(why) = self.fallback.why() {
            text += &format!("; the hardware encoder is not used: {why}");
        }
        text
    }
}

/// What an encoder starts with.
#[derive(Clone, Copy)]
struct Wanted {
    bitrate: u32,
    /// Begin with [`KEYFRAME_BITRATE`].
    small_start: bool,
    coarse: bool,
}

/// One encoder, set up for one size on one graphics card.
struct Running {
    media: &'static Media,
    name: String,
    /// Settings that the encoder does not know. Encoders may leave out most of them.
    refused: Vec<&'static str>,
    transform: Transform,
    settings: ICodecAPI,
    /// Only hardware encoders work through events.
    events: Option<IMFMediaEventGenerator>,
    device: ID3D11Device,
    size: (u32, u32),
    /// Pictures that the hardware has asked for.
    wanted: u32,
    /// What it was told, and what it gets after its first picture.
    bitrate: u32,
    next_bitrate: Option<u32>,
    own_samples: bool,
    output_size: u32,
    inside: Inside,
    ready: VecDeque<Encoded>,
    headers: Headers,
    has_input: bool,
    /// How many it has given.
    frames: u32,
    _manager: Option<IMFDXGIDeviceManager>,
}

/// Shuts the encoder down when dropped, also if it could not be set up. Hardware encoders must be
/// told, or they keep one of the few that the card can run at once.
struct Transform(IMFTransform);

impl Drop for Transform {
    fn drop(&mut self) {
        // SAFETY: the last use of the encoder.
        unsafe {
            let _ = self.0.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(shutdown) = self.0.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

/// The frames that the encoder is working on, to match its output with what went in.
#[derive(Default)]
pub struct Inside {
    frames: VecDeque<(i64, u64, Instant)>,
    last_time: i64,
}

impl Inside {
    /// In units of 100 nanoseconds, like all times here.
    const APART: i64 = 10_000_000 / FPS as i64;

    /// Notes a picture and returns the time to give the encoder. That is not the real one: some
    /// encoders give a picture that comes late more bits, which would make the next one later still.
    pub fn enter(&mut self, captured_us: u64, now: Instant) -> i64 {
        let time = self.last_time + Self::APART;
        self.last_time = time;
        self.frames.push_back((time, captured_us, now));
        time
    }

    /// Finds the picture of a finished frame: its capture time and when it went in. Older ones
    /// were dropped by the encoder. Encoders may round the time a little.
    pub fn leave(&mut self, time: i64) -> Option<(u64, Instant)> {
        let limit = time.saturating_add(Self::APART / 2);
        let dropped = self.frames.iter().filter(|(t, ..)| *t <= limit).count();
        self.frames.drain(..dropped.saturating_sub(1));
        self.frames.pop_front().map(|(_, us, at)| (us, at))
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

impl Running {
    fn hardware(device: &ID3D11Device, size: (u32, u32), wanted: Wanted) -> Outcome<Self> {
        let media = Media::get()?;
        let mut problem = "the graphics card has no H.264 encoder that Windows can use".into();
        for activate in media.hardware_encoders(card_of(device)?)? {
            let name = friendly_name(&activate);
            match Self::open_hardware(media, &activate, device, size, wanted, &name) {
                Ok(running) => return Ok(running),
                Err(why) => problem = format!("{name}: {why}"),
            }
        }
        Err(problem)
    }

    fn open_hardware(
        media: &'static Media,
        activate: &IMFActivate,
        device: &ID3D11Device,
        size: (u32, u32),
        wanted: Wanted,
        name: &str,
    ) -> Outcome<Self> {
        let what = "Starting the encoder";
        let manager = media.device_manager(device)?;
        // SAFETY: COM calls on live objects, in the order the documentation asks for. The
        // manager is kept for as long as the encoder.
        unsafe {
            let transform = Transform(activate.ActivateObject().explain(what)?);
            transform
                .0
                .GetAttributes()
                .and_then(|a| a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1))
                .explain(what)?;
            transform
                .0
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .explain("Giving the encoder the graphics card")?;
            let events = transform.0.cast().explain(what)?;
            Self::begin(
                media,
                name.into(),
                transform,
                Some((events, manager)),
                device,
                size,
                wanted,
            )
        }
    }

    fn software(device: &ID3D11Device, size: (u32, u32), wanted: Wanted) -> Outcome<Self> {
        let media = Media::get()?;
        let transform = Transform(media.microsoft(&CLSID_MSH264EncoderMFT)?);
        let name = "Microsoft's software encoder".into();
        Self::begin(media, name, transform, None, device, size, wanted)
    }

    fn begin(
        media: &'static Media,
        name: String,
        transform: Transform,
        hardware: Option<(IMFMediaEventGenerator, IMFDXGIDeviceManager)>,
        device: &ID3D11Device,
        size: (u32, u32),
        wanted: Wanted,
    ) -> Outcome<Self> {
        let (events, manager) = hardware.unzip();
        let mut new = Self {
            media,
            name,
            refused: Vec::new(),
            settings: transform.0.cast().explain("Setting up the encoder")?,
            transform,
            events,
            device: device.clone(),
            size,
            wanted: 0,
            bitrate: wanted.bitrate,
            next_bitrate: None,
            own_samples: false,
            output_size: 0,
            inside: Inside::default(),
            ready: VecDeque::new(),
            headers: Headers::default(),
            has_input: false,
            frames: 0,
            _manager: manager,
        };
        match new.set_up(wanted) {
            Ok(()) => Ok(new),
            Err(why) => Err(new.with_refused(why)),
        }
    }

    fn set_up(&mut self, wanted: Wanted) -> Outcome<()> {
        let mut bitrate = wanted.bitrate;
        if wanted.small_start && self.events.is_some() && bitrate > KEYFRAME_BITRATE {
            self.next_bitrate = Some(bitrate);
            bitrate = KEYFRAME_BITRATE;
        }
        self.bitrate = bitrate;
        let what = "Setting up the encoder";
        // Settings come before the formats, and the output format before the input format.
        for (setting, id, value) in [
            (
                "constant bitrate",
                CODECAPI_AVEncCommonRateControlMode,
                eAVEncCommonRateControlMode_CBR.0 as u32,
            ),
            ("bitrate", CODECAPI_AVEncCommonMeanBitRate, bitrate),
            ("no B-frames", CODECAPI_AVEncMPVDefaultBPictureCount, 0),
        ] {
            if !self.set(&id, value) {
                self.refused.push(setting);
            }
        }
        for (setting, id) in [
            ("low latency", CODECAPI_AVLowLatencyMode),
            // Compresses better. Microsoft's encoder has it off.
            ("CABAC", CODECAPI_AVEncH264CABACEnable),
        ] {
            if !self.set(&id, true) {
                self.refused.push(setting);
            }
        }
        if wanted.coarse && !self.set(&CODECAPI_AVEncVideoMinQP, COARSE) {
            self.refused.push("coarse pictures");
        }
        // Keyframes only when asked for. They are large, and nothing is gained by regular ones.
        if ![u32::MAX, 1000]
            .iter()
            .any(|frames| self.set(&CODECAPI_AVEncMPVGOPSize, *frames))
        {
            self.refused.push("no regular keyframes");
        }
        // Mode 2 counts the size in rows of blocks, which are 16 pixels high. Without the mode the
        // size could mean something else.
        let rows = self.size.1.div_ceil(16).div_ceil(SLICES);
        if !self.set(&CODECAPI_AVEncSliceControlMode, 2)
            || !self.set(&CODECAPI_AVEncSliceControlSize, rows)
        {
            self.refused.push("a chosen number of slices");
        }

        let output = self.format(&MFVideoFormat_H264)?;
        let input = self.format(&MFVideoFormat_NV12)?;
        // SAFETY: COM calls on live objects.
        unsafe {
            output
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                .explain(what)?;
            output
                .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)
                .explain(what)?;
            self.transform
                .0
                .SetOutputType(0, &output, 0)
                .explain("Choosing H.264 at this size")?;
            self.transform
                .0
                .SetInputType(0, &input, 0)
                .explain("Choosing the encoder's picture format")?;
            let info = self.transform.0.GetOutputStreamInfo(0).explain(what)?;
            let own =
                MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
            self.own_samples = info.dwFlags & own as u32 != 0;
            // Larger than a frame can get.
            self.output_size = info.cbSize.max(self.size.0 * self.size.1 * 3 / 2);
            for message in [
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                self.transform.0.ProcessMessage(message, 0).explain(what)?;
            }
        }
        self.learn_headers();
        Ok(())
    }

    /// Adds what the encoder does not know. That may explain an error.
    fn with_refused(&self, mut text: String) -> String {
        if !self.refused.is_empty() {
            text += &format!(" (it does not support: {})", self.refused.join(", "));
        }
        text
    }

    /// Returns false if the encoder does not take the setting.
    fn set(&self, id: &GUID, value: impl Into<VARIANT>) -> bool {
        // SAFETY: a live object and a valid value.
        unsafe { self.settings.SetValue(id, &value.into()) }.is_ok()
    }

    /// Returns false if it takes a new encoder.
    fn set_bitrate(&mut self, bitrate: u32) -> bool {
        // Microsoft's encoder takes the setting, but follows it only after seconds or never.
        let factor = f64::from(bitrate) / f64::from(self.bitrate);
        let near = (1.0 / WORTH_A_START..=WORTH_A_START).contains(&factor);
        if self.events.is_none() {
            return near;
        }
        if self.next_bitrate.is_some() {
            self.next_bitrate = Some(bitrate);
            return true;
        }
        let taken = bitrate == self.bitrate || self.set(&CODECAPI_AVEncCommonMeanBitRate, bitrate);
        if taken {
            self.bitrate = bitrate;
        }
        // One that refuses keeps what it has, until the difference is worth a new one.
        taken || near
    }

    fn format(&self, subtype: &GUID) -> Outcome<IMFMediaType> {
        let pair = |a: u32, b: u32| u64::from(a) << 32 | u64::from(b);
        let format = self.media.video_type(subtype)?;
        // SAFETY: plain attribute writes.
        unsafe {
            for (key, value) in [
                (&MF_MT_FRAME_SIZE, pair(self.size.0, self.size.1)),
                (&MF_MT_FRAME_RATE, pair(FPS, 1)),
                (&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1)),
            ] {
                format.SetUINT64(key, value).explain("Describing video")?;
            }
            for (key, value) in [
                (&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0),
                (&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0),
                (&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0),
                (&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0),
                (&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0),
            ] {
                format
                    .SetUINT32(key, value as u32)
                    .explain("Describing video")?;
            }
        }
        Ok(format)
    }

    fn submit(&mut self, picture: &ID3D11Texture2D, captured_us: u64) -> Outcome<()> {
        let what = "Giving the encoder a picture";
        let start = Instant::now();
        self.pump()?;
        while self.events.is_some() && (self.wanted == 0 || self.inside.len() >= MAX_INSIDE) {
            if start.elapsed() > STUCK {
                return Err(format!(
                    "The encoder stopped responding after {} frames, with {} pictures inside.",
                    self.frames,
                    self.inside.len()
                ));
            }
            nap();
            self.pump()?;
        }
        let sample = self.media.sample(&self.media.texture(picture)?)?;
        let time = self.inside.enter(captured_us, Instant::now());
        // SAFETY: COM calls on live objects.
        unsafe {
            sample.SetSampleTime(time).explain(what)?;
            sample
                .SetSampleDuration(10_000_000 / i64::from(FPS))
                .explain(what)?;
            self.transform.0.ProcessInput(0, &sample, 0).explain(what)?;
        }
        self.wanted = self.wanted.saturating_sub(1);
        self.has_input = true;
        Ok(())
    }

    fn receive(&mut self, wait: Duration) -> Outcome<Option<Encoded>> {
        let start = Instant::now();
        loop {
            self.pump()?;
            let frame = self.ready.pop_front();
            let give_up = self.inside.is_empty() || start.elapsed() >= wait;
            // The software encoder works inside the calls, so waiting would change nothing.
            if frame.is_some() || give_up || self.events.is_none() {
                return Ok(frame);
            }
            nap();
        }
    }

    /// Takes what the encoder has ready, without waiting.
    fn pump(&mut self) -> Outcome<()> {
        let what = "Encoding";
        let Some(events) = self.events.clone() else {
            while self.take()? {}
            return Ok(());
        };
        loop {
            // SAFETY: COM calls on live objects. The status carries errors from the encoder's
            // own threads.
            let kind = unsafe {
                let event = match events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(event) => event,
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                    Err(e) => return Err(e).explain(what),
                };
                event.GetStatus().explain(what)?.ok().explain(what)?;
                MF_EVENT_TYPE(event.GetType().explain(what)? as i32)
            };
            if kind == METransformNeedInput {
                self.wanted += 1;
            } else if kind == METransformHaveOutput {
                self.take()?;
            }
        }
    }

    /// Moves one frame to `ready`. Returns false if the encoder needs more pictures first.
    fn take(&mut self) -> Outcome<bool> {
        let what = "Taking video from the encoder";
        let sample = if self.own_samples {
            None
        } else {
            Some(self.media.sample(&self.media.memory(self.output_size)?)?)
        };
        let mut output = [MFT_OUTPUT_DATA_BUFFER {
            pSample: ManuallyDrop::new(sample),
            ..Default::default()
        }];
        let mut status = 0;
        // SAFETY: the sample and the event list are moved out of the structure exactly once,
        // whatever the result.
        let (result, sample) = unsafe {
            let result = self.transform.0.ProcessOutput(0, &mut output, &mut status);
            drop(ManuallyDrop::take(&mut output[0].pEvents));
            (result, ManuallyDrop::take(&mut output[0].pSample))
        };
        match result {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(false),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // SAFETY: COM calls on a live object.
                unsafe {
                    self.transform
                        .0
                        .GetOutputAvailableType(0, 0)
                        .and_then(|format| self.transform.0.SetOutputType(0, &format, 0))
                }
                .explain("Accepting the encoder's new format")?;
                self.learn_headers();
                return Ok(true);
            }
            Err(e) => return Err(e).explain(what),
        }
        let sample = sample.ok_or("The encoder reported a frame but gave nothing.")?;
        // SAFETY: a live object.
        let time = unsafe { sample.GetSampleTime() }.explain(what)?;
        let (data, keyframe) = self.headers.complete(sample_bytes(&sample)?)?;
        let (captured_us, started) = self
            .inside
            .leave(time)
            .ok_or("The encoder gave more frames than it was given.")?;
        self.frames = self.frames.saturating_add(1);
        self.ready.push_back(Encoded {
            data,
            keyframe,
            captured_us,
            encode_time: started.elapsed(),
        });
        Ok(true)
    }

    /// Some encoders give the headers with the format. If not, they come with the first frame.
    fn learn_headers(&mut self) {
        let mut headers = [0u8; 1024];
        let mut used = 0;
        // SAFETY: the buffer's length is passed with it.
        let read = unsafe {
            self.transform.0.GetOutputCurrentType(0).and_then(|format| {
                format.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut headers, Some(&mut used))
            })
        };
        if read.is_ok()
            && let Some(headers) = headers.get(..used as usize)
        {
            self.headers.learn(headers);
        }
    }
}

/// Short next to the time that a frame takes to encode.
fn nap() {
    std::thread::sleep(Duration::from_micros(200));
}

fn card_of(device: &ID3D11Device) -> Outcome<LUID> {
    // SAFETY: COM calls on live objects.
    unsafe {
        device
            .cast::<IDXGIDevice>()
            .and_then(|d| d.GetAdapter())
            .and_then(|a| a.GetDesc())
    }
    .map(|desc| desc.AdapterLuid)
    .explain("Reading the graphics card")
}

fn friendly_name(activate: &IMFActivate) -> String {
    let mut text = PWSTR::null();
    let mut length = 0;
    // SAFETY: Windows allocates the string. It is copied, then freed once.
    unsafe {
        if activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut text, &mut length)
            .is_err()
        {
            return "a hardware encoder without a name".into();
        }
        let name = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0 as *const _));
        name
    }
}
