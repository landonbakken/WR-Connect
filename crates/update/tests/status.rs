//! What the host understands of the keeper's log, and what a client may see of it.

use wr_connect_update::status::{CheckResult, DOWNLOAD_FILE, plain};

#[test]
fn the_newest_result_in_the_keepers_log() {
    let log = b"cut off No update to install. x\r\n\
        2026-01-31 12:00:00 The update check failed. The update server could not be reached.\r\n\
        2026-01-31 12:01:00 No update to install. Version 1.0.0 is not newer.\r\n\
        2026-01-31 12:01:01 Version 1.0.0 works.\r\n\
        2026-01-31 12:02:00 The update check failed. Still being wr";
    assert_eq!(CheckResult::newest(log), Some(CheckResult::Nothing));
    for nothing in [&b""[..], b"\n", b"\n\n\xFF\xFE\n", b"short\n"] {
        assert_eq!(CheckResult::newest(nothing), None);
    }
}

#[test]
fn each_kind_of_result() {
    let failed = |why: &str| Some(CheckResult::Failed(why.into()));
    for (text, result) in [
        ("Downloaded version 1.2.3.", Some(CheckResult::Unknown)),
        ("Installed version 1.2.3.", Some(CheckResult::Unknown)),
        ("Installed version 1.2.3 cannot be used: it is gone.", None),
        ("Version 1.2.3 failed: It ended by itself.", None),
        ("The update check failed. No disk.", failed("No disk.")),
        (
            "Version 1.2.3 was not installed. The hash is wrong.",
            failed("Version 1.2.3 was not installed. The hash is wrong."),
        ),
        (
            "No update to install. Updates are turned off.",
            failed("Updates are turned off."),
        ),
    ] {
        assert_eq!(CheckResult::read(text), result, "{text}");
    }
}

/// The installed keeper is older than the host, so the words must stay as they are.
#[test]
fn the_keeper_still_says_this() {
    let keeper = include_str!("../../keeper/src/supervisor.rs");
    for words in [
        "\"No update to install. {why}\"",
        "\"Downloaded version {}.\"",
        "\"The update check failed. {why}\"",
        "\"Installed version {version}.\"",
        "\"Version {version} was not installed. {why}\"",
    ] {
        assert!(keeper.contains(words), "{words}");
    }
    assert!(include_str!("../../keeper/src/update.rs").contains(DOWNLOAD_FILE));
}

#[test]
fn a_reason_names_no_files() {
    for (reason, shown) in [
        ("It crashed with code 0x1.", "It crashed with code 0x1."),
        (
            r"Could not read C:\Program Files\A b\c.exe: Access is denied.",
            "Could not read a file: Access is denied.",
        ),
        (r"\\pc\share\x is gone", "a file is gone"),
        (r"é:\", "a file"),
        (r"\", "a file"),
    ] {
        assert_eq!(plain(reason), shown);
    }
    // Spaces and letters of more than one byte, anywhere around it.
    let parts = [
        "\u{A0}", "\u{202F}", "\u{3000}", "é", "😀", "\\", ":", " ", "a",
    ];
    for number in 0..parts.len().pow(5) {
        let part = |place: u32| parts[number / parts.len().pow(place) % parts.len()];
        let text: String = (0..5).map(part).collect();
        let shown = plain(&text);
        assert!(!shown.contains('\\'), "{text}");
        let line = format!("2026-01-31 12:00:00 The update check failed. {text}\r\n");
        let _ = CheckResult::newest(line.as_bytes());
        let _ = CheckResult::newest(format!("{}\n", text.repeat(5)).as_bytes());
    }
    assert_eq!(
        plain("No\u{A0}a\\b\u{202F}here"),
        "No\u{A0}a file\u{202F}here"
    );
    assert!(plain(&"é".repeat(1000)).len() <= 500);
}
