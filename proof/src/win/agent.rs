//! The part that runs as SYSTEM in the session on the monitor, watches which screen is
//! showing, and tests each one.

use super::run::{self, Checked, to_checked};
use super::session::{self, InputDesktop};
use super::store::Run;
use super::{Explain, Outcome, input, local_time, security};
use crate::cli::Previous;
use crate::results::{Results, State, Step};
use crate::screen::{Observation, ScreenKind, Seen, classify};
use crate::supervise::EXIT_HUNG;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::WAIT_TIMEOUT;
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess, WaitForSingleObject};

/// Longer than any check takes when it works.
const STEP_LIMIT: Duration = Duration::from_secs(60);
const LOOK_EVERY: Duration = Duration::from_millis(250);

#[derive(Clone)]
struct View {
    /// Goes up each time a different screen appears.
    visit: u32,
    since: Instant,
    seen: Option<(Observation, Seen)>,
}

type Shared = Arc<Mutex<View>>;

fn view(shared: &Shared) -> View {
    shared
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn run(parent: u32, fresh_boot: bool, previous: Previous) -> Outcome<()> {
    if !security::is_system()? {
        return Err("\"agent\" is started by the service, not by hand.".into());
    }
    let service = session::wait_handle(parent)?;
    let store = Run::current()?;
    let own_session = session::own_session();
    store.log(
        "agent",
        &format!(
            "started in session {own_session}, previous one {}",
            previous.as_arg()
        ),
    );
    let mut results = store.load_results()?;
    results.recover(previous, own_session);
    store.save_results(&results)?;
    if previous != Previous::Stopped {
        // The last agent may have died between pressing and releasing the test key.
        let _ = on_input_desktop(|| to_checked(input::release_key().map(|()| String::new())));
    }

    let shared: Shared = Arc::new(Mutex::new(View {
        visit: 1,
        since: Instant::now(),
        seen: None,
    }));
    let (watched, log) = (shared.clone(), store.clone());
    std::thread::spawn(move || {
        watch(&watched, &log, own_session, fresh_boot);
    });

    // The showing that was last tried, and when that try ended.
    let mut last_try: Option<(u32, Instant)> = None;
    loop {
        // SAFETY: the handle is owned by `service`. The wait also paces this loop.
        let wait = unsafe { WaitForSingleObject(service.0, LOOK_EVERY.as_millis() as u32) };
        if wait != WAIT_TIMEOUT {
            store.log("agent", "the service has ended, so this program ends too");
            return Ok(());
        }
        let now = view(&shared);
        let Some((observation, Seen::Screen(kind))) = now.seen else {
            continue;
        };
        let since_last_try = last_try
            .filter(|(visit, _)| *visit == now.visit)
            .map(|(_, ended)| ended.elapsed());
        if !kind.ready(now.since.elapsed(), since_last_try) {
            continue;
        }
        let before = results.attempts.iter().filter(|a| a.open).count();
        let next = results.begin_next(kind, now.visit, &observation, &local_time());
        if next.is_some() || before > 0 {
            store.save_results(&results)?;
        }
        let Some((attempt, step)) = next else {
            continue;
        };
        store.log(
            "agent",
            &format!("{}: {} starts", kind.title(), step.title()),
        );
        let (state, detail) = check(&store, &results, attempt, step, &shared, now.visit);
        store.log(
            "agent",
            &format!("{}: {} {state:?}: {detail}", kind.title(), step.title()),
        );
        results.finish(attempt, step, state, detail);
        if results.attempts.get(attempt).is_some_and(|a| !a.open) {
            last_try = Some((now.visit, Instant::now()));
        }
        store.save_results(&results)?;
        remove_worse_files(&store, &results, kind);
    }
}

/// Keeps `shared` up to date and logs each change of screen.
fn watch(shared: &Shared, store: &Run, own_session: u32, mut fresh_boot: bool) {
    let mut last_error = String::new();
    loop {
        let seen = match session::observe(own_session, fresh_boot) {
            Ok(o) => {
                fresh_boot &= !o.signed_in;
                let seen = classify(&o);
                Some((o, seen))
            }
            Err(e) => {
                if e != last_error {
                    store.log("agent", &format!("cannot see the screen: {e}"));
                    last_error = e;
                }
                None
            }
        };
        let mut view = shared.lock().unwrap_or_else(PoisonError::into_inner);
        let key = |s: &Option<(Observation, Seen)>| {
            s.as_ref().map(|(o, k)| (o.desktop.clone(), k.clone()))
        };
        if key(&view.seen) != key(&seen) {
            view.visit += 1;
            view.since = Instant::now();
            if let Some((o, k)) = &seen {
                store.log(
                    "agent",
                    &format!(
                        "now showing {k:?} on desktop \"{}\", signed in: {}, locked: {}",
                        o.desktop, o.signed_in, o.locked
                    ),
                );
            }
            view.seen = seen;
        }
        drop(view);
        sleep(LOOK_EVERY);
    }
}

/// Runs one check on a new thread that belongs to the screen that is showing. A check that
/// never returns ends this process; the service starts a new one, which records the failure.
fn check(
    store: &Run,
    results: &Results,
    attempt: usize,
    step: Step,
    shared: &Shared,
    visit: u32,
) -> Checked {
    let Some(a) = results.attempts.get(attempt) else {
        return (State::Fail, "internal error: the attempt is missing".into());
    };
    let png = store.folder.join(a.file("png"));
    let mp4 = store.folder.join(match step {
        Step::SoftwareEncode => a.file("software.mp4"),
        _ => a.file("mp4"),
    });
    let visible = a.passed(Step::Capture);
    let (shared, log_store) = (shared.clone(), store.clone());
    let still_here = move || view(&shared).visit == visit;
    let still_showing = still_here.clone();
    let work = move || {
        let log = |text: &str| log_store.log("check", text);
        match step {
            Step::Mouse => to_checked(input::check_mouse()),
            Step::Keyboard => to_checked(input::check_key(&log)),
            Step::Capture => run::capture(&png, &still_here, &log),
            Step::HardwareEncode => run::encode(true, true, &mp4, visible, &still_here, &log),
            Step::SoftwareEncode => run::encode(false, true, &mp4, visible, &still_here, &log),
        }
    };
    match on_input_desktop(work) {
        Some((State::Fail, detail)) => {
            // Give `watch` time to notice if the screen closing is what caused this.
            sleep(LOOK_EVERY * 2);
            if still_showing() {
                (State::Fail, detail)
            } else {
                (State::Interrupted, "the screen closed too early".into())
            }
        }
        Some(checked) => checked,
        None => {
            store.log("agent", "the check never finished; restarting");
            // The log and results are already in their files: both are written without a buffer.
            // A normal exit runs driver clean-up code, which could wait forever for the stuck
            // thread.
            // SAFETY: this ends only this process, and does not return if it works.
            let _ = unsafe { TerminateProcess(GetCurrentProcess(), EXIT_HUNG) };
            std::process::abort();
        }
    }
}

/// Returns `None` if the work did not finish in time.
fn on_input_desktop(work: impl FnOnce() -> Checked + Send + 'static) -> Option<Checked> {
    let thread = std::thread::Builder::new()
        .spawn(
            move || match InputDesktop::open().and_then(InputDesktop::attach_thread) {
                Ok(()) => work(),
                Err(why) => (State::Fail, why),
            },
        )
        .explain("starting a check");
    let thread = match thread {
        Ok(thread) => thread,
        Err(why) => return Some((State::Fail, why)),
    };
    let start = Instant::now();
    while !thread.is_finished() {
        if start.elapsed() > STEP_LIMIT {
            return None;
        }
        sleep(Duration::from_millis(20));
    }
    Some(thread.join().unwrap_or_else(|_| {
        (
            State::Fail,
            "internal error: the check stopped unexpectedly".into(),
        )
    }))
}

/// Keeps one still and one clip per screen: those of the best attempt.
fn remove_worse_files(store: &Run, results: &Results, kind: ScreenKind) {
    let Some(best) = results.best(kind) else {
        return;
    };
    for a in results.attempts.iter().filter(|a| a.kind == kind) {
        if a.number == best.number || a.open {
            continue;
        }
        for extension in ["png", "mp4", "h264", "software.mp4", "software.h264"] {
            // Usually already gone.
            let _ = std::fs::remove_file(store.folder.join(a.file(extension)));
        }
    }
}
