//! The cursor over the window, with SDL's dummy video driver. It draws no cursor, so this checks
//! which one SDL was told to show.

use std::thread;
use std::time::Duration;

use sdl3::event::{Event, WindowEvent};
use sdl3::mouse::{MouseButton, MouseState};
use sdl3::sys::mouse;
use wr_connect_client::cursor::Shown;
use wr_connect_client::picture::Picture;
use wr_connect_client::window::Window;
use wr_connect_protocol::messages::{Cursor, CursorShape, Place};

fn shape(side: u16) -> Cursor {
    Cursor::Shape(CursorShape {
        width: side,
        height: side,
        hot_x: side / 2,
        hot_y: side / 2,
        picture: (640, 360),
        rgba: vec![255; usize::from(side).pow(2) * 4],
    })
}

const PLACE: Cursor = Cursor::Place(Some(Place { x: 0, y: 0 }));
const HIDE: Cursor = Cursor::Place(None);

fn settle(window: &mut Window) {
    while window.wait(Duration::from_millis(50)).unwrap().is_some() {}
}

/// Puts an event in SDL's own queue, as if the mouse had moved. The real mouse is not touched.
fn point(sdl: &sdl3::Sdl, window: &mut Window, x: f32, y: f32) {
    let event = Event::MouseMotion {
        timestamp: 0,
        window_id: window.sdl_window().id(),
        which: 0,
        mousestate: MouseState::from_sdl_state(0),
        x,
        y,
        xrel: 0.0,
        yrel: 0.0,
    };
    sdl.event().unwrap().push_event(event).unwrap();
    settle(window);
}

/// SDL's current cursor and whether it shows.
fn sdl_cursor() -> (usize, bool) {
    // SAFETY: both only read SDL's state, on its thread.
    unsafe { (mouse::SDL_GetCursor() as usize, mouse::SDL_CursorVisible()) }
}

// One test, because SDL must stay on the thread that started it.
#[test]
fn the_cursor_follows_the_host_and_the_mouse() {
    sdl3::hint::set("SDL_VIDEO_DRIVER", "dummy");
    sdl3::hint::set("SDL_RENDER_DRIVER", "software");
    let sdl = sdl3::init().unwrap();
    let (mut window, mut pictures) = Window::open(&sdl, "test", 320, 240).unwrap();
    let plain = sdl_cursor().0;

    // Before a picture there is only the arrow.
    window.set_cursor(&shape(32)).unwrap();
    point(&sdl, &mut window, 160.0, 120.0);
    assert_eq!(window.cursor_shown(), Shown::Arrow);

    // 16:9 in 4:3, so rows 30 to 209. The picture arrives with the mouse already over it.
    let (y, uv) = (vec![0; 640 * 360], vec![128; 320 * 180]);
    pictures.send(&Picture {
        width: 640,
        height: 360,
        y: &y,
        u: &uv,
        v: &uv,
        y_stride: 640,
        uv_stride: 320,
    });
    settle(&mut window);
    assert_eq!(window.cursor_shown(), Shown::Host);
    let (first, visible) = sdl_cursor();
    assert!(visible && first != plain);

    // The same shape again is not made again.
    window.set_cursor(&shape(32)).unwrap();
    assert_eq!(sdl_cursor().0, first);
    // A broken one leaves the last good one.
    let broken = Cursor::Shape(CursorShape {
        width: 9,
        height: 9,
        hot_x: 0,
        hot_y: 0,
        picture: (640, 360),
        rgba: Vec::new(),
    });
    assert!(window.set_cursor(&broken).is_err());
    assert_eq!(sdl_cursor(), (first, true));

    // In the black bar, then back.
    point(&sdl, &mut window, 160.0, 10.0);
    assert_eq!(window.cursor_shown(), Shown::Arrow);
    assert!(sdl_cursor().1);
    point(&sdl, &mut window, 160.0, 120.0);
    assert_eq!(sdl_cursor(), (first, true));

    // Hidden by the host, but not outside the picture.
    window.set_cursor(&HIDE).unwrap();
    assert_eq!(window.cursor_shown(), Shown::Nothing);
    assert!(!sdl_cursor().1);
    point(&sdl, &mut window, 160.0, 230.0);
    assert!(sdl_cursor().1);
    point(&sdl, &mut window, 160.0, 120.0);
    assert!(!sdl_cursor().1);

    // Another thread sends a new shape and shows it.
    let sender = window.cursor_sender();
    thread::spawn(move || {
        sender.send(&shape(16));
        sender.send(&shape(48));
        sender.send(&PLACE);
    })
    .join()
    .unwrap();
    settle(&mut window);
    assert_eq!(window.cursor_shown(), Shown::Host);
    assert!(sdl_cursor().1);

    // Leaving the window, and coming back with a button.
    let id = window.sdl_window().id();
    let events = sdl.event().unwrap();
    events
        .push_event(Event::Window {
            timestamp: 0,
            window_id: id,
            win_event: WindowEvent::MouseLeave,
        })
        .unwrap();
    settle(&mut window);
    assert_eq!(window.cursor_shown(), Shown::Arrow);
    events
        .push_event(Event::MouseButtonDown {
            timestamp: 0,
            window_id: id,
            which: 0,
            mouse_btn: MouseButton::Left,
            clicks: 1,
            x: 160.0,
            y: 120.0,
        })
        .unwrap();
    settle(&mut window);
    assert_eq!(window.cursor_shown(), Shown::Host);

    // A resized window: the shape is made again at the new scale, and the bars move.
    let before = sdl_cursor().0;
    window.sdl_window().set_size(960, 540).unwrap();
    settle(&mut window);
    assert_eq!(window.cursor_shown(), Shown::Host);
    assert_ne!(sdl_cursor().0, before);

    // Closing while hidden shows the cursor again.
    window.set_cursor(&HIDE).unwrap();
    assert!(!sdl_cursor().1);
    // Held, so SDL keeps its mouse state after the window has gone.
    let _video = sdl.video().unwrap();
    drop(window);
    assert!(sdl_cursor().1);
}
