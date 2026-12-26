use std::net::Ipv4Addr;
use wr_connect_host::address::{Adapter, choose};

fn adapter(name: &str, description: &str, up: bool, addresses: &[[u8; 4]]) -> Adapter {
    Adapter {
        name: name.into(),
        description: description.into(),
        up,
        addresses: addresses.iter().copied().map(Ipv4Addr::from).collect(),
    }
}

fn wifi() -> Adapter {
    adapter("Wi-Fi", "A network card", true, &[[192, 168, 1, 5]])
}

#[test]
fn tailscale_is_found_by_either_name() {
    let wanted = Ok(Ipv4Addr::new(100, 64, 0, 1));
    for (name, description) in [
        ("Tailscale", "Some tunnel"),
        ("Ethernet 7", "TAILSCALE Tunnel"),
    ] {
        let found = adapter(
            name,
            description,
            true,
            &[[169, 254, 1, 1], [100, 64, 0, 1]],
        );
        assert_eq!(choose(&[wifi(), found], false), wanted);
    }
}

#[test]
fn both_the_name_and_the_range_must_fit() {
    // An internet provider may give out addresses in the same range.
    let provider = || adapter("Ethernet", "A network card", true, &[[100, 70, 0, 1]]);
    let why = choose(&[wifi(), provider()], false).unwrap_err();
    assert!(why.contains("not found"), "{why}");
    let outside = [[100, 63, 255, 255], [100, 128, 0, 0], [101, 64, 0, 1]];
    let tailscale = adapter("Tailscale", "", true, &outside);
    let why = choose(&[provider(), tailscale], false).unwrap_err();
    assert!(why.contains("not connected"), "{why}");
}

#[test]
fn the_ends_of_the_range_fit() {
    for address in [[100, 64, 0, 0], [100, 127, 255, 255]] {
        let tailscale = adapter("Tailscale", "", true, &[address]);
        assert_eq!(choose(&[tailscale], false), Ok(address.into()));
    }
}

#[test]
fn a_disconnected_tailscale_is_told_apart_from_a_missing_one() {
    let why = choose(&[], false).unwrap_err();
    assert!(why.contains("not found"), "{why}");
    let off = adapter("Tailscale", "", false, &[[100, 64, 0, 1]]);
    let why = choose(&[off], false).unwrap_err();
    assert!(why.contains("not connected"), "{why}");
    let on = adapter("Tailscale 2", "", true, &[[100, 64, 0, 2]]);
    let off = adapter("Tailscale", "", false, &[[100, 64, 0, 1]]);
    assert_eq!(choose(&[off, on], false), Ok([100, 64, 0, 2].into()));
}

#[test]
fn the_local_network_setting_listens_everywhere() {
    assert_eq!(choose(&[], true), Ok(Ipv4Addr::UNSPECIFIED));
}

/// Says nothing about the addresses, which are private.
#[cfg(windows)]
#[test]
fn windows_lists_this_pcs_adapters() {
    let found = wr_connect_host::address::adapters().unwrap();
    // Every PC has the loopback one.
    assert!(found.iter().any(|adapter| {
        adapter.up && adapter.addresses.contains(&Ipv4Addr::LOCALHOST) && !adapter.name.is_empty()
    }));
}
