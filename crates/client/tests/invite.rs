//! Making and reading an invite. Every key here is made up.

use std::net::Ipv4Addr;

use sha2::{Digest, Sha256};
use wr_connect_client::args::{BadAddress, address};
use wr_connect_client::invite::{AuthKey, Invite, NOT_AN_INVITE, NOT_COMPLETE, NOT_USABLE};
use wr_connect_protocol::handshake::HostKey;

const AUTH: &str = "tskey-auth-MadeUpForATest-0000";
const HOST: Ipv4Addr = Ipv4Addr::new(100, 64, 0, 1);

fn key() -> HostKey {
    HostKey::from_random(std::array::from_fn(|index| index as u8 * 8))
}

fn text() -> String {
    let invite = Invite::new(HOST, 47850, key(), AUTH.parse().unwrap());
    invite.unwrap().to_text().to_string()
}

/// The bytes as an invite, whatever they are.
fn sealed(bytes: &[u8]) -> String {
    let hash = Sha256::digest([b"WR-Connect invite checksum", bytes].concat());
    let bits = [bytes, &hash[..4]].concat();
    let bits: String = bits.iter().map(|byte| format!("{byte:08b}")).collect();
    let digits = ('A'..='Z').chain('a'..='z').chain('0'..='9');
    let digits: Vec<char> = digits.chain(['-', '_']).collect();
    let six = |bits: &[u8]| {
        let bits = std::str::from_utf8(bits).unwrap();
        digits[usize::from_str_radix(&format!("{bits:0<6}"), 2).unwrap()]
    };
    format!(
        "wrc1-{}",
        bits.as_bytes().chunks(6).map(six).collect::<String>()
    )
}

fn why<T, E>(result: Result<T, E>) -> E {
    result.err().expect("it was taken")
}

#[test]
fn what_is_made_can_be_read() {
    let text = text();
    // A messaging app has broken it into lines.
    let (start, end) = text.split_at(40);
    for text in [&text, &format!("\u{FEFF} {start}\r\n\u{200B}{end} \n")] {
        let invite: Invite = text.parse().expect("it was refused");
        assert_eq!(invite.address(), (HOST, 47850));
        assert!(invite.key.to_text() == key().to_text());
        assert!(invite.auth.as_str() == AUTH);
    }
}

#[test]
fn a_bad_invite_is_refused_and_not_repeated() {
    let text = text();
    let changed = |at: usize| {
        let other = if &text[at..=at] == "A" { "B" } else { "A" };
        [&text[..at], other, &text[at + 1..]].concat()
    };
    for (bad, wanted) in [
        (String::new(), NOT_AN_INVITE),
        (key().to_text(), NOT_AN_INVITE),
        (AUTH.into(), NOT_AN_INVITE),
        (text[1..].into(), NOT_AN_INVITE),
        ("wrc1-".into(), NOT_COMPLETE),
        ("wrc1-\u{e9}?".into(), NOT_COMPLETE),
        (text[..text.len() - 1].into(), NOT_COMPLETE),
        (text[..30].into(), NOT_COMPLETE),
        (format!("{text}{text}"), NOT_COMPLETE),
        (changed(6), NOT_COMPLETE),
        (changed(60), NOT_COMPLETE),
    ] {
        assert_eq!(why(bad.parse::<Invite>()), wanted);
    }
    // With a right checksum: too short, another network, no port, and another kind of key.
    let good = [&[100, 64, 0, 1, 0, 1][..], &[7; 32], b"MadeUp"].concat();
    let made = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = good.clone();
        change(&mut bytes);
        sealed(&bytes).parse::<Invite>()
    };
    assert!(made(&|_| {}).is_ok());
    for change in [
        &(|bytes: &mut Vec<u8>| bytes.truncate(3)) as &dyn Fn(&mut Vec<u8>),
        &|bytes| bytes.truncate(38),
        &|bytes| bytes[0] = 192,
        &|bytes| bytes[1] = 128,
        &|bytes| bytes[5] = 0,
        &|bytes| bytes[40] = b'"',
        &|bytes| bytes.extend([b'x'; 200]),
    ] {
        assert_eq!(why(made(change)), NOT_USABLE);
    }

    for bad in [
        "",
        "tskey-auth-",
        "tskey-api-MadeUp",
        "tskey-auth-a\"b",
        "MadeUp",
    ] {
        let why = why(bad.parse::<AuthKey>());
        assert!(bad.len() < 12 || !why.contains(bad), "{why}");
    }
    for (host, port) in [
        ([192, 0, 2, 1], 1),
        ([100, 128, 0, 1], 1),
        ([100, 64, 0, 1], 0),
    ] {
        let auth = AUTH.parse().unwrap();
        assert!(Invite::new(host.into(), port, key(), auth).is_none());
    }
}

/// Looking up the name would send it to other computers.
#[test]
fn an_invite_is_no_address() {
    for secret in [text(), format!(" {}", text().to_uppercase()), AUTH.into()] {
        assert_eq!(address(&secret), Err(BadAddress::IsSecret));
    }
}
