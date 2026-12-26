//! A simulated network: a UDP relay on 127.0.0.1 with a [`Link`] in each direction.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::link::Link;
pub use super::link::{Conditions, Random};
use crate::tls::socket;

/// Larger than what Tailscale carries (1280 bytes with the IPv4 headers).
const MAX_PACKET: usize = 1252;
/// What is added to each packet on its way.
const HEADERS: usize = 28;

/// Works until it is dropped. For one client.
pub struct Relay {
    pub address: SocketAddr,
    links: [Arc<Mutex<Link<Vec<u8>>>>; 2],
    stop: Arc<AtomicBool>,
}

impl Relay {
    /// Both directions have the same conditions, but nobody downloads towards the host.
    pub fn start(host: SocketAddr, conditions: Conditions, seed: u64) -> Self {
        let any = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let (front, back) = (
            Arc::new(socket(any).unwrap()),
            Arc::new(socket(any).unwrap()),
        );
        let link = |seed| Arc::new(Mutex::new(Link::new(conditions, seed, Instant::now())));
        let relay = Self {
            address: front.local_addr().unwrap(),
            links: [link(seed), link(seed + 1000)],
            stop: Arc::default(),
        };
        relay.set(conditions);
        let client = Arc::new(Mutex::new(None));
        relay.direction(0, &front, &back, &client, Some(host));
        relay.direction(1, &back, &front, &client, None);
        relay
    }

    pub fn set(&self, conditions: Conditions) {
        let [to_host, to_client] = &self.links;
        to_host.lock().unwrap().conditions = Conditions {
            competing: false,
            ..conditions
        };
        to_client.lock().unwrap().conditions = conditions;
    }

    pub fn set_loss(&self, loss: f64) {
        for link in &self.links {
            link.lock().unwrap().conditions.loss = loss;
        }
    }

    /// `to` is `None` towards the client, whose address is learned from its packets.
    fn direction(
        &self,
        link: usize,
        input: &Arc<UdpSocket>,
        output: &Arc<UdpSocket>,
        client: &Arc<Mutex<Option<SocketAddr>>>,
        to: Option<SocketAddr>,
    ) {
        input
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let (input, output) = (input.clone(), output.clone());
        let (learn, client) = (client.clone(), client.clone());
        let (offer, take) = (self.links[link].clone(), self.links[link].clone());
        let stop = self.stop.clone();
        thread::spawn(move || {
            let mut buffer = [0; 2048];
            while !stop.load(Relaxed) {
                let Ok((len, from)) = input.recv_from(&mut buffer) else {
                    continue;
                };
                if to.is_some() {
                    *learn.lock().unwrap() = Some(from);
                }
                if len <= MAX_PACKET {
                    let mut link = offer.lock().unwrap();
                    link.send(Instant::now(), len + HEADERS, buffer[..len].to_vec());
                }
            }
        });
        let stop = self.stop.clone();
        thread::spawn(move || {
            while !stop.load(Relaxed) {
                loop {
                    let packet = take.lock().unwrap().receive(Instant::now());
                    let Some(packet) = packet else {
                        break;
                    };
                    if let Some(to) = to.or(*client.lock().unwrap()) {
                        let _ = output.send_to(&packet, to);
                    }
                }
                // Rust uses a high-resolution timer for this on Windows.
                thread::sleep(Duration::from_micros(500));
            }
        });
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}
