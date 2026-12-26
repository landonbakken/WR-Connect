//! The words on the command line.

use std::path::PathBuf;

use wr_connect_client::args::{Command, DEFAULT_PORT, Wanted, parse};

fn words(words: &[&str]) -> Result<Command, String> {
    parse(words.iter().map(Into::into))
}

fn wanted(list: &[&str]) -> Wanted {
    match words(list) {
        Ok(Command::Connect(wanted)) => wanted,
        other => panic!("{other:?}"),
    }
}

fn host(word: &str) -> (String, u16) {
    let wanted = wanted(&[word]);
    (wanted.host, wanted.port)
}

#[test]
fn options_in_any_order() {
    let plain = wanted(&["my-pc"]);
    assert!(plain.key_file.is_none() && !plain.take_over && !plain.view_only && !plain.stats);
    let all = [
        "--stats",
        "--key",
        "my key.txt",
        "my-pc",
        "--view-only",
        "--take-over",
    ];
    let all = wanted(&all);
    assert_eq!(all.key_file, Some(PathBuf::from("my key.txt")));
    assert!(all.take_over && all.view_only && all.stats);
    assert_eq!(words(&["my-pc", "--help"]), Ok(Command::Help));
}

#[test]
fn hosts() {
    let is = |word, name: &str, port| assert_eq!(host(word), (name.into(), port), "{word}");
    is("my-pc", "my-pc", DEFAULT_PORT);
    is("my-pc.example.ts.net:5000", "my-pc.example.ts.net", 5000);
    is("100.64.0.1", "100.64.0.1", DEFAULT_PORT);
    is("100.64.0.1:5000", "100.64.0.1", 5000);
    is("fd7a::1", "fd7a::1", DEFAULT_PORT);
    is("[fd7a::1]", "fd7a::1", DEFAULT_PORT);
    is("[fd7a::1]:5000", "fd7a::1", 5000);
    for bad in [
        "",
        ":5000",
        "pc:",
        "pc:0",
        "pc:70000",
        "pc:1:2",
        "a b",
        "http://pc",
        "100.64.0.1:0",
    ] {
        assert!(words(&[bad]).is_err(), "{bad}");
    }
}

#[test]
fn the_port_is_the_hosts() {
    let host = include_str!("../../host/src/config.rs");
    assert!(host.contains(&format!("pub const DEFAULT_PORT: u16 = {DEFAULT_PORT};")));
}

#[test]
fn wrong_words_are_never_repeated() {
    // As if the host key were typed in the wrong place, also with a mistake in it.
    let key = "0123abcd ".repeat(9);
    let key = key.trim_end();
    let mut lists = vec![
        vec![],
        vec!["pc", "--key"],
        vec!["pc", "--unknown"],
        vec!["pc", "second-pc"],
    ];
    lists.extend([vec![key], vec!["pc", key], vec!["pc", "--key", key]]);
    lists.push(key.split(' ').collect());
    for list in lists {
        let why = words(&list).unwrap_err();
        assert!(!why.contains("0123") && !why.contains("second-pc"), "{why}");
    }
}
