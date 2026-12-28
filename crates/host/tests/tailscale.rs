//! What is said about Tailscale. A made-up program, a script in a folder of the test's own,
//! stands in for it.
#![cfg(windows)]

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use wr_connect_host::security::{
    PROGRAM_FOLDER, only_administrators_can_write, sddl_only_administrators_can_write,
};
use wr_connect_host::tailscale::{Found, LONGEST, check, find};

/// 2027-01-01.
const NOW: u64 = 1_798_761_600;
const RUNNING: &str = r#"{"Version":"9","BackendState":"Running","New":1,
    "Self":{"HostName":"made-up-name","KeyExpiry":"2027-01-31T10:00:00Z"}}"#;
const ON: &str = r#"{"WantRunning":true,"ForceDaemon":true,"New":[]}"#;
const OFF: &str = r#"{"WantRunning":true}"#;

/// A made-up Tailscale that prints `status.json` and `prefs.json`. `set` notes that it was called
/// and, unless `set_fails`, turns the preference on.
struct Fake(PathBuf);

impl Fake {
    fn new(name: &str, status: &str, prefs: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("wr-tailscale-{}-{name}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let fake = Self(folder);
        fake.write("status.json", status);
        fake.write("prefs.json", prefs);
        fake.write("on.json", ON);
        fake.script(
            "if \"%1\"==\"status\" type status.json\n\
             if \"%1\"==\"debug\" type prefs.json\n\
             if not \"%1\"==\"set\" exit /b 0\n\
             echo %*>set.txt\n\
             copy /y on.json prefs.json >nul\n",
        );
        fake
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn script(&self, lines: &str) {
        let text = format!("@echo off\n{lines}").replace('\n', "\r\n");
        self.write("fake.cmd", &text);
    }

    fn found(&self) -> Found {
        Found::Program(self.0.join("fake.cmd"))
    }

    /// What was told, and how often it asked. `answer` is `None` for a silent install.
    fn check(&self, answer: Option<bool>) -> (String, u32) {
        told(&self.found(), answer, Duration::from_secs(20))
    }

    fn was_changed(&self) -> bool {
        self.0.join("set.txt").exists()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn told(found: &Found, answer: Option<bool>, patience: Duration) -> (String, u32) {
    let mut text = String::new();
    let asked = Cell::new(0);
    let mut agree = |_: &str| {
        asked.set(asked.get() + 1);
        answer == Some(true)
    };
    check(
        found,
        &mut |line| text = format!("{text}{line}\n"),
        answer.map(|_| &mut agree as &mut dyn FnMut(&str) -> bool),
        UNIX_EPOCH + Duration::from_secs(NOW),
        patience,
    );
    (text, asked.get())
}

#[track_caller]
fn has(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "no {part:?} in:\n{text}");
    }
    assert!(!text.contains("made-up-name"), "{text}");
}

#[test]
fn a_good_setup() {
    let status = RUNNING.replace(r#","KeyExpiry":"2027-01-31T10:00:00Z""#, "");
    let fake = Fake::new("good", &status, ON);
    let (text, asked) = fake.check(Some(true));
    has(
        &text,
        &[
            "running and signed in",
            "Run unattended: on.",
            "Key expiry: off",
        ],
    );
    assert_eq!(asked, 0);
    assert!(!fake.was_changed());
}

#[test]
fn a_silent_install_only_reports() {
    let fake = Fake::new("silent", RUNNING, OFF);
    let (text, _) = fake.check(None);
    has(
        &text,
        &[
            "Run unattended: OFF",
            "Preferences > Run unattended",
            "expires on 2027-01-31 (in 30 days)",
            "Disable Key Expiry",
        ],
    );
    assert!(!fake.was_changed());
}

#[test]
fn run_unattended_is_turned_on_only_after_yes() {
    let fake = Fake::new("asked", RUNNING, OFF);
    assert_eq!(fake.check(Some(false)).1, 1);
    assert!(!fake.was_changed());
    let (text, asked) = fake.check(Some(true));
    has(&text, &["Run unattended: on now."]);
    assert_eq!(asked, 1);
    let words = fs::read_to_string(fake.0.join("set.txt")).unwrap();
    // A script gets its words quoted.
    assert_eq!(words.trim().replace('"', ""), "set --unattended=true");

    // It says that all went well, but nothing changed.
    let fake = Fake::new("refused", RUNNING, OFF);
    fake.write("on.json", OFF);
    has(&fake.check(Some(true)).0, &["could not be turned on"]);
}

#[test]
fn other_states() {
    let cases = [
        ("Stopped", "DISCONNECTED", 1),
        ("NeedsLogin", "NOT signed in", 0),
        ("NeedsMachineAuth", "needs approval", 0),
        ("Starting", "still starting", 0),
        ("SomethingNew", "not one that is known", 0),
    ];
    for (state, said, questions) in cases {
        let status = format!(r#"{{"BackendState":"{state}"}}"#);
        let fake = Fake::new(state, &status, OFF);
        let (text, asked) = fake.check(Some(false));
        has(&text, &[said, "Key expiry: could not be checked"]);
        assert_eq!(asked, questions, "{state}");
    }
}

#[test]
fn an_expired_key() {
    for (name, me) in [
        ("past", r#"{"KeyExpiry":"2026-12-31T23:00:00Z"}"#),
        ("marked", r#"{"Expired":true}"#),
    ] {
        let status = format!(r#"{{"BackendState":"NeedsLogin","Self":{me}}}"#);
        let fake = Fake::new(name, &status, ON);
        has(&fake.check(None).0, &["HAS EXPIRED"]);
    }
}

#[test]
fn malformed_and_huge_answers() {
    let huge = format!("{RUNNING}{}", " ".repeat(LONGEST as usize));
    let bad = ["", "not json", "[1]", "{}", r#"{"BackendState":5}"#, &huge];
    for (number, status) in bad.iter().enumerate() {
        let fake = Fake::new(&format!("status-{number}"), status, OFF);
        let (text, asked) = fake.check(Some(true));
        has(&text, &["no answer that can be read", "Disable Key Expiry"]);
        assert_eq!(asked, 0);
        assert!(!fake.was_changed());
    }
    let huge = format!("{OFF}{}", " ".repeat(LONGEST as usize));
    let bad = [
        "Unbekannter Befehl",
        "{}",
        r#"{"WantRunning":true,"ForceDaemon":"yes"}"#,
        &huge,
    ];
    for (number, prefs) in bad.iter().enumerate() {
        let fake = Fake::new(&format!("prefs-{number}"), RUNNING, prefs);
        let (text, asked) = fake.check(Some(true));
        has(&text, &["Run unattended: could not be checked"]);
        assert_eq!(asked, 0);
    }
    for (number, expiry) in [
        "\"soon\"",
        "\"2027-13-01T00:00:00Z\"",
        "\"made-up-name\"",
        "7",
    ]
    .iter()
    .enumerate()
    {
        let status = format!(r#"{{"BackendState":"Running","Self":{{"KeyExpiry":{expiry}}}}}"#);
        let fake = Fake::new(&format!("expiry-{number}"), &status, ON);
        has(&fake.check(None).0, &["Key expiry: could not be checked"]);
    }
}

#[test]
fn an_old_version_that_fails() {
    let fake = Fake::new("old", RUNNING, ON);
    fake.script("if \"%1\"==\"status\" type status.json\nif \"%1\"==\"debug\" exit /b 1\n");
    has(
        &fake.check(None).0,
        &["Run unattended: could not be checked"],
    );
    fake.script("type status.json\nexit /b 1\n");
    has(&fake.check(None).0, &["no answer that can be read"]);
}

#[test]
fn a_program_that_hangs_is_given_up() {
    let fake = Fake::new("hangs", RUNNING, ON);
    // Its ping ends by itself soon after, so nothing is left running.
    fake.script("%SystemRoot%\\System32\\ping.exe -n 8 127.0.0.1 >nul\necho x>ended.txt\n");
    let (text, _) = told(&fake.found(), Some(true), Duration::from_millis(500));
    has(&text, &["no answer that can be read"]);
    // Until then the script holds its folder.
    std::thread::sleep(Duration::from_secs(8));
    // It was stopped, not waited for. No clock here: a busy computer may be slow to start it.
    assert!(!fake.0.join("ended.txt").exists());
}

#[test]
fn a_missing_or_unsafe_program_is_not_run() {
    let fake = Fake::new("find", RUNNING, OFF);
    assert_eq!(find(&fake.0), Found::Missing);
    has(
        &told(&Found::Missing, Some(true), Duration::ZERO).0,
        &["NOT installed"],
    );

    let folder = fake.0.join("Tailscale");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("tailscale.exe"), "made up").unwrap();
    // A folder of this user's own.
    assert_eq!(find(&fake.0), Found::Unsafe(folder.clone()));
    let (text, asked) = told(&Found::Unsafe(folder), Some(true), Duration::ZERO);
    has(
        &text,
        &["not checked", "Run unattended", "Disable Key Expiry"],
    );
    assert_eq!(asked, 0);
}

#[test]
fn who_may_write() {
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    assert!(only_administrators_can_write(&windows.join("System32")));
    assert!(only_administrators_can_write(
        &windows.join("System32\\cmd.exe")
    ));
    assert!(!only_administrators_can_write(&std::env::temp_dir()));

    assert!(sddl_only_administrators_can_write(PROGRAM_FOLDER));
    // Users, everyone, generic rights, permissions, another owner and no list at all.
    for unsafe_one in [
        "O:BAD:P(A;;FA;;;BA)(A;;0x2;;;BU)",
        "O:BAD:P(A;;FA;;;BA)(A;;GW;;;WD)",
        "O:BAD:P(A;;FA;;;BA)(A;;WD;;;AU)",
        "O:BUD:P(A;;FA;;;BA)",
        "O:BA",
    ] {
        assert!(
            !sddl_only_administrators_can_write(unsafe_one),
            "{unsafe_one}"
        );
    }
    // What only passes on to new files says nothing about this one.
    assert!(sddl_only_administrators_can_write(
        "O:SYD:P(A;OICIIO;GA;;;CO)(A;;FA;;;SY)"
    ));
}
