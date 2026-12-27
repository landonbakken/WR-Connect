//! Shows a moving 1080p picture for five seconds and prints how many pictures a second were
//! shown. With the mouse over it, the cursor changes every second: an arrow, a text bar, a
//! large cross, then hidden. Run by hand: cargo run -p wr-connect-client --example moving_picture

use std::thread;
use std::time::{Duration, Instant};

use sdl3::event::Event;
use wr_connect_client::picture::Picture;
use wr_connect_client::window::Window;
use wr_connect_protocol::messages::{Cursor, CursorShape, Place};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;

/// A white shape with a black edge, wherever `inside` says.
fn shape(side: u16, hot: (u16, u16), inside: impl Fn(u16, u16) -> bool) -> Cursor {
    let mut rgba = Vec::new();
    for y in 0..side {
        for x in 0..side {
            let edge = x == 0
                || y == 0
                || x + 1 == side
                || y + 1 == side
                || !(inside(x - 1, y) && inside(x + 1, y) && inside(x, y - 1) && inside(x, y + 1));
            let value = if edge { 0 } else { 255 };
            let alpha = if inside(x, y) { 255 } else { 0 };
            rgba.extend([value, value, value, alpha]);
        }
    }
    Cursor::Shape(CursorShape {
        width: side,
        height: side,
        hot_x: hot.0,
        hot_y: hot.1,
        picture: (1920, 1080),
        rgba,
    })
}

/// What the host would send at each second.
fn cursors() -> [Vec<Cursor>; 4] {
    let visible = Cursor::Place(Some(Place { x: 0, y: 0 }));
    let arrow = shape(32, (0, 0), |x, y| x <= y && x + y < 40);
    let bar = shape(32, (16, 16), |x, y| {
        (14..19).contains(&x) || (!(5..27).contains(&y) && (9..24).contains(&x))
    });
    let cross = shape(128, (64, 64), |x, y| {
        (60..69).contains(&x) || (60..69).contains(&y)
    });
    [
        vec![arrow, visible.clone()],
        vec![bar, visible.clone()],
        vec![cross, visible],
        vec![Cursor::Place(None)],
    ]
}

fn main() -> Result<(), String> {
    let sdl = sdl3::init().map_err(|e| e.to_string())?;
    let mut window = Window::open(&sdl, "WR-Connect moving picture", (1280, 720))?;
    let mut sender = window.begin_session()?;
    let end = Instant::now() + Duration::from_secs(5);
    let cursor_sender = window.cursor_sender();

    let decoder = thread::spawn(move || {
        let mut y = vec![0; WIDTH * HEIGHT];
        let u = vec![100; WIDTH * HEIGHT / 4];
        let v = vec![160; WIDTH * HEIGHT / 4];
        let start = Instant::now();
        let mut sent = 0u32;
        let cursors = cursors();
        while Instant::now() < end {
            // A bright bar that crosses the picture.
            for row in y.as_chunks_mut::<WIDTH>().0 {
                row.fill(60);
                let left = sent as usize * 16 % (WIDTH - 80);
                row[left..left + 80].fill(220);
            }
            sender.send(&Picture {
                width: WIDTH as u32,
                height: HEIGHT as u32,
                y: &y,
                u: &u,
                v: &v,
                y_stride: WIDTH,
                uv_stride: WIDTH / 2,
            });
            if sent.is_multiple_of(60) {
                for cursor in &cursors[sent as usize / 60 % cursors.len()] {
                    cursor_sender.send(cursor);
                }
            }
            sent += 1;
            let next = start + Duration::from_secs(1) * sent / 60;
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        sent
    });

    let start = Instant::now();
    while Instant::now() < end {
        if let Some(Event::Quit { .. }) = window.wait(Duration::from_millis(100))? {
            break;
        }
    }
    let (shown, seconds) = (window.shown(), start.elapsed().as_secs_f64());
    let sent = decoder
        .join()
        .map_err(|_| "The picture thread stopped.".to_owned())?;
    println!(
        "Showed {shown} of {sent} pictures: {:.1} a second.",
        shown as f64 / seconds
    );
    Ok(())
}
