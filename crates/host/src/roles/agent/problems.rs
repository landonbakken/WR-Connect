//! Text for main's log, without saying the same thing over and over.

use std::time::{Duration, Instant};

use wr_connect_protocol::handshake::MAX_TEXT;

use crate::link::messages::AgentToMain;

/// A problem that goes on is said again after this long.
const AGAIN_AFTER: Duration = Duration::from_secs(600);
/// The most different ones in that time, for texts that hold a number that keeps changing.
const MOST: usize = 20;

#[derive(Default)]
pub struct Problems {
    said: Vec<(String, Instant)>,
}

impl Problems {
    /// Tells main, unless it was told not long ago.
    pub fn say(&mut self, text: &str, now: Instant, send: &mut impl FnMut(AgentToMain)) {
        self.said
            .retain(|(_, at)| now.saturating_duration_since(*at) < AGAIN_AFTER);
        if self.said.len() >= MOST || self.said.iter().any(|(said, _)| said == text) {
            return;
        }
        self.said.push((text.into(), now));
        // Main takes one line of limited length.
        let mut line = text.replace(char::is_control, " ");
        line.truncate(line.floor_char_boundary(MAX_TEXT));
        send(AgentToMain::Problem(line));
    }
}
