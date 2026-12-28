//! The host's side: lets in whoever knows the key, one at a time.

use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use quinn::{Connection, Endpoint, Incoming, RecvStream, SendDatagramError, SendStream, VarInt};
use tokio::runtime::Runtime;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{Mutex as Seat, Notify, OwnedMutexGuard, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};
use wr_connect_protocol::clipboard::Clip;
use wr_connect_protocol::framing::encode;
use wr_connect_protocol::handshake::{
    Asked, HostCheck, HostKey, Mismatch, Proved, RESULT_TRY_LATER, Ready, Request, SlowDown,
    Status, Versions, check_client,
};
use wr_connect_protocol::messages::{
    ClientControl, Cursor, HostControl, Input, MAX_STAT_PACKETS, Opening, Welcome, clean_name,
};
use wr_connect_protocol::sound::Packet;
use wr_connect_protocol::video::{Frame, FrameInfo, KeyframeLimit};
use wr_connect_update::status::{CheckResult, UpdateStatus};
use wr_connect_update::{VERSION, Version};

use crate::clipboard;
use crate::rate;
use crate::tls::{allow_streams, endpoint, exported, server_config};
use crate::wire::{STEP, close, cut, ended, last_words, read, read_bytes, write, write_bytes};
use crate::worker::{PreciseTimers, Worker, runtime};

/// The most connections that have not shown the key yet, in total and from one address. A new one
/// takes the place of the oldest, so that silent ones cannot keep the others out.
pub const MAX_WAITING: usize = 16;
pub const MAX_WAITING_EACH: usize = 4;
/// It starts QUIC again soon after the network was gone, and shows that a still screen is alive.
const HEARTBEAT: Duration = Duration::from_millis(100);
/// How often the client hears what was lost.
const STATS_EVERY: Duration = Duration::from_secs(1);
const ALIVE: Duration = Duration::from_secs(1);
const LOOK_AT_RATE: Duration = Duration::from_millis(50);
/// How soon to look again whether there is room for a frame.
const SKIP: Duration = Duration::from_millis(3);
/// How long the goodbye may take when the host stops.
const GOODBYE: Duration = Duration::from_millis(300);
/// How often whoever is connected is told again to leave.
const TELL_AGAIN: Duration = Duration::from_millis(100);
/// How many events may wait. When they are full, the network waits too.
const EVENTS: usize = 256;
/// How many packets of sound may wait for this thread, which is hardly ever busy. A new one takes
/// the place of the oldest.
const SOUNDS: usize = 4;
/// One for the client that is connected, and one that was left over from the last.
const CLIPS: usize = 2;

/// What happened. No `Debug`, because it can hold keystrokes.
pub enum HostEvent {
    /// A client passed both checks and is the only one connected. Give it a keyframe first.
    Connected,
    /// Why is for the log.
    Disconnected {
        why: String,
    },
    Input(Input),
    /// A client needs a keyframe. Requests that come too often are left out.
    KeyframeRequest,
    /// The client wants the screen locked.
    LockHost,
    /// How much video to send from now on, in kilobits each second: what the network carries, up
    /// to the client's limit. It begins with [`START_KBPS`](rate::START_KBPS).
    Bitrate {
        kbps: u32,
    },
    /// There is room for the next frame. Every frame gets one, also if it was thrown away, unless
    /// `Disconnected` comes first. Then the answer may come later, even after the next `Connected`,
    /// so tell them apart by the ID.
    FrameSent {
        id: u32,
    },
    /// The client copied something. No more comes before [`Host::clip_taken`].
    Clip(Clip),
    /// There is room for the next [`Host::send_clip`]. After `Disconnected` it never comes.
    ClipSent,
    /// A client asked for an update, or to try the failed one again.
    Check,
    Retry,
    /// Something for the log.
    Problem(String),
    /// Every second, from the thread that does the network's work.
    Alive,
}

/// Listens until it is dropped. Then it says goodbye, which takes at most 0.3 seconds.
pub struct Host {
    told: Arc<Told>,
    frames: mpsc::UnboundedSender<Given>,
    address: SocketAddr,
    _worker: Worker,
}

pub struct HostEvents {
    pub(crate) events: mpsc::Receiver<HostEvent>,
    told: Arc<Told>,
}

impl HostEvents {
    /// Waits for the next event. `None` once the [`Host`] is gone or cannot listen any more.
    pub fn wait(&mut self) -> Option<HostEvent> {
        let event = self.events.blocking_recv();
        self.noticed(event)
    }

    pub(crate) fn noticed(&self, event: Option<HostEvent>) -> Option<HostEvent> {
        if matches!(event, Some(HostEvent::Connected)) {
            self.told.clients.fetch_add(1, Relaxed);
        }
        event
    }
}

/// A frame, and how many clients the caller knew of when it gave it.
pub(crate) type Given = (u32, Frame);

/// What the caller tells and knows. It holds no sender of events, so they end with the work.
pub(crate) struct Told {
    update: Mutex<UpdateStatus>,
    /// Only the newest of each matters.
    shape: watch::Sender<Option<Cursor>>,
    pub(crate) place: watch::Sender<Option<Cursor>>,
    encode_us: watch::Sender<u32>,
    pub(crate) sound: broadcast::Sender<Packet>,
    /// With how many clients the caller knew of when it gave it.
    pub(crate) clip: broadcast::Sender<(u32, Clip)>,
    pub(crate) clip_taken: Notify,
    /// How many times the caller was told `Connected`.
    pub(crate) clients: AtomicU32,
}

pub(crate) struct Shared {
    key: HostKey,
    version: Version,
    events: mpsc::Sender<HostEvent>,
    slow_down: Mutex<SlowDown>,
    told: Arc<Told>,
    /// Where the connections come from that have not shown the key, and what makes each give up.
    /// The oldest is first.
    waiting: Mutex<Vec<(IpAddr, Arc<Notify>)>>,
    /// Whoever holds it is the one client, and gets the frames.
    seat: Arc<Seat<mpsc::UnboundedReceiver<Given>>>,
    /// The user of the one client, or of the one that is taking over from it.
    name: Mutex<String>,
    /// How many clients there have been, with the one that is connected.
    clients: AtomicU32,
    /// Tells the one client to leave.
    leave: Notify,
}

impl Host {
    /// Listens on this address and port only.
    pub fn listen(address: SocketAddr, key: HostKey) -> Result<(Self, HostEvents), String> {
        Self::listen_as(VERSION, address, key)
    }

    /// Plays a host with another version, for tests.
    #[doc(hidden)]
    pub fn listen_as(
        version: Version,
        address: SocketAddr,
        key: HostKey,
    ) -> Result<(Self, HostEvents), String> {
        // Without the address, because this ends up in the log.
        let port = address.port();
        let cannot = |e| format!("The host cannot listen on port {port}: {e}.");
        let runtime = runtime().map_err(cannot)?;
        let endpoint = {
            let _inside = runtime.enter();
            endpoint(address, Some(server_config()?)).map_err(cannot)?
        };
        Self::start(version, runtime, endpoint, key).map_err(cannot)
    }

    pub(crate) fn start(
        version: Version,
        runtime: Runtime,
        endpoint: Endpoint,
        key: HostKey,
    ) -> io::Result<(Self, HostEvents)> {
        let address = endpoint.local_addr()?;
        let (told, frames, shared, events) = parts(version, key);
        let host = Self {
            told,
            frames,
            address,
            _worker: Worker::start(runtime, |stop| serve(shared, endpoint, stop))?,
        };
        Ok((host, events))
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Give the next frame only after `FrameSent`: nothing else limits how many wait here. The ID
    /// is the caller's own, for `FrameSent`. The client sees one that starts at 0. A frame that is
    /// given before [`HostEvents::wait`] returns `Connected` is never sent to that client.
    pub fn send_frame(&self, frame: Frame) {
        let _ = self.frames.send((self.told.clients.load(Relaxed), frame));
    }

    /// Only for the client that is connected. The next one is not shown what was sent before it, so
    /// send the shape and place again after each `Connected`.
    pub fn send_cursor(&self, cursor: Cursor) {
        match cursor {
            Cursor::Shape(_) => self.told.shape.send_replace(Some(cursor)),
            Cursor::Place(_) => self.told.place.send_replace(Some(cursor)),
        };
    }

    pub fn send_stats(&self, encode_us: u32) {
        self.told.encode_us.send_replace(encode_us);
    }

    /// Never waits. Thrown away if no client is connected, or if the network is too slow for it.
    pub fn send_sound(&self, packet: Packet) {
        // An error means that no client is connected.
        let _ = self.told.sound.send(packet);
    }

    /// Give the next one only after [`HostEvent::ClipSent`]. One that is given before
    /// [`HostEvents::wait`] returns `Connected` is never sent to that client.
    pub fn send_clip(&self, clip: Clip) {
        // An error means that no client is connected.
        let _ = self.told.clip.send((self.told.clients.load(Relaxed), clip));
    }

    /// The caller is done with the last [`HostEvent::Clip`].
    pub fn clip_taken(&self) {
        self.told.clip_taken.notify_one();
    }

    /// What to tell clients with another version.
    pub fn set_update_status(&self, status: UpdateStatus) {
        *lock(&self.told.update) = status;
    }
}

/// Everything but the thread and the socket.
pub(crate) fn parts(
    version: Version,
    key: HostKey,
) -> (
    Arc<Told>,
    mpsc::UnboundedSender<Given>,
    Arc<Shared>,
    HostEvents,
) {
    let (events, receiver) = mpsc::channel(EVENTS);
    let (frames, seat) = mpsc::unbounded_channel();
    let told = Arc::new(Told {
        update: Mutex::default(),
        shape: watch::Sender::new(None),
        place: watch::Sender::new(None),
        encode_us: watch::Sender::new(0),
        sound: broadcast::Sender::new(SOUNDS),
        clip: broadcast::Sender::new(CLIPS),
        clip_taken: Notify::new(),
        clients: AtomicU32::new(0),
    });
    let shared = Arc::new(Shared {
        key,
        version,
        events,
        slow_down: Mutex::default(),
        told: told.clone(),
        waiting: Mutex::default(),
        seat: Arc::new(Seat::new(seat)),
        name: Mutex::new(clean_name("")),
        clients: AtomicU32::new(0),
        leave: Notify::new(),
    });
    let events = HostEvents {
        events: receiver,
        told: told.clone(),
    };
    (told, frames, shared, events)
}

/// The time that QUIC sees, which tests can speed up.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// A panic elsewhere cannot leave any of these half changed.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) async fn serve(shared: Arc<Shared>, endpoint: Endpoint, stop: Arc<Notify>) {
    let mut alive = interval(ALIVE);
    alive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = stop.notified() => break,
            _ = alive.tick() => {
                // If the events are full, whoever reads them is behind and has enough to do.
                let _ = shared.events.try_send(HostEvent::Alive);
            }
            incoming = endpoint.accept() => match incoming {
                Some(incoming) => admit(&shared, incoming),
                // The socket is gone. The events end too, so that the caller can start again.
                None => break,
            },
        }
    }
    endpoint.close(VarInt::from_u32(0), b"");
    let _ = timeout(GOODBYE, endpoint.wait_idle()).await;
}

fn admit(shared: &Arc<Shared>, incoming: Incoming) {
    if !incoming.remote_address_validated() {
        // Costs a round trip, and nothing here is kept for an address that somebody made up.
        let _ = incoming.retry();
        return;
    }
    let from = incoming.remote_address().ip().to_canonical();
    let waiting = Waiting::new(shared.clone(), from);
    tokio::spawn(async move {
        let shared = waiting.shared.clone();
        // If anything goes wrong or takes too long, dropping the connection closes it.
        let checked = tokio::select! {
            () = waiting.give_up.notified() => None,
            checked = timeout(STEP, check_key(&shared, incoming, from)) => checked.ok().flatten(),
        };
        drop(waiting);
        if let Some(checked) = checked
            && let Some((client, ready)) = check_version(&shared, checked).await
            && let Some(seated) = take_seat(&shared, client, ready).await
        {
            seated.run(&shared).await;
        }
    });
}

/// Counts a connection for as long as it has not shown the key.
struct Waiting {
    shared: Arc<Shared>,
    give_up: Arc<Notify>,
}

impl Waiting {
    fn new(shared: Arc<Shared>, from: IpAddr) -> Self {
        let mut waiting = lock(&shared.waiting);
        let mut same = (0..waiting.len()).filter(|index| waiting[*index].0 == from);
        let oldest = match same.clone().count() >= MAX_WAITING_EACH {
            true => same.next(),
            false => (waiting.len() >= MAX_WAITING).then_some(0),
        };
        if let Some(oldest) = oldest {
            waiting.remove(oldest).1.notify_one();
        }
        let give_up = Arc::new(Notify::new());
        waiting.push((from, give_up.clone()));
        drop(waiting);
        Self { shared, give_up }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        lock(&self.shared.waiting).retain(|(_, other)| !Arc::ptr_eq(other, &self.give_up));
    }
}

struct Client {
    connection: Connection,
    send: SendStream,
    receive: RecvStream,
}

async fn check_key(shared: &Shared, incoming: Incoming, from: IpAddr) -> Option<(Client, Proved)> {
    let connection = incoming.accept().ok()?.await.ok()?;
    let (mut send, mut receive) = connection.accept_bi().await.ok()?;
    let proof = read_bytes(&mut receive).await.ok()?;
    let exported = exported(&connection).ok()?;
    let check = check_client(
        &shared.key,
        &exported,
        &proof,
        &mut lock(&shared.slow_down),
        from,
        now(),
    );
    match check {
        HostCheck::Proved { reply, proved } => {
            send.set_priority(2).ok()?;
            write_bytes(&mut send, &reply).await.ok()?;
            let client = Client {
                connection,
                send,
                receive,
            };
            Some((client, proved))
        }
        HostCheck::Refused { reply } => {
            if reply != [RESULT_TRY_LATER] {
                shared.problem(format!("{from} tried to connect with a wrong host key."));
            }
            last_words(&connection, &mut send, &reply).await;
            None
        }
    }
}

async fn check_version(
    shared: &Shared,
    (mut client, proved): (Client, Proved),
) -> Option<(Client, Ready)> {
    let (ours, wait) = proved.send_version(shared.version);
    let exchange = async {
        write_bytes(&mut client.send, &ours).await.ok()?;
        read_bytes(&mut client.receive).await.ok()
    };
    match wait.version(&timeout(STEP, exchange).await.ok()??) {
        Versions::Same(ready) => Some((client, ready)),
        Versions::Different(mismatch) => {
            answer(shared, client, mismatch).await;
            None
        }
    }
}

/// Answers the one thing that a client with another version may ask.
async fn answer(shared: &Shared, mut client: Client, mismatch: Mismatch) {
    let Ok(Ok(request)) = timeout(STEP, read_bytes(&mut client.receive)).await else {
        return;
    };
    let bytes = match mismatch.request(request) {
        Ok(asked) => shared.answer(asked).await,
        Err(bytes) => bytes,
    };
    last_words(&client.connection, &mut client.send, &bytes).await;
}

impl Shared {
    async fn emit(&self, event: HostEvent) {
        // An error means that the host is stopping.
        let _ = self.events.send(event).await;
    }

    async fn sent(&self, id: u32) {
        self.emit(HostEvent::FrameSent { id }).await;
    }

    /// Left out if nobody reads the events, so that strangers cannot fill anything up.
    fn problem(&self, text: String) {
        let _ = self.events.try_send(HostEvent::Problem(text));
    }

    /// Tells the one client to leave until the seat is free, which is after its `Disconnected`.
    /// Others may be waiting for the seat too. Whoever gets it first must hear it as well, so once
    /// is not enough. It can take for ever if nobody reads the events. `taker` is who it is told of.
    async fn free_seat(&self, taker: &str) -> OwnedMutexGuard<mpsc::UnboundedReceiver<Given>> {
        let mut free = pin!(self.seat.clone().lock_owned());
        loop {
            // Each time, because whoever got the seat in between has written its own name.
            *lock(&self.name) = taker.to_owned();
            self.leave.notify_waiters();
            if let Ok(seat) = timeout(TELL_AGAIN, &mut free).await {
                return seat;
            }
        }
    }

    /// Never ends a session, whatever is asked: the host is for several people, and an update can
    /// wait until whoever is connected is done.
    async fn answer(&self, asked: Asked) -> Vec<u8> {
        let request = asked.request();
        let event = match request {
            Request::Status => None,
            Request::Check | Request::TakeOver => Some(HostEvent::Check),
            Request::Retry => Some(HostEvent::Retry),
        };
        if let Some(event) = event {
            // If it takes too long it must not happen later, when nobody expects it any more.
            let in_time = timeout(STEP, self.emit(event)).await.is_ok();
            if !in_time && request == Request::Retry {
                let text = "The host is too busy to try the update again now.";
                return asked.answer(Status::Failed, text);
            }
            // A check that was left out comes by itself, because the keeper checks regularly.
        }
        if self.seat.try_lock().is_err() {
            let text = "Another computer is connected to the host, or was until a few seconds ago. \
                        The host updates by itself once nobody is connected.";
            return asked.answer(Status::InUse, text);
        }
        let status = lock(&self.told.update).clone();
        if let Some(failure) = status.rolled_back
            && failure.version >= asked.theirs()
            && request != Request::Retry
        {
            let text = format!(
                "The host could not update to version {}: {}",
                failure.version, failure.reason
            );
            return asked.answer(Status::Failed, &text);
        }
        // None of this is final: it may be from before the update that this client waits for, and the
        // keeper goes on checking by itself.
        let text = match status.check {
            CheckResult::Unknown => "The host is looking for an update.".into(),
            CheckResult::Installing => "The host is downloading an update.".into(),
            CheckResult::Nothing => {
                "At its last check, the host found nothing new to install.".into()
            }
            CheckResult::Failed(why) => {
                format!("The host's last try to update failed, and it goes on trying. {why}")
            }
        };
        asked.answer(Status::Fine, &text)
    }
}

/// The one client.
struct Seated {
    client: Client,
    frames: OwnedMutexGuard<mpsc::UnboundedReceiver<Given>>,
}

async fn take_seat(shared: &Shared, mut client: Client, _ready: Ready) -> Option<Seated> {
    let opening: Opening = timeout(STEP, read(&mut client.receive)).await.ok()?.ok()?;
    let frames = match opening.take_over {
        true => timeout(STEP, shared.free_seat(&opening.name)).await.ok(),
        false => shared.seat.clone().try_lock_owned().ok(),
    };
    let Some(frames) = frames else {
        let name = lock(&shared.name).clone();
        let bytes = encode(&Welcome::InUse { name }).ok()?;
        last_words(&client.connection, &mut client.send, &bytes).await;
        return None;
    };
    *lock(&shared.name) = opening.name;
    Some(Seated { client, frames })
}

impl Seated {
    async fn run(self, shared: &Shared) {
        let Self {
            mut client,
            mut frames,
        } = self;
        let _timers = PreciseTimers::start();
        let mut leave = pin!(shared.leave.notified());
        leave.as_mut().enable();
        // Before `Connected`, or what the caller sends right after it would be missed. What is known
        // already was meant for an earlier client, and is not shown to this one.
        let news = News {
            shape: shared.told.shape.subscribe(),
            place: shared.told.place.subscribe(),
            encode_us: shared.told.encode_us.subscribe(),
            sound: shared.told.sound.subscribe(),
            clip: shared.told.clip.subscribe(),
        };
        // Every connection has one, because `server_config` says so.
        let Some(rate) = rate::Shared::of(&client.connection) else {
            return;
        };
        // Dropping a stream ends it for the client too, which must not happen before it was told why.
        let mut streams = Streams::default();
        let session = Session {
            shared,
            connection: &client.connection,
            limit: Mutex::default(),
            rate,
            number: shared.clients.fetch_add(1, Relaxed) + 1,
            sent: AtomicU32::new(0),
        };
        shared.emit(HostEvent::Connected).await;
        let problem = {
            let control = (&mut client.send, &mut client.receive);
            let work = session.run(control, &mut streams, &mut frames, news);
            tokio::select! {
                // The client must get its `Welcome` first, even if it has to leave at once.
                biased;
                Err(problem) = work => Some(problem),
                () = leave => None,
            }
        };
        let Some(problem) = problem else {
            let why = "Another computer took over.".into();
            // Before the seat is free, or the next one could have written over it.
            let name = lock(&shared.name).clone();
            shared.emit(HostEvent::Disconnected { why }).await;
            // The next client need not wait for this one, which may be gone.
            drop(frames);
            if let Ok(bytes) = encode(&HostControl::TakenOver { name }) {
                last_words(&client.connection, &mut client.send, &bytes).await;
            }
            return;
        };
        let why = close(&client.connection, problem);
        shared.emit(HostEvent::Disconnected { why }).await;
    }
}

/// What the caller tells from now on.
struct News {
    shape: watch::Receiver<Option<Cursor>>,
    place: watch::Receiver<Option<Cursor>>,
    encode_us: watch::Receiver<u32>,
    sound: broadcast::Receiver<Packet>,
    clip: broadcast::Receiver<(u32, Clip)>,
}

/// Those that are there for the whole session, next to the control stream.
#[derive(Default)]
struct Streams {
    cursor: Option<SendStream>,
    clip_out: Option<SendStream>,
    input: Option<RecvStream>,
    clip_in: Option<RecvStream>,
}

struct Session<'a> {
    shared: &'a Shared,
    connection: &'a Connection,
    limit: Mutex<KeyframeLimit>,
    rate: rate::Shared,
    /// Which client this is, from 1.
    number: u32,
    /// How many frames were sent, which is also the ID of the next one.
    sent: AtomicU32,
}

/// Goes on until something breaks, so only the error matters.
type Broken = Result<Infallible, String>;

impl Session<'_> {
    async fn run(
        &self,
        (send, receive): (&mut SendStream, &mut RecvStream),
        streams: &mut Streams,
        frames: &mut mpsc::UnboundedReceiver<Given>,
        news: News,
    ) -> Broken {
        // Input and what was copied.
        allow_streams(self.connection, 2);
        write(send, &Welcome::Started).await?;
        let Streams {
            cursor,
            clip_out,
            input,
            clip_in,
        } = streams;
        let cursor = cursor.insert(self.connection.open_uni().await.map_err(ended)?);
        cursor.set_priority(1).map_err(cut)?;
        // Before the first picture, so that it is always the second one.
        let clip_out = clip_out.insert(self.connection.open_uni().await.map_err(ended)?);
        clip_out.set_priority(clipboard::PRIORITY).map_err(cut)?;
        let (tell, target) = watch::channel(0);
        tokio::try_join!(
            self.control_in(receive),
            self.streams_in(input, clip_in),
            self.control_out(send, news.encode_us, target),
            self.follow_rate(tell),
            self.cursor_out(cursor, news.shape, news.place),
            self.video_out(frames),
            self.sound_out(news.sound),
            self.clip_out(clip_out, news.clip),
        )
        .map(|(never, ..)| never)
    }

    async fn control_in(&self, receive: &mut RecvStream) -> Broken {
        loop {
            match read(receive).await? {
                ClientControl::Settings { bitrate_kbps } => {
                    self.rate.lock().set_limit(bitrate_kbps);
                }
                ClientControl::KeyframeRequest if lock(&self.limit).allows(now()) => {
                    self.shared.emit(HostEvent::KeyframeRequest).await;
                }
                ClientControl::KeyframeRequest => {}
                ClientControl::LockHost => self.shared.emit(HostEvent::LockHost).await,
            }
        }
    }

    async fn streams_in(
        &self,
        input: &mut Option<RecvStream>,
        clip: &mut Option<RecvStream>,
    ) -> Broken {
        let input = input.insert(self.connection.accept_uni().await.map_err(ended)?);
        tokio::try_join!(self.input_in(input), self.clip_in(clip)).map(|(never, _)| never)
    }

    async fn input_in(&self, stream: &mut RecvStream) -> Broken {
        loop {
            let input = read(stream).await?;
            self.shared.emit(HostEvent::Input(input)).await;
        }
    }

    async fn clip_in(&self, stream: &mut Option<RecvStream>) -> Broken {
        let stream = stream.insert(self.connection.accept_uni().await.map_err(ended)?);
        loop {
            let clip = read(stream).await?;
            let taken = &self.shared.told.clip_taken;
            // This was for the last one of an earlier client.
            let _ = timeout(Duration::ZERO, taken.notified()).await;
            self.shared.emit(HostEvent::Clip(clip)).await;
            taken.notified().await;
        }
    }

    async fn clip_out(
        &self,
        stream: &mut SendStream,
        mut clips: broadcast::Receiver<(u32, Clip)>,
    ) -> Broken {
        loop {
            match clips.recv().await {
                Ok((client, clip)) if client == self.number => {
                    let has_room = |bytes| self.rate.lock().has_room(now(), bytes);
                    clipboard::send(stream, &clip, has_room).await?;
                    self.shared.emit(HostEvent::ClipSent).await;
                }
                // Left over from an earlier client.
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return Err("The host is stopping.".into()),
            }
        }
    }

    async fn control_out(
        &self,
        send: &mut SendStream,
        mut encode_us: watch::Receiver<u32>,
        mut target: watch::Receiver<u32>,
    ) -> Broken {
        let mut heartbeat = interval(HEARTBEAT);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut stats = interval(STATS_EVERY);
        stats.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Only what this client was told of, not what was known before it.
        let mut encoding = None;
        let mut before = self.connection.stats().path;
        // What happened since the message before, however long ago that was.
        let mut report = |encode_us| {
            let path = self.connection.stats().path;
            let since = |now: u64, then: u64| {
                let count = u32::try_from(now.saturating_sub(then)).unwrap_or(u32::MAX);
                count.min(MAX_STAT_PACKETS)
            };
            let message = HostControl::Stats {
                encode_us,
                sent: since(path.sent_packets, before.sent_packets),
                lost: since(path.lost_packets, before.lost_packets),
            };
            before = path;
            message
        };
        loop {
            let message = tokio::select! {
                Ok(()) = target.changed() => HostControl::Target {
                    kbps: *target.borrow_and_update(),
                },
                _ = heartbeat.tick() => HostControl::Heartbeat {
                    last_frame: self.sent.load(Relaxed).checked_sub(1),
                },
                Ok(()) = encode_us.changed() => {
                    encoding = Some(*encode_us.borrow_and_update());
                    report(encoding)
                }
                _ = stats.tick() => report(encoding),
            };
            write(send, &message).await?;
        }
    }

    /// Tells the caller and the client when the network carries more or less than before.
    async fn follow_rate(&self, tell: watch::Sender<u32>) -> Broken {
        let mut look = interval(LOOK_AT_RATE);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            look.tick().await;
            let kbps = {
                let mut rate = self.rate.lock();
                rate.tick(now());
                rate.target_kbps()
            };
            // Small steps are not worth a message, but the limit is always reached.
            let told = *tell.borrow();
            if kbps.abs_diff(told) > told / 20 || (kbps != told && self.rate.lock().is_enough()) {
                tell.send_replace(kbps);
                self.shared.emit(HostEvent::Bitrate { kbps }).await;
            }
        }
    }

    async fn cursor_out(
        &self,
        stream: &mut SendStream,
        mut shape: watch::Receiver<Option<Cursor>>,
        mut place: watch::Receiver<Option<Cursor>>,
    ) -> Broken {
        loop {
            let cursor = tokio::select! {
                biased;
                _ = shape.changed() => shape.borrow_and_update().clone(),
                _ = place.changed() => place.borrow_and_update().clone(),
            };
            if let Some(cursor) = cursor {
                write(stream, &cursor).await?;
            }
        }
    }

    async fn sound_out(&self, mut sound: broadcast::Receiver<Packet>) -> Broken {
        loop {
            let packet = match sound.recv().await {
                Ok(packet) => packet,
                // The oldest were thrown away.
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return Err("The host is stopping.".into()),
            };
            let bytes = packet.to_bytes();
            if packet.data.is_some() {
                // First, so that the video makes room before the sound needs it.
                self.rate.lock().sound_sent(now(), bytes.len());
            }
            // There is no other error: every path takes packets this small, and so does the client.
            if let Err(SendDatagramError::ConnectionLost(error)) =
                self.connection.send_datagram(bytes.into())
            {
                return Err(ended(error));
            }
        }
    }

    async fn video_out(&self, frames: &mut mpsc::UnboundedReceiver<Given>) -> Broken {
        // Each task ends when the client has all of one frame.
        let mut arrivals = JoinSet::new();
        loop {
            let (client, frame) = tokio::select! {
                frame = frames.recv() => frame.ok_or("The host is stopping.")?,
                Some(Ok(id)) = arrivals.join_next() => {
                    self.rate.lock().frame_arrived(id);
                    continue;
                }
            };
            let id = self.sent.load(Relaxed);
            // Left over from an earlier client. One without a keyframe first is useless too.
            if client != self.number || (id == 0 && !frame.info.keyframe) {
                self.shared.sent(frame.info.id).await;
                continue;
            }
            let start = now();
            if frame.info.keyframe {
                lock(&self.limit).sent(start);
            }
            self.rate.lock().frame_sent(id, frame.data.len(), start);
            self.sent.store(id.wrapping_add(1), Relaxed);
            let callers_id = frame.info.id;
            let arrived = self.send_frame(id, frame).await?;
            arrivals.spawn(async move {
                arrived.await;
                id
            });

            loop {
                while let Some(Ok(id)) = arrivals.try_join_next() {
                    self.rate.lock().frame_arrived(id);
                }
                if !self.rate.lock().should_skip(now()) {
                    break;
                }
                tokio::select! {
                    Some(Ok(id)) = arrivals.join_next() => self.rate.lock().frame_arrived(id),
                    () = sleep(SKIP) => {}
                }
            }
            self.shared.sent(callers_id).await;
        }
    }

    /// The result ends when the frame has arrived.
    async fn send_frame(
        &self,
        id: u32,
        frame: Frame,
    ) -> Result<impl Future<Output = ()> + Send + 'static, String> {
        let mut stream = self.connection.open_uni().await.map_err(ended)?;
        // The oldest first, because the later ones need it.
        stream
            .set_priority((id as i32).wrapping_neg())
            .map_err(cut)?;
        let header = FrameInfo { id, ..frame.info }.to_bytes();
        write_bytes(&mut stream, &header).await?;
        stream.write_chunk(frame.data.into()).await.map_err(cut)?;
        stream.finish().map_err(cut)?;
        let stopped = stream.stopped();
        Ok(async move {
            let _ = stopped.await;
        })
    }
}
