use std::fs;
use std::path::PathBuf;
use wr_connect_host::config::{CONFIG_FILE, Config, DEFAULT_PORT, load};

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What a file with these bytes gives.
fn loaded(name: &str, bytes: &[u8]) -> (Config, Option<String>) {
    let folder = std::env::temp_dir().join(format!("wr-config-{}-{name}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let folder = Temporary(folder);
    fs::write(folder.0.join(CONFIG_FILE), bytes).unwrap();
    load(&folder.0)
}

#[test]
fn a_missing_file_means_the_defaults() {
    let (config, problem) = load(&std::env::temp_dir().join("wr-config-not-there"));
    assert_eq!(config, Config::default());
    assert_eq!((config.port, config.lan), (DEFAULT_PORT, false));
    assert_eq!(problem, None);
}

#[test]
fn good_files_are_used() {
    let wanted = |port, lan| (Config { port, lan }, None);
    let all = br#"{ "port": 50000, "lan": true }"#;
    assert_eq!(loaded("all", all), wanted(50000, true));
    assert_eq!(loaded("none", b"{}"), wanted(DEFAULT_PORT, false));
    assert_eq!(loaded("port", br#"{"port":1024}"#), wanted(1024, false));
    let marked = b"\xef\xbb\xbf{\"lan\":true}";
    assert_eq!(loaded("marked", marked), wanted(DEFAULT_PORT, true));
}

#[test]
fn any_mistake_means_all_defaults_and_a_reason() {
    let large = format!("{{\"lan\":true}}{}", " ".repeat(5000));
    for (name, text, reason) in [
        ("empty", "", "EOF"),
        ("half", r#"{"lan": true, "port""#, "EOF"),
        ("low", r#"{"lan": true, "port": 80}"#, "from 1024 to 65535"),
        ("zero", r#"{"lan": true, "port": 0}"#, "from 1024 to 65535"),
        ("high", r#"{"lan": true, "port": 65536}"#, "65536"),
        ("words", r#"{"lan": true, "port": "50000"}"#, "invalid type"),
        ("typo", r#"{"lan": true, "prot": 50000}"#, "prot"),
        ("twice", r#"{"lan": true, "lan": false}"#, "duplicate"),
        ("more", r#"{"lan": true} {}"#, "trailing"),
        ("large", &large, "larger than"),
    ] {
        let (config, problem) = loaded(name, text.as_bytes());
        assert_eq!(config, Config::default(), "{name}");
        let problem = problem.unwrap();
        assert!(problem.contains(reason), "{name}: {problem}");
        assert!(problem.contains(CONFIG_FILE), "{name}: {problem}");
    }
    let (config, problem) = loaded("bytes", &[0xff; 100]);
    assert_eq!(config, Config::default());
    assert!(problem.is_some());
}
