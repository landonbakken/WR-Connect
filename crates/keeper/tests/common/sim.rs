//! A pretend PC with a pretend clock, for the supervisor.

use super::{Server, TestInstall, verify};
use std::path::Path;
use std::time::Duration;
use wr_connect_keeper::supervisor::{Event, Supervisor, World};
use wr_connect_keeper::update;
use wr_connect_update::Outcome;
use wr_connect_update::contract::ToKeeper;
use wr_connect_update::layout::Layout;
use wr_connect_update::state::State;

pub const fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

pub fn minutes(count: u64) -> Duration {
    seconds(count * 60)
}

/// How often every released host reports. Not `ALIVE_EVERY`, which only later hosts would follow.
const REPORTS_EVERY: Duration = seconds(10);

/// What a pretend host does. Times count from its start.
#[derive(Clone)]
pub struct Host {
    pub refuses_to_start: bool,
    pub ready: Option<Duration>,
    /// `BUSY` instead of `ALIVE` from the first time until the second.
    pub busy: (Duration, Duration),
    pub hangs: Option<Duration>,
    /// The first report after this time comes this much too late.
    pub late: Option<(Duration, Duration)>,
    pub exits: Option<Duration>,
    pub says: Vec<(Duration, ToKeeper)>,
    /// How long it takes to stop, or never.
    pub stops_in: Option<Duration>,
}

/// Works, and stops when asked.
pub fn good() -> Host {
    Host {
        refuses_to_start: false,
        ready: Some(seconds(1)),
        busy: (Duration::MAX, Duration::MAX),
        hangs: None,
        late: None,
        exits: None,
        says: Vec::new(),
        stops_in: Some(seconds(1)),
    }
}

pub fn crashing() -> Host {
    Host {
        exits: Some(seconds(2)),
        ..good()
    }
}

pub fn busy(from: Duration, until: Duration) -> Host {
    Host {
        busy: (from, until),
        ..good()
    }
}

type Behave = Box<dyn Fn(&str, usize) -> Host>;

enum Item {
    Event(Event),
    /// The regular message of a host.
    Beat(u64),
    Do(Box<dyn FnOnce()>),
    /// The whole PC freezes for this long, and the keeper runs first afterwards.
    Freeze(Duration),
    Stop,
}

pub struct Sim {
    layout: Layout,
    server: Server,
    now: Duration,
    queue: Vec<(Duration, Item)>,
    /// Gives the behaviour of a version, and how many hosts were started before.
    behave: Behave,
    host: Option<(u64, Duration, Host)>,
    starts: usize,
    stopping: bool,
    pub check_takes: Duration,
    /// How many of the first checks never end, and how many after them cannot be started.
    pub bad_checks: (usize, usize),
    /// Everything that happened, such as "start 1.0.0", and the log lines after "log: ".
    pub happened: Vec<(Duration, String)>,
}

impl Sim {
    pub fn new(
        install: &TestInstall,
        server: &Server,
        behave: impl Fn(&str, usize) -> Host + 'static,
    ) -> Self {
        Self::new_in((**install).clone(), server, behave)
    }

    pub fn new_in(
        layout: Layout,
        server: &Server,
        behave: impl Fn(&str, usize) -> Host + 'static,
    ) -> Self {
        Self {
            layout,
            server: server.clone(),
            now: seconds(1000),
            queue: Vec::new(),
            behave: Box::new(behave),
            host: None,
            starts: 0,
            stopping: false,
            check_takes: seconds(5),
            bad_checks: (0, 0),
            happened: Vec::new(),
        }
    }

    /// Does something this long after the service starts.
    pub fn at(mut self, time: Duration, action: impl FnOnce() + 'static) -> Self {
        let time = self.now + time;
        self.queue.push((time, Item::Do(Box::new(action))));
        self
    }

    pub fn freeze(mut self, time: Duration, how_long: Duration) -> Self {
        self.queue.push((self.now + time, Item::Freeze(how_long)));
        self
    }

    /// Runs the supervisor until the service is stopped after this long.
    pub fn run_for(mut self, time: Duration) -> Story {
        let begin = self.now;
        self.queue.push((begin + time, Item::Stop));
        let layout = self.layout.clone();
        let (sim, result) = Supervisor::new(self, layout).run();
        assert!(sim.host.is_none(), "a host was left running");
        Story {
            stop_took: sim.now.saturating_sub(begin + time),
            failed: result.err(),
            happened: sim
                .happened
                .into_iter()
                .map(|(at, what)| ((at - begin).as_secs(), what))
                .collect(),
        }
    }

    fn note(&mut self, text: String) {
        self.happened.push((self.now, text));
    }

    /// Whether this is the host that runs now and it still does things.
    fn working(&self, start: u64) -> bool {
        self.host.as_ref().is_some_and(|(number, began, host)| {
            *number == start && host.hangs.is_none_or(|at| self.now < *began + at)
        })
    }
}

impl World for Sim {
    fn now(&self) -> Duration {
        self.now
    }

    fn wait(&mut self, limit: Duration) -> Option<Event> {
        let end = self.now + limit;
        loop {
            // The first of the earliest.
            let next = (0..self.queue.len()).min_by_key(|i| self.queue[*i].0);
            let Some(next) = next.filter(|i| self.queue[*i].0 <= end) else {
                self.now = end;
                return None;
            };
            let (time, item) = self.queue.remove(next);
            self.now = self.now.max(time);
            match item {
                Item::Do(action) => action(),
                Item::Freeze(how_long) => {
                    self.now += how_long;
                    for (at, item) in &mut self.queue {
                        if matches!(item, Item::Beat(_)) {
                            *at = (*at).max(self.now + Duration::from_millis(1));
                        }
                    }
                    return None;
                }
                Item::Stop => {
                    self.note("service stop".into());
                    self.stopping = true;
                    return None;
                }
                Item::Beat(start) if self.working(start) => {
                    let (_, began, host) = self.host.as_ref().unwrap();
                    let age = self.now - *began;
                    let busy = host.busy.0 <= age && age < host.busy.1;
                    let message = if busy {
                        ToKeeper::Busy
                    } else {
                        ToKeeper::Alive
                    };
                    let mut next = REPORTS_EVERY;
                    if let Some((after, by)) = host.late
                        && age < after
                        && after <= age + REPORTS_EVERY
                    {
                        next += by;
                    }
                    self.queue.push((self.now + next, Item::Beat(start)));
                    return Some(Event::Message { start, message });
                }
                Item::Beat(_) => {}
                Item::Event(Event::Message { start, .. }) if !self.working(start) => {}
                Item::Event(event) => {
                    if let Event::Ended { start, .. } = event
                        && self.host.as_ref().is_some_and(|host| host.0 == start)
                    {
                        self.note("host ended by itself".into());
                    }
                    return Some(event);
                }
            }
        }
    }

    fn stopping(&self) -> bool {
        self.stopping
    }

    fn start_host(&mut self, start: u64, exe: &Path) -> Outcome<()> {
        assert!(self.host.is_none(), "two hosts at once");
        let version = exe.parent().unwrap().file_name().unwrap();
        let version = version.to_str().unwrap().to_string();
        let host = (self.behave)(&version, self.starts);
        self.starts += 1;
        self.note(format!("start {version}"));
        if host.refuses_to_start {
            return Err("refused".into());
        }
        let now = self.now;
        let mut add = |after: Duration, event| self.queue.push((now + after, Item::Event(event)));
        if let Some(ready) = host.ready {
            let message = ToKeeper::Ready;
            add(ready, Event::Message { start, message });
        }
        for (after, message) in &host.says {
            let message = *message;
            add(*after, Event::Message { start, message });
        }
        if let Some(after) = host.exits {
            add(after, Event::Ended { start, code: 7 });
        }
        if let Some(ready) = host.ready {
            self.queue
                .push((now + ready + REPORTS_EVERY, Item::Beat(start)));
        }
        self.host = Some((start, now, host));
        Ok(())
    }

    fn ask_to_stop(&mut self) {
        self.note("ask to stop".into());
        if let Some((start, _, host)) = &self.host
            && let Some(after) = host.stops_in
            && self.working(*start)
        {
            let event = Event::Ended {
                start: *start,
                code: 0,
            };
            self.queue.push((self.now + after, Item::Event(event)));
        }
    }

    fn end_host(&mut self) {
        if let Some((start, ..)) = self.host.take() {
            self.note("end host".into());
            // As from the real thread that waits for the process.
            let ended = Event::Ended { start, code: 1 };
            self.queue.push((self.now, Item::Event(ended)));
        }
    }

    fn start_check(&mut self, state: Option<State>) -> Outcome<()> {
        self.note("check".into());
        if self.bad_checks.0 > 0 {
            self.bad_checks.0 -= 1;
            return Ok(());
        }
        if self.bad_checks.1 > 0 {
            self.bad_checks.1 -= 1;
            return Err("No thread.".into());
        }
        let result = update::check(&self.layout, &self.server, verify, state.as_ref());
        self.queue.push((
            self.now + self.check_takes,
            Item::Event(Event::Checked(result)),
        ));
        Ok(())
    }

    fn log(&mut self, text: &str) {
        self.note(format!("log: {text}"));
    }
}

/// What happened, with the seconds since the service started.
pub struct Story {
    /// Why the keeper has to be started afresh.
    pub failed: Option<String>,
    pub stop_took: Duration,
    pub happened: Vec<(u64, String)>,
}

impl Story {
    /// The seconds at which exactly this happened.
    pub fn times(&self, what: &str) -> Vec<u64> {
        let same = self.happened.iter().filter(|(_, text)| text == what);
        same.map(|(at, _)| *at).collect()
    }

    /// Every host start: seconds and version.
    pub fn starts(&self) -> Vec<(u64, &str)> {
        self.happened
            .iter()
            .filter_map(|(at, text)| Some((*at, text.strip_prefix("start ")?)))
            .collect()
    }

    pub fn logged(&self, part: &str) -> bool {
        self.happened
            .iter()
            .any(|(_, text)| text.starts_with("log: ") && text.contains(part))
    }
}
