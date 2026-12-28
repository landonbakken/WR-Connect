//! The words on the command line.

use std::path::PathBuf;

use wr_connect_client::args::{Begin, Command, Wanted, parse};

fn words(words: &[&str]) -> Result<Command, String> {
    parse(words.iter().map(Into::into))
}

fn wanted(list: &[&str]) -> Wanted {
    match words(list) {
        Ok(Command::Connect(wanted)) => wanted,
        other => panic!("{other:?}"),
    }
}

#[test]
fn options_in_any_order() {
    let plain = wanted(&["my-pc"]);
    assert!(plain.key_file.is_none() && !plain.take_over && !plain.view_only && !plain.stats);
    assert!(!plain.overlay && !plain.hardware_decoding);
    let all = [
        "--stats",
        "--overlay",
        "--hardware-decoding",
        "--key",
        "my key.txt",
        "my-pc",
        "--view-only",
        "--take-over",
    ];
    let all = wanted(&all);
    assert_eq!(all.key_file, Some(PathBuf::from("my key.txt")));
    assert!(all.take_over && all.view_only && all.stats && all.overlay && all.hardware_decoding);
    assert_eq!(words(&["my-pc", "--help"]), Ok(Command::Help));
    assert_eq!(words(&[]), Ok(Command::Window(Begin::Fresh)));
}

#[test]
fn after_an_update_it_goes_on() {
    let begins = |list: &[&str]| match words(list) {
        Ok(Command::Window(begin)) => begin,
        other => panic!("{other:?}"),
    };
    assert_eq!(begins(&["--updated"]), Begin::Updated);
    let connect = begins(&["--updated", "--menu-connect", "my-pc:5000"]);
    assert_eq!(connect, Begin::Connect("my-pc:5000".into()));
    let ask = begins(&["--updated", "--menu-ask-key", "my-pc"]);
    assert_eq!(ask, Begin::AskKey("my-pc".into()));
    // Damaged words only show the window.
    for bad in [
        &["a b"][..],
        &[],
        &["my-pc", "more"],
        &[&"0123abcd".repeat(8)],
    ] {
        let list = [&["--updated", "--menu-connect"], bad].concat();
        assert_eq!(begins(&list), Begin::Updated);
    }
    let again = wanted(&["--updated", "my-pc", "--stats"]);
    assert!(again.updated && again.stats && !wanted(&["my-pc"]).updated);
    // Only for the program itself, as the first word.
    assert!(words(&["my-pc", "--updated"]).is_err());
}

#[test]
fn wrong_words_are_never_repeated() {
    // As if the host key were typed in the wrong place, also with a mistake in it.
    let key = "0123abcd ".repeat(9);
    let key = key.trim_end();
    let mut lists = vec![
        vec!["--stats"],
        vec!["pc", "--key"],
        vec!["pc", "--unknown"],
        vec!["pc", "second-pc"],
    ];
    lists.extend([vec![key], vec!["pc", key], vec!["pc", "--key", key]]);
    lists.push(key.split(' ').collect());
    let invite = "wrc1-0123abcd-made-up";
    lists.extend([
        vec![invite],
        vec!["pc", invite],
        vec!["pc", "--key", invite],
    ]);
    for list in lists {
        let why = words(&list).unwrap_err();
        assert!(!why.contains("0123") && !why.contains("second-pc"), "{why}");
    }
}
