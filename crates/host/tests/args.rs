use wr_connect_host::args::{After, Command, parse};
use wr_connect_host::smart_app_control::warning;

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(String::from).collect()
}

#[test]
fn no_words_is_the_menu() {
    let request = parse(&[]).unwrap();
    assert_eq!(request.command, Command::Menu);
    assert!(!request.silent);
}

#[test]
fn run_is_exact_and_ignores_the_rest() {
    let request = parse(&words("run --something-newer 5")).unwrap();
    assert_eq!(request.command, Command::Run);
    // Anything else must not start reporting to a keeper that is not there.
    assert!(parse(&words("RUN")).is_err());
}

#[test]
fn every_command_has_a_word_that_works() {
    for command in [
        Command::Install,
        Command::Status,
        Command::ShowKey,
        Command::Proof,
        Command::ProofReport,
        Command::ProofRemove,
        Command::Uninstall,
        Command::Help,
    ] {
        let request = parse(&words(command.word())).unwrap();
        assert_eq!(request.command, command);
        assert_eq!(request.after, After::Exit);
        let shouted = parse(&words(&command.word().to_uppercase())).unwrap();
        assert_eq!(shouted.command, command);
    }
}

#[test]
fn only_install_and_uninstall_can_be_silent() {
    assert!(parse(&words("install --silent")).unwrap().silent);
    assert!(parse(&words("uninstall --silent")).unwrap().silent);
    for line in [
        "status --silent",
        "show-key --silent",
        "proof --silent",
        "proof-remove --silent",
    ] {
        assert!(parse(&words(line)).is_err(), "{line}");
    }
    assert!(parse(&words("install --silent --pause")).is_err());
}

#[test]
fn words_used_after_asking_for_rights() {
    assert_eq!(
        parse(&words("install --pause")).unwrap().after,
        After::Pause
    );
    let request = parse(&words("proof --then-menu")).unwrap();
    assert_eq!(request.after, After::Menu);
}

#[test]
fn unknown_words_are_refused() {
    for line in ["instal", "install now", "--silent", "/S"] {
        assert!(parse(&words(line)).is_err(), "{line}");
    }
}

#[test]
fn what_needs_administrator_rights() {
    assert!(!Command::Status.needs_administrator());
    assert!(!Command::Run.needs_administrator());
    for command in [
        Command::Install,
        Command::Uninstall,
        Command::ShowKey,
        Command::Proof,
        Command::ProofReport,
        Command::ProofRemove,
    ] {
        assert!(command.needs_administrator());
    }
}

#[test]
fn smart_app_control_warns_unless_off() {
    assert_eq!(warning(None), None);
    assert_eq!(warning(Some(0)), None);
    assert!(warning(Some(1)).unwrap().contains("is ON"));
    assert!(warning(Some(2)).unwrap().contains("evaluation"));
    assert!(warning(Some(7)).is_some());
}

#[test]
fn console_takes_a_folder_and_nothing_unknown() {
    let parse = |list: &[&str]| {
        let words: Vec<String> = list.iter().map(|word| word.to_string()).collect();
        wr_connect_host::args::Console::parse(&words)
    };
    let plain = parse(&["a folder"]).unwrap();
    assert_eq!(plain.folder.to_str(), Some("a folder"));
    assert!(!plain.input);
    assert!(parse(&["a folder", "--input"]).unwrap().input);
    for bad in [
        &[][..],
        &["--input"],
        &["a", "b"],
        &["a", "--input", "b"],
        &["--input", "a"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}
