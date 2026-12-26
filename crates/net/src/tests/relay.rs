//! A simulated network: a UDP relay on 127.0.0.1 that delays, drops and rate-limits packets. The
//! same seed drops the same packets, as long as the same ones are sent.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::tls::socket;

#[derive(Clone, Copy)]
pub struct Conditions {
    /// One way.
    pub delay: Duration,
    pub jitter: Duration,
    pub loss: f64,
    /// Losses come in runs of about 20 packets, of which half are lost.
    pub bursty: bool,
    pub bits_per_second: f64,
    /// Packets that would wait behind more than this many bytes are dropped.
    pub queue: f64,
}

impl Conditions {
    /// 40 Mbps with 2 ms of jitter.
    pub fn new(delay_ms: u64, loss: f64) -> Self {
        Self {
            delay: Duration::from_millis(delay_ms),
            jitter: Duration::from_millis(2),
            loss,
            bursty: false,
            bits_per_second: 40e6,
            queue: 128.0 * 1024.0,
        }
    }
}

/// Larger than what Tailscale carries (1280 bytes with the IPv4 headers).
const MAX_PACKET: usize = 1252;

/// Works until it is dropped. For one client.
pub struct Relay {
    pub address: SocketAddr,
    conditions: Arc<Mutex<Conditions>>,
    stop: Arc<AtomicBool>,
}

impl Relay {
    pub fn start(host: SocketAddr, conditions: Conditions, seed: u64) -> Self {
        let any = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let (front, back) = (
            Arc::new(socket(any).unwrap()),
            Arc::new(socket(any).unwrap()),
        );
        let relay = Self {
            address: front.local_addr().unwrap(),
            conditions: Arc::new(Mutex::new(conditions)),
            stop: Arc::default(),
        };
        let client = Arc::new(Mutex::new(None));
        relay.direction(&front, &back, &client, Some(host), seed);
        relay.direction(&back, &front, &client, None, seed + 1000);
        relay
    }

    pub fn set_loss(&self, loss: f64) {
        self.conditions.lock().unwrap().loss = loss;
    }

    /// `to` is `None` towards the client, whose address is learned from its packets.
    fn direction(
        &self,
        input: &Arc<UdpSocket>,
        output: &Arc<UdpSocket>,
        client: &Arc<Mutex<Option<SocketAddr>>>,
        to: Option<SocketAddr>,
        seed: u64,
    ) {
        let queue = Arc::new(Mutex::new(BTreeMap::<(Instant, u64), Vec<u8>>::new()));
        input
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let (input, output) = (input.clone(), output.clone());
        let (learn, client) = (client.clone(), client.clone());
        let (conditions, travelling) = (self.conditions.clone(), queue.clone());
        let stop = self.stop.clone();
        thread::spawn(move || {
            let mut random = Random(seed);
            let mut buffer = [0; 2048];
            let (mut number, mut bad) = (0, false);
            let mut free_at = Instant::now();
            let mut last = free_at;
            while !stop.load(Relaxed) {
                let Ok((len, from)) = input.recv_from(&mut buffer) else {
                    continue;
                };
                if to.is_some() {
                    *learn.lock().unwrap() = Some(from);
                }
                let now = Instant::now();
                let c = *conditions.lock().unwrap();
                let lost = if c.bursty {
                    let fraction = c.loss / 0.5;
                    let start = 0.05 * fraction / (1.0 - fraction);
                    bad = random.fraction() < if bad { 0.95 } else { start };
                    bad && random.fraction() < 0.5
                } else {
                    random.fraction() < c.loss
                };
                let waiting = free_at.saturating_duration_since(now).as_secs_f64();
                if lost || len > MAX_PACKET || waiting * c.bits_per_second / 8.0 > c.queue {
                    continue;
                }
                let size = (len + 28) as f64 * 8.0;
                free_at = free_at.max(now) + Duration::from_secs_f64(size / c.bits_per_second);
                last = last.max(free_at + c.delay + c.jitter.mul_f64(random.fraction()));
                number += 1;
                let packet = buffer[..len].to_vec();
                travelling.lock().unwrap().insert((last, number), packet);
            }
        });
        let stop = self.stop.clone();
        thread::spawn(move || {
            while !stop.load(Relaxed) {
                loop {
                    let now = Instant::now();
                    let mut queue = queue.lock().unwrap();
                    let Some(first) = queue.first_entry().filter(|e| e.key().0 <= now) else {
                        break;
                    };
                    let packet = first.remove();
                    drop(queue);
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

/// SplitMix64.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn fraction(&mut self) -> f64 {
        self.next() as f64 / 2f64.powi(64)
    }
}
