//! The menu over the picture of a session. It is there only while it is open.
//!
//! To add an entry: name it in [`Entry`], place it in [`GROUPS`], and do it in `session`.

use std::time::Duration;

use egui::{Align, Button, Color32, Frame, Layout, Pos2, Rect, Stroke, Vec2};
use sdl3::event::{Event, WindowEvent};

use crate::menu::{escape, style};
use crate::ui::Ui;
use crate::window::Window;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    LockHost,
    GameMouse,
    Statistics,
    Mute,
    Disconnect,
}

/// From top to bottom, with a line between the groups.
const GROUPS: [&[Entry]; 3] = [
    &[Entry::LockHost],
    &[Entry::GameMouse, Entry::Statistics, Entry::Mute],
    &[Entry::Disconnect],
];

/// How an entry looks now.
#[derive(Clone, Copy)]
pub struct Look {
    pub ticked: bool,
    /// Otherwise it is grey and cannot be chosen.
    pub enabled: bool,
}

impl Entry {
    fn name(self) -> &'static str {
        match self {
            Self::LockHost => "Lock host",
            Self::GameMouse => "Game mouse",
            Self::Statistics => "Statistics",
            Self::Mute => "Mute",
            Self::Disconnect => "Disconnect",
        }
    }
}

/// In points.
const WIDTH: f32 = 190.0;
const MARGIN: f32 = 8.0;

pub struct SessionMenu {
    ui: Ui,
    open: bool,
    /// It was not drawn since it was opened.
    entered: bool,
    place: Rect,
}

impl SessionMenu {
    /// Makes the letters now, so that opening it does not hold up the video. `Window` has one.
    pub fn new(window: &mut Window) -> Result<Self, String> {
        let mut ui = Ui::new(window);
        let mut place = Rect::NOTHING;
        const ALL: Look = Look {
            ticked: true,
            enabled: true,
        };
        ui.prepare(window, |ui| place = contents(ui, &|_| ALL, false).0)?;
        Ok(Self {
            ui,
            open: false,
            entered: false,
            place,
        })
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, window: &mut Window) {
        self.open = true;
        self.entered = true;
        self.ui.start_again(window);
        window.menu_opens();
    }

    pub fn close(&mut self, window: &mut Window) -> Result<(), String> {
        self.open = false;
        window.menu_closes()
    }

    /// The session is over, and the window has cleared it away already.
    pub fn forget(&mut self) {
        self.open = false;
    }

    /// Takes an event of the window while it is open. A click beside it closes it.
    pub fn event(&mut self, event: &Event, window: &mut Window) -> Result<(), String> {
        let closes = match event {
            Event::MouseButtonDown { x, y, .. } => !self.place.contains(window.to_points(*x, *y)),
            Event::Window { win_event, .. } => matches!(win_event, WindowEvent::FocusLost),
            _ => false,
        };
        if closes {
            return self.close(window);
        }
        self.ui.event(event, window);
        Ok(())
    }

    /// Draws it if it is open and has changed. It closes with what the user chose. `look` says
    /// how each entry looks.
    pub fn draw(
        &mut self,
        window: &mut Window,
        look: impl Fn(Entry) -> Look,
    ) -> Result<Option<Entry>, String> {
        if !self.open || !self.ui.rest().is_zero() {
            return Ok(None);
        }
        let (mut chosen, mut leave) = (None, false);
        self.ui.draw(window, |ui| {
            let (place, now) = contents(ui, &look, self.entered);
            self.place = place;
            chosen = chosen.or(now);
            leave |= escape(ui);
        })?;
        self.entered = false;
        if leave || chosen.is_some() {
            self.close(window)?;
        }
        Ok(chosen)
    }

    /// How long nothing has to be drawn.
    pub fn rest(&self) -> Option<Duration> {
        self.open.then(|| self.ui.rest())
    }
}

/// Where it is, and what the user chose.
fn contents(
    ui: &mut egui::Ui,
    look: &dyn Fn(Entry) -> Look,
    mut entered: bool,
) -> (Rect, Option<Entry>) {
    style(ui);
    let mut chosen = None;
    let place = Rect::from_min_size(Pos2::new(MARGIN, MARGIN), Vec2::splat(WIDTH));
    let builder = egui::UiBuilder::new().max_rect(place);
    let shown = ui.scope_builder(builder, |ui| {
        let frame = Frame::popup(ui.style()).inner_margin(6);
        let inside = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (index, group) in GROUPS.iter().enumerate() {
                if index > 0 {
                    ui.separator();
                }
                for entry in *group {
                    let button = Button::new(entry.name()).frame_when_inactive(false);
                    let Look { ticked, enabled } = look(*entry);
                    let button = ui.add_enabled(enabled, button);
                    if ticked {
                        // egui's letters have no tick.
                        let at = button.rect.right_center() - Vec2::new(20.0, 0.0);
                        let corners = [(-5.0, 0.0), (-1.0, 4.0), (6.0, -5.0)];
                        let corners = corners.map(|(x, y)| at + Vec2::new(x, y));
                        let stroke = Stroke::new(2.0, Color32::WHITE);
                        ui.painter().line(corners.to_vec(), stroke);
                    }
                    // The first that can be chosen.
                    if entered && enabled {
                        entered = false;
                        button.request_focus();
                    }
                    if button.clicked() {
                        chosen = Some(*entry);
                    }
                }
            }
        };
        let frame = frame.show(ui, |ui| {
            ui.with_layout(Layout::top_down_justified(Align::Min), inside);
        });
        frame.response.rect
    });
    (shown.inner, chosen)
}
