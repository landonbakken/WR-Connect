//! What the service decides about its agent, without touching Windows.

use crate::cli::Previous;
use std::time::Duration;

/// Exit code of an agent that gave up on a check that never finished.
pub const EXIT_HUNG: u32 = 75;
/// What Windows reports while no session is on the monitor.
pub const NO_SESSION: u32 = u32::MAX;
pub const FIRST_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// An agent that ran longer than this was healthy, so the wait starts small again.
const HEALTHY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentCheck {
    Keep,
    /// It ended by itself.
    Ended(Previous),
    /// The monitor shows another session now, so this agent must be stopped.
    Moved,
}

/// `exit_code` is `None` while the agent runs.
pub fn check_agent(exit_code: Option<u32>, session: u32, console: u32) -> AgentCheck {
    match exit_code {
        Some(EXIT_HUNG) => AgentCheck::Ended(Previous::Hung),
        Some(0) => AgentCheck::Ended(Previous::Stopped),
        Some(_) => AgentCheck::Ended(Previous::Crashed),
        None if session != console => AgentCheck::Moved,
        None => AgentCheck::Keep,
    }
}

/// How long to wait before the next start. `ran_for` is zero if the agent did not start at all.
pub fn next_backoff(last: Duration, ran_for: Duration) -> Duration {
    if ran_for > HEALTHY {
        FIRST_BACKOFF
    } else {
        (last * 2).min(MAX_BACKOFF)
    }
}

pub fn may_start(running: bool, console: u32, waited: bool) -> bool {
    !running && console != NO_SESSION && waited
}
