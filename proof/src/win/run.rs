//! The capture and encoding checks, shared by the agent and the self-test.

use super::capture::{Capture, Converter, Gpu, HEIGHT, WIDTH, texture_desc};
use super::encode::{Encoder, FPS, Packet, Picture, check_clip, save_clip};
use super::{Explain, Outcome};
use crate::frame::pattern_nv12;
use crate::results::{ClipCheck, EncodeStats, State};
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

pub const CAPTURE_SECONDS: u32 = 5;
pub const ENCODE_SECONDS: u32 = 10;
/// Frames that may be inside the encoder at once. The texture ring is larger, so a texture is
/// never overwritten while the encoder still reads it.
const IN_FLIGHT: usize = 8;
const RING: usize = IN_FLIGHT + 4;
/// How long the encoder may do nothing before it counts as stuck.
const STALL: Duration = Duration::from_secs(5);

pub type Checked = (State, String);
/// Returns false once the screen being tested is no longer showing.
pub type StillHere<'a> = &'a dyn Fn() -> bool;
pub type Log<'a> = &'a dyn Fn(&str);

fn closed_early() -> Checked {
    (State::Interrupted, "the screen closed too early".into())
}

pub fn to_checked(result: Outcome<String>) -> Checked {
    match result {
        Ok(detail) => (State::Pass, detail),
        Err(detail) => (State::Fail, detail),
    }
}

/// Runs `work` with COM and Media Foundation started, on the calling thread.
pub fn with_media<T>(work: impl FnOnce() -> Outcome<T>) -> Outcome<T> {
    // SAFETY: each start is matched by one stop on the same thread, after all work is done.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .explain("starting COM")?;
        let result =
            match MFStartup(MF_VERSION, MFSTARTUP_FULL).explain("starting Media Foundation") {
                Ok(()) => {
                    let result = work();
                    let _ = MFShutdown();
                    result
                }
                Err(e) => Err(e),
            };
        CoUninitialize();
        result
    }
}

/// Captures for a few seconds, saves a still, and checks that it is not black.
pub fn capture(png: &Path, still_here: StillHere, log: Log) -> Checked {
    let work = || -> Outcome<Option<String>> {
        let gpu = Gpu::open()?;
        log(&format!("capture: using {}", gpu.name));
        let mut capture = Capture::start(&gpu)?;
        let start = Instant::now();
        let mut images = 0u32;
        let mut picture = None;
        let mut next_look = Duration::ZERO;
        while start.elapsed() < Duration::from_secs(CAPTURE_SECONDS.into()) {
            if !still_here() {
                return Ok(None);
            }
            images += u32::from(capture.poll(100)?);
            // The first image after a screen change can be black, so keep looking for a while.
            let look = picture.as_ref().is_none_or(crate::frame::Image::is_black);
            if look && images > 0 && start.elapsed() >= next_look {
                picture = capture.image()?.or(picture);
                next_look = start.elapsed() + Duration::from_millis(500);
            }
        }
        let seconds = start.elapsed().as_secs_f64();
        let picture = picture.ok_or(format!(
            "Windows started the capture but gave no image in {CAPTURE_SECONDS} seconds"
        ))?;
        picture.save_png(png)?;
        let share = picture.visible_share() * 100.0;
        if picture.is_black() {
            return Err(format!(
                "images arrived ({images}) but they are black ({share:.1}% visible)"
            ));
        }
        Ok(Some(format!(
            "{}x{}, not black ({share:.0}% visible), {images} new images in {seconds:.0} s \
             ({:.1} per second), capture restarted {} times, {}",
            picture.width,
            picture.height,
            f64::from(images) / seconds,
            capture.restarts,
            gpu.name
        )))
    };
    match with_media(work) {
        Ok(Some(detail)) => (State::Pass, detail),
        Ok(None) => closed_early(),
        Err(_) if !still_here() => closed_early(),
        Err(detail) => (State::Fail, detail),
    }
}

/// Where frames come from: the screen, or a moving pattern if the screen cannot be used, so
/// that a capture fault does not hide whether encoding works.
enum Source {
    Screen {
        capture: Box<Capture>,
        converter: Option<Converter>,
    },
    Pattern(Vec<Vec<u8>>),
}

struct Frames {
    gpu: Option<Gpu>,
    source: Source,
    ring: Vec<ID3D11Texture2D>,
    memory: Vec<u8>,
    /// Why the screen could not be used, or stopped updating part way.
    problem: Option<String>,
}

impl Frames {
    fn open(gpu: Option<Gpu>, live: bool, log: Log) -> Outcome<Self> {
        let mut ring = Vec::new();
        if let Some(gpu) = &gpu {
            let desc = texture_desc(
                WIDTH,
                HEIGHT,
                DXGI_FORMAT_NV12,
                D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
            );
            for _ in 0..RING {
                ring.push(gpu.texture(&desc, "making room for NV12 frames")?);
            }
        }
        let mut frames = Self {
            gpu,
            source: Source::Pattern(Vec::new()),
            ring,
            memory: Vec::new(),
            problem: None,
        };
        let screen = if live {
            frames.try_screen()
        } else {
            Err("a test pattern was asked for".into())
        };
        if let Err(why) = screen {
            log(&format!(
                "encoding a test pattern instead of the screen: {why}"
            ));
            frames.problem = Some(why);
            frames.use_pattern();
        }
        Ok(frames)
    }

    fn try_screen(&mut self) -> Outcome<()> {
        let gpu = self.gpu.as_ref().ok_or("no graphics card")?;
        let mut capture = Box::new(Capture::start(gpu)?);
        let give_up = Instant::now() + Duration::from_secs(2);
        while !capture.poll(100)? {
            if Instant::now() > give_up {
                return Err("no screen image arrived".into());
            }
        }
        self.source = Source::Screen {
            capture,
            converter: None,
        };
        // Try one conversion now, so a fault there also falls back to the pattern.
        self.convert_screen(0)
    }

    fn use_pattern(&mut self) {
        let pattern = |i| pattern_nv12(WIDTH as usize, HEIGHT as usize, i);
        self.source = Source::Pattern((0..8).map(pattern).collect());
    }

    fn is_screen(&self) -> bool {
        matches!(self.source, Source::Screen { .. })
    }

    fn convert_screen(&mut self, slot: usize) -> Outcome<()> {
        let (Some(gpu), Source::Screen { capture, converter }) = (&self.gpu, &mut self.source)
        else {
            return Err("the screen is not being captured".into());
        };
        let latest = capture.latest.as_ref().ok_or("no screen image arrived")?;
        let size = (capture.width, capture.height);
        let ready = match converter.take() {
            Some(c) if c.fits(size) => c,
            _ => Converter::new(gpu, size)?,
        };
        let result = ready.convert(latest, &self.ring[slot]);
        *converter = Some(ready);
        result
    }

    /// Prepares frame `index`. Repeats the last picture if the screen has not changed.
    fn next(&mut self, index: usize, in_memory: bool) -> Outcome<Picture<'_>> {
        let slot = index % RING;
        if !self.is_screen() {
            let Source::Pattern(patterns) = &self.source else {
                return Err("internal error: no frames to encode".into());
            };
            let pattern = &patterns[index % patterns.len()];
            let Some(gpu) = self.gpu.as_ref().filter(|_| !in_memory) else {
                return Ok(Picture::Memory(pattern));
            };
            gpu.upload_nv12(&self.ring[slot], pattern)?;
            return Ok(Picture::Texture(&self.ring[slot]));
        }
        if self.problem.is_none()
            && let Source::Screen { capture, .. } = &mut self.source
        {
            // A capture fault must not hide the encoder's result: the last image is repeated.
            self.problem = capture.poll(0).err();
        }
        // Always converted again, as it would be on a busy screen.
        self.convert_screen(slot)?;
        if !in_memory {
            return Ok(Picture::Texture(&self.ring[slot]));
        }
        let gpu = self.gpu.as_ref().ok_or("no graphics card")?;
        let memory = &mut self.memory;
        memory.clear();
        gpu.read_back(&self.ring[slot], |pitch, data| {
            for row in data.chunks(pitch).take((HEIGHT * 3 / 2) as usize) {
                memory.extend_from_slice(&row[..(WIDTH as usize).min(row.len())]);
            }
        })?;
        Ok(Picture::Memory(&self.memory))
    }
}

/// Encodes for `ENCODE_SECONDS` at 60 frames a second, saves the clip and measures it.
/// `screen_visible` says that the capture check passed, so a black clip is the encoder's fault.
/// `live` is false only in the hardware tests, to try the test pattern on purpose.
pub fn encode(
    hardware: bool,
    live: bool,
    mp4: &Path,
    screen_visible: bool,
    still_here: StillHere,
    log: Log,
) -> Checked {
    let work = || -> Outcome<Option<(EncodeStats, Option<String>)>> {
        let gpu = Gpu::open();
        let (mut encoder, gpu) = if hardware {
            let gpu = gpu?;
            (Encoder::hardware(&gpu)?, Some(gpu))
        } else {
            (Encoder::software()?, gpu.ok())
        };
        log(&format!("encoder: {}", encoder.name));
        for refused in &encoder.refused {
            log(&format!("encoder setting not accepted: {refused}"));
        }
        let mut frames = Frames::open(gpu, live, log)?;
        let screen = frames.is_screen();
        let Some((packets, stats)) = drive(&mut encoder, &mut frames, still_here, log)? else {
            return Ok(None);
        };
        let mut stats = stats;
        stats.clip = match save_clip(mp4, &packets) {
            Ok(()) => check_clip(mp4),
            Err(why) => {
                // Keep the bare video. Some players, such as VLC, open it.
                let raw: Vec<u8> = packets.iter().flat_map(|p| p.data.clone()).collect();
                let raw_path = mp4.with_extension("h264");
                match std::fs::write(&raw_path, raw) {
                    Ok(()) => log(&format!("saved {} instead", raw_path.display())),
                    Err(e) => log(&format!("could not save the bare video either: {e}")),
                }
                ClipCheck::NotChecked(why)
            }
        };
        if stats.clip == ClipCheck::Black && screen && !screen_visible {
            stats.clip = ClipCheck::NotChecked("the captured screen was black too".into());
        }
        Ok(Some((stats, frames.problem.take())))
    };
    match with_media(work) {
        // A finished run counts, even if the screen closed while the clip was being saved.
        Ok(Some((stats, problem))) => {
            // Capture worked on its own, so failing to pass its images on is a real fault.
            let verdict = stats.judge().and(match problem {
                Some(why) if screen_visible => Err(format!(
                    "the encoder ran, but not on live screen images: {why}"
                )),
                _ => Ok(()),
            });
            match verdict {
                Ok(()) => (State::Pass, stats.describe()),
                Err(why) => (State::Fail, format!("{why} - {}", stats.describe())),
            }
        }
        Ok(None) => closed_early(),
        Err(_) if !still_here() => closed_early(),
        Err(detail) => (State::Fail, detail),
    }
}

fn drive(
    encoder: &mut Encoder,
    frames: &mut Frames,
    still_here: StillHere,
    log: Log,
) -> Outcome<Option<(Vec<Packet>, EncodeStats)>> {
    let total = (FPS * ENCODE_SECONDS) as usize;
    let nap = || std::thread::sleep(Duration::from_micros(400));
    let mut submitted: Vec<Instant> = Vec::with_capacity(total);
    let mut packets: Vec<Packet> = Vec::with_capacity(total);
    let source = if frames.is_screen() {
        "the real screen"
    } else {
        "a test pattern, because the screen could not be captured"
    };
    let in_memory = !encoder.is_hardware();
    let start = Instant::now();
    let mut progress = start;
    // A slow encoder is measured for the same time, not for all frames.
    let time_up = start + Duration::from_secs((ENCODE_SECONDS + 2).into());
    while submitted.len() < total && Instant::now() < time_up {
        if !still_here() {
            return Ok(None);
        }
        let due = start + Duration::from_secs(1) * submitted.len() as u32 / FPS;
        let before = packets.len();
        encoder.collect(&mut packets)?;
        if packets.len() > before {
            progress = Instant::now();
        }
        let room = submitted.len().saturating_sub(packets.len()) < IN_FLIGHT;
        if Instant::now() < due || !encoder.wants_input() || !room {
            if progress.elapsed() > STALL {
                return Err(format!(
                    "{} stopped responding: {} frames in, {} out",
                    encoder.name,
                    submitted.len(),
                    packets.len()
                ));
            }
            nap();
            continue;
        }
        let index = submitted.len();
        let picture = frames.next(index, in_memory)?;
        submitted.push(Instant::now());
        encoder.submit(picture, index)?;
        progress = Instant::now();
    }
    encoder.finish()?;
    let give_up = Instant::now() + Duration::from_secs(3);
    while packets.len() < submitted.len() && !encoder.is_drained() && Instant::now() < give_up {
        encoder.collect(&mut packets)?;
        nap();
    }

    if packets.windows(2).any(|p| p[1].index <= p[0].index) {
        log("frames came out in a different order, so the encoder is using B-frames");
    }
    let delays: Vec<f64> = packets
        .iter()
        .filter_map(|p| submitted.get(p.index).map(|s| p.done.duration_since(*s)))
        .map(|d| d.as_secs_f64() * 1000.0)
        .collect();
    let span = packets
        .last()
        .map_or(0.0, |p| p.done.duration_since(start).as_secs_f64());
    let stats = EncodeStats {
        encoder: encoder.name.clone(),
        source: source.into(),
        frames_in: submitted.len() as u32,
        frames_out: packets.len() as u32,
        bytes: packets.iter().map(|p| p.data.len() as u64).sum(),
        average_ms: delays.iter().sum::<f64>() / delays.len().max(1) as f64,
        max_ms: delays.iter().copied().fold(0.0, f64::max),
        fps: if span > 0.0 {
            packets.len() as f64 / span
        } else {
            0.0
        },
        clip: ClipCheck::NotChecked("not saved yet".into()),
    };
    Ok(Some((packets, stats)))
}
