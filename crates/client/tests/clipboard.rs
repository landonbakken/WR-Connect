//! Copying on one side and pasting on the other over a real connection on this PC, with pretend
//! clipboards.

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use wr_connect_client::clipboard::{
    PICTURE_TOO_LARGE_HERE, PICTURE_TOO_LARGE_THERE, TOO_LARGE_HERE, TOO_LARGE_THERE, share,
};
use wr_connect_clipboard::picture::Raw;
use wr_connect_clipboard::{Busy, Clipboard, Content, Found, Order, Say, run};
use wr_connect_net::{Client, ClientEvent, Host, HostEvent, connect};
use wr_connect_protocol::clipboard::{Kind, MAX_TEXT_LEN};
use wr_connect_protocol::handshake::{HostKey, Request};

/// Made up for the test.
fn key() -> HostKey {
    HostKey::from_random([7; 32])
}

const LIMIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct State {
    text: String,
    /// The bytes of a PNG, instead of text.
    picture: Option<Vec<u8>>,
    ours: bool,
    number: u32,
}

#[derive(Clone, Default)]
struct Pretend(Arc<Mutex<State>>);

impl Pretend {
    fn put(&self, text: &str, ours: bool) -> u32 {
        let mut state = self.0.lock().unwrap();
        state.number += 1;
        (state.text, state.picture, state.ours) = (text.into(), None, ours);
        state.number
    }

    fn put_picture(&self, png: &[u8], ours: bool) -> u32 {
        let number = self.put("", ours);
        self.0.lock().unwrap().picture = Some(png.into());
        number
    }

    fn wait_for_picture(&self, png: &[u8]) {
        let end = Instant::now() + LIMIT;
        while self.0.lock().unwrap().picture.as_deref() != Some(png) {
            assert!(Instant::now() < end, "it did not arrive");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for(&self, text: &str) {
        let end = Instant::now() + LIMIT;
        while self.0.lock().unwrap().text != text {
            assert!(Instant::now() < end, "it did not arrive");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Clipboard for Pretend {
    fn number(&mut self) -> u32 {
        self.0.lock().unwrap().number
    }

    fn read(&mut self) -> Result<(Found, u32), Busy> {
        let state = self.0.lock().unwrap();
        let found = match state.text.len() {
            _ if state.ours => Found::Ours,
            _ if let Some(png) = &state.picture => Raw::from_png(png),
            0..=MAX_TEXT_LEN => Found::Text(state.text.clone()),
            _ => Found::TooLarge(Kind::Text),
        };
        Ok((found, state.number))
    }

    fn write(&mut self, content: &Content, seen: u32) -> Result<u32, Busy> {
        if self.number() != seen {
            return Err(Busy);
        }
        Ok(match content {
            Content::Text(text) => self.put(text, true),
            Content::Picture(picture) => self.put_picture(&picture.png, true),
        })
    }
}

/// The host as its processes do it together, but in one. Says when a client is connected.
fn host(mut clipboard: Pretend) -> (std::net::SocketAddr, Receiver<()>) {
    let (host, mut events) = Host::listen(([127, 0, 0, 1], 0).into(), key()).unwrap();
    let address = host.address();
    let host = Arc::new(host);
    let (orders, for_thread) = mpsc::channel();
    let sender = host.clone();
    thread::spawn(move || {
        let tell = |said| match said {
            Say::Send { clip, .. } => sender.send_clip(clip),
            Say::Taken => sender.clip_taken(),
            _ => {}
        };
        run(&for_thread, &mut clipboard, tell, |_| {});
    });
    let (connected, is_connected) = mpsc::channel();
    thread::spawn(move || {
        while let Some(event) = events.wait() {
            let order = match event {
                HostEvent::Connected => {
                    orders.send(Order::Begin).unwrap();
                    connected.send(()).unwrap();
                    Order::Next(0)
                }
                HostEvent::Clip(clip) => Order::Heard(clip),
                HostEvent::ClipSent => Order::Next(0),
                HostEvent::Disconnected { .. } => return,
                _ => continue,
            };
            orders.send(order).unwrap();
        }
    });
    (address, is_connected)
}

/// Two clipboards that are shared, and what the client shows its user. The connection lasts as long as
/// the first one.
fn shared() -> (Client, Pretend, Pretend, Receiver<&'static str>) {
    let (on_host, on_client) = (Pretend::default(), Pretend::default());
    on_host.put("from before, on the host", false);
    on_client.put("from before, on the client", false);
    let (address, is_connected) = host(on_host.clone());
    let connected = connect(address, &key(), Request::Check).unwrap();
    let mut events = connected.events;
    let clipboard = on_client.clone();
    let (copies, messages) = share(connected.client.clips(), move || clipboard);
    thread::spawn(move || {
        while let Some(event) = events.wait() {
            match event {
                ClientEvent::Clip(clip) => copies.heard(clip),
                ClientEvent::ClipSent => copies.sent(),
                _ => {}
            }
        }
    });
    is_connected.recv_timeout(LIMIT).unwrap();
    // Both sides have looked by now, and what was there before stays.
    thread::sleep(Duration::from_millis(300));
    on_host.wait_for("from before, on the host");
    on_client.wait_for("from before, on the client");
    (connected.client, on_host, on_client, messages)
}

#[test]
fn copy_here_and_paste_there() {
    let (_client, on_host, on_client, messages) = shared();
    let long = "\u{e4}\u{1f600}x".repeat(MAX_TEXT_LEN / 7);
    for (from, to, name) in [
        (&on_client, &on_host, "Gr\u{fc}\u{df}e"),
        (&on_host, &on_client, "\u{65e5}\u{672c}"),
    ] {
        for text in [name, &long, name] {
            from.put(text, false);
            to.wait_for(text);
        }
    }
    let too_long = "x".repeat(MAX_TEXT_LEN + 1);
    on_client.put(&too_long, false);
    assert_eq!(messages.recv_timeout(LIMIT), Ok(TOO_LARGE_HERE));
    on_host.put(&too_long, false);
    assert_eq!(messages.recv_timeout(LIMIT), Ok(TOO_LARGE_THERE));
    // Neither copy of anything came back: one write each for three texts, and what was copied.
    thread::sleep(Duration::from_millis(300));
    let changes = |side: &Pretend| side.0.lock().unwrap().number;
    assert_eq!((changes(&on_host), changes(&on_client)), (8, 8));
}

#[test]
fn copy_a_picture_here_and_paste_it_there() {
    let (_client, on_host, on_client, _) = shared();
    // A bitmap of noise, with 24 bits for each of its 700 x 700 pixels.
    let mut dib = Vec::new();
    for number in [40, 700, 700, 1 | 24 << 16, 0, 0, 0, 0, 0, 0] {
        dib.extend(u32::to_le_bytes(number));
    }
    let mut state = 1_u32;
    dib.extend((0..700 * 2100).map(|_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    }));
    let Found::Picture(raw) = Raw::from_dib(&dib) else {
        panic!("not a picture");
    };
    let (png, _) = raw.read().unwrap();
    on_client.put_picture(&png, false);
    on_host.wait_for_picture(&png);
    on_client.put("text", false);
    on_host.wait_for("text");
    on_host.put_picture(&png, false);
    on_client.wait_for_picture(&png);
}

/// They are drawn with a font that has only ASCII.
#[test]
fn the_messages_can_be_drawn() {
    assert!(TOO_LARGE_HERE.is_ascii() && TOO_LARGE_THERE.is_ascii());
    assert!(PICTURE_TOO_LARGE_HERE.is_ascii() && PICTURE_TOO_LARGE_THERE.is_ascii());
}
