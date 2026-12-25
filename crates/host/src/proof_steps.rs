//! What the owner does during the screen proof. Signing out closes the window that shows this,
//! so it can be shown again, without the steps that are done.

#[derive(Clone, Copy)]
enum Needed {
    Always,
    /// Until the proof's status shows a result for one of these screens.
    Until(&'static [&'static str]),
}

/// The screens' names in the proof's status.
pub const UAC: &str = "UAC prompt";
pub const LOCK: &str = "Lock screen";
pub const LOGIN: &str = "Login screen after a restart";

const STEPS: [(Needed, &str); 7] = [
    (Needed::Until(&[UAC, LOCK, LOGIN]), "Wait 40 seconds."),
    (
        Needed::Until(&[UAC]),
        "UAC: open Command Prompt with \"Run as administrator\". Wait 60 seconds, choose No.",
    ),
    (
        Needed::Until(&[LOCK]),
        "Lock: press Win+L, then Space once. Wait 60 seconds, then sign in.",
    ),
    (
        Needed::Until(&[UAC, LOCK]),
        "Open this program again and choose \"Show proof report\" to check those two.",
    ),
    (
        Needed::Until(&[LOGIN]),
        "Restart: save your work, SIGN OUT, then choose Restart on the login screen.",
    ),
    (
        Needed::Until(&[LOGIN]),
        "On the login screen press Space once. Wait 2 minutes, then sign in.",
    ),
    (
        Needed::Always,
        "Open this program again: \"Show proof report\", then \"Remove the proof\".",
    ),
];

/// The steps still to do, with their usual numbers. `status` is what the proof's status command
/// printed, or empty before it has started. Anything not understood counts as still to do.
pub fn remaining(status: &str) -> String {
    let done = |screen: &&str| {
        status.lines().any(|line| {
            line.trim()
                .strip_prefix(*screen)
                .and_then(|rest| rest.strip_prefix(": "))
                .is_some_and(|result| {
                    ["WORKS", "PROBLEM", "NOT VERIFIED"]
                        .iter()
                        .any(|word| result.starts_with(word))
                })
        })
    };
    STEPS
        .iter()
        .enumerate()
        .filter(|(_, (needed, _))| match needed {
            Needed::Always => true,
            Needed::Until(screens) => !screens.iter().all(done),
        })
        .map(|(number, (_, text))| format!("  {}. {text}\n", number + 1))
        .collect()
}
