//! The program's one window. In a session it shows the pictures, with the host's cursor as its
//! mouse cursor.
//!
//! The decoding thread hands pictures over through a slot that holds only the newest one, so a
//! slow window skips pictures and never falls behind. The window must be on the main thread.

use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use sdl3::event::{Event, WindowEvent};
use sdl3::keyboard::TextInputOptions;
use sdl3::mouse as mouse_util;
use sdl3::pixels::{Color, PixelFormat};
use sdl3::render::{BlendMode, FRect, WindowCanvas, create_renderer};
use sdl3::surface::Surface;
use sdl3::sys::{events, mouse, pixels, properties, rect, render, surface, video};
use sdl3::video::WindowPos;
use sdl3::{EventPump, EventSubsystem, Sdl};
use wr_connect_protocol::messages::Cursor;

use crate::cursor::{self, CursorReceiver, CursorSender, HostCursor, Image, Shown, Sizes};
use crate::letterbox::Letterbox;
#[cfg(windows)]
use crate::media_keys::MediaKeys;
use crate::picture::Picture;
use crate::session_menu::SessionMenu;
use crate::ui::Painter;

/// What our own event says: something is in the slots, or the user wants the session's menu.
const LOOK: i32 = 0;
const MENU: i32 = 1;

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

    /// The renderer must outlive this too.
    fn of(canvas: &WindowCanvas, image: &Image) -> Result<Self, String> {
        let surface = to_surface(image)?;
        // SAFETY: both are alive. SDL copies the surface, and blends one that has opacity.
        let raw = unsafe { render::SDL_CreateTextureFromSurface(canvas.raw(), surface.raw()) };
        Ok(Self {
            raw: NonNull::new(raw).ok_or_else(|| sdl3::get_error().to_string())?,
            width: image.width,
            height: image.height,
        })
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

fn to_surface(image: &Image) -> Result<Surface<'static>, String> {
    let failed = |e: &dyn std::fmt::Display| format!("Could not make the cursor: {e}");
    // Red, green, blue and alpha, in that order in memory.
    let mut surface =
        Surface::new(image.width, image.height, PixelFormat::RGBA32).map_err(|e| failed(&e))?;
    let pitch = surface.pitch() as usize;
    surface.with_lock_mut(|to| {
        let rows = image.rgba.chunks_exact(image.width as usize * 4);
        for (to, from) in to.chunks_mut(pitch).zip(rows) {
            to[..from.len()].copy_from_slice(from);
        }
    });
    Ok(surface)
}

/// An SDL cursor made from the host's shape.
fn build(host: &HostCursor, sizes: Sizes) -> Result<mouse_util::Cursor, String> {
    let broken = || "Could not make the cursor: its shape or size is wrong.".to_owned();
    let shape = host.shape().ok_or_else(broken)?;
    let resized = |(width, height)| cursor::resize(shape, width, height).ok_or_else(broken);
    let base = resized(sizes.points)?;
    let main = to_surface(&base)?;
    // Where a point is several pixels, SDL takes the sharper one from here.
    if sizes.pixels != sizes.points {
        let sharp = to_surface(&resized(sizes.pixels)?)?;
        // SAFETY: both are alive, and the first takes its own reference to the second.
        unsafe { surface::SDL_AddSurfaceAlternateImage(main.raw(), sharp.raw()) };
    }
    mouse_util::Cursor::from_surface(&main, base.hot_x as i32, base.hot_y as i32)
        .map_err(|e| format!("Could not make the cursor: {e}"))
}

/// The mouse cursor over the window.
struct Pointer {
    host: HostCursor,
    messages: CursorReceiver,
    sender: CursorSender,
    /// The host's shape as made last, with the version and sizes it was made from. It is kept
    /// while another cursor shows.
    built: Option<((u64, Sizes), mouse_util::Cursor)>,
    /// What could not be made, so that it is not tried again at every mouse move.
    failed: Option<(u64, Sizes)>,
    /// The mouse in window points, or `None` outside the window.
    at: Option<(f32, f32)>,
    shown: Shown,
}

impl Pointer {
    fn new(messages: CursorReceiver, sender: CursorSender) -> Self {
        Self {
            host: HostCursor::default(),
            messages,
            sender,
            built: None,
            failed: None,
            at: None,
            shown: Shown::Arrow,
        }
    }

    /// Makes the mouse cursor what it should be now. `sizes` is `None` before the first
    /// picture, and `over` says whether the mouse is on the picture. If the shape cannot be made,
    /// the one before stays.
    fn show(&mut self, over: bool, sizes: Option<Sizes>) -> Result<(), String> {
        let mut wanted = self.host.choose(over);
        let mut result = Ok(());
        let mut changed = false;
        if let (Shown::Host, Some(sizes)) = (wanted, sizes) {
            let key = (self.host.version(), sizes);
            if self.built.as_ref().map(|built| built.0) != Some(key) && self.failed != Some(key) {
                match build(&self.host, sizes) {
                    Ok(made) => {
                        // Set before the old one is destroyed.
                        made.set();
                        self.built = Some((key, made));
                        changed = true;
                    }
                    Err(why) => {
                        self.failed = Some(key);
                        result = Err(why);
                    }
                }
            }
        }
        if wanted == Shown::Host && self.built.is_none() {
            wanted = Shown::Arrow;
        }
        if wanted != self.shown || changed {
            match (&self.built, wanted) {
                (Some((_, host)), Shown::Host) => host.set(),
                // SAFETY: SDL owns its default cursor.
                _ => unsafe {
                    mouse::SDL_SetCursor(mouse::SDL_GetDefaultCursor());
                },
            }
            // SAFETY: they only change whether SDL draws the cursor.
            unsafe {
                if wanted == Shown::Nothing {
                    mouse::SDL_HideCursor();
                } else {
                    mouse::SDL_ShowCursor();
                }
            }
            self.shown = wanted;
        }
        result
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        if self.shown == Shown::Nothing {
            // SAFETY: it only shows the cursor again.
            unsafe { mouse::SDL_ShowCursor() };
        }
    }
}

/// The version of the host's shape, and its size in pixels.
type CursorKey = (u64, (u32, u32));

/// The client's window.
pub struct Window {
    // Before `canvas`, so they are dropped before the renderer and the video system.
    texture: Option<Texture>,
    painter: Painter,
    /// For the session's menu, which keeps its letters from one session to the next.
    menu_painter: Painter,
    session_menu: Option<SessionMenu>,
    pointer: Pointer,
    canvas: WindowCanvas,
    events: EventPump,
    subsystem: EventSubsystem,
    pictures: PictureReceiver,
    held: OwnedPicture,
    /// The event that says a picture is waiting.
    wake: u32,
    shown: u64,
    /// The picture is the last one of a lost connection. It is dimmed, and no input goes by it.
    stale: bool,
    immersive: bool,
    /// The session's menu is open, which needs the mouse.
    menu: bool,
    /// Game mouse mode: the mouse is locked in the window while that has the keyboard, and the
    /// host's cursor is drawn where the host has it.
    game: bool,
    /// The host's cursor for that, with the version and size it was made from.
    host_cursor: Option<(CursorKey, Texture)>,
    /// Only while immersive mode is on and the window has the keyboard.
    #[cfg(windows)]
    media_keys: Option<MediaKeys>,
    /// A message over the picture, and when it goes away.
    message: Option<(&'static str, Instant)>,
    /// Lines of statistics over the top left of the picture. Empty for none.
    overlay: Vec<String>,
    /// Instead of the display's, for tests.
    scale: Option<f32>,
}

impl Window {
    /// Opens a resizable window. Must be called on the main thread.
    pub fn open(sdl: &Sdl, title: &str, (width, height): (u32, u32)) -> Result<Self, String> {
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

        // The next session makes others.
        let (cursor_in, cursors) = cursor::slot(|| true);
        let mut window = Self {
            texture: None,
            painter: Painter::default(),
            menu_painter: Painter::default(),
            session_menu: None,
            pointer: Pointer::new(cursors, cursor_in),
            canvas,
            events,
            subsystem,
            pictures: slot(|| true).1,
            held: OwnedPicture::default(),
            wake,
            shown: 0,
            stale: false,
            immersive: false,
            menu: false,
            game: false,
            host_cursor: None,
            #[cfg(windows)]
            media_keys: None,
            message: None,
            overlay: Vec::new(),
            scale: None,
        };
        // In a session it would hold up the first pictures.
        window.session_menu = Some(SessionMenu::new(&mut window)?);
        Ok(window)
    }

    /// The menu for a session, closed. `keep_menu` keeps it for the next one.
    pub fn take_menu(&mut self) -> Result<SessionMenu, String> {
        match self.session_menu.take() {
            Some(menu) => Ok(menu),
            None => SessionMenu::new(self),
        }
    }

    pub fn keep_menu(&mut self, mut menu: SessionMenu) {
        menu.forget();
        self.session_menu = Some(menu);
    }

    /// What another thread calls to make `wait` return, and look in the slots.
    pub fn waker(&self) -> impl Fn() -> bool + Send + use<> {
        self.sender(LOOK)
    }

    /// What makes `wait` return an event that `asks_for_menu` knows.
    pub fn menu_asker(&self) -> impl Fn() -> bool + Send + use<> {
        self.sender(MENU)
    }

    pub fn asks_for_menu(&self, event: &Event) -> bool {
        matches!(event, Event::User { type_, code: MENU, .. } if *type_ == self.wake)
    }

    fn sender(&self, code: i32) -> impl Fn() -> bool + Send + use<> {
        let (sender, wake) = (self.subsystem.event_sender(), self.wake);
        move || {
            let event = Event::User {
                timestamp: 0,
                window_id: 0,
                type_: wake,
                code,
                data1: ptr::null_mut(),
                data2: ptr::null_mut(),
            };
            sender.push_event(event).is_ok()
        }
    }

    /// Clears away everything that was shown, also the host's cursor. Returns the end that the
    /// pictures of a session are sent to, which may go to another thread.
    pub fn clear(&mut self) -> Result<PictureSender, String> {
        self.stale = false;
        self.begin()
    }

    /// The same for the next session, but a dimmed picture stays until its first one, and what was
    /// typed or clicked at it is dropped.
    pub fn begin(&mut self) -> Result<PictureSender, String> {
        if self.stale {
            self.drop_input();
        } else {
            self.held = OwnedPicture::default();
            self.texture = None;
        }
        let (pictures_in, pictures) = slot(self.waker());
        let (cursor_in, cursors) = cursor::slot(self.waker());
        let at = self.pointer.at;
        self.pointer = Pointer::new(cursors, cursor_in);
        self.pointer.at = at;
        self.host_cursor = None;
        self.pictures = pictures;
        self.shown = 0;
        self.menu = false;
        self.message = None;
        self.overlay.clear();
        self.painter = Painter::default();
        self.menu_painter.clear();
        self.type_text(None);
        self.draw()?;
        self.canvas.present();
        Ok(pictures_in)
    }

    /// For a lost connection: keeps the window and dims the last picture, and gives the mouse, the
    /// keyboard and the system's shortcuts back at once.
    pub fn dim(&mut self) -> Result<(), String> {
        self.immersive = false;
        self.game = false;
        self.lock_mouse();
        sdl3::hint::set("SDL_WINDOWS_CLOSE_ON_ALT_F4", "1");
        self.grab(false);
        self.stale = true;
        // Nothing that is still on its way from the old connection is shown.
        drop(self.begin()?);
        Ok(())
    }

    fn drop_input(&mut self) {
        self.events.pump_events();
        // SAFETY: it only removes events from SDL's queue, on the thread that pumps it.
        unsafe {
            events::SDL_FlushEvents(
                events::SDL_EVENT_KEY_DOWN.into(),
                events::SDL_EVENT_MOUSE_WHEEL.into(),
            );
        }
    }

    /// How many pixels a point is, by the display's scaling. egui measures in points.
    pub fn scale(&self) -> f32 {
        // SDL gives 0 if it does not know.
        let display = self.canvas.window().display_scale();
        let display = if display > 0.0 { display } else { 1.0 };
        self.scale.unwrap_or(display)
    }

    /// Draws egui's part as if the display had this scaling, for tests.
    pub fn pretend_scale(&mut self, scale: f32) {
        self.scale = Some(scale);
    }

    /// The same in the units that the window's size and the mouse are in. On Windows those are
    /// pixels, on other systems they can be points.
    pub fn units_per_point(&self) -> f32 {
        let density = self.canvas.window().pixel_density();
        let density = if density > 0.0 { density } else { 1.0 };
        self.scale() / density
    }

    /// A place in the window as egui measures it.
    pub fn to_points(&self, x: f32, y: f32) -> egui::Pos2 {
        let scale = self.units_per_point();
        egui::Pos2::new(x / scale, y / scale)
    }

    /// Where the mouse is, or `None` outside the window.
    pub fn mouse(&self) -> Option<(f32, f32)> {
        self.pointer.at
    }

    pub fn has_focus(&self) -> bool {
        self.canvas.window().has_input_focus()
    }

    /// Draws this over everything else from now on. While the session's menu is open, it is that.
    pub fn paint(
        &mut self,
        textures: egui::TexturesDelta,
        shapes: Vec<egui::ClippedPrimitive>,
        scale: f32,
    ) -> Result<(), String> {
        let painter = match self.menu {
            true => &mut self.menu_painter,
            false => &mut self.painter,
        };
        painter.set(textures, shapes, scale);
        self.draw()?;
        self.canvas.present();
        Ok(())
    }

    /// Gets the letters of the session's menu ready to draw, without drawing.
    pub fn prepare(&mut self, textures: egui::TexturesDelta, scale: f32) -> Result<(), String> {
        self.menu_painter.set(textures, Vec::new(), scale);
        self.menu_painter.load(&self.canvas)
    }

    /// The mouse is an arrow that can go anywhere, also in immersive mode, until `menu_closes`.
    pub fn menu_opens(&mut self) {
        self.menu = true;
        self.sdl_window().set_mouse_grab(false);
        self.lock_mouse();
        // It only shows the arrow, which cannot fail.
        let _ = self.show_cursor();
    }

    /// Clears the menu away and goes back to the host's cursor.
    pub fn menu_closes(&mut self) -> Result<(), String> {
        self.menu = false;
        let grab = self.immersive;
        self.sdl_window().set_mouse_grab(grab);
        self.lock_mouse();
        // As in `wait`.
        let _ = self.show_cursor();
        self.menu_painter.clear();
        self.draw()?;
        self.canvas.present();
        Ok(())
    }

    /// Starts or stops the events for typed text.
    pub fn type_text(&self, options: Option<TextInputOptions>) {
        let window = self.canvas.window();
        let input = window.subsystem().text_input();
        match options {
            // If it fails, the box stays empty and can be pasted into.
            Some(options) => drop(input.start_with_options(window, options)),
            None => input.stop(window),
        }
    }

    /// Puts text on this computer's clipboard.
    pub fn copy(&self, text: &str) {
        let clipboard = self.canvas.window().subsystem().clipboard();
        // SDL's text ends at a zero, which no box can hold.
        let _ = clipboard.set_clipboard_text(&text.replace('\0', ""));
    }

    /// The same for a secret, which stays out of the clipboard's history and of other computers. False if
    /// it is not there.
    pub fn copy_secret(&self, text: &str) -> bool {
        #[cfg(windows)]
        if self.is_real() {
            return wr_connect_clipboard::copy_secret(text);
        }
        let clipboard = self.canvas.window().subsystem().clipboard();
        clipboard.set_clipboard_text(text).is_ok()
    }

    /// Makes it a visible, normal window again, in the middle of the display it is on. What was typed
    /// or clicked while nobody handled the window's events is dropped.
    pub fn show(&mut self, title: &str, (width, height): (u32, u32)) {
        // It was not immersive, or `let_go` changed that already.
        sdl3::hint::set("SDL_WINDOWS_CLOSE_ON_ALT_F4", "1");
        let window = self.canvas.window_mut();
        // If one of these fails, the window only looks different.
        let _ = window.set_title(title);
        let _ = window.set_fullscreen(false);
        window.show();
        window.restore();
        window.sync();
        let _ = window.set_size(width, height);
        // SAFETY: the window is alive.
        let display = unsafe { video::SDL_GetDisplayForWindow(window.raw()) };
        let middle = WindowPos::Positioned((video::SDL_WINDOWPOS_CENTERED_MASK | display.0) as i32);
        window.set_position(middle, middle);
        // SAFETY: it only removes events from SDL's queue, on the thread that pumps it.
        unsafe {
            events::SDL_FlushEvents(
                events::SDL_EVENT_KEY_DOWN.into(),
                events::SDL_EVENT_MOUSE_WHEEL.into(),
            );
        }
    }

    /// Sleeps until something happens, for at most `timeout`. A new picture is shown, and the
    /// window is redrawn when it needs it. Returns any other SDL event for the caller, who
    /// must not log it: it may be a key.
    pub fn wait(&mut self, timeout: Duration) -> Result<Option<Event>, String> {
        let Some(event) = self.events.wait_event_timeout(timeout) else {
            return Ok(None);
        };
        let event = self.handle(event)?;
        // A cursor that cannot be made leaves the one before, which must not end the session.
        let _ = self.show_cursor();
        Ok(event)
    }

    /// Whether an event is waiting, so that `wait` would not sleep.
    pub fn has_events(&mut self) -> bool {
        self.events.pump_events();
        // SAFETY: it only looks in SDL's queue, on the thread that pumps it.
        unsafe {
            // Between these two are only SDL's own marks, which `wait` never returns.
            events::SDL_HasEvents(
                events::SDL_EVENT_FIRST.into(),
                u32::from(events::SDL_EVENT_POLL_SENTINEL) - 1,
            ) || events::SDL_HasEvents(events::SDL_EVENT_USER.into(), events::SDL_EVENT_LAST.into())
        }
    }

    /// Shows the host's cursor, or hides it. Shape and place may come in any order. An error
    /// leaves the cursor that was there.
    pub fn set_cursor(&mut self, cursor: &Cursor) -> Result<(), String> {
        self.pointer.host.set(cursor)?;
        self.show_cursor()
    }

    /// The end that another thread sends the cursor to, instead of calling `set_cursor`.
    pub fn cursor_sender(&self) -> CursorSender {
        self.pointer.sender.clone()
    }

    /// What the mouse cursor is over this window now.
    pub fn cursor_shown(&self) -> Shown {
        self.pointer.shown
    }

    /// Makes the mouse cursor match the host's, the mouse's place and the picture's scale.
    fn show_cursor(&mut self) -> Result<(), String> {
        let letterbox = self.letterbox();
        let over = self.pointer.at.zip(letterbox);
        // SDL hides it while it is locked. Until then it is an arrow.
        let over = over.is_some_and(|((x, y), letterbox)| letterbox.to_host(x, y).is_some())
            && !self.menu
            && !self.game;
        let sizes = self.cursor_sizes();
        self.pointer.show(over, sizes)
    }

    /// How large the host's cursor is on this picture. `None` if there is none.
    fn cursor_sizes(&self) -> Option<Sizes> {
        self.letterbox()
            .zip(self.pointer.host.shape())
            .zip(self.canvas.output_size().ok())
            .map(|((letterbox, shape), output)| {
                let rect = letterbox.rect();
                cursor::sizes(
                    (shape.width, shape.height),
                    (shape.picture.0.into(), shape.picture.1.into()),
                    (rect.width, rect.height),
                    self.canvas.window().size(),
                    output,
                )
            })
    }

    fn handle(&mut self, event: Event) -> Result<Option<Event>, String> {
        match event {
            Event::User {
                type_, code: LOOK, ..
            } if type_ == self.wake => {
                let mut changed = false;
                for cursor in self.pointer.messages.take() {
                    // The sender has checked it.
                    let _ = self.pointer.host.set(&cursor);
                    changed = self.game;
                }
                if self.pictures.take(&mut self.held) {
                    self.stale = false;
                    self.upload()?;
                    self.shown += 1;
                    changed = true;
                }
                if changed {
                    self.draw()?;
                    self.canvas.present();
                }
                return Ok(None);
            }
            Event::MouseMotion { x, y, .. }
            | Event::MouseButtonDown { x, y, .. }
            | Event::MouseButtonUp { x, y, .. } => self.pointer.at = Some((x, y)),
            Event::Window {
                win_event: WindowEvent::MouseLeave,
                ..
            } => self.pointer.at = None,
            Event::Window {
                win_event: WindowEvent::Exposed | WindowEvent::PixelSizeChanged(..),
                ..
            } => {
                self.draw()?;
                self.canvas.present();
            }
            // SDL takes its own grabs again by itself.
            Event::Window {
                win_event: WindowEvent::FocusGained | WindowEvent::FocusLost,
                ..
            } => self.hold_media_keys(),
            // The graphics driver restarted and the textures are gone.
            Event::RenderDeviceReset { .. } | Event::RenderTargetsReset { .. } => {
                self.texture = None;
                self.host_cursor = None;
                self.painter.reset();
                self.menu_painter.reset();
                self.upload()?;
                self.draw()?;
                self.canvas.present();
            }
            _ => {}
        }
        Ok(Some(event))
    }

    /// Turns fullscreen on or off, and keeps the mouse and the system's shortcuts in the window or
    /// lets them go. They are only kept while the window has the keyboard.
    pub fn set_immersive(&mut self, on: bool) {
        self.immersive = on;
        // SDL would minimize the window for Alt+Tab, and close it for Alt+F4.
        sdl3::hint::set("SDL_ALLOW_ALT_TAB_WHILE_GRABBED", "0");
        sdl3::hint::set("SDL_WINDOWS_CLOSE_ON_ALT_F4", if on { "0" } else { "1" });
        self.grab(on);
        if let Err(why) = self.sdl_window().set_fullscreen(on) {
            eprintln!("Could not change to or from fullscreen: {why}");
        }
    }

    /// Turns game mouse mode on or off, and says whether it is on now. It stays off if the mouse
    /// cannot be locked.
    pub fn set_game_mouse(&mut self, on: bool) -> Result<bool, String> {
        // Raw motion. The host's Windows applies its own pointer speed and acceleration to it, and
        // doing that here too would do it twice.
        sdl3::hint::set("SDL_MOUSE_RELATIVE_SYSTEM_SCALE", "0");
        self.game = on;
        self.game = self.lock_mouse() && on;
        let _ = self.show_cursor();
        // With the host's cursor, or without it.
        self.draw()?;
        self.canvas.present();
        Ok(self.game)
    }

    /// Locks and hides the mouse if it should be now, or frees it. SDL frees it by itself while the
    /// window does not have the keyboard, and then sends no jump for the way it went meanwhile.
    fn lock_mouse(&mut self) -> bool {
        let on = self.game && !self.menu;
        // SAFETY: the window is alive.
        unsafe { mouse::SDL_SetWindowRelativeMouseMode(self.canvas.window().raw(), on) }
    }

    /// Hides the window and lets go of the mouse and keyboard, for when nobody handles its events
    /// any more.
    pub fn let_go(&mut self) {
        self.immersive = false;
        self.game = false;
        self.lock_mouse();
        self.grab(false);
        self.sdl_window().hide();
    }

    fn grab(&mut self, on: bool) {
        self.sdl_window().set_keyboard_grab(on);
        self.sdl_window().set_mouse_grab(on);
        self.hold_media_keys();
    }

    #[cfg(windows)]
    fn hold_media_keys(&mut self) {
        // The dummy window of a test must leave the real keyboard alone.
        if !(self.immersive && self.is_real() && self.canvas.window().has_input_focus()) {
            self.media_keys = None;
        } else if self.media_keys.is_none() {
            self.media_keys = MediaKeys::take().inspect_err(|why| eprintln!("{why}")).ok();
        }
    }

    #[cfg(not(windows))]
    fn hold_media_keys(&mut self) {}

    /// False for the dummy window of a test.
    #[cfg(windows)]
    pub fn is_real(&self) -> bool {
        // SAFETY: the window is alive, and the name is SDL's own constant.
        let hwnd = unsafe {
            properties::SDL_GetPointerProperty(
                video::SDL_GetWindowProperties(self.canvas.window().raw()),
                video::SDL_PROP_WINDOW_WIN32_HWND_POINTER,
                ptr::null_mut(),
            )
        };
        !hwnd.is_null()
    }

    /// Shows a line of plain ASCII over the picture until `expire_message` is called at `end` or
    /// later.
    pub fn show_message(&mut self, text: &'static str, end: Instant) -> Result<(), String> {
        self.message = Some((text, end));
        self.draw()?;
        self.canvas.present();
        Ok(())
    }

    pub fn expire_message(&mut self, now: Instant) -> Result<(), String> {
        if self.message_end().is_some_and(|end| now >= end) {
            self.message = None;
            self.draw()?;
            self.canvas.present();
        }
        Ok(())
    }

    /// When the message that shows now should go away.
    pub fn message_end(&self) -> Option<Instant> {
        self.message.map(|(_, end)| end)
    }

    /// Shows these lines of plain ASCII over the picture until the next ones.
    pub fn show_overlay(&mut self, lines: Vec<String>) -> Result<(), String> {
        self.overlay = lines;
        self.draw()?;
        self.canvas.present();
        Ok(())
    }

    /// Where the picture is now, for mapping mouse positions. `None` before the first picture, and
    /// while it is dimmed.
    pub fn letterbox(&self) -> Option<Letterbox> {
        self.place().filter(|_| !self.stale)
    }

    fn place(&self) -> Option<Letterbox> {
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

    fn draw(&mut self) -> Result<(), String> {
        self.draw_picture()?;
        if self.game {
            self.draw_host_cursor()?;
        }
        self.draw_overlay()
            .and_then(|()| self.draw_message())
            .map_err(|e| format!("Could not draw the text: {e}"))?;
        self.painter.draw(&self.canvas)?;
        self.menu_painter.draw(&self.canvas)
    }

    /// The host's cursor where the host has it, cut off at the picture's edge. One that cannot be
    /// made is left out, which must not end the session.
    fn draw_host_cursor(&mut self) -> Result<(), String> {
        let host = &self.pointer.host;
        let (Some(place), Some(shape), Some(letterbox), Some(sizes)) = (
            host.place(),
            host.shape(),
            self.letterbox(),
            self.cursor_sizes(),
        ) else {
            return Ok(());
        };
        let key = (host.version(), sizes.pixels);
        if self.host_cursor.as_ref().map(|made| made.0) != Some(key) {
            let image = cursor::resize(shape, sizes.pixels.0, sizes.pixels.1);
            let made = image.and_then(|image| Texture::of(&self.canvas, &image).ok());
            self.host_cursor = made.map(|made| (key, made));
        }
        let Some((_, texture)) = &self.host_cursor else {
            return Ok(());
        };
        let rect = letterbox.rect();
        let along = |at: i16, drawn: u32, picture: u16| {
            (f32::from(at) * drawn as f32 / f32::from(picture)).round()
        };
        let to = rect::SDL_FRect {
            x: rect.x as f32 + along(place.x, rect.width, shape.picture.0),
            y: rect.y as f32 + along(place.y, rect.height, shape.picture.1),
            w: texture.width as f32,
            h: texture.height as f32,
        };
        let inside = rect::SDL_Rect {
            x: rect.x as i32,
            y: rect.y as i32,
            w: rect.width as i32,
            h: rect.height as i32,
        };
        // SAFETY: the texture belongs to this renderer, and both are alive.
        let done = unsafe {
            let canvas = self.canvas.raw();
            render::SDL_SetRenderClipRect(canvas, &inside)
                && render::SDL_RenderTexture(canvas, texture.raw.as_ptr(), ptr::null(), &to)
                && render::SDL_SetRenderClipRect(canvas, ptr::null())
        };
        done.then_some(())
            .ok_or_else(|| format!("Could not draw the cursor: {}", sdl3::get_error()))
    }

    /// White on a dark box, at the top left. Sized by the display's scaling, not the picture's.
    fn draw_overlay(&mut self) -> Result<(), sdl3::Error> {
        let longest = self.overlay.iter().map(String::len).max();
        let Some(longest) = longest else {
            return Ok(());
        };
        let (width, height) = self.canvas.output_size()?;
        // It is 0 if SDL does not know.
        let display = self.canvas.window().display_scale();
        // Whole numbers keep the letters sharp. Lines are 10 apart, with a margin of 4.
        let box_width = longest as f32 * 8.0 + 8.0;
        let box_height = self.overlay.len() as f32 * 10.0 + 6.0;
        let scale = (display * 1.5).round().max(2.0);
        let scale = scale
            .min(width as f32 / box_width)
            .min(height as f32 / box_height);
        self.canvas.set_scale(scale, scale)?;
        self.canvas.set_blend_mode(BlendMode::Blend);
        self.canvas.set_draw_color(Color::RGBA(0, 0, 0, 160));
        self.canvas
            .fill_rect(FRect::new(0.0, 0.0, box_width, box_height))?;
        self.canvas.set_draw_color(Color::WHITE);
        for (row, line) in self.overlay.iter().enumerate() {
            let top = 4.0 + row as f32 * 10.0;
            self.canvas.draw_debug_text(line.as_str(), (4.0, top))?;
        }
        self.canvas.set_scale(1.0, 1.0)
    }

    /// White on a dark box, at the top in the middle.
    fn draw_message(&mut self) -> Result<(), sdl3::Error> {
        let Some((text, _)) = self.message else {
            return Ok(());
        };
        let (width, height) = self.canvas.output_size()?;
        // SDL's letters are squares of 8, with half a letter of space around them here.
        let (box_width, box_height) = (text.len() as f32 * 8.0 + 8.0, 16.0);
        let scale = (height / 360).max(2) as f32;
        let scale = scale.min(width as f32 / box_width);
        let (left, top) = ((width as f32 / scale - box_width) / 2.0, 8.0);
        self.canvas.set_scale(scale, scale)?;
        self.canvas.set_blend_mode(BlendMode::Blend);
        self.canvas.set_draw_color(Color::RGBA(0, 0, 0, 200));
        self.canvas
            .fill_rect(FRect::new(left, top, box_width, box_height))?;
        self.canvas.set_draw_color(Color::WHITE);
        self.canvas.draw_debug_text(text, (left + 4.0, top + 4.0))?;
        self.canvas.set_scale(1.0, 1.0)
    }

    /// Black, with the picture in the middle.
    fn draw_picture(&mut self) -> Result<(), String> {
        self.canvas.set_draw_color(Color::BLACK);
        self.canvas.clear();
        let (Some(texture), Some(letterbox)) = (&self.texture, self.place()) else {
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
        if !done {
            return Err(format!("Could not draw the picture: {}", sdl3::get_error()));
        }
        if self.stale {
            self.canvas.set_blend_mode(BlendMode::Blend);
            self.canvas.set_draw_color(Color::RGBA(0, 0, 0, 160));
            let failed = |e| format!("Could not dim the picture: {e}");
            self.canvas.fill_rect(None).map_err(failed)?;
        }
        Ok(())
    }
}
