use std::path::PathBuf;
use wr_connect_proof::cli::{Command, Previous, agent_args, parse};

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(String::from).collect()
}

#[test]
fn owner_commands() {
    assert_eq!(parse(&[]), Ok(Command::Help));
    assert_eq!(parse(&words("--help")), Ok(Command::Help));
    assert_eq!(parse(&words("install")), Ok(Command::Install));
    assert_eq!(parse(&words("STATUS")), Ok(Command::Status));
    assert_eq!(parse(&words("report")), Ok(Command::Report));
    assert_eq!(parse(&words("uninstall")), Ok(Command::Uninstall));
    assert_eq!(
        parse(&words("selftest out")),
        Ok(Command::SelfTest {
            folder: PathBuf::from("out")
        })
    );
}

#[test]
fn mistakes_are_explained() {
    assert!(parse(&words("instal")).unwrap_err().contains("instal"));
    assert!(parse(&words("uninstall now")).is_err());
    assert!(parse(&words("selftest")).is_err());
    assert!(parse(&["selftest".into(), String::new()]).is_err());
}

#[test]
fn agent_arguments_survive_a_round_trip() {
    for previous in [Previous::Stopped, Previous::Crashed, Previous::Hung] {
        for fresh_boot in [true, false] {
            assert_eq!(
                parse(&words(&agent_args(1234, fresh_boot, previous))),
                Ok(Command::Agent {
                    parent: 1234,
                    fresh_boot,
                    previous
                })
            );
        }
    }
    for bad in [
        "agent",
        "agent x fresh stopped",
        "agent 1 maybe stopped",
        "agent 1 used odd",
    ] {
        assert!(parse(&words(bad)).is_err(), "{bad}");
    }
}
