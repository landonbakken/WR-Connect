//! Works out which screen is showing.

use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScreenKind {
    Uac,
    Lock,
    LoginAfterRestart,
    /// Extra: not one of the three required cases.
    LoginAfterSignOut,
    /// Extra: the lock picture, if Windows shows it on the normal desktop.
    LockCover,
    /// Extra: a baseline to compare the others with.
    Desktop,
}

impl ScreenKind {
    pub const REQUIRED: [ScreenKind; 3] = [
        ScreenKind::Uac,
        ScreenKind::Lock,
        ScreenKind::LoginAfterRestart,
    ];
    pub const EXTRA: [ScreenKind; 3] = [
        ScreenKind::Desktop,
        ScreenKind::LoginAfterSignOut,
        ScreenKind::LockCover,
    ];

    pub fn title(self) -> &'static str {
        match self {
            ScreenKind::Uac => "UAC prompt",
            ScreenKind::Lock => "Lock screen",
            ScreenKind::LoginAfterRestart => "Login screen after a restart",
            ScreenKind::LoginAfterSignOut => "Login screen after signing out",
            ScreenKind::LockCover => "Lock picture on the normal desktop",
            ScreenKind::Desktop => "Normal desktop",
        }
    }

    pub fn file_stem(self) -> &'static str {
        match self {
            ScreenKind::Uac => "uac",
            ScreenKind::Lock => "lock",
            ScreenKind::LoginAfterRestart => "login-after-restart",
            ScreenKind::LoginAfterSignOut => "login-after-sign-out",
            ScreenKind::LockCover => "lock-picture",
            ScreenKind::Desktop => "desktop",
        }
    }

    fn is_login(self) -> bool {
        matches!(
            self,
            ScreenKind::LoginAfterRestart | ScreenKind::LoginAfterSignOut
        )
    }

    /// How long the screen must stay before it is tested. Around a restart, the login program
    /// first shows messages such as "Please wait", and drivers may still be starting.
    pub fn settle(self) -> Duration {
        Duration::from_secs(if self.is_login() { 20 } else { 1 })
    }

    /// Pause between tries on one showing, so that a driver that was not ready gets time.
    /// The other screens come long after the start, and a UAC prompt closes by itself.
    fn retry_gap(self) -> Duration {
        Duration::from_secs(if self.is_login() { 15 } else { 0 })
    }

    /// Tries each time the screen is shown.
    pub fn tries_per_visit(self) -> usize {
        if self.is_login() { 3 } else { 2 }
    }

    /// Whether a check may start now. `since_last_try` is the time since the last finished try
    /// on this showing.
    pub fn ready(self, showing_for: Duration, since_last_try: Option<Duration>) -> bool {
        showing_for >= self.settle() && since_last_try.is_none_or(|t| t >= self.retry_gap())
    }
}

/// What Windows says about the screen right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// Name of the desktop that receives input: "Default", "Winlogon", ...
    pub desktop: String,
    pub session: u32,
    pub signed_in: bool,
    pub locked: bool,
    /// The UAC prompt program (consent.exe) is running in this session.
    pub uac_prompt: bool,
    /// The program that draws the login screen (LogonUI.exe) is running in this session.
    pub login_program: bool,
    /// Nobody has signed in since Windows started.
    pub fresh_boot: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    Screen(ScreenKind),
    /// Something that is not tested, with the reason for the log.
    Other(&'static str),
}

pub fn classify(o: &Observation) -> Seen {
    let secure = o.desktop.eq_ignore_ascii_case("Winlogon");
    let normal = o.desktop.eq_ignore_ascii_case("Default");
    if !secure && !normal {
        return Seen::Other("an unknown desktop, for example a screen saver");
    }
    if !o.signed_in && !o.login_program {
        return Seen::Other("nobody is signed in, but the login screen is not up yet");
    }
    if !o.signed_in {
        return Seen::Screen(if o.fresh_boot {
            ScreenKind::LoginAfterRestart
        } else {
            ScreenKind::LoginAfterSignOut
        });
    }
    match (o.locked, secure, o.uac_prompt) {
        (true, true, _) => Seen::Screen(ScreenKind::Lock),
        (true, false, _) => Seen::Screen(ScreenKind::LockCover),
        (false, true, true) => Seen::Screen(ScreenKind::Uac),
        (false, true, false) => {
            Seen::Other("a secure screen that is not a UAC prompt, for example Ctrl+Alt+Del")
        }
        (false, false, true) => Seen::Other(
            "a UAC prompt on the normal desktop, so not the secure screen this test is about",
        ),
        (false, false, false) => Seen::Screen(ScreenKind::Desktop),
    }
}
