//! Shows a moving 1080p picture for five seconds and prints how many pictures a second were
//! shown. Run by hand: cargo run -p wr-connect-client --example moving_picture

use std::thread;
use std::time::{Duration, Instant};

use sdl3::event::Event;
use wr_connect_client::picture::Picture;
use wr_connect_client::window::Window;

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;

fn main() -> Result<(), String> {
    let sdl = sdl3::init().map_err(|e| e.to_string())?;
    let (mut window, mut sender) = Window::open(&sdl, "WR-Connect moving picture", 1280, 720)?;
    let end = Instant::now() + Duration::from_secs(5);

    let decoder = thread::spawn(move || {
        let mut y = vec![0; WIDTH * HEIGHT];
        let u = vec![100; WIDTH * HEIGHT / 4];
        let v = vec![160; WIDTH * HEIGHT / 4];
        let start = Instant::now();
        let mut sent = 0u32;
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
