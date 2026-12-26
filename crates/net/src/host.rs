//! The host's side: lets in whoever knows the key, one at a time.

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use quinn::{Connection, Endpoint, Incoming, RecvStream, SendStream, VarInt};
use tokio::sync::{Mutex as Seat, Notify, OwnedMutexGuard, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};
use wr_connect_protocol::framing::encode;
use wr_connect_protocol::handshake::{
    Asked, HostCheck, HostKey, Mismatch, Proved, RESULT_TRY_LATER, Ready, Request, SlowDown,
    Status, Versions, check_client,
};
use wr_connect_protocol::messages::{ClientControl, Cursor, HostControl, Input, Opening, Welcome};
use wr_connect_protocol::video::{Frame, FrameInfo, KeyframeLimit, Pace};
use wr_connect_update::state::Failure;
use wr_connect_update::{VERSION, Version};

use crate::tls::{allow_streams, endpoint, exported, server_config};
use crate::wire::{STEP, close, cut, last_words, read, read_bytes, write, write_bytes};
use crate::worker::{Worker, runtime};

/// The most connections that have not passed the checks yet, in total and from one address, so
/// that one computer cannot keep the others out.
pub const MAX_WAITING: usize = 16;
pub const MAX_WAITING_EACH: usize = 4;
/// It starts QUIC again soon after the network was gone, and shows that a still screen is alive.
const HEARTBEAT: Duration = Duration::from_millis(100);
const ALIVE: Duration = Duration::from_secs(1);
/// How long the goodbye may take when the host stops.
const GOODBYE: Duration = Duration::from_millis(300);
/// How many events may wait. When they are full, the network waits too.
const EVENTS: usize = 256;

/// What happened. No `Debug`, because it can hold keystrokes.
pub enum HostEvent {
    /// A client passed both checks and is the only one connected. Give it a keyframe first.
    Connected,
    /// Why is for the log.
    Disconnected {
        why: String,
    },
    Input(Input),
    /// Keyframe requests that come too often are left out.
    Control(ClientControl),
    /// There is room for the next frame. Every frame gets one, also if it was thrown away, unless
    /// `Disconnected` comes first.
    FrameSent {
        id: u32,
    },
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
    shared: Arc<Shared>,
    frames: mpsc::UnboundedSender<Frame>,
    address: SocketAddr,
    _worker: Worker,
}

pub struct HostEvents(mpsc::Receiver<HostEvent>);

impl HostEvents {
    /// Waits for the next event. `None` once the [`Host`] is gone.
    pub fn wait(&mut self) -> Option<HostEvent> {
        self.0.blocking_recv()
    }
}

struct Shared {
    key: HostKey,
    version: Version,
    events: mpsc::Sender<HostEvent>,
    slow_down: Mutex<SlowDown>,
    rolled_back: Mutex<Option<Failure>>,
    /// Where the connections come from that have not passed the checks.
    waiting: Mutex<Vec<IpAddr>>,
    /// Whoever holds it is the one client, and gets the frames.
    seat: Arc<Seat<mpsc::UnboundedReceiver<Frame>>>,
    /// Tells the one client to leave.
    leave: Notify,
    /// Only the newest of each matters.
    shape: watch::Sender<Option<Cursor>>,
    place: watch::Sender<Option<Cursor>>,
    encode_us: watch::Sender<u32>,
}

impl Host {
    /// Listens on this address and port only.
    pub fn listen(address: SocketAddr, key: HostKey) -> Result<(Self, HostEvents), String> {
        Self::listen_as(VERSION, address, key)
    }

    pub(crate) fn listen_as(
        version: Version,
        address: SocketAddr,
        key: HostKey,
    ) -> Result<(Self, HostEvents), String> {
        let cannot = |e| format!("The host cannot listen on {address}: {e}.");
        let runtime = runtime().map_err(cannot)?;
        let endpoint = {
            let _inside = runtime.enter();
            endpoint(address, Some(server_config()?)).map_err(cannot)?
        };
        let address = endpoint.local_addr().map_err(cannot)?;
        let (events, receiver) = mpsc::channel(EVENTS);
        let (frames, seat) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            key,
            version,
            events,
            slow_down: Mutex::default(),
            rolled_back: Mutex::default(),
            waiting: Mutex::default(),
            seat: Arc::new(Seat::new(seat)),
            leave: Notify::new(),
            shape: watch::Sender::new(None),
            place: watch::Sender::new(None),
            encode_us: watch::Sender::new(0),
        });
        let worker = Worker::start(runtime, |stop| serve(shared.clone(), endpoint, stop));
        let host = Self {
            shared,
            frames,
            address,
            _worker: worker.map_err(cannot)?,
        };
        Ok((host, HostEvents(receiver)))
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Give the next frame only after `FrameSent`: nothing else limits how many wait here. The ID
    /// is the caller's own, for `FrameSent`. The client sees one that starts at 0.
    pub fn send_frame(&self, frame: Frame) {
        let _ = self.frames.send(frame);
    }

    pub fn send_cursor(&self, cursor: Cursor) {
        match cursor {
            Cursor::Shape(_) => self.shared.shape.send_replace(Some(cursor)),
            Cursor::Place(_) => self.shared.place.send_replace(Some(cursor)),
        };
    }

    pub fn send_stats(&self, encode_us: u32) {
        self.shared.encode_us.send_replace(encode_us);
    }

    /// The version that was rolled back, if any, to tell clients about.
    pub fn set_update_status(&self, rolled_back: Option<Failure>) {
        *lock(&self.shared.rolled_back) = rolled_back;
    }
}

/// A panic elsewhere cannot leave any of these half changed.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn serve(shared: Arc<Shared>, endpoint: Endpoint, stop: Arc<Notify>) {
    let mut alive = interval(ALIVE);
    alive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = stop.notified() => break,
            _ = alive.tick() => {
                // If the events are full, whoever reads them is behind and has enough to do.
                let _ = shared.events.try_send(HostEvent::Alive);
            }
            Some(incoming) = endpoint.accept() => admit(&shared, incoming),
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
    let Some(waiting) = Waiting::new(shared.clone(), from) else {
        incoming.refuse();
        return;
    };
    tokio::spawn(async move {
        let shared = waiting.shared.clone();
        // If anything goes wrong or takes too long, dropping the connection closes it.
        if let Ok(Some(checked)) = timeout(STEP, check_key(&shared, incoming, from)).await
            && let Some((client, ready)) = check_version(&shared, checked).await
            && let Some(seated) = take_seat(&shared, client, ready).await
        {
            drop(waiting);
            seated.run(&shared).await;
        }
    });
}

/// Counts a connection for as long as it has not passed the checks.
struct Waiting {
    shared: Arc<Shared>,
    from: IpAddr,
}

impl Waiting {
    fn new(shared: Arc<Shared>, from: IpAddr) -> Option<Self> {
        let mut waiting = lock(&shared.waiting);
        let same = waiting.iter().filter(|other| **other == from).count();
        if waiting.len() >= MAX_WAITING || same >= MAX_WAITING_EACH {
            return None;
        }
        waiting.push(from);
        drop(waiting);
        Some(Self { shared, from })
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut waiting = lock(&self.shared.waiting);
        if let Some(index) = waiting.iter().position(|other| *other == self.from) {
            waiting.swap_remove(index);
        }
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
        Instant::now(),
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

    async fn sent(&self, frame: &Frame) {
        self.emit(HostEvent::FrameSent { id: frame.info.id }).await;
    }

    /// Left out if nobody reads the events, so that strangers cannot fill anything up.
    fn problem(&self, text: String) {
        let _ = self.events.try_send(HostEvent::Problem(text));
    }

    async fn answer(&self, asked: Asked) -> Vec<u8> {
        if asked.request() == Request::TakeOver {
            self.leave.notify_waiters();
            // Free once `Disconnected` has been sent.
            drop(self.seat.lock().await);
        }
        match asked.request() {
            Request::Status => {}
            Request::Check | Request::TakeOver => self.emit(HostEvent::Check).await,
            Request::Retry => self.emit(HostEvent::Retry).await,
        }
        if self.seat.try_lock().is_err() {
            let text = "Another computer is connected, so the host cannot update yet.";
            return asked.answer(Status::InUse, text);
        }
        let failure = lock(&self.rolled_back).clone();
        match failure {
            Some(failure)
                if failure.version >= asked.theirs() && asked.request() != Request::Retry =>
            {
                let text = format!(
                    "The host could not update to version {}: {}",
                    failure.version, failure.reason
                );
                asked.answer(Status::Failed, &text)
            }
            _ => asked.answer(Status::Fine, "The host is updating. Try again in a minute."),
        }
    }
}

/// The one client.
struct Seated {
    client: Client,
    frames: OwnedMutexGuard<mpsc::UnboundedReceiver<Frame>>,
}

async fn take_seat(shared: &Shared, mut client: Client, _ready: Ready) -> Option<Seated> {
    let opening: Opening = timeout(STEP, read(&mut client.receive)).await.ok()?.ok()?;
    let seat = shared.seat.clone();
    let frames = match seat.clone().try_lock_owned() {
        Ok(frames) => frames,
        Err(_) if opening.take_over => {
            shared.leave.notify_waiters();
            timeout(STEP, seat.lock_owned()).await.ok()?
        }
        Err(_) => {
            let bytes = encode(&Welcome::InUse).ok()?;
            last_words(&client.connection, &mut client.send, &bytes).await;
            return None;
        }
    };
    Some(Seated { client, frames })
}

impl Seated {
    async fn run(self, shared: &Shared) {
        let Self {
            mut client,
            mut frames,
        } = self;
        let mut leave = pin!(shared.leave.notified());
        leave.as_mut().enable();
        // Meant for an earlier client.
        while let Ok(frame) = frames.try_recv() {
            shared.sent(&frame).await;
        }
        // Dropping a stream ends it for the client too, which must not happen before it was told why.
        let (mut cursor, mut input) = (None, None);
        let session = Session {
            shared,
            connection: &client.connection,
            limit: Mutex::default(),
            sent: AtomicU32::new(0),
        };
        shared.emit(HostEvent::Connected).await;
        let problem = tokio::select! {
                   biased;
                   () = leave => None,
                   Err(problem) = session.run(
        &mut client.send, &mut client.receive, &mut cursor, &mut input, &mut frames) => {
                       Some(problem)
                   }
               };
        let Some(problem) = problem else {
            let why = "Another computer took over.".into();
            shared.emit(HostEvent::Disconnected { why }).await;
            // The next client need not wait for this one, which may be gone.
            drop(frames);
            if let Ok(bytes) = encode(&HostControl::TakenOver) {
                last_words(&client.connection, &mut client.send, &bytes).await;
            }
            return;
        };
        let why = close(&client.connection, problem);
        shared.emit(HostEvent::Disconnected { why }).await;
    }
}

struct Session<'a> {
    shared: &'a Shared,
    connection: &'a Connection,
    limit: Mutex<KeyframeLimit>,
    /// How many frames were sent, which is also the ID of the next one.
    sent: AtomicU32,
}

/// Goes on until something breaks, so only the error matters.
type Broken = Result<Infallible, String>;

impl Session<'_> {
    async fn run(
        &self,
        send: &mut SendStream,
        receive: &mut RecvStream,
        cursor: &mut Option<SendStream>,
        input: &mut Option<RecvStream>,
        frames: &mut mpsc::UnboundedReceiver<Frame>,
    ) -> Broken {
        // The cursor that is known now belongs to an earlier client. The new one is on its way.
        let shape = self.shared.shape.subscribe();
        let place = self.shared.place.subscribe();
        allow_streams(self.connection, 1);
        write(send, &Welcome::Started).await?;
        let cursor = cursor.insert(self.connection.open_uni().await.map_err(cut)?);
        cursor.set_priority(1).map_err(cut)?;
        tokio::try_join!(
            self.control_in(receive),
            self.input_in(input),
            self.control_out(send),
            self.cursor_out(cursor, shape, place),
            self.video_out(frames),
        )
        .map(|(never, ..)| never)
    }

    async fn control_in(&self, receive: &mut RecvStream) -> Broken {
        loop {
            let control = read(receive).await?;
            if control == ClientControl::KeyframeRequest
                && !lock(&self.limit).allows(Instant::now())
            {
                continue;
            }
            self.shared.emit(HostEvent::Control(control)).await;
        }
    }

    async fn input_in(&self, stream: &mut Option<RecvStream>) -> Broken {
        let stream = stream.insert(self.connection.accept_uni().await.map_err(cut)?);
        loop {
            let input = read(stream).await?;
            self.shared.emit(HostEvent::Input(input)).await;
        }
    }

    async fn control_out(&self, send: &mut SendStream) -> Broken {
        let mut encode_us = self.shared.encode_us.subscribe();
        let mut heartbeat = interval(HEARTBEAT);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let message = tokio::select! {
                _ = heartbeat.tick() => HostControl::Heartbeat {
                    last_frame: self.sent.load(Relaxed).checked_sub(1),
                },
                _ = encode_us.changed() => HostControl::Stats {
                    encode_us: *encode_us.borrow_and_update(),
                },
            };
            write(send, &message).await?;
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

    async fn video_out(&self, frames: &mut mpsc::UnboundedReceiver<Frame>) -> Broken {
        let mut pace = Pace::new(Instant::now(), self.connection.rtt());
        // Each task ends when the client has all of one frame.
        let mut arrivals = JoinSet::new();
        loop {
            let frame = tokio::select! {
                frame = frames.recv() => frame.ok_or("The host is stopping.")?,
                Some(Ok(id)) = arrivals.join_next() => {
                    pace.acked(id);
                    continue;
                }
            };
            let id = self.sent.load(Relaxed);
            // It would be left over from an earlier client, and useless to this one.
            if id == 0 && !frame.info.keyframe {
                self.shared.sent(&frame).await;
                continue;
            }
            let now = Instant::now();
            if frame.info.keyframe {
                lock(&self.limit).sent(now);
            }
            pace.sent(id, now);
            self.sent.store(id.wrapping_add(1), Relaxed);
            let callers_id = frame.info.id;
            let arrived = self.send_frame(id, frame).await?;
            arrivals.spawn(async move {
                arrived.await;
                id
            });

            loop {
                while let Some(Ok(id)) = arrivals.try_join_next() {
                    pace.acked(id);
                }
                if !pace.should_skip(Instant::now(), self.connection.rtt()) {
                    break;
                }
                tokio::select! {
                    Some(Ok(id)) = arrivals.join_next() => pace.acked(id),
                    () = sleep(HEARTBEAT) => {}
                }
            }
            self.shared
                .emit(HostEvent::FrameSent { id: callers_id })
                .await;
        }
    }

    /// The result ends when the frame has arrived.
    async fn send_frame(
        &self,
        id: u32,
        frame: Frame,
    ) -> Result<impl Future<Output = ()> + Send + 'static, String> {
        let mut stream = self.connection.open_uni().await.map_err(cut)?;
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
