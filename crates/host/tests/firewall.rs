//! What the rule must be. Nothing here changes the firewall: tests/install does that, on GitHub.

use std::path::Path;
use wr_connect_host::firewall::Rule;

const PROGRAM: &str = r"C:\Program Files\WR-Connect\versions\1.2.3\wr-connect-host.exe";

fn wanted(lan: bool) -> Rule {
    Rule::wanted(Path::new(PROGRAM), 47850, lan)
}

#[test]
fn the_rule_lets_in_only_what_is_needed() {
    let rule = wanted(false);
    assert_eq!(rule.program, PROGRAM);
    assert_eq!((rule.protocol, rule.local_ports.as_str()), (17, "47850"));
    assert_eq!(rule.remote_addresses, "100.64.0.0/10");
    assert!(rule.inbound && rule.allow && rule.enabled && !rule.edge_traversal);
    assert_eq!(wanted(true).remote_addresses, "100.64.0.0/10,LocalSubnet");
}

#[test]
fn other_ways_to_write_the_same_are_right() {
    let stored = Rule {
        program: PROGRAM.to_uppercase(),
        remote_addresses: "LocalSubnet,100.64.0.0/255.192.0.0".into(),
        ..wanted(true)
    };
    assert!(stored.same_as(&wanted(true)));
    assert!(!stored.same_as(&wanted(false)));
}

#[test]
fn every_change_is_noticed() {
    let changes: [fn(&mut Rule); 17] = [
        |rule| rule.program = PROGRAM.replace("1.2.3", "1.2.2"),
        |rule| rule.service = "other".into(),
        |rule| rule.protocol = 6,
        |rule| rule.local_ports = "*".into(),
        |rule| rule.remote_ports = "1".into(),
        |rule| rule.local_addresses = "10.0.0.1".into(),
        |rule| rule.remote_addresses = "*".into(),
        |rule| rule.remote_addresses = "100.64.0.0/255.128.0.0".into(),
        |rule| rule.remote_addresses = "100.64.0.0/255.0.192.0".into(),
        |rule| rule.remote_addresses += ",10.0.0.0/8",
        |rule| rule.interface_types = "Lan".into(),
        |rule| rule.some_interfaces = true,
        |rule| rule.profiles = 2,
        |rule| rule.inbound = false,
        |rule| rule.allow = false,
        |rule| rule.enabled = false,
        |rule| rule.edge_traversal = true,
    ];
    for (index, change) in changes.iter().enumerate() {
        let mut rule = wanted(false);
        change(&mut rule);
        assert!(!rule.same_as(&wanted(false)), "change {index}");
    }
}

/// The rule exists only in memory, and is never added.
#[cfg(windows)]
#[test]
fn windows_reads_the_rule_as_it_was_meant() {
    for lan in [false, true] {
        let stored = wr_connect_host::firewall::as_windows_stores_it(&wanted(lan)).unwrap();
        assert!(stored.same_as(&wanted(lan)), "{stored:?}");
    }
}
