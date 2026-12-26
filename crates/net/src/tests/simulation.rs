//! A whole connection inside one thread, over two [`Link`]s and with a clock that jumps to the next
//! event. QUIC and the host's side are the real ones. The client's side is played here, and the
//! encoder is a model of what real ones do. Runs differ a little, because QUIC and tokio use random
//! numbers of their own.

use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, Endpoint, EndpointConfig, TokioRuntime, UdpPoller};
use tokio::runtime::Builder;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, Sleep, interval, sleep, sleep_until};
use wr_connect_protocol::clipboard::{Clip, Kind, MAX_PIECE_LEN};
use wr_connect_protocol::messages::{Cursor, HostControl, Input, Place};
use wr_connect_protocol::sound::{FULL_KBPS, Packet, data_len, kbps_beside};
use wr_connect_protocol::video::{Frame, FrameInfo, HEADER_LEN, Ordered};
use wr_connect_update::VERSION;

use super::link::{Conditions, Link};
use super::{Request, frame, key};
use crate::START_KBPS;
use crate::client::check;
use crate::clipboard::{self, Uplink};
use crate::host::{HostEvent, parts, serve};
use crate::tls::{CLIENT_UNANSWERED, server_config};
use crate::wire::{read, write};

/// Only names. There are no real sockets.
const HOST: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1);
const CLIENT: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 2);
/// What is added to each packet on its way.
const HEADERS: usize = 28;
const LOOK: Duration = Duration::from_millis(1);

type Way = Arc<Mutex<Link<Vec<u8>>>>;

struct Socket {
    sends: Way,
    receives: Way,
    address: SocketAddr,
    timer: Mutex<Pin<Box<Sleep>>>,
}

impl fmt::Debug for Socket {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Socket")
    }
}

#[derive(Debug)]
struct AlwaysReady;

impl UdpPoller for AlwaysReady {
    fn poll_writable(self: Pin<&mut Self>, _: &mut Context) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncUdpSocket for Socket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(AlwaysReady)
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        let now = Instant::now().into_std();
        let packet = transmit.contents.to_vec();
        self.sends
            .lock()
            .unwrap()
            .send(now, packet.len() + HEADERS, packet);
        Ok(())
    }

    fn poll_recv(
        &self,
        context: &mut Context,
        buffers: &mut [IoSliceMut],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        loop {
            let now = Instant::now();
            if let Some(packet) = self.receives.lock().unwrap().receive(now.into_std()) {
                buffers[0][..packet.len()].copy_from_slice(&packet);
                meta[0].len = packet.len();
                meta[0].stride = packet.len();
                meta[0].addr = if self.address == HOST { CLIENT } else { HOST };
                return Poll::Ready(Ok(1));
            }
            let mut timer = self.timer.lock().unwrap();
            timer.as_mut().reset(now + LOOK);
            if timer.as_mut().poll(context).is_pending() {
                return Poll::Pending;
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.address)
    }
}

/// The host gives its encoder up to twice the target when that is low, for fewer but better
/// pictures. It then spends a 60th of a second's worth on each.
pub fn frame_bytes(kbps: u32) -> usize {
    (kbps * 2).min(kbps.max(15_000)) as usize * 1000 / 8 / 60
}

/// What the encoders make of a page of text that scrolls all the time, as measured by
/// `crates/host/tests/low_rates.rs`: how many lines, the bytes of a keyframe, and of another
/// picture. The coarse ones take more than their share. `lines` is what the last one had: as on the
/// host, a size stays until the target is clearly above or below its limit.
fn picture(kbps: u32, lines: u32) -> (u32, usize, usize) {
    let each = frame_bytes(kbps);
    if kbps < 700 || lines == 540 && kbps <= 1_000 {
        (540, 25_000, each * 3 / 2)
    } else if kbps < 3_500 || lines < 1080 && kbps <= 4_500 {
        (720, 42_000, each * 3 / 2)
    } else {
        (1080, 93_000, each)
    }
}

/// One second of a run, or what was known at its end. Times are in milliseconds.
#[derive(Clone, Debug, Default)]
pub struct Second {
    /// From each picture's capture until all of it has arrived.
    pub delays: Vec<u128>,
    pub target_kbps: u32,
    /// The longest time from the host's cursor or the client's input to the other side.
    pub cursor: u128,
    pub input: u128,
    /// From when each packet of sound was played on the host until it arrived.
    pub sound: Vec<u128>,
    /// How much of what was copied arrived at the client, and at the host.
    pub copied: [usize; 2],
}

/// What there is besides video, the cursor and input.
#[derive(Clone, Copy, PartialEq)]
pub enum Also {
    Nothing,
    Sound,
    /// Sound, and at [`COPIED_AT`] this many bytes of it are copied on both sides.
    SoundAndCopy(Kind, usize),
}

pub const COPIED_AT: usize = 8;

/// What is copied, as the messages that carry it.
fn messages(also: Also) -> Option<impl Iterator<Item = Clip>> {
    let Also::SoundAndCopy(kind, length) = also else {
        return None;
    };
    let piece = Clip::Piece(vec![0x5A; MAX_PIECE_LEN]);
    let pieces = std::iter::repeat_n(piece, length.div_ceil(MAX_PIECE_LEN));
    let length = length as u32;
    Some(std::iter::once(Clip::Begin { kind, length }).chain(pieces))
}

/// Connects under the first conditions, which change at the times given in seconds, and returns
/// what happened in each second.
pub fn run(script: &[(f64, Conditions)], seconds: usize, seed: u64) -> Vec<Second> {
    run_with(script, seconds, seed, Also::Nothing)
}

pub fn run_with(
    script: &[(f64, Conditions)],
    seconds: usize,
    seed: u64,
    also: Also,
) -> Vec<Second> {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    runtime.block_on(play(script.to_vec(), seconds, seed, also))
}

async fn play(
    script: Vec<(f64, Conditions)>,
    seconds: usize,
    seed: u64,
    also: Also,
) -> Vec<Second> {
    let now = Instant::now().into_std();
    let way = |seed| Arc::new(Mutex::new(Link::new(script[0].1, seed, now)));
    let (to_host, to_client): (Way, Way) = (way(seed), way(seed + 1000));
    to_host.lock().unwrap().conditions.competing = false;
    let endpoint = |sends: &Way, receives: &Way, address, server| {
        let socket = Socket {
            sends: sends.clone(),
            receives: receives.clone(),
            address,
            timer: Mutex::new(Box::pin(sleep(LOOK))),
        };
        let config = EndpointConfig::default();
        Endpoint::new_with_abstract_socket(config, server, Arc::new(socket), Arc::new(TokioRuntime))
            .unwrap()
    };
    let host = endpoint(&to_client, &to_host, HOST, Some(server_config().unwrap()));
    let client = endpoint(&to_host, &to_client, CLIENT, None);
    let (told, frames, shared, mut events) = parts(VERSION, key());
    tokio::spawn(serve(shared, host, Arc::new(Notify::new())));

    let checked = check(&client, VERSION, HOST, &key(), Request::Check).await;
    let (connection, _send, mut control) = checked.unwrap();
    let start = Instant::now();
    let out = Arc::new(Mutex::new(vec![Second::default(); seconds + 1]));
    let note = {
        let out = out.clone();
        move |change: &mut dyn FnMut(&mut Second)| {
            let second = start.elapsed().as_secs() as usize;
            if let Some(second) = out.lock().unwrap().get_mut(second) {
                change(second);
            }
        }
    };
    let since = move |stamp: u64| start.elapsed().as_millis() - u128::from(stamp);

    tokio::spawn(async move {
        for (at, conditions) in script {
            sleep_until(start + Duration::from_secs_f64(at)).await;
            to_client.lock().unwrap().conditions = conditions;
            to_host.lock().unwrap().conditions = Conditions {
                competing: false,
                ..conditions
            };
        }
    });

    let told_too = told.clone();
    tokio::spawn(async move {
        loop {
            sleep(Duration::from_millis(100)).await;
            // The time in tenths of a second.
            let x = (start.elapsed().as_millis() / 100) as i16;
            let place = Some(Place { x, y: 0 });
            told_too.place.send_replace(Some(Cursor::Place(place)));
        }
    });
    let video_kbps = Arc::new(AtomicU32::new(START_KBPS));
    if also != Also::Nothing {
        let (told, video_kbps) = (told.clone(), video_kbps.clone());
        tokio::spawn(async move {
            let (mut every, mut kbps) = (interval(Duration::from_millis(10)), FULL_KBPS);
            for number in 0..u32::MAX {
                every.tick().await;
                kbps = kbps_beside(video_kbps.load(Relaxed), kbps);
                let _ = told.sound.send(Packet {
                    number,
                    captured_us: start.elapsed().as_micros() as u64,
                    data: Some(vec![0x5A; data_len(kbps)]),
                });
            }
        });
        let (connection, noted) = (connection.clone(), note.clone());
        tokio::spawn(async move {
            while let Ok(bytes) = connection.read_datagram().await {
                let late = since(Packet::from_bytes(&bytes).unwrap().captured_us / 1000);
                noted(&mut |second| second.sound.push(late));
            }
        });
    }
    // The host's agent and main.
    let noted = note.clone();
    let mut copied = messages(also);
    if let Some(copied) = &mut copied {
        let (told, first) = (told.clone(), copied.next().unwrap());
        tokio::spawn(async move {
            sleep_until(start + Duration::from_secs(COPIED_AT as u64)).await;
            let _ = told.clip.send((1, first));
        });
    }
    tokio::spawn(async move {
        let (mut kbps, mut size, mut id, mut captured) = (START_KBPS, 1080, 0, None);
        // When to capture next, if that is not now. Everything else goes on until then.
        let mut due = None;
        loop {
            let event = tokio::select! {
                event = events.events.recv() => events.noticed(event).unwrap(),
                () = sleep_until(due.unwrap_or(start)), if due.is_some() => {
                    HostEvent::FrameSent { id }
                }
            };
            let sent = match event {
                HostEvent::Bitrate { kbps: new } => {
                    kbps = new;
                    video_kbps.store(new, Relaxed);
                    false
                }
                HostEvent::Input(Input::MouseMove { x, .. }) => {
                    // It starts at 0 again every 65 s.
                    let late = u128::from((since(0) as u16).wrapping_sub(x));
                    noted(&mut |second| second.input = second.input.max(late));
                    false
                }
                HostEvent::Clip(clip) => {
                    if let Clip::Piece(piece) = clip {
                        noted(&mut |second| second.copied[1] += piece.len());
                    }
                    told.clip_taken.notify_one();
                    false
                }
                HostEvent::ClipSent => {
                    if let Some(clip) = copied.as_mut().unwrap().next() {
                        let _ = told.clip.send((1, clip));
                    }
                    false
                }
                HostEvent::Connected | HostEvent::FrameSent { .. } => true,
                HostEvent::Disconnected { why } => panic!("{why}"),
                _ => false,
            };
            if !sent {
                continue;
            }
            due = None;
            // The newest of 60 captures a second, but none twice.
            let ticks = |time: Duration| (time.as_secs_f64() * 60.0 + 0.001) as u32;
            let tick = ticks(start.elapsed());
            if captured == Some(tick) {
                due = Some(start + Duration::from_secs(1) * (tick + 1) / 60);
                continue;
            }
            captured = Some(tick);
            let (new_size, keyframe, other) = picture(kbps, size);
            let is_keyframe = id == 0 || size != new_size;
            size = new_size;
            let length = if is_keyframe { keyframe } else { other };
            let at = (Duration::from_secs(1) * tick / 60).as_micros() as u64;
            let clients = told.clients.load(Relaxed);
            let _ = frames.send((clients, frame(id, is_keyframe, at, length)));
            id += 1;
        }
    });

    let noted = note.clone();
    tokio::spawn(async move {
        while let Ok(message) = read::<HostControl>(&mut control).await {
            if let HostControl::Target { kbps } = message {
                noted(&mut |second| second.target_kbps = kbps);
            }
        }
    });
    let mut mouse = connection.open_uni().await.unwrap();
    mouse.set_priority(3).unwrap();
    tokio::spawn(async move {
        loop {
            let input = Input::MouseMove {
                x: start.elapsed().as_millis() as u16,
                y: 0,
            };
            write(&mut mouse, &input).await.unwrap();
            sleep(Duration::from_millis(100)).await;
        }
    });
    let mut clip = connection.open_uni().await.unwrap();
    clip.set_priority(clipboard::PRIORITY).unwrap();
    if let Some(messages) = messages(also) {
        let connection = connection.clone();
        tokio::spawn(async move {
            let uplink = Uplink::of(&connection).unwrap();
            sleep_until(start + Duration::from_secs(COPIED_AT as u64)).await;
            for message in messages {
                let has_room = |bytes| uplink.has_room(&connection, CLIENT_UNANSWERED, bytes);
                clipboard::send(&mut clip, &message, has_room)
                    .await
                    .unwrap();
            }
            // Dropping it would end it.
            std::future::pending::<()>().await;
        });
    }
    let mut cursor = connection.accept_uni().await.unwrap();
    let mut clip = connection.accept_uni().await.unwrap();
    let noted = note.clone();
    tokio::spawn(async move {
        while let Ok(message) = read(&mut clip).await {
            if let Clip::Piece(piece) = message {
                noted(&mut |second| second.copied[0] += piece.len());
            }
        }
    });
    let noted = note.clone();
    tokio::spawn(async move {
        while let Ok(cursor) = read(&mut cursor).await {
            if let Cursor::Place(Some(Place { x, .. })) = cursor {
                let late = since(x as u64 * 100);
                noted(&mut |second| second.cursor = second.cursor.max(late));
            }
        }
    });

    let (mut ordered, mut arriving) = (Ordered::default(), JoinSet::new());
    let end = start + Duration::from_secs(seconds as u64);
    while Instant::now() < end {
        let arrived = tokio::select! {
            stream = connection.accept_uni() => {
                let mut stream = stream.unwrap();
                arriving.spawn(async move { stream.read_to_end(usize::MAX).await.unwrap() });
                continue;
            }
            Some(bytes) = arriving.join_next() => bytes.unwrap(),
            () = sleep_until(end) => break,
        };
        let (header, data) = arrived.split_first_chunk::<HEADER_LEN>().unwrap();
        let info = FrameInfo::from_bytes(*header).unwrap();
        for frame in ordered.add(Frame {
            info,
            data: data.into(),
        }) {
            let delay = since(frame.info.captured_us / 1000);
            note(&mut |second| {
                second.delays.push(delay);
            });
        }
    }
    let mut seconds = std::mem::take(&mut *out.lock().unwrap());
    seconds.pop();
    // The host tells it only when it changes.
    let mut target_kbps = START_KBPS;
    for second in &mut seconds {
        if second.target_kbps == 0 {
            second.target_kbps = target_kbps;
        }
        target_kbps = second.target_kbps;
    }
    seconds
}
