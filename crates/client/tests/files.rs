//! Files that are copied on one side and pasted on the other over a real connection on this PC, with
//! pretend clipboards.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use wr_connect_client::clipboard::share;
use wr_connect_clipboard::files::{Remote, Trouble};
use wr_connect_clipboard::{Busy, Clipboard, Content, Found, Order, Say, run};
use wr_connect_net::{Client, ClientEvent, Host, HostEvent, connect};
use wr_connect_protocol::handshake::{HostKey, Request};

const LIMIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct State {
    copied: Option<PathBuf>,
    pasted: Option<Remote>,
    number: u32,
}

#[derive(Clone, Default)]
struct Pretend(Arc<Mutex<State>>);

impl Clipboard for Pretend {
    fn number(&mut self) -> u32 {
        self.0.lock().unwrap().number
    }

    fn read(&mut self) -> Result<(Found, u32), Busy> {
        let state = self.0.lock().unwrap();
        let copied = state.copied.clone().into_iter().collect();
        Ok((Found::Files(copied), state.number))
    }

    fn write(&mut self, content: &Content, _: u32) -> Result<u32, Busy> {
        let Content::Files(remote) = content else {
            panic!("only files were copied");
        };
        let mut state = self.0.lock().unwrap();
        state.pasted = Some(remote.clone());
        state.number += 1;
        Ok(state.number)
    }
}

impl Pretend {
    fn copy(&self, path: &Path) {
        let mut state = self.0.lock().unwrap();
        state.copied = Some(path.into());
        state.number += 1;
    }

    fn wait(&self) -> Remote {
        let end = Instant::now() + LIMIT;
        loop {
            if let Some(remote) = self.0.lock().unwrap().pasted.take() {
                return remote;
            }
            assert!(Instant::now() < end, "it did not arrive");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Both sides as their programs do it, but in one. The connection lasts as long as the client.
fn shared(on_host: Pretend, on_client: Pretend) -> Client {
    let key = || HostKey::from_random([7; 32]);
    let (host, mut events) = Host::listen(([127, 0, 0, 1], 0).into(), key()).unwrap();
    let address = host.address();
    let (orders, for_thread) = mpsc::channel();
    thread::spawn(move || {
        let tell = |said| match said {
            Say::Send { clip, .. } => host.send_clip(clip),
            Say::Taken => host.clip_taken(),
            _ => {}
        };
        run(for_thread, &mut { on_host }, tell, |_| {});
    });
    thread::spawn(move || {
        while let Some(event) = events.wait() {
            let order = match event {
                HostEvent::Connected => {
                    orders.send(Order::Begin).unwrap();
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
    let connected = connect(address, &key(), Request::Check).unwrap();
    let mut events = connected.events;
    let (copies, _) = share(connected.client.clips(), move || on_client);
    thread::spawn(move || {
        while let Some(event) = events.wait() {
            match event {
                ClientEvent::Clip(clip) => copies.heard(clip),
                ClientEvent::ClipSent => copies.sent(),
                _ => {}
            }
        }
    });
    // Until both sides have looked at what was there before.
    thread::sleep(Duration::from_millis(300));
    connected.client
}

#[test]
fn a_file_arrives_in_both_directions() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("copied-file");
    let bytes: Vec<u8> = (0..6_000_000u32).map(|i| (i ^ (i >> 8)) as u8).collect();
    fs::write(&path, &bytes).unwrap();
    let (on_host, on_client) = (Pretend::default(), Pretend::default());
    let client = shared(on_host.clone(), on_client.clone());
    for (from, to) in [(&on_host, &on_client), (&on_client, &on_host)] {
        from.copy(&path);
        let mut file = to.wait().open(0).unwrap();
        let mut got = vec![0; bytes.len()];
        let start = Instant::now();
        assert_eq!(file.read(&mut got), Ok(bytes.len()));
        println!("It took {:?}.", start.elapsed());
        assert!(got == bytes);
    }

    on_client.copy(&path);
    let mut file = on_host.wait().open(0).unwrap();
    assert_eq!(file.read(&mut [0; 1000]), Ok(1000));
    drop(client);
    let mut rest = vec![0; bytes.len()];
    assert_eq!(file.read(&mut rest), Err(Trouble::Lost));
}
