//! What was tested, saved after every step so that a crash, a hang or a restart loses nothing.

use crate::cli::Previous;
use crate::screen::{Observation, ScreenKind};
use serde::{Deserialize, Serialize};

pub const MIN_FPS: f64 = 57.0;
/// Complete attempts for one kind of screen.
const PER_SCREEN: usize = 6;
/// All attempts for one kind of screen, including interrupted ones. Bounds disk use.
const PER_SCREEN_TOTAL: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Mouse,
    Keyboard,
    Capture,
    HardwareEncode,
    SoftwareEncode,
}

impl Step {
    /// Short input checks come first so that a graphics driver fault cannot hide them.
    pub const ORDER: [Step; 5] = [
        Step::Mouse,
        Step::Keyboard,
        Step::Capture,
        Step::HardwareEncode,
        Step::SoftwareEncode,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Step::Mouse => "Mouse",
            Step::Keyboard => "Keyboard",
            Step::Capture => "Screen capture",
            Step::HardwareEncode => "Hardware encoding",
            Step::SoftwareEncode => "Software encoding",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Running,
    Pass,
    Fail,
    /// Video was encoded, but its clip could not be saved or played back to check it.
    Unverified,
    /// The screen went away before the check finished. Says nothing about whether it works.
    Interrupted,
    NotNeeded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepRecord {
    pub step: Step,
    pub state: State,
    /// Plain English, with the exact error code if there was one.
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub kind: ScreenKind,
    pub number: usize,
    /// Which showing of the screen this belongs to. Starts again with each agent process.
    pub visit: u32,
    pub started: String,
    pub desktop: String,
    pub session: u32,
    pub signed_in: bool,
    pub open: bool,
    pub steps: Vec<StepRecord>,
}

impl Attempt {
    pub fn state(&self, step: Step) -> Option<State> {
        self.steps.iter().find(|s| s.step == step).map(|s| s.state)
    }

    pub fn passed(&self, step: Step) -> bool {
        self.state(step) == Some(State::Pass)
    }

    /// Mouse, keyboard, capture and hardware encoding all worked.
    pub fn perfect(&self) -> bool {
        Step::ORDER[..4].iter().all(|s| self.passed(*s))
    }

    pub fn interrupted(&self) -> bool {
        self.steps.iter().any(|s| s.state == State::Interrupted)
            || (!self.open && self.steps.len() < Step::ORDER.len())
    }

    pub fn file(&self, extension: &str) -> String {
        format!("{}-{}.{extension}", self.kind.file_stem(), self.number)
    }

    fn next_step(&self) -> Option<Step> {
        Step::ORDER.into_iter().find(|s| self.state(*s).is_none())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Results {
    pub attempts: Vec<Attempt>,
}

impl Results {
    /// Called when an agent starts, to settle whatever the previous one left behind.
    pub fn recover(&mut self, previous: Previous, session: u32) {
        for attempt in self.attempts.iter_mut().filter(|a| a.open) {
            let blame = match previous {
                Previous::Stopped => None,
                _ if attempt.session != session => None,
                Previous::Crashed => Some("the test program crashed during this check"),
                Previous::Hung => {
                    Some("this check never finished, so the test program was restarted")
                }
            };
            let mut blamed = false;
            for step in attempt.steps.iter_mut() {
                if step.state != State::Running {
                    continue;
                }
                (step.state, step.detail) = match blame {
                    Some(text) => (State::Fail, text.to_string()),
                    None => (
                        State::Interrupted,
                        "the screen closed too early".to_string(),
                    ),
                };
                blamed = blame.is_some();
            }
            // After a crash in one check, carry on with the next so it cannot hide the others.
            attempt.open = blamed;
        }
        // The new agent counts showings from 1 again, so old numbers must not match them.
        for attempt in &mut self.attempts {
            attempt.visit = 0;
        }
    }

    /// The next check to run on the screen that is showing, or `None` when it is done.
    /// Opens a new attempt when one is needed and marks the check as running.
    pub fn begin_next(
        &mut self,
        kind: ScreenKind,
        visit: u32,
        seen: &Observation,
        now: &str,
    ) -> Option<(usize, Step)> {
        // Attempts for another screen, or an earlier showing of this one, are over.
        // Visit 0 marks one that continues after a crash.
        for a in self.attempts.iter_mut().filter(|a| a.open) {
            if a.kind == kind && a.visit == 0 {
                a.visit = visit;
            } else if a.kind != kind || a.visit != visit {
                a.open = false;
            }
        }
        if let Some(i) = self.attempts.iter().position(|a| a.open) {
            if let Some(step) = self.attempts[i].next_step() {
                return Some(self.start(i, step));
            }
            self.attempts[i].open = false;
        }

        let of_kind = || self.attempts.iter().filter(|a| a.kind == kind);
        let total = of_kind().count();
        if of_kind().any(Attempt::perfect)
            || of_kind().filter(|a| a.visit == visit).count() >= kind.tries_per_visit()
            || of_kind().filter(|a| !a.interrupted()).count() >= PER_SCREEN
            || total >= PER_SCREEN_TOTAL
        {
            return None;
        }
        self.attempts.push(Attempt {
            kind,
            number: total + 1,
            visit,
            started: now.to_string(),
            desktop: seen.desktop.clone(),
            session: seen.session,
            signed_in: seen.signed_in,
            open: true,
            steps: Vec::new(),
        });
        Some(self.start(self.attempts.len() - 1, Step::ORDER[0]))
    }

    fn start(&mut self, attempt: usize, step: Step) -> (usize, Step) {
        self.attempts[attempt].steps.push(StepRecord {
            step,
            state: State::Running,
            detail: String::new(),
        });
        (attempt, step)
    }

    /// Records the outcome of the check started by `begin_next`.
    pub fn finish(&mut self, attempt: usize, step: Step, state: State, detail: String) {
        let Some(a) = self.attempts.get_mut(attempt) else {
            return;
        };
        if let Some(record) = a.steps.iter_mut().find(|s| s.step == step) {
            record.state = state;
            record.detail = detail;
        }
        if state == State::Interrupted {
            a.open = false;
        } else if step == Step::HardwareEncode && state == State::Pass {
            a.steps.push(StepRecord {
                step: Step::SoftwareEncode,
                state: State::NotNeeded,
                detail: "hardware encoding works here".into(),
            });
        }
        if a.next_step().is_none() {
            a.open = false;
        }
    }

    /// The attempt that got furthest; the later one if equal.
    pub fn best(&self, kind: ScreenKind) -> Option<&Attempt> {
        self.attempts
            .iter()
            .filter(|a| a.kind == kind)
            .max_by_key(|a| {
                let count = |state| a.steps.iter().filter(|s| s.state == state).count();
                let not_passed = count(State::Fail) + count(State::Unverified);
                (a.perfect(), count(State::Pass), not_passed)
            })
    }
}

/// Measurements from one encoder run.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodeStats {
    pub encoder: String,
    /// What was encoded: the real screen or a test pattern.
    pub source: String,
    pub frames_in: u32,
    pub frames_out: u32,
    pub bytes: u64,
    pub average_ms: f64,
    pub max_ms: f64,
    pub fps: f64,
    pub clip: ClipCheck,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClipCheck {
    /// The clip was decoded again and showed a picture.
    ShowsPicture,
    /// The clip was decoded again, but was black although the source was not.
    Black,
    /// The clip was decoded again and was black, but so was the captured screen. That is the
    /// capture's fault, not the encoder's.
    SourceBlack,
    /// The clip could not be written or decoded. The reason goes in the report.
    NotChecked(String),
}

impl EncodeStats {
    /// Passes only when the encoder kept up with 60 frames a second and its clip was played
    /// back. `not_live` says why the encoder did not get live screen images, if it should have.
    pub fn outcome(&self, not_live: Option<&str>) -> (State, String) {
        let fault = self.fault().and(match not_live {
            Some(why) => Err(format!(
                "the encoder ran, but not on live screen images: {why}"
            )),
            None => Ok(()),
        });
        let details = self.describe();
        match (fault, &self.clip) {
            (Err(why), _) => (State::Fail, format!("{why} - {details}")),
            (Ok(()), ClipCheck::NotChecked(_)) => (
                State::Unverified,
                format!("encoded but not verified - {details}"),
            ),
            (Ok(()), _) => (State::Pass, details),
        }
    }

    fn fault(&self) -> Result<(), String> {
        if self.frames_out == 0 || self.bytes == 0 {
            return Err("the encoder produced no video".into());
        }
        if self.clip == ClipCheck::Black {
            return Err("the encoder ran, but the video it made is black".into());
        }
        if f64::from(self.frames_out) < f64::from(self.frames_in) * 0.95 {
            return Err(format!(
                "only {} of {} frames came out",
                self.frames_out, self.frames_in
            ));
        }
        if self.fps < MIN_FPS {
            return Err(format!(
                "too slow: {:.1} frames per second, needs 60",
                self.fps
            ));
        }
        Ok(())
    }

    fn describe(&self) -> String {
        let clip = match &self.clip {
            ClipCheck::ShowsPicture => "the clip plays back and shows a picture".into(),
            ClipCheck::Black => "the clip is black".into(),
            ClipCheck::SourceBlack => {
                "the clip plays back but is black, as the captured screen was".into()
            }
            ClipCheck::NotChecked(why) => format!("the clip could not be checked: {why}"),
        };
        format!(
            "{}; {:.1} fps (needs 60); {} of {} frames, {:.1} MB; encode time {:.1} ms average, \
             {:.1} ms longest; source: {}; {clip}",
            self.encoder,
            self.fps,
            self.frames_out,
            self.frames_in,
            self.bytes as f64 / 1_000_000.0,
            self.average_ms,
            self.max_ms,
            self.source
        )
    }
}
