//! DXGI Desktop Duplication of the main monitor. It starts again by itself when Windows ends it.

use super::cursor::{CursorPlace, CursorShape};
use super::gpu::{self, Monitor};
use super::recovery::{self, Attempts, Pacer};
use super::{Explain, explain, hdr, now_us, ticks_to_us};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LUID, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;
use wr_connect_update::Outcome;

/// Far more than the largest cursor needs.
const MAX_CURSOR_BYTES: u32 = 4 * 1024 * 1024;

/// Far more than Windows needs to say what changed.
const MAX_RECT_BYTES: u32 = 1024 * 1024;

/// How often to look whether the owner moved the brightness slider for HDR.
const WHITE_AGE: Duration = Duration::from_secs(3);

/// The desktop, without the cursor.
#[derive(Clone)]
pub struct Image {
    /// 8-bit BGRA, or 16-bit floating point when HDR is on. The next image overwrites it, so
    /// convert it before capturing again.
    pub texture: ID3D11Texture2D,
    /// What ordinary white is in a floating-point image. Not used for an 8-bit one.
    pub white: f32,
    /// When Windows showed it, on the clock of [`now_us`].
    pub captured_us: u64,
}

/// What changed since the last look. Often nothing.
#[derive(Default)]
pub struct Update {
    pub image: Option<Image>,
    /// How many of its pixels may be new. It counts those twice that Windows names twice.
    pub area: u32,
    pub cursor: Option<CursorPlace>,
    pub cursor_shape: Option<CursorShape>,
}

#[derive(Default)]
pub struct Capture {
    device: Option<(LUID, ID3D11Device)>,
    running: Option<Running>,
    latest: Option<Image>,
    attempts: Attempts,
    pacer: Pacer,
    problem: Option<String>,
}

struct Running {
    duplication: IDXGIOutputDuplication,
    monitor: Monitor,
    white: f32,
    white_read: Instant,
    /// No image has been taken since the start.
    first: bool,
}

struct Failed {
    why: String,
    new_device: bool,
}

/// For errors where the device is still good.
impl From<String> for Failed {
    fn from(why: String) -> Self {
        Self {
            why,
            new_device: false,
        }
    }
}

impl Capture {
    /// The capture itself starts with the first call to [`Self::next`]. It works only on a thread
    /// that called [`use_real_pixels`](crate::roles::agent::screen::use_real_pixels).
    pub fn new() -> Self {
        Self::default()
    }

    /// Waits up to `wait` for a change, at no more than about 60 images per second.
    ///
    /// This never fails for good. While there is nothing to capture, for example because the
    /// display is asleep, it keeps trying, returns empty updates, and [`Self::problem`] says why.
    pub fn next(&mut self, wait: Duration) -> Update {
        let now = Instant::now();
        let end = now + wait;
        let pause = if self.running.is_some() {
            self.pacer.wait(now_us())
        } else {
            self.attempts.wait(now)
        };
        std::thread::sleep(pause.min(wait));
        if pause > wait {
            return Update::default();
        }
        match self.look(end) {
            Ok(update) => {
                self.attempts.worked();
                self.problem = None;
                update
            }
            Err(failed) => {
                self.running = None;
                if failed.new_device {
                    self.device = None;
                }
                self.attempts.failed(Instant::now());
                self.problem = Some(failed.why);
                Update::default()
            }
        }
    }

    /// Why there is no picture right now. `None` while capturing.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// The newest image, to send again when nothing changes.
    pub fn latest(&self) -> Option<&Image> {
        self.latest.as_ref()
    }

    /// Starts the capture again at the next look. One that already failed keeps its pause, so that
    /// calling this again and again does not keep the processor busy.
    pub fn restart(&mut self) {
        if self.running.take().is_some() {
            self.attempts.worked();
        }
    }

    fn look(&mut self, end: Instant) -> Result<Update, Failed> {
        let running = match &mut self.running {
            Some(running) => running,
            None => {
                // It may be on another device, or no longer what the screen shows.
                self.latest = None;
                self.running.insert(start(&mut self.device)?)
            }
        };
        let Some((_, device)) = &self.device else {
            return Err("The graphics card is not open.".to_string().into());
        };
        if let Some(latest) = &mut self.latest
            && running.white_changed(latest)
        {
            latest.white = running.white;
            latest.captured_us = now_us();
            return Ok(Update {
                image: Some(latest.clone()),
                area: u32::MAX,
                ..Default::default()
            });
        }
        let duplication = &running.duplication;
        let wait = end.saturating_duration_since(Instant::now());
        let wait_ms = wait.as_millis().min(60_000) as u32;
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: valid out pointers. The frame is released below, whatever happens to it.
        let acquired = unsafe { duplication.AcquireNextFrame(wait_ms, &mut info, &mut resource) };
        if let Err(e) = acquired {
            // SAFETY: a live factory.
            let same_monitors = || unsafe { running.monitor.factory.IsCurrent() }.as_bool();
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT && same_monitors() {
                return Ok(Update::default());
            }
            return Err(Failed {
                why: "Windows ended the screen capture.".into(),
                new_device: recovery::needs_new_device(e.code()),
            });
        }

        // Windows gives an image even when only the cursor moved. It is needed only at the start.
        let changed = info.LastPresentTime != 0;
        let first = running.first;
        let image = if changed || first {
            let captured_us = if changed {
                ticks_to_us(info.LastPresentTime).min(now_us())
            } else {
                now_us()
            };
            keep(device, resource, self.latest.take()).map(|texture| {
                Some(Image {
                    texture,
                    white: running.white,
                    captured_us,
                })
            })
        } else {
            Ok(None)
        };
        let area = match first {
            true => u32::MAX,
            false => changed_area(duplication, info.TotalMetadataBufferSize).unwrap_or(u32::MAX),
        };
        let cursor_shape = read_shape(duplication, info.PointerShapeBufferSize);
        // SAFETY: a frame was acquired above.
        let released = unsafe { duplication.ReleaseFrame() };

        let image = image?;
        if let Some(image) = &image {
            running.first = false;
            self.latest = Some(image.clone());
            self.pacer.took_image(image.captured_us);
        }
        if released.is_err() {
            // What was taken is good, but the capture is not.
            self.running = None;
        }
        let place = info.PointerPosition;
        // Without a time the place means nothing. Windows gives one at the start too.
        let moved = info.LastMouseUpdateTime != 0;
        Ok(Update {
            image,
            area,
            cursor: moved.then_some(CursorPlace {
                visible: place.Visible.as_bool(),
                x: place.Position.x,
                y: place.Position.y,
            }),
            cursor_shape,
        })
    }
}

impl Running {
    /// Reads the brightness of white again if it is time and the image is an HDR one.
    fn white_changed(&mut self, latest: &Image) -> bool {
        if self.white_read.elapsed() < WHITE_AGE
            || gpu::describe(&latest.texture).Format != DXGI_FORMAT_R16G16B16A16_FLOAT
        {
            return false;
        }
        self.white_read = Instant::now();
        self.white = hdr::white_level(&self.monitor.name).unwrap_or(self.white);
        self.white != latest.white
    }
}

/// Finds the main monitor again each time, because it may have moved to another card.
fn start(device: &mut Option<(LUID, ID3D11Device)>) -> Result<Running, Failed> {
    let monitor = gpu::main_monitor()?;
    // SAFETY: a live device.
    let usable = |d: &ID3D11Device| unsafe { d.GetDeviceRemovedReason() }.is_ok();
    let device = match device {
        Some((luid, device)) if *luid == monitor.luid && usable(device) => device,
        slot => {
            let new = gpu::open_device(&monitor.adapter)?;
            &mut slot.insert((monitor.luid, new)).1
        }
    };
    // Floating point is what the desktop uses with HDR on. Asking only for 8 bits would make
    // Windows cut off everything brighter than 80 nits, including ordinary white.
    let formats = [DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT];
    // SAFETY: the device is on the monitor's own card.
    let duplication =
        unsafe { monitor.output.DuplicateOutput1(&*device, 0, &formats) }.map_err(|e| Failed {
            new_device: recovery::needs_new_device(e.code()),
            why: match recovery::refusal(e.code()) {
                Some(why) => format!("The screen cannot be captured now: {why}."),
                None => explain("Starting the screen capture", &e),
            },
        })?;
    // SAFETY: a live object.
    let rotation = unsafe { duplication.GetDesc() }.Rotation;
    if rotation.0 > DXGI_MODE_ROTATION_IDENTITY.0 {
        let why = "The main monitor is rotated in Windows, which is not supported.";
        return Err(why.to_string().into());
    }
    Ok(Running {
        duplication,
        white: hdr::white_level(&monitor.name).unwrap_or(hdr::USUAL_WHITE),
        white_read: Instant::now(),
        monitor,
        first: true,
    })
}

/// Copies the image on the graphics card, into the old texture if it still fits.
fn keep(
    device: &ID3D11Device,
    resource: Option<IDXGIResource>,
    old: Option<Image>,
) -> Outcome<ID3D11Texture2D> {
    let image: ID3D11Texture2D = resource
        .ok_or("Windows gave no screen image.")?
        .cast()
        .explain("Reading the screen image")?;
    let desc = gpu::describe(&image);
    let shape = |d: &D3D11_TEXTURE2D_DESC| (d.Width, d.Height, d.Format);
    let texture = match old {
        Some(old) if shape(&gpu::describe(&old.texture)) == shape(&desc) => old.texture,
        _ => gpu::new_texture(device, (desc.Width, desc.Height), desc.Format)?,
    };
    // SAFETY: both textures have the same size and format and are on this device.
    unsafe { gpu::context(device)?.CopyResource(&texture, &image) };
    Ok(texture)
}

/// The pixels that Windows says were moved or drawn since the last image. `None` if it does not say.
fn changed_area(duplication: &IDXGIOutputDuplication, size: u32) -> Option<u32> {
    if size > MAX_RECT_BYTES {
        return None;
    }
    // At least one of each, so that there is room even if Windows counts nothing.
    let room = size as usize;
    let mut moves =
        vec![DXGI_OUTDUPL_MOVE_RECT::default(); room / size_of::<DXGI_OUTDUPL_MOVE_RECT>() + 1];
    let mut drawn = vec![RECT::default(); room / size_of::<RECT>() + 1];
    let (mut moves_used, mut drawn_used) = (0, 0);
    // SAFETY: each buffer is as long as the size passed with it.
    unsafe {
        let long = size_of_val(&moves[..]) as u32;
        duplication
            .GetFrameMoveRects(long, moves.as_mut_ptr(), &mut moves_used)
            .ok()?;
        let long = size_of_val(&drawn[..]) as u32;
        duplication
            .GetFrameDirtyRects(long, drawn.as_mut_ptr(), &mut drawn_used)
            .ok()?;
    }
    moves.truncate(moves_used as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>());
    drawn.truncate(drawn_used as usize / size_of::<RECT>());
    let all = moves.iter().map(|moved| moved.DestinationRect).chain(drawn);
    Some(all.fold(0, |sum: u32, rect| {
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        sum.saturating_add(width.max(0) as u32 * height.max(0) as u32)
    }))
}

/// The cursor's new shape. One that cannot be read is skipped: the old one stays in use.
fn read_shape(duplication: &IDXGIOutputDuplication, size: u32) -> Option<CursorShape> {
    if size == 0 || size > MAX_CURSOR_BYTES {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
    let mut used = 0;
    // SAFETY: the buffer is as long as the size passed with it.
    unsafe {
        duplication
            .GetFramePointerShape(size, data.as_mut_ptr().cast(), &mut used, &mut info)
            .ok()?;
    }
    CursorShape::decode(&info, data.get(..used as usize)?)
}
