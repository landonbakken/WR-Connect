//! Loss in the statistics, and what Tailscale says about the way to the host. All names and
//! addresses are made up.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use wr_connect_client::stats::Stats;
use wr_connect_client::tailscale::{Route, route};

#[test]
fn loss_is_per_period_for_each_reader() {
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let stats = Stats::new(start);
    assert_eq!(stats.report(after(0), 0).lost, None);

    stats.packets(150, 3);
    let overlay = stats.overlay_report(after(1), 0);
    assert_eq!(overlay.lost, Some(2.0));
    assert!(overlay.parts().iter().any(|part| part == "2.0% lost"));
    stats.packets(50, 0);
    assert_eq!(stats.overlay_report(after(2), 0).lost, Some(0.0));
    assert!(
        stats
            .report(after(5), 0)
            .to_string()
            .contains(", 1.5% lost")
    );

    // Losses can be found after the period in which the packets were sent.
    stats.packets(1, 5);
    assert_eq!(stats.report(after(10), 0).lost, Some(100.0));
}

#[test]
fn the_way_to_the_host() {
    let host: IpAddr = "100.64.0.2".parse().unwrap();
    let status = |fields: &str| {
        let text = format!(
            r#"{{"Self":{{"TailscaleIPs":["100.64.0.1"]}},"Peer":{{
                "nodekey:00":{{"TailscaleIPs":["100.64.0.3"],"CurAddr":"192.0.2.7:1"}},
                "nodekey:01":{{"DNSName":"made-up.example.","TailscaleIPs":["100.64.0.2"],{fields}}}
            }}}}"#
        );
        route(text.as_bytes(), host)
    };
    let direct = r#""CurAddr":"192.0.2.9:41641","Relay":"abc","Active":true"#;
    assert_eq!(status(direct), Some(Route::Direct));
    let relayed = r#""CurAddr":"","Relay":"abc","Active":true"#;
    assert_eq!(status(relayed), Some(Route::Relayed));
    let peer_relayed = r#""CurAddr":"","PeerRelay":"192.0.2.8:2:3","Active":true"#;
    assert_eq!(status(peer_relayed), Some(Route::Relayed));
    let idle = r#""CurAddr":"","Relay":"abc","Active":false"#;
    assert_eq!(status(idle), None);
    assert_eq!(status(r#""CurAddr":7,"Active":"yes""#), None);
}

#[test]
fn a_broken_answer_says_nothing() {
    let host: IpAddr = "100.64.0.2".parse().unwrap();
    let deep = "[".repeat(100_000);
    let huge = " ".repeat(5 * 1024 * 1024);
    for text in [
        "",
        "{",
        "null",
        "[1]",
        r#"{"Peer":[]}"#,
        r#"{"Peer":{"a":null}}"#,
        r#"{"Peer":{"a":{"TailscaleIPs":"100.64.0.2","CurAddr":"x"}}}"#,
        r#"{"Peer":{"a":{"TailscaleIPs":[1,"nonsense"],"CurAddr":"x"}}}"#,
        &deep,
        &huge,
    ] {
        assert_eq!(route(text.as_bytes(), host), None);
    }
}
