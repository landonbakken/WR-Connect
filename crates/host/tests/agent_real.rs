//! The agent with the real screen and encoder, and pretend input. By hand, signed in and unlocked:
//! `cargo test --release -p wr-connect-host --test agent_real -- --ignored --nocapture --test-threads 1`
//!
//! The video is counted and thrown away. Nothing is pressed on this PC.
#![cfg(windows)]

use std::io::PipeWriter;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;
use wr_connect_host::input::{Event, Injector};
use wr_connect_host::link::messages::{AgentToMain, Frame, MainToAgent};
use wr_connect_host::link::{Sender, pair};
use wr_connect_host::roles::agent::input::{Place, RealPlace};
use wr_connect_host::roles::agent::screen::RealScreen;
use wr_connect_host::roles::agent::serve;
use wr_connect_host::roles::agent::video::EXTRA_FRAMES;
use wr_connect_host::video::now_us;
use wr_connect_protocol::messages::{Button, Cursor, Key};
use wr_connect_update::Outcome;

/// Input that goes nowhere.
struct Nowhere;

impl Injector for Nowhere {
    fn inject(&mut self, _: Event) -> Outcome<()> {
        Ok(())
    }
}

impl Place for Nowhere {
    fn follow(&mut self) -> Outcome<()> {
        Ok(())
    }

    fn reattach(&mut self) -> Outcome<()> {
        Ok(())
    }

    fn pressed(&self) -> (Vec<Key>, Vec<Button>) {
        (Vec::new(), Vec::new())
    }
}

/// A small square in the corner of the screen that changes its shade, so that there is something to
/// send. It takes no clicks or keys. It is gone when this is dropped.
struct Blinker {
    every_ms: Arc<AtomicU64>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Blinker {
    fn start(every_ms: u64) -> Self {
        let every = Arc::new(AtomicU64::new(every_ms));
        let shared = every.clone();
        let thread = thread::spawn(move || {
            let style = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT;
            let square = RECT {
                right: 32,
                bottom: 32,
                ..Default::default()
            };
            // SAFETY: plain calls on a window of this thread, and each brush is freed once.
            unsafe {
                let window = CreateWindowExW(
                    style,
                    w!("STATIC"),
                    w!(""),
                    WS_POPUP,
                    8,
                    8,
                    square.right,
                    square.bottom,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
                for shade in [0x40_4040, 0x80_8080].into_iter().cycle() {
                    let wait = shared.load(Ordering::Relaxed);
                    if wait == 0 {
                        break;
                    }
                    thread::sleep(Duration::from_millis(wait));
                    let to = GetDC(Some(window));
                    let brush = CreateSolidBrush(COLORREF(shade));
                    FillRect(to, &square, brush);
                    let _ = DeleteObject(brush.into());
                    ReleaseDC(Some(window), to);
                    let mut message = MSG::default();
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&message);
                    }
                }
                let _ = DestroyWindow(window);
            }
        });
        Self {
            every_ms: every,
            thread: Some(thread),
        }
    }

    fn change_every(&self, ms: u64) {
        self.every_ms.store(ms, Ordering::Relaxed);
    }
}

impl Drop for Blinker {
    fn drop(&mut self) {
        self.change_every(0);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Main's side, which always allows the next frame at once.
struct Client {
    to_agent: Sender<PipeWriter, MainToAgent>,
    heard: mpsc::Receiver<(u64, AgentToMain)>,
    next: u32,
}

#[derive(Default)]
struct Heard {
    /// Each with the time from the screen to here, in microseconds.
    frames: Vec<(u64, Frame)>,
    shapes: u32,
    places: u32,
    alive: u32,
    encode_us: Vec<u32>,
}

impl Client {
    fn allow(&mut self) {
        self.next += 1;
        let id = self.next;
        self.to_agent.send(&MainToAgent::SendNext { id }).unwrap();
    }

    fn begin(&mut self) {
        self.to_agent
            .send(&MainToAgent::Begin {
                bitrate_kbps: 15_000,
            })
            .unwrap();
        self.allow();
    }

    fn listen(&mut self, time: Duration) -> Heard {
        let end = Instant::now() + time;
        let mut all = Heard::default();
        while let Ok((at, message)) = self
            .heard
            .recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            match message {
                AgentToMain::Frame(frame) => {
                    assert_eq!(frame.id, self.next);
                    self.allow();
                    all.frames.push((at - frame.captured_us, frame));
                }
                AgentToMain::Cursor(Cursor::Shape(_)) => all.shapes += 1,
                AgentToMain::Cursor(Cursor::Place(_)) => all.places += 1,
                AgentToMain::Alive => all.alive += 1,
                AgentToMain::Stats { encode_us } => all.encode_us.push(encode_us),
                AgentToMain::Problem(text) => println!("  agent: {text}"),
            }
        }
        all
    }
}

fn report(what: &str, heard: &Heard) {
    // Extra frames of a still picture are sent when it suits, so they say nothing about delay.
    let mut ages: Vec<u64> = heard.frames.iter().map(|(age, _)| *age).collect();
    ages.sort_unstable();
    let at = |percent: usize| ages.get((ages.len().max(1) - 1) * percent / 100);
    let bytes: usize = heard.frames.iter().map(|(_, frame)| frame.data.len()).sum();
    println!(
        "{what}: {} frames, {} KB; screen to main p50 {:?} us, p95 {:?}, slowest {:?}; {} shapes, \
         {} places, {} alive, encode {:?} us",
        ages.len(),
        bytes / 1000,
        at(50),
        at(95),
        at(100),
        heard.shapes,
        heard.places,
        heard.alive,
        heard.encode_us
    );
}

#[test]
#[ignore = "needs an unlocked screen and a graphics card; sees the real screen, in memory only"]
fn the_real_screen_goes_to_a_pretend_main() {
    let (to_agent, from_main) = pair().unwrap();
    let (to_main, mut from_agent) = pair().unwrap();
    let agent =
        thread::spawn(move || serve(from_main, to_main, RealScreen::new, || (Nowhere, Nowhere)));
    let (tell, heard) = mpsc::channel();
    thread::spawn(move || {
        while let Ok(Some(message)) = from_agent.next_message() {
            if tell.send((now_us(), message)).is_err() {
                return;
            }
        }
    });
    let mut client = Client {
        to_agent,
        heard,
        next: 0,
    };
    for round in 0..2 {
        let blinker = Blinker::start(16);
        let begun = now_us();
        client.begin();
        let start = client.listen(Duration::from_secs(1));
        let (_, first) = &start.frames[0];
        assert!(first.keyframe);
        println!(
            "round {round}: the first picture was taken {} ms after Begin",
            first.captured_us.saturating_sub(begun) / 1000
        );
        assert!(start.shapes >= 1 && start.places >= 1);
        let busy = client.listen(Duration::from_secs(4));
        report("changes all the time", &busy);
        assert!(busy.alive >= 3);
        assert!(busy.frames.len() <= 4 * 66);
        // Longer than the extra frames take.
        blinker.change_every(3_000);
        client.listen(Duration::from_secs(2));
        report("changes every 3 s", &client.listen(Duration::from_secs(9)));
        drop(blinker);
        client.to_agent.send(&MainToAgent::End).unwrap();
        // What was on its way.
        client.listen(Duration::from_millis(200));
        let idle = client.listen(Duration::from_secs(1));
        assert!(idle.frames.is_empty() && idle.places == 0);
    }
    println!("a still picture gets {EXTRA_FRAMES} extra frames");
    client.to_agent.send(&MainToAgent::Stop).unwrap();
    agent.join().unwrap().unwrap();
}

/// Only looks, and prints numbers of keys and buttons that are down, which should be none.
#[test]
#[ignore = "needs an unlocked screen that nobody is using"]
fn nothing_is_pressed_on_an_unused_pc() {
    let mut place = RealPlace::new();
    place.follow().unwrap();
    let (keys, buttons) = place.pressed();
    assert_eq!((keys.len(), buttons.len()), (0, 0));
}
