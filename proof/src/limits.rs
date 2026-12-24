//! The safety limit that switches a forgotten proof off.

use serde::{Deserialize, Serialize};

pub const MAX_HOURS: u64 = 24;
pub const MAX_STARTS: u32 = 10;

/// Saved in the results folder as `state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallState {
    /// Seconds since 1970, UTC.
    pub installed_at: u64,
    /// How many times the service has started, including the first.
    pub starts: u32,
    /// Subfolder that holds this install's results.
    pub run_folder: String,
}

/// Returns why the proof must switch itself off, or `None` while it may keep running.
/// `running_secs` is how long this service process has run; it still works if the clock is wrong.
pub fn expired(state: &InstallState, now: u64, running_secs: u64) -> Option<String> {
    let limit = MAX_HOURS * 3600;
    if now.saturating_sub(state.installed_at) >= limit || running_secs >= limit {
        return Some(format!("the {MAX_HOURS} hour limit was reached"));
    }
    if state.starts > MAX_STARTS {
        return Some(format!("the limit of {MAX_STARTS} starts was reached"));
    }
    None
}

pub fn remaining(state: &InstallState, now: u64) -> String {
    let left = (MAX_HOURS * 3600).saturating_sub(now.saturating_sub(state.installed_at));
    format!(
        "{} h {} min or {} more starts",
        left / 3600,
        left % 3600 / 60,
        MAX_STARTS.saturating_sub(state.starts)
    )
}
