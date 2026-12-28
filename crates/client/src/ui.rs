//! Buttons, boxes and text in the window, from egui.
//!
//! [`Ui`] gives egui the window's events and says when to draw. [`Painter`] keeps what egui made
//! last, and draws it as often as the window needs it. Events can hold the host key, so nothing here
//! prints them.

use std::collections::HashMap;
use std::mem;
use std::ptr::{self, NonNull};
use std::time::{Duration, Instant};

use egui::epaint::{ClippedPrimitive, Primitive, Vertex};
use egui::{Color32, Modifiers, PointerButton, Pos2, TextureId, TexturesDelta, Vec2, ViewportId};
use sdl3::event::{Event, WindowEvent};
use sdl3::keyboard::{Keycode, Mod, TextInputOptions, TextInputType};
use sdl3::mouse::{Cursor, MouseButton, SystemCursor};
use sdl3::render::WindowCanvas;
use sdl3::sys::{blendmode, clipboard, pixels, rect, render, stdinc};

use crate::window::Window;

/// At most 60 pictures a second.
const PAUSE: Duration = Duration::from_micros(16_667);
/// For when nothing is to be drawn.
const LONG: Duration = Duration::from_secs(60);
/// The most text that is pasted. Every box takes less.
const MAX_PASTE: usize = 4096;

pub struct Ui {
    context: egui::Context,
    events: Vec<egui::Event>,
    modifiers: Modifiers,
    focused: bool,
    start: Instant,
    drawn: Option<Instant>,
    /// When to draw again. `None` if nothing changes by itself.
    due: Option<Instant>,
    typing: bool,
    /// The mouse cursor over a text box, while it is there.
    beam: Option<Cursor>,
}

impl Ui {
    pub fn new(window: &Window) -> Self {
        let context = egui::Context::default();
        context.set_theme(egui::Theme::Dark);
        let now = Instant::now();
        Self {
            context,
            events: Vec::new(),
            modifiers: Modifiers::NONE,
            focused: window.has_focus(),
            start: now,
            drawn: None,
            due: Some(now),
            typing: false,
            beam: None,
        }
    }

    pub fn context(&self) -> &egui::Context {
        &self.context
    }

    /// Whether there are events that no screen has seen yet.
    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    /// Asks for a new picture soon.
    pub fn redraw(&mut self) {
        let now = Instant::now();
        let soon = self.drawn.map_or(now, |drawn| now.max(drawn + PAUSE));
        self.due = Some(self.due.map_or(soon, |due| due.min(soon)));
    }

    /// How long nothing has to be drawn. Zero means to call [`Self::draw`].
    pub fn rest(&self) -> Duration {
        self.due.map_or(LONG, |due| {
            due.saturating_duration_since(Instant::now()).min(LONG)
        })
    }

    /// After a time in which the window's events went elsewhere.
    pub fn start_again(&mut self, window: &Window) {
        self.focused = window.has_focus();
        self.events.clear();
        // egui forgets what was held.
        self.events.push(egui::Event::WindowFocused(false));
        self.events.push(match window.mouse() {
            Some((x, y)) => egui::Event::PointerMoved(window.to_points(x, y)),
            None => egui::Event::PointerGone,
        });
        self.redraw();
    }

    /// Takes an event of the window.
    pub fn event(&mut self, event: &Event, window: &Window) {
        let points = |x, y| window.to_points(x, y);
        match event {
            // Holding it must not also press what comes next.
            Event::KeyDown {
                keycode: Some(Keycode::Return | Keycode::KpEnter | Keycode::Space),
                repeat: true,
                ..
            } => return,
            Event::KeyDown {
                keycode: Some(keycode),
                keymod,
                ..
            } => self.key(*keycode, *keymod, true),
            Event::KeyUp {
                keycode: Some(keycode),
                keymod,
                ..
            } => self.key(*keycode, *keymod, false),
            Event::TextInput { text, .. } => {
                let text: String = text.chars().filter(|c| !c.is_control()).collect();
                if !text.is_empty() {
                    self.events.push(egui::Event::Text(text));
                }
            }
            Event::MouseMotion { x, y, .. } => {
                self.events.push(egui::Event::PointerMoved(points(*x, *y)));
            }
            Event::MouseButtonDown {
                mouse_btn, x, y, ..
            } => self.button(*mouse_btn, points(*x, *y), true),
            Event::MouseButtonUp {
                mouse_btn, x, y, ..
            } => self.button(*mouse_btn, points(*x, *y), false),
            Event::MouseWheel { x, y, .. } => self.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: Vec2::new(-x, *y),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: self.modifiers,
            }),
            Event::Window { win_event, .. } => match win_event {
                WindowEvent::MouseLeave => self.events.push(egui::Event::PointerGone),
                WindowEvent::FocusGained | WindowEvent::FocusLost => {
                    self.focused = matches!(win_event, WindowEvent::FocusGained);
                    self.events.push(egui::Event::WindowFocused(self.focused));
                }
                // Another size or scale, which `draw` looks up.
                _ => {}
            },
            _ => return,
        }
        self.redraw();
    }

    fn button(&mut self, button: MouseButton, pos: Pos2, pressed: bool) {
        if button == MouseButton::Left {
            self.events.push(egui::Event::PointerMoved(pos));
            self.events.push(egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: self.modifiers,
            });
        }
    }

    fn key(&mut self, keycode: Keycode, keymod: Mod, pressed: bool) {
        let ctrl = keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD);
        let modifiers = Modifiers {
            alt: keymod.intersects(Mod::LALTMOD | Mod::RALTMOD),
            ctrl,
            shift: keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD),
            mac_cmd: false,
            command: ctrl,
        };
        if modifiers != self.modifiers {
            self.modifiers = modifiers;
            self.events.push(egui::Event::ModifiersChanged(modifiers));
        }
        // AltGr is Ctrl and Alt together.
        let ctrl = ctrl && !modifiers.alt;
        match keycode {
            Keycode::V if ctrl => return self.paste(pressed),
            Keycode::Insert if modifiers.shift => return self.paste(pressed),
            Keycode::C if ctrl && pressed => return self.events.push(egui::Event::Copy),
            Keycode::X if ctrl && pressed => return self.events.push(egui::Event::Cut),
            _ => {}
        }
        if let Some(key) = key_for(keycode) {
            self.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
        }
    }

    /// The only place that reads the clipboard, and only for a box that has the keyboard.
    fn paste(&mut self, pressed: bool) {
        if !pressed || !self.context.text_edit_focused() {
            return;
        }
        // SAFETY: SDL gives a text that is ours to free, or null.
        let text = unsafe {
            let raw = clipboard::SDL_GetClipboardText();
            if raw.is_null() {
                return;
            }
            let text = std::ffi::CStr::from_ptr(raw).to_string_lossy();
            let text: String = text.chars().take(MAX_PASTE).collect();
            stdinc::SDL_free(raw.cast());
            text
        };
        self.events.push(egui::Event::Paste(text));
    }

    /// Asks `show` what is in the window now, and draws it.
    pub fn draw(
        &mut self,
        window: &mut Window,
        show: impl FnMut(&mut egui::Ui),
    ) -> Result<(), String> {
        let (textures, shapes, scale) = self.run(window, show);
        window.paint(textures, shapes, scale)
    }

    /// Makes the letters that `show` needs for the session's menu, and draws nothing.
    pub fn prepare(
        &mut self,
        window: &mut Window,
        show: impl FnMut(&mut egui::Ui),
    ) -> Result<(), String> {
        let (textures, _, scale) = self.run(window, show);
        window.prepare(textures, scale)
    }

    fn run(
        &mut self,
        window: &mut Window,
        show: impl FnMut(&mut egui::Ui),
    ) -> (TexturesDelta, Vec<ClippedPrimitive>, f32) {
        let now = Instant::now();
        let size = window.sdl_window().size();
        let points = Vec2::new(size.0 as f32, size.1 as f32) / window.units_per_point();
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, points)),
            time: Some((now - self.start).as_secs_f64()),
            events: mem::take(&mut self.events),
            focused: self.focused,
            ..Default::default()
        };
        if let Some(about) = input.viewports.get_mut(&ViewportId::ROOT) {
            about.native_pixels_per_point = Some(window.scale());
        }
        let output = self.context.run_ui(input, show);

        self.drawn = Some(now);
        let delay = output.viewport_output.get(&ViewportId::ROOT);
        let delay = delay.map_or(Duration::MAX, |root| root.repaint_delay);
        self.due = now.checked_add(delay.max(PAUSE));
        self.follow(output.platform_output, window);
        let scale = output.pixels_per_point;
        let shapes = self.context.tessellate(output.shapes, scale);
        (output.textures_delta, shapes, scale)
    }

    fn follow(&mut self, output: egui::PlatformOutput, window: &mut Window) {
        for command in output.commands {
            // egui never copies out of a box that shows dots.
            if let egui::OutputCommand::CopyText(text) = command {
                window.copy(&text);
            }
        }
        // Without it SDL sends no text, only keys.
        let typing = output.ime.is_some();
        if typing != self.typing {
            self.typing = typing;
            // Neither an address nor a key needs an input method that suggests words, or learns them.
            window.type_text(typing.then_some(TextInputOptions {
                input_type: Some(TextInputType::PasswordHidden),
                ..Default::default()
            }));
        }
        match output.cursor_icon {
            egui::CursorIcon::Text if self.beam.is_none() => {
                self.beam = Cursor::from_system(SystemCursor::IBeam).ok();
                if let Some(beam) = &self.beam {
                    beam.set();
                }
            }
            egui::CursorIcon::Text => {}
            // SDL goes back to the arrow.
            _ => self.beam = None,
        }
    }
}

/// The keys that boxes and buttons know.
fn key_for(keycode: Keycode) -> Option<egui::Key> {
    Some(match keycode {
        Keycode::Return | Keycode::KpEnter => egui::Key::Enter,
        Keycode::Escape => egui::Key::Escape,
        Keycode::Tab => egui::Key::Tab,
        Keycode::Space => egui::Key::Space,
        Keycode::Backspace => egui::Key::Backspace,
        Keycode::Delete => egui::Key::Delete,
        Keycode::Left => egui::Key::ArrowLeft,
        Keycode::Right => egui::Key::ArrowRight,
        Keycode::Up => egui::Key::ArrowUp,
        Keycode::Down => egui::Key::ArrowDown,
        Keycode::Home => egui::Key::Home,
        Keycode::End => egui::Key::End,
        Keycode::A => egui::Key::A,
        Keycode::Y => egui::Key::Y,
        Keycode::Z => egui::Key::Z,
        _ => return None,
    })
}

/// A picture that egui uses, mostly its letters. The pixels are kept, because the graphics driver
/// loses its copy when it restarts.
struct Image {
    size: [usize; 2],
    pixels: Vec<Color32>,
    texture: Option<Texture>,
}

struct Texture(NonNull<render::SDL_Texture>);

impl Drop for Texture {
    fn drop(&mut self) {
        // SAFETY: it was created by SDL, is destroyed only here, and its renderer is alive.
        unsafe { render::SDL_DestroyTexture(self.0.as_ptr()) }
    }
}

impl Image {
    fn change(&mut self, delta: &egui::epaint::ImageDelta) {
        let egui::ImageData::Color(image) = &delta.image;
        let ([width, height], pixels) = (image.resolution(), image.pixels());
        match delta.pos {
            None => (self.size, self.pixels) = ([width, height], pixels.to_vec()),
            Some([left, top]) if width > 0 => {
                for (row, from) in pixels.chunks_exact(width).enumerate() {
                    let start = (top + row) * self.size[0] + left;
                    if let Some(to) = self.pixels.get_mut(start..start + width) {
                        to.copy_from_slice(from);
                    }
                }
            }
            Some(_) => {}
        }
        self.texture = None;
    }

    fn texture(&mut self, canvas: &WindowCanvas) -> Result<*mut render::SDL_Texture, String> {
        if let Some(texture) = &self.texture {
            return Ok(texture.0.as_ptr());
        }
        let failed = || format!("Could not draw the text: {}", sdl3::get_error());
        let [width, height] = self.size.map(|side| side as i32);
        // SAFETY: the renderer is alive, and there are `width * height` pixels of 4 bytes, which are
        // red, green, blue and alpha in memory.
        unsafe {
            let raw = render::SDL_CreateTexture(
                canvas.raw(),
                pixels::SDL_PIXELFORMAT_RGBA32,
                render::SDL_TEXTUREACCESS_STATIC,
                width,
                height,
            );
            let texture = Texture(NonNull::new(raw).ok_or_else(failed)?);
            let blend = blendmode::SDL_BLENDMODE_BLEND_PREMULTIPLIED;
            let pixels = self.pixels.as_ptr().cast();
            let done = render::SDL_SetTextureBlendMode(raw, blend)
                && render::SDL_UpdateTexture(raw, ptr::null(), pixels, width * 4);
            self.texture = Some(texture);
            done.then_some(raw).ok_or_else(failed)
        }
    }
}

/// Draws egui's triangles with SDL. It belongs to the window, and must go before its renderer.
#[derive(Default)]
pub struct Painter {
    images: HashMap<TextureId, Image>,
    /// Not used by the shapes after the present ones.
    unused: Vec<TextureId>,
    shapes: Vec<ClippedPrimitive>,
    scale: f32,
    corners: Vec<render::SDL_Vertex>,
}

impl Painter {
    /// What to draw from now on.
    pub fn set(&mut self, mut delta: TexturesDelta, shapes: Vec<ClippedPrimitive>, scale: f32) {
        for unused in self.unused.drain(..) {
            self.images.remove(&unused);
        }
        // Taken out, because what is left in it when it is dropped counts as forgotten.
        for (id, deltas) in mem::take(&mut delta.set) {
            let image = self.images.entry(id).or_insert_with(|| Image {
                size: [0; 2],
                pixels: Vec::new(),
                texture: None,
            });
            deltas.iter().for_each(|delta| image.change(delta));
        }
        self.unused.extend(mem::take(&mut delta.free));
        self.shapes = shapes;
        self.scale = scale;
    }

    /// Draws nothing from now on, but keeps the letters.
    pub fn clear(&mut self) {
        self.shapes.clear();
    }

    /// Makes the textures before they are needed.
    pub fn load(&mut self, canvas: &WindowCanvas) -> Result<(), String> {
        self.images
            .values_mut()
            .try_for_each(|image| image.texture(canvas).map(drop))
    }

    /// The graphics driver restarted and the textures are gone. They are made again when needed.
    pub fn reset(&mut self) {
        for image in self.images.values_mut() {
            image.texture = None;
        }
    }

    pub fn draw(&mut self, canvas: &WindowCanvas) -> Result<(), String> {
        let scale = self.scale;
        for ClippedPrimitive {
            clip_rect,
            primitive,
        } in &self.shapes
        {
            // The others are for programs that draw with the graphics chip themselves.
            let Primitive::Mesh(mesh) = primitive else {
                continue;
            };
            let Some(image) = self.images.get_mut(&mesh.texture_id) else {
                continue;
            };
            if mesh.indices.is_empty() {
                continue;
            }
            let texture = image.texture(canvas)?;
            let clip = *clip_rect * scale;
            let (left, top) = (clip.min.x.round() as i32, clip.min.y.round() as i32);
            let clip = rect::SDL_Rect {
                x: left,
                y: top,
                w: (clip.max.x.round() as i32 - left).max(0),
                h: (clip.max.y.round() as i32 - top).max(0),
            };
            self.corners.clear();
            let corners = mesh.vertices.iter().map(|corner| to_sdl(corner, scale));
            self.corners.extend(corners);
            // SAFETY: the renderer and the texture are alive, egui's triangles only name corners that
            // are there, and the numbers of them are the lengths of the lists.
            let done = unsafe {
                render::SDL_SetRenderClipRect(canvas.raw(), &clip)
                    && render::SDL_RenderGeometry(
                        canvas.raw(),
                        texture,
                        self.corners.as_ptr(),
                        self.corners.len() as i32,
                        mesh.indices.as_ptr().cast(),
                        mesh.indices.len() as i32,
                    )
                    && render::SDL_SetRenderClipRect(canvas.raw(), ptr::null())
            };
            if !done {
                return Err(format!(
                    "Could not draw in the window: {}",
                    sdl3::get_error()
                ));
            }
        }
        Ok(())
    }
}

fn to_sdl(corner: &Vertex, scale: f32) -> render::SDL_Vertex {
    let [r, g, b, a] = corner.color.to_array().map(|part| f32::from(part) / 255.0);
    render::SDL_Vertex {
        position: rect::SDL_FPoint {
            x: corner.pos.x * scale,
            y: corner.pos.y * scale,
        },
        color: pixels::SDL_FColor { r, g, b, a },
        tex_coord: rect::SDL_FPoint {
            x: corner.uv.x,
            y: corner.uv.y,
        },
    }
}
