//! The client's side: finds the host, checks that it is the right one, and stays connected.

use std::convert::Infallible;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use quinn::{
    Connection, ConnectionError, Endpoint, RecvStream, SendStream, TransportErrorCode, VarInt,
};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout};
use wr_connect_protocol::clipboard::Clip;
use wr_connect_protocol::handshake::{
    Answer, HostKey, Mismatch, Refused, Request, Versions, start_client,
};
use wr_connect_protocol::messages::{
    ClientControl, Cursor, HostControl, Input, InputQueue, MAX_BITRATE_KBPS, MIN_BITRATE_KBPS,
    Opening, Welcome, clean_name,
};
use wr_connect_protocol::sound::Packet;
use wr_connect_protocol::video::{Frame, FrameInfo, MAX_FRAME_LEN, Ordered};
use wr_connect_update::{VERSION, Version};

use crate::clipboard::{self, Uplink};
use crate::tls::{
    CLIENT_UNANSWERED, SERVER_NAME, allow_streams, client_config, endpoint, exported,
};
use crate::wire::{STEP, close, cut, ended, read, read_bytes, write, write_bytes};
use crate::worker::{PreciseTimers, Worker, runtime};

/// The most frames on their way at once, plus the streams of the cursor and the clipboard. The host skips captures long
/// before that.
const STREAMS: u32 = 64;
/// How many frames may wait for the decoder, half a second. If it is slower than that, everything
/// up to the next keyframe is thrown away.
const FRAMES: usize = 30;
/// How many packets of sound may wait for the player, a third of a second.
const SOUNDS: usize = 32;
const EVENTS: usize = 256;
/// So long after the last of something copied, all of it has arrived.
const CLIP_ARRIVED: Duration = Duration::from_secs(1);
/// How often an unanswered keyframe request is repeated.
const ASK_AGAIN: Duration = Duration::from_millis(250);
/// How long the goodbye may take. Without it the host takes this computer for connected for 10
/// more seconds.
const GOODBYE: Duration = Duration::from_millis(300);

/// Why there is no connection. None of them is a reason to delete the saved key: until the host
/// has proved itself, anyone could have answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotConnected {
    /// Nothing answered in 5 seconds.
    Unreachable(SocketAddr),
    /// The host has no room for another connection right now.
    Busy,
    Refused(Refused),
    /// A computer is connected, or was until less than 10 seconds ago: the host cannot tell at once
    /// that one crashed or lost its network, and it may have been this one. Ask the owner whether to connect with
    /// [`Request::TakeOver`]. With the name of its user.
    InUse(String),
    /// If the host is newer, this computer must update, and nothing was asked. If it is older,
    /// this is its answer to the request.
    OtherVersion {
        host: Version,
        answer: Option<Answer>,
    },
    Failed(String),
}

impl fmt::Display for NotConnected {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Unreachable(address) => write!(
                f,
                "The host at {address} does not answer. Check that it is on, that Tailscale is \
                 connected on both computers, and that the address is right."
            ),
            Self::Busy => write!(
                f,
                "The host is busy with other connections. Try again in a few seconds."
            ),
            Self::Refused(refused) => refused.fmt(f),
            Self::InUse(name) => write!(f, "{name} is connected, or was a few seconds ago."),
            Self::OtherVersion { host, answer } => match answer {
                None => write!(
                    f,
                    "The host has the newer version {host}, so this computer must update first."
                ),
                Some(answer) => write!(
                    f,
                    "The host still has version {host}, so it must update first. {}",
                    answer.text
                ),
            },
            Self::Failed(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for NotConnected {}

/// Everything the client needs of a connection, in parts that can go to different threads.
pub struct Connected {
    pub client: Client,
    pub video: Video,
    pub sound: Sound,
    pub events: ClientEvents,
}

/// Stays connected until it is dropped. That says goodbye, which takes at most 0.3 seconds.
pub struct Client {
    shared: Arc<Shared>,
    connection: Connection,
    _worker: Worker,
}

pub struct Video {
    frames: mpsc::Receiver<Frame>,
    shared: Arc<Shared>,
}

pub struct Sound(broadcast::Receiver<Packet>);

pub struct ClientEvents(mpsc::Receiver<ClientEvent>);

pub enum ClientEvent {
    Cursor(Cursor),
    /// 10 times a second. A still screen sends no frames, so this shows that the host is there.
    Heartbeat {
        last_frame: Option<u32>,
    },
    /// How long the host takes to encode a frame, and what it sent and lost since the last one.
    Stats {
        encode_us: Option<u32>,
        sent: u32,
        lost: u32,
    },
    /// How much video the host aims for now.
    Target {
        kbps: u32,
    },
    /// Something was copied on the host. No more comes before [`Clips::taken`].
    Clip(Clip),
    /// There is room for the next [`Clips::send`].
    ClipSent,
    /// Always the last one.
    Ended(Ended),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// Do not connect again unless the owner asks for it, or two computers would keep throwing
    /// each other out. With the name of who took over.
    TakenOver(String),
    /// Connecting again may help. Why is plain English.
    Lost(String),
}

impl From<String> for Ended {
    fn from(why: String) -> Self {
        Self::Lost(why)
    }
}

struct Shared {
    input: Mutex<InputQueue>,
    input_waits: Notify,
    bitrate_kbps: watch::Sender<u32>,
    wants_keyframe: watch::Sender<bool>,
    lock: Notify,
    clips: mpsc::UnboundedSender<Clip>,
    clip_taken: Notify,
}

/// For whoever takes care of the clipboard. It does not keep the connection open.
#[derive(Clone)]
pub struct Clips(Arc<Shared>);

impl Clips {
    /// Give the next one only after [`ClientEvent::ClipSent`]: nothing else limits how many wait.
    pub fn send(&self, clip: Clip) {
        // An error means that the connection is over.
        let _ = self.0.clips.send(clip);
    }

    /// The last [`ClientEvent::Clip`] is done with.
    pub fn taken(&self) {
        self.0.clip_taken.notify_one();
    }
}

impl Client {
    /// Never waits. The queue drops old mouse moves, but no key or button on its own.
    pub fn input(&self, input: Input) {
        let mut queue = self.shared.input.lock();
        queue
            .as_deref_mut()
            .unwrap_or_else(|poisoned| poisoned.get_mut())
            .push(input);
        self.shared.input_waits.notify_one();
    }

    /// The most video that the host may send.
    pub fn set_bitrate(&self, kbps: u32) {
        let kbps = kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);
        self.shared.bitrate_kbps.send_replace(kbps);
    }

    /// Locks the host's screen.
    pub fn lock_host(&self) {
        self.shared.lock.notify_one();
    }

    pub fn clips(&self) -> Clips {
        Clips(self.shared.clone())
    }

    /// The host's address.
    pub fn address(&self) -> SocketAddr {
        self.connection.remote_address()
    }

    pub fn round_trip(&self) -> Duration {
        self.connection.rtt()
    }
}

impl Video {
    /// Waits for the next frame to decode. `None` once the connection is over.
    pub fn wait(&mut self) -> Option<Frame> {
        self.frames.blocking_recv()
    }

    /// Call it for every frame that cannot be decoded. It asks again until a keyframe comes.
    pub fn request_keyframe(&self) {
        self.shared.wants_keyframe.send_replace(true);
    }
}

impl Sound {
    /// Waits for the next packet, in the order of their arrival. Each is valid and comes only once,
    /// but its Opus data can still be damaged. If nobody takes them, the oldest are thrown away.
    /// `None` once the connection is over.
    pub fn wait(&mut self) -> Option<Packet> {
        loop {
            match self.0.blocking_recv() {
                Ok(packet) => return Some(packet),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

impl ClientEvents {
    /// Waits for the next event. `None` once the connection is over.
    pub fn wait(&mut self) -> Option<ClientEvent> {
        self.0.blocking_recv()
    }
}

/// Connects and does both checks. Waits for that, usually for some round trips, and in the worst
/// case for about 15 seconds.
///
/// `request` is what to ask of a host that is older than this client: [`Request::Check`] the first
/// time, then [`Request::Status`] to follow the update. [`Request::TakeOver`] disconnects another
/// computer if the versions match, so use it only when the owner has agreed. An older host is then
/// only asked to check, because an update is no reason to end somebody's session.
pub fn connect(
    address: SocketAddr,
    key: &HostKey,
    request: Request,
) -> Result<Connected, NotConnected> {
    connect_as(VERSION, address, key, request)
}

/// The same through a program on this computer that passes the packets on to the host. `tell` gets
/// the UDP port that they come from, before there are any.
pub fn connect_through(
    address: SocketAddr,
    key: &HostKey,
    request: Request,
    tell: impl FnOnce(u16) -> Result<(), String>,
) -> Result<Connected, NotConnected> {
    connect_from(VERSION, None, address, key, request, tell)
}

pub(crate) fn connect_as(
    version: Version,
    address: SocketAddr,
    key: &HostKey,
    request: Request,
) -> Result<Connected, NotConnected> {
    connect_from(version, None, address, key, request, |_| Ok(()))
}

/// As [`connect`], with a made-up name in place of this computer's user.
#[cfg(test)]
pub(crate) fn connect_named(
    name: &str,
    address: SocketAddr,
    key: &HostKey,
    request: Request,
) -> Result<Connected, NotConnected> {
    connect_from(VERSION, Some(name), address, key, request, |_| Ok(()))
}

fn connect_from(
    version: Version,
    name: Option<&str>,
    address: SocketAddr,
    key: &HostKey,
    request: Request,
    tell: impl FnOnce(u16) -> Result<(), String>,
) -> Result<Connected, NotConnected> {
    let cannot = |e| NotConnected::Failed(format!("The network cannot be used: {e}."));
    let user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" });
    let name = clean_name(name.unwrap_or(&user.unwrap_or_default()));
    let runtime = runtime().map_err(cannot)?;
    let (endpoint, checked) = runtime.block_on(async {
        let endpoint = endpoint(from(address), None).map_err(cannot)?;
        tell(endpoint.local_addr().map_err(cannot)?.port())?;
        let checked = check(&endpoint, version, &name, address, key, request).await;
        if checked.is_err() {
            say_goodbye(&endpoint).await;
        }
        Ok::<_, NotConnected>((endpoint, checked))
    })?;
    let (connection, send, receive) = checked?;

    let (clips, clips_out) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared {
        input: Mutex::default(),
        input_waits: Notify::new(),
        bitrate_kbps: watch::Sender::new(0),
        wants_keyframe: watch::Sender::new(false),
        lock: Notify::new(),
        clips,
        clip_taken: Notify::new(),
    });
    let (frames, video) = mpsc::channel(FRAMES);
    let (sounds, sound) = broadcast::channel(SOUNDS);
    let (events, receiver) = mpsc::channel(EVENTS);
    let session = Session {
        shared: shared.clone(),
        connection: connection.clone(),
        frames,
        sounds,
        events,
    };
    let worker = Worker::start(runtime, |stop| {
        session.run(endpoint, (send, receive), clips_out, stop)
    });
    Ok(Connected {
        client: Client {
            shared: shared.clone(),
            connection,
            _worker: worker.map_err(cannot)?,
        },
        video: Video {
            frames: video,
            shared,
        },
        sound: Sound(sound),
        events: ClientEvents(receiver),
    })
}

/// Any free port, but only on this PC if the host is on it too.
fn from(host: SocketAddr) -> SocketAddr {
    let v4 = |ip: Ipv4Addr| SocketAddr::from((ip, 0));
    let v6 = |ip: Ipv6Addr| SocketAddr::from((ip, 0));
    match (host.is_ipv4(), host.ip().is_loopback()) {
        (true, true) => v4(Ipv4Addr::LOCALHOST),
        (true, false) => v4(Ipv4Addr::UNSPECIFIED),
        (false, true) => v6(Ipv6Addr::LOCALHOST),
        (false, false) => v6(Ipv6Addr::UNSPECIFIED),
    }
}

pub(crate) async fn say_goodbye(endpoint: &Endpoint) {
    endpoint.close(VarInt::from_u32(0), b"");
    let _ = timeout(GOODBYE, endpoint.wait_idle()).await;
}

pub(crate) type Checked = (Connection, SendStream, RecvStream);

pub(crate) async fn check(
    endpoint: &Endpoint,
    version: Version,
    name: &str,
    address: SocketAddr,
    key: &HostKey,
    request: Request,
) -> Result<Checked, NotConnected> {
    let failed = NotConnected::Failed;
    let connecting = endpoint
        .connect_with(client_config().map_err(failed)?, address, SERVER_NAME)
        .map_err(|e| failed(format!("The address {address} cannot be used: {e}.")))?;
    let connection = match timeout(STEP, connecting).await {
        Err(_) | Ok(Err(ConnectionError::TimedOut)) => {
            return Err(NotConnected::Unreachable(address));
        }
        Ok(Err(ConnectionError::ConnectionClosed(closed)))
            if closed.error_code == TransportErrorCode::CONNECTION_REFUSED =>
        {
            return Err(NotConnected::Busy);
        }
        Ok(connected) => connected.map_err(|e| failed(ended(e)))?,
    };
    // Everything after the TLS handshake is a few round trips, but the host may need one step to
    // disconnect another computer.
    let checks = async {
        let (send, receive) = check_host(&connection, version, name, key, request).await?;
        Ok((connection.clone(), send, receive))
    };
    let checked = timeout(2 * STEP, checks).await.unwrap_or_else(|_| {
        Err(failed(
            "The host stopped answering while it checked the host key.".into(),
        ))
    });
    checked.map_err(|error| match error {
        NotConnected::Failed(problem) => failed(close(&connection, problem)),
        error => error,
    })
}

impl From<String> for NotConnected {
    fn from(text: String) -> Self {
        Self::Failed(text)
    }
}

async fn check_host(
    connection: &Connection,
    version: Version,
    name: &str,
    key: &HostKey,
    request: Request,
) -> Result<(SendStream, RecvStream), NotConnected> {
    let (proof, wait) = start_client(key, &exported(connection)?);
    let (mut send, mut receive) = connection.open_bi().await.map_err(ended)?;
    send.set_priority(2).map_err(cut)?;
    write_bytes(&mut send, &proof).await?;
    let wait = wait
        .result(read_bytes(&mut receive).await?)
        .map_err(NotConnected::Refused)?;
    let proved = wait
        .host_proof(&read_bytes(&mut receive).await?)
        .map_err(NotConnected::Refused)?;

    let (ours, wait) = proved.send_version(version);
    write_bytes(&mut send, &ours).await?;
    let _ready = match wait.version(&read_bytes(&mut receive).await?) {
        Versions::Same(ready) => ready,
        Versions::Different(mismatch) => {
            let host = mismatch.theirs();
            let answer = match host < version {
                true => Some(ask(&mut send, &mut receive, mismatch, request).await?),
                false => None,
            };
            return Err(NotConnected::OtherVersion { host, answer });
        }
    };

    allow_streams(connection, STREAMS);
    let take_over = request == Request::TakeOver;
    let name = name.to_owned();
    write(&mut send, &Opening { take_over, name }).await?;
    match read(&mut receive).await? {
        Welcome::Started => Ok((send, receive)),
        Welcome::InUse { .. } if take_over => Err(NotConnected::Failed(
            "The host could not disconnect the other computer yet. Try again in a few seconds."
                .into(),
        )),
        Welcome::InUse { name } => Err(NotConnected::InUse(name)),
    }
}

async fn ask(
    send: &mut SendStream,
    receive: &mut RecvStream,
    mismatch: Mismatch,
    request: Request,
) -> Result<Answer, String> {
    let request = match request {
        Request::TakeOver => Request::Check,
        request => request,
    };
    let (byte, wait) = mismatch.ask(request);
    write_bytes(send, &byte).await?;
    let wait = wait.header(read_bytes(receive).await?)?;
    let mut text = vec![0; wait.length()];
    receive.read_exact(&mut text).await.map_err(cut)?;
    wait.text(&text)
}

struct Session {
    shared: Arc<Shared>,
    connection: Connection,
    frames: mpsc::Sender<Frame>,
    sounds: broadcast::Sender<Packet>,
    events: mpsc::Sender<ClientEvent>,
}

/// Goes on until something ends it, so only the error matters.
type Broken<E = String> = Result<Infallible, E>;

impl Session {
    async fn run(
        self,
        endpoint: Endpoint,
        (mut send, mut receive): (SendStream, RecvStream),
        mut clips: mpsc::UnboundedReceiver<Clip>,
        stop: Arc<Notify>,
    ) {
        let _timers = PreciseTimers::start();
        let work = async {
            tokio::try_join!(
                self.control_in(&mut receive),
                async { self.control_out(&mut send).await.map_err(Ended::Lost) },
                async { self.streams_out(&mut clips).await.map_err(Ended::Lost) },
                async { self.streams_in().await.map_err(Ended::Lost) },
                async { self.sound_in().await.map_err(Ended::Lost) },
            )
        };
        let ended = tokio::select! {
            () = stop.notified() => None,
            Err(ended) = work => Some(ended),
        };
        let ended = ended.map(|ended| match ended {
            Ended::Lost(problem) => Ended::Lost(close(&self.connection, problem)),
            Ended::TakenOver(_) => ended,
        });
        say_goodbye(&endpoint).await;
        drop((self.frames, self.sounds));
        if let Some(ended) = ended {
            // If nobody reads the events, this must still stop.
            tokio::select! {
                () = stop.notified() => {}
                _ = self.events.send(ClientEvent::Ended(ended)) => {}
            }
        }
    }

    async fn emit(&self, event: ClientEvent) {
        // An error means that nobody wants to know.
        let _ = self.events.send(event).await;
    }

    async fn control_in(&self, receive: &mut RecvStream) -> Broken<Ended> {
        loop {
            let event = match read(receive).await? {
                HostControl::Heartbeat { last_frame } => ClientEvent::Heartbeat { last_frame },
                HostControl::Stats {
                    encode_us,
                    sent,
                    lost,
                } => ClientEvent::Stats {
                    encode_us,
                    sent,
                    lost,
                },
                HostControl::Target { kbps } => ClientEvent::Target { kbps },
                HostControl::TakenOver { name } => return Err(Ended::TakenOver(name)),
            };
            self.emit(event).await;
        }
    }

    async fn control_out(&self, send: &mut SendStream) -> Broken {
        // Whatever was set before this started counts too.
        let mut bitrate = self.shared.bitrate_kbps.subscribe();
        bitrate.mark_changed();
        let mut wanted = self.shared.wants_keyframe.subscribe();
        let mut ask_at = Instant::now();
        loop {
            tokio::select! {
                () = self.shared.lock.notified() => {
                    write(send, &ClientControl::LockHost).await?;
                }
                _ = bitrate.changed() => {
                    let bitrate_kbps = *bitrate.borrow_and_update();
                    if bitrate_kbps > 0 {
                        write(send, &ClientControl::Settings { bitrate_kbps }).await?;
                    }
                }
                () = async {
                    let _ = wanted.wait_for(|wanted| *wanted).await;
                    sleep_until(ask_at).await;
                } => {
                    // A keyframe may have come in the meantime.
                    if *wanted.borrow() {
                        write(send, &ClientControl::KeyframeRequest).await?;
                        ask_at = Instant::now() + ASK_AGAIN;
                    }
                }
            }
        }
    }

    async fn streams_out(&self, clips: &mut mpsc::UnboundedReceiver<Clip>) -> Broken {
        // The host knows them by their order.
        let input = self.connection.open_uni().await.map_err(ended)?;
        input.set_priority(3).map_err(cut)?;
        let clip = self.connection.open_uni().await.map_err(ended)?;
        clip.set_priority(clipboard::PRIORITY).map_err(cut)?;
        tokio::try_join!(self.input_out(input), self.clip_out(clip, clips)).map(|(never, _)| never)
    }

    async fn clip_out(
        &self,
        mut stream: SendStream,
        clips: &mut mpsc::UnboundedReceiver<Clip>,
    ) -> Broken {
        // Every connection has one, because `client_config` says so.
        let uplink = Uplink::of(&self.connection).ok_or("The connection is not set up right.")?;
        loop {
            let clip = match timeout(CLIP_ARRIVED, clips.recv()).await {
                Ok(clip) => clip,
                Err(_) => {
                    self.connection.set_send_window(CLIENT_UNANSWERED);
                    clips.recv().await
                }
            };
            let clip = clip.ok_or("The connection is over.")?;
            let has_room = |bytes| uplink.has_room(&self.connection, CLIENT_UNANSWERED, bytes);
            clipboard::send(&mut stream, &clip, has_room).await?;
            self.emit(ClientEvent::ClipSent).await;
        }
    }

    async fn input_out(&self, mut stream: SendStream) -> Broken {
        loop {
            let queue = &self.shared.input;
            let next = queue.lock().unwrap_or_else(PoisonError::into_inner).pop();
            match next {
                Some(input) => write(&mut stream, &input).await?,
                None => self.shared.input_waits.notified().await,
            }
        }
    }

    async fn sound_in(&self) -> Broken {
        loop {
            let bytes = self.connection.read_datagram().await.map_err(ended)?;
            // Both sides have the same version, so there is no other kind.
            let packet = Packet::from_bytes(&bytes).ok_or("The host sent damaged sound.")?;
            // An error means that nobody wants to hear it.
            let _ = self.sounds.send(packet);
        }
    }

    async fn streams_in(&self) -> Broken {
        let cursor = self.connection.accept_uni().await.map_err(ended)?;
        // Only with something on it, or on a later one, does the next stream show here.
        let others = async {
            let clip = self.connection.accept_uni().await.map_err(ended)?;
            tokio::try_join!(self.clip_in(clip), self.video_in()).map(|(never, _)| never)
        };
        tokio::try_join!(self.cursor_in(cursor), others).map(|(never, _)| never)
    }

    async fn clip_in(&self, mut stream: RecvStream) -> Broken {
        loop {
            let clip = read(&mut stream).await?;
            self.emit(ClientEvent::Clip(clip)).await;
            self.shared.clip_taken.notified().await;
        }
    }

    async fn cursor_in(&self, mut stream: RecvStream) -> Broken {
        loop {
            let cursor = read(&mut stream).await?;
            self.emit(ClientEvent::Cursor(cursor)).await;
        }
    }

    async fn video_in(&self) -> Broken {
        let mut arriving = JoinSet::new();
        let mut ordered = Ordered::default();
        loop {
            let frame = tokio::select! {
                stream = self.connection.accept_uni() => {
                    arriving.spawn(read_frame(stream.map_err(ended)?));
                    continue;
                }
                Some(frame) = arriving.join_next() => frame.map_err(cut)??,
            };
            for frame in ordered.add(frame) {
                let keyframe = frame.info.keyframe;
                if self.frames.try_send(frame).is_err() {
                    ordered.lose();
                    break;
                }
                if keyframe {
                    self.shared.wants_keyframe.send_replace(false);
                }
            }
            if ordered.needs_keyframe() {
                self.shared.wants_keyframe.send_replace(true);
            }
        }
    }
}

async fn read_frame(mut stream: RecvStream) -> Result<Frame, String> {
    let info = FrameInfo::from_bytes(read_bytes(&mut stream).await?);
    let info = info.ok_or("The host sent a video frame with a damaged header.")?;
    let data = stream.read_to_end(MAX_FRAME_LEN).await.map_err(cut)?;
    if data.is_empty() {
        return Err("The host sent an empty video frame.".into());
    }
    Ok(Frame { info, data })
}
