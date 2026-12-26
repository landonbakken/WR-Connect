//! The window that shows the pictures.
//!
//! The decoding thread hands pictures over through a slot that holds only the newest one, so a
//! slow window skips pictures and never falls behind. The window must be on the main thread.

use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use sdl3::event::{Event, WindowEvent};
use sdl3::pixels::Color;
use sdl3::render::{WindowCanvas, create_renderer};
use sdl3::surface::Surface;
use sdl3::sys::{pixels, properties, rect, render};
use sdl3::{EventPump, Sdl};

use crate::letterbox::Letterbox;
use crate::picture::Picture;

/// A picture that owns its planes, without gaps between rows.
#[derive(Default)]
pub struct OwnedPicture {
    width: u32,
    height: u32,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl OwnedPicture {
    /// `None` before the first picture.
    pub fn picture(&self) -> Option<Picture<'_>> {
        (self.width > 0).then(|| Picture {
            width: self.width,
            height: self.height,
            y: &self.y,
            u: &self.u,
            v: &self.v,
            y_stride: self.width as usize,
            uv_stride: self.width.div_ceil(2) as usize,
        })
    }

    /// Reuses the memory. False, leaving a broken picture, if a plane is too short.
    fn copy_from(&mut self, from: &Picture) -> bool {
        fn plane(to: &mut Vec<u8>, from: &[u8], stride: usize, width: u32, height: u32) -> bool {
            to.clear();
            (0..height as usize).all(|row| {
                let start = row.saturating_mul(stride);
                let row = from.get(start..start.saturating_add(width as usize));
                row.map(|row| to.extend_from_slice(row)).is_some()
            })
        }
        let (width, height) = (from.width, from.height);
        let (half_width, half_height) = (width.div_ceil(2), height.div_ceil(2));
        self.width = width;
        self.height = height;
        width > 0
            && height > 0
            && plane(&mut self.y, from.y, from.y_stride, width, height)
            && plane(&mut self.u, from.u, from.uv_stride, half_width, half_height)
            && plane(&mut self.v, from.v, from.uv_stride, half_width, half_height)
    }
}

#[derive(Default)]
struct Slot {
    waiting: OwnedPicture,
    fresh: bool,
    /// The receiver has been woken and has not looked yet.
    woken: bool,
}

fn lock(slot: &Mutex<Slot>) -> MutexGuard<'_, Slot> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The decoding thread's end of the slot.
pub struct PictureSender {
    slot: Arc<Mutex<Slot>>,
    spare: OwnedPicture,
    wake: Box<dyn Fn() -> bool + Send>,
}

/// The window's end of the slot.
pub struct PictureReceiver {
    slot: Arc<Mutex<Slot>>,
}

/// A slot for one waiting picture. `wake` is called when the receiver should look, and returns
/// false if it could not wake it, so that the next picture tries again.
pub fn slot(wake: impl Fn() -> bool + Send + 'static) -> (PictureSender, PictureReceiver) {
    let slot = Arc::new(Mutex::new(Slot::default()));
    let sender = PictureSender {
        slot: slot.clone(),
        spare: OwnedPicture::default(),
        wake: Box::new(wake),
    };
    (sender, PictureReceiver { slot })
}

impl PictureSender {
    /// Copies the picture into the slot, replacing one that has not been taken. A picture with
    /// no size or with planes that are too short is dropped.
    pub fn send(&mut self, picture: &Picture) {
        // Copied before locking, so the window never waits for it.
        if !self.spare.copy_from(picture) {
            return;
        }
        let mut slot = lock(&self.slot);
        std::mem::swap(&mut self.spare, &mut slot.waiting);
        slot.fresh = true;
        if !slot.woken {
            slot.woken = (self.wake)();
        }
    }
}

impl PictureReceiver {
    /// Swaps the waiting picture into `held`, if there is one that is newer.
    pub fn take(&mut self, held: &mut OwnedPicture) -> bool {
        let mut slot = lock(&self.slot);
        slot.woken = false;
        let fresh = std::mem::take(&mut slot.fresh);
        if fresh {
            std::mem::swap(held, &mut slot.waiting);
        }
        fresh
    }
}

/// An SDL texture for pictures of one size.
struct Texture {
    raw: NonNull<render::SDL_Texture>,
    width: u32,
    height: u32,
}

impl Texture {
    /// The renderer must outlive the texture.
    fn new(canvas: &WindowCanvas, width: u32, height: u32) -> Result<Self, String> {
        // SAFETY: the names are SDL's own constants, the properties are destroyed after their
        // only use, and the renderer is alive.
        let raw = unsafe {
            let props = properties::SDL_CreateProperties();
            let set = |name, value: i64| properties::SDL_SetNumberProperty(props, name, value);
            // Without this SDL reads YUV as full range BT.601.
            set(
                render::SDL_PROP_TEXTURE_CREATE_COLORSPACE_NUMBER,
                pixels::SDL_COLORSPACE_BT709_LIMITED.0.into(),
            );
            set(
                render::SDL_PROP_TEXTURE_CREATE_FORMAT_NUMBER,
                pixels::SDL_PIXELFORMAT_IYUV.0.into(),
            );
            set(
                render::SDL_PROP_TEXTURE_CREATE_ACCESS_NUMBER,
                render::SDL_TEXTUREACCESS_STREAMING.0.into(),
            );
            set(render::SDL_PROP_TEXTURE_CREATE_WIDTH_NUMBER, width.into());
            set(render::SDL_PROP_TEXTURE_CREATE_HEIGHT_NUMBER, height.into());
            let raw = render::SDL_CreateTextureWithProperties(canvas.raw(), props);
            properties::SDL_DestroyProperties(props);
            raw
        };
        match NonNull::new(raw) {
            Some(raw) => Ok(Self { raw, width, height }),
            None => Err(format!(
                "Could not make room for a {width}x{height} picture: {}",
                sdl3::get_error()
            )),
        }
    }

    /// The picture must be one that `OwnedPicture` gave, of this texture's size.
    fn update(&mut self, picture: &Picture) -> Result<(), String> {
        // SAFETY: an `OwnedPicture`'s planes hold every row of its size, which is the
        // texture's size, at these strides.
        let done = unsafe {
            render::SDL_UpdateYUVTexture(
                self.raw.as_ptr(),
                ptr::null(),
                picture.y.as_ptr(),
                picture.y_stride as i32,
                picture.u.as_ptr(),
                picture.uv_stride as i32,
                picture.v.as_ptr(),
                picture.uv_stride as i32,
            )
        };
        done.then_some(())
            .ok_or_else(|| format!("Could not copy the picture: {}", sdl3::get_error()))
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        // SAFETY: it was created by SDL, is destroyed only here, and its renderer is alive.
        unsafe { render::SDL_DestroyTexture(self.raw.as_ptr()) }
    }
}

/// The client's window.
pub struct Window {
    // Before `canvas`, so it is dropped before its renderer.
    texture: Option<Texture>,
    canvas: WindowCanvas,
    events: EventPump,
    pictures: PictureReceiver,
    held: OwnedPicture,
    /// The event that says a picture is waiting.
    wake: u32,
    shown: u64,
}

impl Window {
    /// Opens a resizable window. Also returns the end that pictures are sent to, which may go
    /// to another thread. Must be called on the main thread.
    pub fn open(
        sdl: &Sdl,
        title: &str,
        width: u32,
        height: u32,
    ) -> Result<(Self, PictureSender), String> {
        let failed = |what: &str, why: &dyn std::fmt::Display| format!("Could not {what}: {why}");
        let video = sdl.video().map_err(|e| failed("start the display", &e))?;
        let subsystem = sdl.event().map_err(|e| failed("start events", &e))?;
        // SAFETY: it only reserves a number for our own event.
        let wake = unsafe { subsystem.register_event() }.map_err(|e| failed("start events", &e))?;
        let window = video
            .window(title, width, height)
            .resizable()
            .high_pixel_density()
            .position_centered()
            .build()
            .map_err(|e| failed("open the window", &e))?;
        let canvas = create_renderer(window, None).map_err(|e| failed("draw in the window", &e))?;
        // With vsync, pictures would queue up behind the display. Not every renderer has the
        // setting, and those start with it off.
        // SAFETY: the renderer is alive.
        unsafe { render::SDL_SetRenderVSync(canvas.raw(), 0) };
        let events = sdl.event_pump().map_err(|e| failed("start events", &e))?;

        let sender = subsystem.event_sender();
        let (pictures_in, pictures) = slot(move || {
            let event = Event::User {
                timestamp: 0,
                window_id: 0,
                type_: wake,
                code: 0,
                data1: ptr::null_mut(),
                data2: ptr::null_mut(),
            };
            sender.push_event(event).is_ok()
        });
        let window = Self {
            texture: None,
            canvas,
            events,
            pictures,
            held: OwnedPicture::default(),
            wake,
            shown: 0,
        };
        Ok((window, pictures_in))
    }

    /// Sleeps until something happens, for at most `timeout`. A new picture is shown, and the
    /// window is redrawn when it needs it. Returns any other SDL event for the caller, who
    /// must not log it: it may be a key.
    pub fn wait(&mut self, timeout: Duration) -> Result<Option<Event>, String> {
        let Some(event) = self.events.wait_event_timeout(timeout) else {
            return Ok(None);
        };
        match event {
            Event::User { type_, .. } if type_ == self.wake => {
                if self.pictures.take(&mut self.held) {
                    self.upload()?;
                    self.draw()?;
                    self.canvas.present();
                    self.shown += 1;
                }
                return Ok(None);
            }
            Event::Window {
                win_event: WindowEvent::Exposed | WindowEvent::PixelSizeChanged(..),
                ..
            } => {
                self.draw()?;
                self.canvas.present();
            }
            // The graphics driver restarted and the textures are gone.
            Event::RenderDeviceReset { .. } | Event::RenderTargetsReset { .. } => {
                self.texture = None;
                self.upload()?;
                self.draw()?;
                self.canvas.present();
            }
            _ => {}
        }
        Ok(Some(event))
    }

    /// Where the picture is now, for mapping mouse positions. `None` before the first picture.
    pub fn letterbox(&self) -> Option<Letterbox> {
        Letterbox::new(
            self.canvas.window().size(),
            self.canvas.output_size().ok()?,
            (self.held.width, self.held.height),
        )
    }

    /// How many pictures have been shown.
    pub fn shown(&self) -> u64 {
        self.shown
    }

    /// The SDL window, to resize it or to capture the mouse and keyboard.
    pub fn sdl_window(&mut self) -> &mut sdl3::video::Window {
        self.canvas.window_mut()
    }

    /// Draws the window's contents again and returns their pixels, for tests.
    pub fn read_back(&mut self) -> Result<Surface<'static>, String> {
        self.draw()?;
        self.canvas
            .read_pixels(None)
            .map_err(|e| format!("Could not read the window: {e}"))
    }

    /// Copies the held picture to the texture, making a new one if the size changed.
    fn upload(&mut self) -> Result<(), String> {
        let Some(picture) = self.held.picture() else {
            return Ok(());
        };
        let (width, height) = (picture.width, picture.height);
        let texture = match &mut self.texture {
            Some(texture) if (texture.width, texture.height) == (width, height) => texture,
            slot => slot.insert(Texture::new(&self.canvas, width, height)?),
        };
        texture.update(&picture)
    }

    /// Black, with the picture in the middle.
    fn draw(&mut self) -> Result<(), String> {
        self.canvas.set_draw_color(Color::BLACK);
        self.canvas.clear();
        let (Some(texture), Some(letterbox)) = (&self.texture, self.letterbox()) else {
            return Ok(());
        };
        let rect = letterbox.rect();
        let to = rect::SDL_FRect {
            x: rect.x as f32,
            y: rect.y as f32,
            w: rect.width as f32,
            h: rect.height as f32,
        };
        // SAFETY: the texture belongs to this renderer, and both are alive.
        let done = unsafe {
            render::SDL_RenderTexture(self.canvas.raw(), texture.raw.as_ptr(), ptr::null(), &to)
        };
        done.then_some(())
            .ok_or_else(|| format!("Could not draw the picture: {}", sdl3::get_error()))
    }
}
