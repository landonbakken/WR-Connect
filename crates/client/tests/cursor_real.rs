//! Makes cursors with the real video driver, in a window that shows for a moment. Nothing is
//! checked on screen. Run by hand:
//! cargo test -p wr-connect-client --test cursor_real -- --ignored

use std::time::Duration;

use sdl3::event::Event;
use sdl3::mouse::MouseState;
use wr_connect_client::cursor::Shown;
use wr_connect_client::picture::Picture;
use wr_connect_client::window::Window;
use wr_connect_protocol::messages::{Cursor, CursorShape};

#[test]
#[ignore = "needs a display"]
fn the_video_driver_takes_every_size() {
    let sdl = sdl3::init().unwrap();
    let (mut window, mut pictures) =
        Window::open(&sdl, "WR-Connect cursor test", 640, 360).unwrap();
    // A small picture, so that cursors are enlarged.
    let (y, uv) = (vec![60; 320 * 180], vec![128; 160 * 90]);
    pictures.send(&Picture {
        width: 320,
        height: 180,
        y: &y,
        u: &uv,
        v: &uv,
        y_stride: 320,
        uv_stride: 160,
    });
    for _ in 0..100 {
        window.wait(Duration::from_millis(20)).unwrap();
        if window.shown() > 0 {
            break;
        }
    }
    // Into SDL's own queue only: the real mouse is not touched.
    let motion = Event::MouseMotion {
        timestamp: 0,
        window_id: window.sdl_window().id(),
        which: 0,
        mousestate: MouseState::from_sdl_state(0),
        x: 320.0,
        y: 180.0,
        xrel: 0.0,
        yrel: 0.0,
    };
    sdl.event().unwrap().push_event(motion).unwrap();
    window.wait(Duration::from_millis(20)).unwrap();
    for (width, height) in [(1, 1), (32, 32), (48, 17), (256, 256), (256, 1)] {
        let shape = CursorShape {
            width,
            height,
            hot_x: width - 1,
            hot_y: height - 1,
            picture: (1920, 1080),
            rgba: vec![200; usize::from(width) * usize::from(height) * 4],
        };
        window.set_cursor(&Cursor::Shape(shape)).unwrap();
    }
    // The real mouse may be somewhere else over the window.
    assert_ne!(window.cursor_shown(), Shown::Nothing);
    window.set_cursor(&Cursor::Place(None)).unwrap();
    window.wait(Duration::from_millis(20)).unwrap();
}
