//! What main decides: when to start and end the other roles, what goes between them, and what to
//! tell the keeper. Events in, actions out: no processes, pipes or clocks.
//!
//! The caller does the actions in order, and calls [`MainLoop::handle`] for every event and with a
//! [`Event::Tick`] at least every [`TICK_EVERY`], all on one thread. Then a hang in it shows to the
//! keeper as silence.
//!
//! Video moves one frame at a time. The agent may capture only when it has permission, a `SendNext`
//! with a new ID. The frame with that ID uses it up, and main gives the next one once the network
//! process says that the frame has left. So nothing queues up, and what is left over from an
//! earlier client or process has an old ID and is ignored.
//!
//! Sound comes from the user helper as it is played, and goes on at once. Whoever does the actions
//! throws it away when the network process is slow, so it does not queue up either.
//!
//! What is copied goes between the user helper and the network process in small pieces, in both
//! directions one at a time. Those from the helper need permission like video, and the client's
//! network process sends the next one when main says that the last one was taken.
//!
//! No failure of another role ends main, because the keeper would take that for a bad release.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use wr_connect_net::START_KBPS;
use wr_connect_protocol::sound::{FULL_KBPS, Packet, kbps_beside};
use wr_connect_update::contract::{ALIVE_EVERY, ToKeeper};
use wr_connect_update::state::Failure;
use wr_connect_update::status::{CheckResult, UpdateStatus};

use crate::link::messages::{
    AgentToMain, Frame, HelperToMain, MainToAgent, MainToHelper, MainToNetwork, NetworkToMain,
};

pub const TICK_EVERY: Duration = Duration::from_millis(250);
/// A role that has started and sends no `Alive` for this long has hung.
pub const SILENT_FOR: Duration = Duration::from_secs(5);
/// How long a role has until its first `Alive`. Just after the PC starts, everything is slow.
pub const START_WITHIN: Duration = Duration::from_secs(15);
/// How long a role has to exit after `Stop`. Less than the keeper gives main.
pub const LEAVE_WITHIN: Duration = Duration::from_secs(2);
/// The wait before a failed role is started again. It doubles each time, up to the longest.
pub const FIRST_WAIT: Duration = Duration::from_millis(250);
pub const LONGEST_WAIT: Duration = Duration::from_secs(5);
/// A role that ran this long before it failed gets the first wait again.
pub const STEADY_AFTER: Duration = Duration::from_secs(10);
/// Longer than this without any event means that main itself, or the whole PC, was paused.
const PAUSED: Duration = Duration::from_secs(2);
/// How often the log says how the video is doing.
pub const COUNT_EVERY: Duration = Duration::from_secs(60);
/// A role that says the same thing again is not logged before this has passed.
pub const SAY_AGAIN_AFTER: Duration = Duration::from_secs(600);
/// The keeper hears the same request of a client again only after this. Until then it has just begun
/// to check, or keeps the first request for later, so nothing is lost.
pub const CHECK_AGAIN_AFTER: Duration = Duration::from_secs(10);
/// The same for a version that was rolled back. Trying it restarts the host several times, so a
/// request that comes too soon is only one to check.
pub const RETRY_AGAIN_AFTER: Duration = Duration::from_secs(60);
/// The keeper does not log a result that is the same as the one before. So this long after a request
/// without a new line in its log, the last line is the result. It needs a second or two for a check,
/// and what it downloads can be seen meanwhile.
pub const CHECKED_AFTER: Duration = Duration::from_secs(10);
/// The most packets of sound in a second. There are 100, and what a short pause held up. The helper
/// belongs to the user, so another program could make it send more, which the video would pay for.
pub const MOST_SOUND: u32 = 150;
/// The most different things in that time that roles can put in the log.
const MOST_SAID: usize = 50;
/// The same for the user helper alone. It runs as an ordinary user, so another program could make it
/// say anything, which must not leave no room for the others, such as for a wrong host key.
pub const MOST_HELPER_SAID: usize = 5;

/// What the keeper's files say.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KeeperNews {
    /// The version that it gave up on, if any.
    pub rolled_back: Option<Failure>,
    /// It is downloading a new version, or checks one.
    pub installing: bool,
    /// The last result in its log, with the whole line, which has the time in it.
    pub last_check: Option<(String, CheckResult)>,
}

/// Something that happened. `run` is the number that came with the start of that process.
pub enum Event {
    Tick,
    /// The session on the monitor, or `None` while there is none.
    Console(Option<u32>),
    /// The session on the monitor, or `None` while nobody is signed in there.
    User(Option<u32>),
    /// Where to listen, or `None` while Tailscale has no address.
    Address(Option<SocketAddr>),
    Keeper(KeeperNews),
    Network {
        run: u32,
        message: NetworkToMain,
    },
    Agent {
        run: u32,
        message: AgentToMain,
    },
    Helper {
        run: u32,
        message: HelperToMain,
    },
    /// The process ended or could not be started, or its pipe closed or carried something invalid.
    /// `why` is for the log.
    Ended {
        run: u32,
        why: String,
    },
    /// Windows ended the process, as it does at sign-out or shutdown.
    SignedOut {
        run: u32,
    },
    /// The keeper said `STOP` or is gone.
    Stop,
}

/// Something to do. Messages are for the newest process of that role. If one cannot be sent, its
/// `Ended` event follows, so ignore the error.
pub enum Action {
    Keeper(ToKeeper),
    /// Start the network process and send it `Start`, for which only the caller has the key.
    StartNetwork {
        run: u32,
        address: SocketAddr,
    },
    StartAgent {
        run: u32,
        session: u32,
    },
    /// Start the user helper with the rights of the user of this session.
    StartHelper {
        run: u32,
        session: u32,
    },
    ToNetwork(MainToNetwork),
    ToAgent(MainToAgent),
    ToHelper(MainToHelper),
    /// Close its pipes and make sure that the process is gone, if it is not already.
    Kill {
        run: u32,
    },
    Log(String),
    /// Everything is released. End this program.
    Exit,
}

pub struct MainLoop {
    network: Role<SocketAddr>,
    agent: Role<u32>,
    helper: Role<u32>,
    /// The session on the monitor when somebody was last seen signed in there.
    user: Option<u32>,
    session: Option<Session>,
    keeper: KeeperNews,
    /// When the keeper last could begin with a check that a client asked for, and the last line about
    /// a check in its log then.
    check: Option<(Instant, Option<String>)>,
    /// What the network process knows about the update.
    update_status: UpdateStatus,
    /// The number of the newest process.
    last_run: u32,
    /// The newest frame ID.
    last_frame: u32,
    /// The same for what is copied.
    last_clip: u32,
    /// When the keeper last heard from us. `None` before `READY`.
    told: Option<Instant>,
    last_event: Instant,
    /// What roles said not long ago, and when.
    said: Vec<(String, Instant)>,
    /// The same for the problems of the user helper.
    helper_said: Vec<(String, Instant)>,
    /// What clients asked of the keeper not long ago, and when.
    asked: Vec<(ToKeeper, Instant)>,
    stopping: bool,
    exited: bool,
    actions: Vec<Action>,
}

/// From `Connected` to `Disconnected`, or to the end of the network process.
struct Session {
    bitrate_kbps: u32,
    sound_kbps: u32,
    /// The packets of sound since then, for less than a second.
    sound: (Instant, u32),
    permit: Permit,
    clip_permit: Permit,
    /// The helper has not taken the last piece from the client yet.
    clip_arriving: bool,
    counts: Counts,
}

/// The video since `since`.
struct Counts {
    since: Instant,
    frames: u32,
    bytes: u64,
    /// The newest average from the agent.
    encode_us: u32,
}

impl Counts {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            frames: 0,
            bytes: 0,
            encode_us: 0,
        }
    }

    fn line(&self, now: Instant) -> String {
        let ms = now.saturating_duration_since(self.since).as_millis().max(1);
        format!(
            "Video in the last {} s: {} frames, {} kbps, {:.1} ms to encode one.",
            ms / 1000,
            self.frames,
            u128::from(self.bytes) * 8 / ms,
            f64::from(self.encode_us) / 1000.0
        )
    }
}

/// Who has the one permission to send a frame, or a piece of what was copied, and for which ID.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Permit {
    /// Nobody, because the process that would get it is not there.
    Free,
    /// The agent or the user helper.
    Given(u32),
    /// The network process is still sending what came for it.
    Network(u32),
}

impl MainLoop {
    pub fn new(now: Instant) -> Self {
        Self {
            network: Role::new("network process", now),
            agent: Role::new("session agent", now),
            helper: Role::new("user helper", now),
            user: None,
            session: None,
            keeper: KeeperNews::default(),
            check: None,
            update_status: UpdateStatus::default(),
            last_run: 0,
            last_frame: 0,
            last_clip: 0,
            told: None,
            last_event: now,
            said: Vec::new(),
            helper_said: Vec::new(),
            asked: Vec::new(),
            stopping: false,
            exited: false,
            actions: Vec::new(),
        }
    }

    pub fn handle(&mut self, event: Event, now: Instant) -> Vec<Action> {
        if self.exited {
            return Vec::new();
        }
        if now.saturating_duration_since(self.last_event) > PAUSED {
            // The others were paused too, or their messages are still waiting to be read.
            self.network.excuse(now);
            self.agent.excuse(now);
            self.helper.excuse(now);
        }
        self.last_event = now;
        match event {
            Event::Tick => {}
            Event::Console(session) => self.agent.wanted = session,
            Event::User(session) => self.user = session,
            Event::Address(address) => {
                if self.network.wanted != address {
                    // Without the address itself, which is private.
                    self.log(match address {
                        Some(address) => format!("Listening on port {}.", address.port()),
                        None => "There is nothing to listen on for now.".into(),
                    });
                }
                self.network.wanted = address;
            }
            Event::Keeper(news) => self.keeper = news,
            Event::Network { run, message } => {
                if self.network.running() == Some(run) {
                    self.heard_network(message, now);
                }
            }
            Event::Agent { run, message } => {
                if self.agent.running() == Some(run) {
                    self.heard_agent(message, now);
                }
            }
            Event::Helper { run, message } => {
                if self.helper.running() == Some(run) {
                    self.heard_helper(message, now);
                }
            }
            Event::Ended { run, why } => self.ended(run, &why, now),
            // No failure of the helper. Whether to start one again is up to the next answer about
            // who is signed in.
            Event::SignedOut { run } if self.helper.running() == Some(run) => {
                self.helper.signed_out(run, now, &mut self.actions);
                self.helper_gone();
                self.user = None;
            }
            Event::SignedOut { run } => {
                let why = "Windows ended it, as it does at sign-out or shutdown.";
                self.ended(run, why, now);
            }
            Event::Stop => self.stopping = true,
        }
        self.advance(now);
        std::mem::take(&mut self.actions)
    }

    fn ended(&mut self, run: u32, why: &str, now: Instant) {
        if self.network.ended(run, why, now, &mut self.actions) {
            self.end_session(now);
        }
        if self.agent.ended(run, why, now, &mut self.actions) {
            self.agent_gone();
        }
        if self.helper.ended(run, why, now, &mut self.actions) {
            self.helper_gone();
        }
    }

    fn heard_network(&mut self, message: NetworkToMain, now: Instant) {
        match message {
            NetworkToMain::Alive => self.network.alive(now, &mut self.actions),
            NetworkToMain::Listening => self.say("Clients can connect.".into(), now),
            NetworkToMain::Problem(text) => self.say(format!("Network process: {text}"), now),
            NetworkToMain::Check => {
                self.ask(ToKeeper::Check, now);
            }
            NetworkToMain::Retry => {
                if !self.ask(ToKeeper::Retry, now) {
                    self.ask(ToKeeper::Check, now);
                }
            }
            NetworkToMain::Connected => {
                self.end_session(now);
                self.session = Some(Session {
                    bitrate_kbps: START_KBPS,
                    sound_kbps: FULL_KBPS,
                    sound: (now, 0),
                    permit: Permit::Free,
                    clip_permit: Permit::Free,
                    clip_arriving: false,
                    counts: Counts::new(now),
                });
                // Whatever is wrong matters for this client too.
                self.said.clear();
                self.helper_said.clear();
                self.log("A client connected.".into());
                self.report(now);
                self.begin();
                self.begin_helper();
            }
            NetworkToMain::Disconnected => self.end_session(now),
            // Not kept for an agent that is still starting, which would do it all much later. The
            // client's heartbeat tells it what is held.
            NetworkToMain::Input(input) if self.agent.is_heard() => {
                self.pass_to_agent(MainToAgent::Input(input));
            }
            NetworkToMain::Input(_) => {}
            NetworkToMain::KeyframeRequest => {
                self.pass_to_agent(MainToAgent::Keyframe);
            }
            NetworkToMain::Bitrate { kbps } => {
                self.pass_to_agent(MainToAgent::Bitrate { kbps });
                if let Some(session) = &mut self.session {
                    session.bitrate_kbps = kbps;
                    let sound_kbps = kbps_beside(kbps, session.sound_kbps);
                    if sound_kbps != session.sound_kbps {
                        session.sound_kbps = sound_kbps;
                        self.tell_helper(MainToHelper::SoundBitrate { kbps: sound_kbps });
                    }
                }
            }
            NetworkToMain::FrameSent { id } => {
                if let Some(session) = &mut self.session
                    && session.permit == Permit::Network(id)
                {
                    session.permit = Permit::Free;
                    self.permit_next();
                }
            }
            NetworkToMain::ClipSent => {
                if let Some(session) = &mut self.session
                    && matches!(session.clip_permit, Permit::Network(_))
                {
                    session.clip_permit = Permit::Free;
                    self.permit_clip();
                }
            }
            NetworkToMain::Clip(clip) => {
                if let Some(session) = &mut self.session
                    // It knows that it has to wait.
                    && !session.clip_arriving
                {
                    if self.helper.running().is_some() {
                        session.clip_arriving = true;
                        self.tell_helper(MainToHelper::Clip(clip));
                    } else {
                        self.pass_to_client(MainToNetwork::ClipTaken);
                    }
                }
            }
        }
    }

    fn heard_agent(&mut self, message: AgentToMain, now: Instant) {
        match message {
            AgentToMain::Alive => self.agent.alive(now, &mut self.actions),
            AgentToMain::Problem(text) => self.say(format!("Session agent: {text}"), now),
            AgentToMain::Frame(frame) => self.frame(frame),
            AgentToMain::Cursor(cursor) => self.pass_to_client(MainToNetwork::Cursor(cursor)),
            AgentToMain::Stats { encode_us } => {
                if let Some(session) = &mut self.session {
                    session.counts.encode_us = encode_us;
                }
                self.pass_to_client(MainToNetwork::Stats { encode_us })
            }
        }
    }

    fn heard_helper(&mut self, message: HelperToMain, now: Instant) {
        match message {
            HelperToMain::Alive => self.helper.alive(now, &mut self.actions),
            HelperToMain::Problem(text) => {
                let text = format!("User helper: {text}");
                if is_news(&mut self.helper_said, MOST_HELPER_SAID, &text, now) {
                    self.log(text);
                }
            }
            HelperToMain::Sound(packet) => self.sound(packet, now),
            HelperToMain::Clip { id, clip } => {
                if let Some(session) = &mut self.session
                    && session.clip_permit == Permit::Given(id)
                {
                    session.clip_permit = Permit::Network(id);
                    self.pass_to_client(MainToNetwork::Clip(clip));
                }
            }
            HelperToMain::ClipTaken => self.clip_taken(),
        }
    }

    fn clip_taken(&mut self) {
        if let Some(session) = &mut self.session
            && std::mem::take(&mut session.clip_arriving)
        {
            self.pass_to_client(MainToNetwork::ClipTaken);
        }
    }

    fn sound(&mut self, packet: Packet, now: Instant) {
        if let Some(session) = &mut self.session {
            let (since, count) = &mut session.sound;
            if now.saturating_duration_since(*since) >= Duration::from_secs(1) {
                (*since, *count) = (now, 0);
            }
            *count += 1;
            if *count <= MOST_SOUND {
                self.pass_to_client(MainToNetwork::Sound(packet));
            }
        }
    }

    fn frame(&mut self, frame: Frame) {
        if let Some(session) = &mut self.session
            && session.permit == Permit::Given(frame.id)
        {
            session.permit = Permit::Network(frame.id);
            session.counts.frames += 1;
            session.counts.bytes += frame.data.len() as u64;
            self.pass_to_client(MainToNetwork::Frame(frame));
        }
    }

    /// Dropped without a session, so nothing a client sent is used before or after it.
    fn pass_to_agent(&mut self, message: MainToAgent) {
        if self.session.is_some() {
            self.tell_agent(message);
        }
    }

    fn pass_to_client(&mut self, message: MainToNetwork) {
        if self.session.is_some() {
            self.actions.push(Action::ToNetwork(message));
        }
    }

    fn tell_agent(&mut self, message: MainToAgent) {
        if self.agent.running().is_some() {
            self.actions.push(Action::ToAgent(message));
        }
    }

    fn tell_helper(&mut self, message: MainToHelper) {
        if self.helper.running().is_some() {
            self.actions.push(Action::ToHelper(message));
        }
    }

    /// Lets the helper know about the session, when either of them is new.
    fn begin_helper(&mut self) {
        if let Some(session) = &self.session {
            let sound_kbps = session.sound_kbps;
            self.tell_helper(MainToHelper::Begin { sound_kbps });
            self.permit_clip();
        }
    }

    fn permit_clip(&mut self) {
        if let Some(session) = &mut self.session
            && session.clip_permit == Permit::Free
            && self.helper.running().is_some()
        {
            self.last_clip = self.last_clip.wrapping_add(1);
            let id = self.last_clip;
            session.clip_permit = Permit::Given(id);
            self.tell_helper(MainToHelper::ClipNext { id });
        }
    }

    /// Lets the agent know about the session, when either of them is new.
    fn begin(&mut self) {
        if let Some(session) = &self.session {
            let bitrate_kbps = session.bitrate_kbps;
            self.tell_agent(MainToAgent::Begin { bitrate_kbps });
            self.permit_next();
        }
    }

    fn permit_next(&mut self) {
        if let Some(session) = &mut self.session
            && session.permit == Permit::Free
            && self.agent.running().is_some()
        {
            self.last_frame = self.last_frame.wrapping_add(1);
            let id = self.last_frame;
            session.permit = Permit::Given(id);
            self.tell_agent(MainToAgent::SendNext { id });
        }
    }

    fn end_session(&mut self, now: Instant) {
        if let Some(session) = self.session.take() {
            self.log(session.counts.line(now));
            self.log("The client is disconnected.".into());
            self.tell_agent(MainToAgent::End);
            self.tell_helper(MainToHelper::End);
            self.report(now);
            // The keeper kept the request for later, and only begins now.
            if self.check.is_some() {
                self.check_begins(now);
            }
        }
    }

    /// The permission is lost with the agent, but not while the network process has the frame.
    fn agent_gone(&mut self) {
        if let Some(session) = &mut self.session
            && matches!(session.permit, Permit::Given(_))
        {
            session.permit = Permit::Free;
        }
    }

    /// The same for the helper, which also takes nothing any more.
    fn helper_gone(&mut self) {
        if let Some(session) = &mut self.session
            && matches!(session.clip_permit, Permit::Given(_))
        {
            session.clip_permit = Permit::Free;
        }
        self.clip_taken();
    }

    fn report(&mut self, now: Instant) {
        self.told = Some(now);
        self.actions.push(Action::Keeper(if self.session.is_some() {
            ToKeeper::Busy
        } else {
            ToKeeper::Alive
        }));
    }

    /// False if it was asked for not long ago.
    fn ask(&mut self, word: ToKeeper, now: Instant) -> bool {
        self.asked.retain(|(asked, at)| {
            let again_after = match asked {
                ToKeeper::Retry => RETRY_AGAIN_AFTER,
                _ => CHECK_AGAIN_AFTER,
            };
            now.saturating_duration_since(*at) < again_after
        });
        let news = self.asked.iter().all(|(asked, _)| *asked != word);
        if news {
            self.asked.push((word, now));
            self.actions.push(Action::Keeper(word));
            self.check_begins(now);
        }
        news
    }

    fn check_begins(&mut self, now: Instant) {
        let line = self.keeper.last_check.as_ref();
        self.check = Some((now, line.map(|(line, _)| line.clone())));
    }

    /// How the check stands that a client asked for last.
    fn check_result(&self, now: Instant) -> CheckResult {
        if self.keeper.installing {
            return CheckResult::Installing;
        }
        match (&self.check, &self.keeper.last_check) {
            (Some((since, before)), Some((line, result)))
                if before.as_ref() != Some(line)
                    || now.saturating_duration_since(*since) >= CHECKED_AFTER =>
            {
                result.clone()
            }
            _ => CheckResult::Unknown,
        }
    }

    fn send_update_status(&mut self) {
        let status = MainToNetwork::UpdateStatus(self.update_status.clone());
        self.actions.push(Action::ToNetwork(status));
    }

    fn log(&mut self, text: String) {
        self.actions.push(Action::Log(text));
    }

    /// Logs what a role said, unless it was said not long ago. So a role that keeps failing, or a
    /// stranger who keeps trying, does not push everything else out of the log.
    fn say(&mut self, text: String, now: Instant) {
        if is_news(&mut self.said, MOST_SAID, &text, now) {
            self.log(text);
        }
    }

    /// Everything that depends on the time or on what is wanted.
    fn advance(&mut self, now: Instant) {
        match self.told {
            // Main can do its job now. A missing network, monitor or client is no fault of this
            // release, so it must not wait for them.
            None => {
                self.told = Some(now);
                self.actions.push(Action::Keeper(ToKeeper::Ready));
            }
            Some(told) if now.saturating_duration_since(told) >= ALIVE_EVERY => self.report(now),
            Some(_) => {}
        }
        if let Some(session) = &mut self.session
            && now.saturating_duration_since(session.counts.since) >= COUNT_EVERY
        {
            let line = session.counts.line(now);
            let encode_us = session.counts.encode_us;
            session.counts = Counts {
                encode_us,
                ..Counts::new(now)
            };
            self.log(line);
        }
        let status = UpdateStatus {
            rolled_back: self.keeper.rolled_back.clone(),
            check: self.check_result(now),
        };
        if status != self.update_status {
            self.update_status = status;
            if self.network.running().is_some() {
                self.send_update_status();
            }
        }
        if self.stopping {
            self.network.wanted = None;
            self.agent.wanted = None;
        }
        // The two sessions are asked for separately. While they differ, the monitor has just changed
        // hands, and what the last user hears or copies is no longer for the client.
        let user = self.user.filter(|user| self.agent.wanted == Some(*user));
        self.helper.want_afresh(user, now);
        // The network process first, so that the agent hears `End` before anything else.
        while let Some(change) = self
            .network
            .advance(now, &mut self.last_run, &mut self.actions)
        {
            match change {
                Change::Started { run, place } => {
                    let address = place;
                    self.actions.push(Action::StartNetwork { run, address });
                    self.send_update_status();
                }
                Change::Leaving => {
                    self.actions.push(Action::ToNetwork(MainToNetwork::Stop));
                    self.end_session(now);
                }
                Change::Failed => self.end_session(now),
            }
        }
        while let Some(change) = self
            .agent
            .advance(now, &mut self.last_run, &mut self.actions)
        {
            match change {
                Change::Started { run, place } => {
                    let session = place;
                    self.actions.push(Action::StartAgent { run, session });
                    self.begin();
                }
                Change::Leaving => {
                    self.actions.push(Action::ToAgent(MainToAgent::Stop));
                    self.agent_gone();
                }
                Change::Failed => self.agent_gone(),
            }
        }
        while let Some(change) = self
            .helper
            .advance(now, &mut self.last_run, &mut self.actions)
        {
            match change {
                Change::Started { run, place } => {
                    let session = place;
                    self.actions.push(Action::StartHelper { run, session });
                    self.begin_helper();
                }
                Change::Leaving => {
                    self.actions.push(Action::ToHelper(MainToHelper::Stop));
                    self.helper_gone();
                }
                Change::Failed => self.helper_gone(),
            }
        }
        if self.stopping && self.network.is_down() && self.agent.is_down() && self.helper.is_down()
        {
            self.exited = true;
            self.actions.push(Action::Exit);
        }
    }
}

/// Whether to log this, which then counts towards `most`.
fn is_news(said: &mut Vec<(String, Instant)>, most: usize, text: &str, now: Instant) -> bool {
    said.retain(|(_, at)| now.saturating_duration_since(*at) < SAY_AGAIN_AFTER);
    let news = said.len() < most && said.iter().all(|(said, _)| said != text);
    if news {
        said.push((text.into(), now));
    }
    news
}

/// One of the other processes. It runs at a place: an address or a session.
struct Role<P> {
    name: &'static str,
    /// Where it should run. `None` means nowhere for now.
    wanted: Option<P>,
    state: State<P>,
    next_wait: Duration,
    /// Why it failed last, so that the log says it once and not every few seconds.
    last_why: String,
    /// Log the next time that it works.
    news: bool,
}

enum State<P> {
    Down {
        start_at: Instant,
    },
    Running {
        run: u32,
        place: P,
        started: Instant,
        silent_at: Instant,
        /// It has said that it is alive.
        heard: bool,
    },
    /// Told to stop. Nothing it says counts any more.
    Leaving {
        run: u32,
        kill_at: Instant,
    },
}

enum Change<P> {
    Started { run: u32, place: P },
    Leaving,
    Failed,
}

impl<P: Copy + PartialEq> Role<P> {
    fn new(name: &'static str, now: Instant) -> Self {
        Self {
            name,
            wanted: None,
            state: State::Down { start_at: now },
            next_wait: FIRST_WAIT,
            last_why: String::new(),
            news: true,
        }
    }

    /// Changes where it should run. Failures at the last place say nothing about a new one, so it
    /// does not have to wait for them.
    fn want_afresh(&mut self, wanted: Option<P>, now: Instant) {
        if self.wanted != wanted {
            self.wanted = wanted;
            self.next_wait = FIRST_WAIT;
            if let State::Down { start_at } = &mut self.state {
                *start_at = now;
            }
        }
    }

    fn running(&self) -> Option<u32> {
        match self.state {
            State::Running { run, .. } => Some(run),
            _ => None,
        }
    }

    fn is_down(&self) -> bool {
        matches!(self.state, State::Down { .. })
    }

    fn is_heard(&self) -> bool {
        matches!(self.state, State::Running { heard: true, .. })
    }

    fn alive(&mut self, now: Instant, actions: &mut Vec<Action>) {
        if let State::Running {
            silent_at, heard, ..
        } = &mut self.state
        {
            *silent_at = now + SILENT_FOR;
            *heard = true;
            if std::mem::take(&mut self.news) {
                actions.push(Action::Log(format!("The {} works.", self.name)));
            }
        }
    }

    fn excuse(&mut self, now: Instant) {
        if let State::Running { silent_at, .. } = &mut self.state {
            *silent_at = (*silent_at).max(now + SILENT_FOR);
        }
    }

    /// The end of the running process when that is no failure.
    fn signed_out(&mut self, run: u32, now: Instant, actions: &mut Vec<Action>) {
        actions.push(Action::Kill { run });
        self.state = State::Down { start_at: now };
        self.news = true;
    }

    /// True if this role was running and has now failed.
    fn ended(&mut self, ended: u32, why: &str, now: Instant, actions: &mut Vec<Action>) -> bool {
        match self.state {
            State::Running { run, started, .. } if run == ended => {
                self.fail(run, started, why, now, actions);
                true
            }
            State::Leaving { run, .. } if run == ended => {
                actions.push(Action::Kill { run });
                self.state = State::Down { start_at: now };
                false
            }
            _ => false,
        }
    }

    fn fail(
        &mut self,
        run: u32,
        started: Instant,
        why: &str,
        now: Instant,
        actions: &mut Vec<Action>,
    ) {
        let steady = now.saturating_duration_since(started) >= STEADY_AFTER;
        if steady || self.last_why != why {
            let text = format!("The {} failed and is started again: {why}", self.name);
            actions.push(Action::Log(text));
            self.last_why = why.into();
            self.news = true;
        }
        actions.push(Action::Kill { run });
        if steady {
            self.next_wait = FIRST_WAIT;
        }
        self.state = State::Down {
            start_at: now + self.next_wait,
        };
        self.next_wait = (self.next_wait * 2).min(LONGEST_WAIT);
    }

    /// Does the next thing that is due. Call it until there is nothing more.
    fn advance(
        &mut self,
        now: Instant,
        last_run: &mut u32,
        actions: &mut Vec<Action>,
    ) -> Option<Change<P>> {
        match self.state {
            State::Down { start_at } if now >= start_at => {
                let place = self.wanted?;
                *last_run += 1;
                let run = *last_run;
                self.state = State::Running {
                    run,
                    place,
                    started: now,
                    silent_at: now + START_WITHIN,
                    heard: false,
                };
                Some(Change::Started { run, place })
            }
            State::Running { run, place, .. } if self.wanted != Some(place) => {
                self.state = State::Leaving {
                    run,
                    kill_at: now + LEAVE_WITHIN,
                };
                self.news = true;
                Some(Change::Leaving)
            }
            State::Running {
                run,
                started,
                silent_at,
                ..
            } if now >= silent_at => {
                self.fail(run, started, "it stopped answering.", now, actions);
                Some(Change::Failed)
            }
            State::Leaving { run, kill_at } if now >= kill_at => {
                actions.push(Action::Kill { run });
                self.state = State::Down { start_at: now };
                // It may start again at once.
                self.advance(now, last_run, actions)
            }
            _ => None,
        }
    }
}
