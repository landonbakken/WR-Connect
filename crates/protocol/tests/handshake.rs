//! The literal bytes here are the format. A test that fails means that the format changed, which
//! must never happen: fix the code, not the test.

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};
use wr_connect_protocol::handshake::*;
use wr_connect_update::Version;

const EXPORTED: [u8; 32] = [0xA5; 32];
const OTHER_SESSION: [u8; 32] = [0x5A; 32];
// Calculated with Python's hmac and hashlib for the key 00 01 02 .. 1f and `EXPORTED`, as was the
// checksum at the end of `KEY_TEXT`. The bytes of versions and answers were checked with its struct.
const CLIENT_PROOF: &str = "477405f0635b2708a2c6a488e3c80fd331faad02d4b84127c2159fee9b945c9f";
const HOST_PROOF: &str = "183e2d25a5ea2de1dcaa2930c65a77f87ad530f57efb0264fc1920a43a9210b0";
const KEY_TEXT: &str = "00010203 04050607 08090a0b 0c0d0e0f \
                        10111213 14151617 18191a1b 1c1d1e1f 7d9314b9";

const OWNER: IpAddr = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1));
const V1_2_3: Version = Version {
    major: 1,
    minor: 2,
    patch: 3,
};

fn key() -> HostKey {
    HostKey::from_random(std::array::from_fn(|index| index as u8))
}

fn wrong_key() -> HostKey {
    HostKey::from_random([7; 32])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Checks a proof on a host that has seen no mistakes.
fn check(exported: &[u8; 32], proof: &[u8; 32]) -> HostCheck {
    let slow_down = &mut SlowDown::default();
    check_client(&key(), exported, proof, slow_down, OWNER, Instant::now())
}

fn refused(check: HostCheck) -> u8 {
    match check {
        HostCheck::Refused { reply } => reply[0],
        HostCheck::Proved { .. } => panic!("the client was let in"),
    }
}

fn let_in(check: HostCheck) -> ([u8; 33], Proved) {
    match check {
        HostCheck::Proved { reply, proved } => (reply, proved),
        HostCheck::Refused { reply } => panic!("the client was refused: {reply:?}"),
    }
}

fn proved_client() -> Proved {
    let (proof, client) = start_client(&key(), &EXPORTED);
    let (reply, _) = let_in(check(&EXPORTED, &proof));
    finish_client(client, &reply).unwrap_or_else(|refused| panic!("{refused}"))
}

fn finish_client(client: AwaitResult, reply: &[u8; 33]) -> Result<Proved, Refused> {
    client
        .result([reply[0]])?
        .host_proof(reply[1..].try_into().unwrap())
}

fn mismatch() -> Mismatch {
    let (_, waiting) = proved_client().send_version(V1_2_3);
    match waiting.version(&[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 4]) {
        Versions::Different(mismatch) => mismatch,
        Versions::Same(_) => panic!("different versions matched"),
    }
}

#[test]
fn fixed_names() {
    assert_eq!(ALPN, b"wr-connect");
    assert_eq!(EXPORTER_LABEL, b"EXPERIMENTAL WR-Connect host key check");
    assert_eq!(CLIENT_LABEL, b"WR-Connect client proof");
    assert_eq!(HOST_LABEL, b"WR-Connect host proof");
}

#[test]
fn right_key_gives_the_fixed_bytes_on_both_sides() {
    let (proof, client) = start_client(&key(), &EXPORTED);
    assert_eq!(hex(&proof), CLIENT_PROOF);
    let (reply, host) = let_in(check(&EXPORTED, &proof));
    assert_eq!(hex(&reply), format!("01{HOST_PROOF}"));
    let client = finish_client(client, &reply).unwrap_or_else(|refused| panic!("{refused}"));

    let (from_client, client) = client.send_version(V1_2_3);
    let (from_host, host) = host.send_version(V1_2_3);
    assert_eq!(from_client, [0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3]);
    assert_eq!(from_host, from_client);
    assert!(matches!(client.version(&from_host), Versions::Same(_)));
    assert!(matches!(host.version(&from_client), Versions::Same(_)));
}

#[test]
fn wrong_key_is_refused_by_both_sides() {
    let (proof, client) = start_client(&wrong_key(), &EXPORTED);
    let result = refused(check(&EXPORTED, &proof));
    assert_eq!(result, 2);
    assert_eq!(client.result([result]).err(), Some(Refused::WrongKey));

    // A false host that says yes without knowing the key.
    let (_, client) = start_client(&key(), &EXPORTED);
    let (proof, _) = start_client(&key(), &EXPORTED);
    let (mut reply, _) = let_in(check(&EXPORTED, &proof));
    reply[32] ^= 1;
    assert_eq!(
        finish_client(client, &reply).err(),
        Some(Refused::NotTheHost)
    );
}

#[test]
fn every_changed_bit_of_a_proof_is_refused() {
    let (proof, _) = start_client(&key(), &EXPORTED);
    for bit in 0..256 {
        let mut changed = proof;
        changed[bit / 8] ^= 1 << (bit % 8);
        assert_eq!(refused(check(&EXPORTED, &changed)), 2);
    }
}

#[test]
fn replayed_proofs_are_refused() {
    let (old_proof, _) = start_client(&key(), &OTHER_SESSION);
    let (old_reply, _) = let_in(check(&OTHER_SESSION, &old_proof));

    assert_eq!(refused(check(&EXPORTED, &old_proof)), 2);
    let (_, client) = start_client(&key(), &EXPORTED);
    assert_eq!(
        finish_client(client, &old_reply).err(),
        Some(Refused::NotTheHost)
    );
}

#[test]
fn relayed_proofs_are_refused() {
    // Someone in the middle has one session with the client and another with the host.
    let (with_client, with_host) = (EXPORTED, OTHER_SESSION);
    let (proof, client) = start_client(&key(), &with_client);
    assert_eq!(refused(check(&with_host, &proof)), 2);

    // Even a host that let someone else in does not help to fool the client.
    let (real_client_proof, _) = start_client(&key(), &with_host);
    let (reply, _) = let_in(check(&with_host, &real_client_proof));
    assert_eq!(
        finish_client(client, &reply).err(),
        Some(Refused::NotTheHost)
    );
}

#[test]
fn echoed_proofs_are_refused() {
    let (proof, client) = start_client(&key(), &EXPORTED);
    let (reply, _) = let_in(check(&EXPORTED, &proof));
    let host_proof = reply[1..].try_into().unwrap();
    assert_eq!(refused(check(&EXPORTED, &host_proof)), 2);

    let mut echo = [1; 33];
    echo[1..].copy_from_slice(&proof);
    assert_eq!(
        finish_client(client, &echo).err(),
        Some(Refused::NotTheHost)
    );
}

#[test]
fn only_one_result_lets_the_client_go_on() {
    for result in 0..=u8::MAX {
        let (_, client) = start_client(&key(), &EXPORTED);
        let expected = match result {
            1 => None,
            2 => Some(Refused::WrongKey),
            3 => Some(Refused::TryLater),
            other => Some(Refused::Other(other)),
        };
        assert_eq!(client.result([result]).err(), expected);
    }
}

#[test]
fn any_difference_in_the_version_is_a_mismatch() {
    for index in 0..12 {
        let (mut theirs, waiting) = proved_client().send_version(V1_2_3);
        theirs[index] ^= 0x80;
        assert!(matches!(waiting.version(&theirs), Versions::Different(_)));
    }
    assert_eq!(mismatch().theirs().to_string(), "1.2.4");

    let largest = Version {
        major: u32::MAX,
        minor: 0,
        patch: 0x0102_0304,
    };
    let (bytes, _) = proved_client().send_version(largest);
    assert_eq!(bytes, [255, 255, 255, 255, 0, 0, 0, 0, 1, 2, 3, 4]);
    let (_, waiting) = proved_client().send_version(V1_2_3);
    let Versions::Different(mismatch) = waiting.version(&bytes) else {
        panic!("different versions matched");
    };
    assert_eq!(mismatch.theirs(), largest);
}

#[test]
fn requests_have_fixed_bytes_and_unknown_ones_get_an_answer() {
    for (request, byte) in [
        (Request::Status, 1),
        (Request::Check, 2),
        (Request::Retry, 3),
        (Request::TakeOver, 4),
    ] {
        assert_eq!(mismatch().ask(request).0, [byte]);
        let asked = mismatch().request([byte]).unwrap_or_else(|_| panic!());
        assert_eq!(asked.request(), request);
        assert_eq!(asked.theirs().to_string(), "1.2.4");
    }
    for byte in (0..=u8::MAX).filter(|byte| !(1..=4).contains(byte)) {
        let Err(bytes) = mismatch().request([byte]) else {
            panic!("request {byte} was accepted");
        };
        let answer = read_answer(&bytes).unwrap();
        assert_eq!(answer.status, Some(Status::UnknownRequest));
        assert!(!answer.text.is_empty());
    }
}

fn send_answer(status: Status, text: &str) -> Vec<u8> {
    let asked = mismatch().request([1]).unwrap_or_else(|_| panic!());
    asked.answer(status, text)
}

fn read_answer(bytes: &[u8]) -> Result<Answer, String> {
    let (_, waiting) = mismatch().ask(Request::Status);
    let waiting = waiting.header(bytes[..3].try_into().unwrap())?;
    assert!(waiting.length() <= 512);
    waiting.text(&bytes[3..])
}

#[test]
fn answers_have_fixed_bytes() {
    assert_eq!(send_answer(Status::Fine, ""), [1, 0, 0]);
    assert_eq!(
        send_answer(Status::Failed, "No é"),
        b"\x02\x00\x05No \xC3\xA9"
    );
    assert_eq!(send_answer(Status::UnknownRequest, "x"), [3, 0, 1, b'x']);
    assert_eq!(send_answer(Status::InUse, ""), [4, 0, 0]);
    assert_eq!(
        read_answer(b"\x02\x00\x05No \xC3\xA9").unwrap(),
        Answer {
            status: Some(Status::Failed),
            text: "No é".into()
        }
    );
    for (byte, status) in [
        (1, Status::Fine),
        (2, Status::Failed),
        (3, Status::UnknownRequest),
        (4, Status::InUse),
    ] {
        let answer = read_answer(&[byte, 0, 0]).unwrap();
        assert_eq!((answer.status, answer.text.as_str()), (Some(status), ""));
    }
}

#[test]
fn an_unknown_status_still_shows_its_text() {
    for status in (0..=u8::MAX).filter(|status| !(1..=4).contains(status)) {
        let answer = read_answer(&[status, 0, 2, b'h', b'i']).unwrap();
        assert_eq!((answer.status, answer.text.as_str()), (None, "hi"));
    }
}

#[test]
fn answers_of_the_wrong_length_are_refused() {
    let mut longest = vec![1, 2, 0];
    longest.extend([b'a'; 512]);
    assert_eq!(read_answer(&longest).unwrap().text.len(), 512);
    for header in [[1, 2, 1], [1, 255, 255], [9, 128, 0]] {
        assert!(mismatch().ask(Request::Status).1.header(header).is_err());
    }
    assert!(read_answer(&longest[..514]).is_err());
    longest.push(b'a');
    assert!(read_answer(&longest).is_err());
}

#[test]
fn text_is_cut_between_characters_and_cleaned() {
    // 511 bytes and then a character of 2 bytes, which does not fit.
    let sent = send_answer(Status::Failed, &format!("{}é", "a".repeat(511)));
    assert_eq!(sent[..3], [2, 1, 255]);
    assert_eq!(sent.len(), 3 + 511);

    let sent = send_answer(Status::Failed, "one\r\ntwo\0\u{1b}[31m\u{85}");
    assert_eq!(sent[3..], *b"one  two  [31m ");
    let received = read_answer(b"\x02\x00\x06a\n\x1b\xFF\x7Fb").unwrap();
    assert_eq!(received.text, "a  \u{FFFD} b");
}

#[test]
fn key_text_is_fixed_and_forgives_what_copying_adds() {
    assert_eq!(key().to_text(), KEY_TEXT);
    let one_per_line: String = KEY_TEXT.chars().map(|c| format!("{c}\r\n")).collect();
    for text in [
        KEY_TEXT.to_string(),
        KEY_TEXT.to_uppercase(),
        KEY_TEXT.replace(' ', ""),
        format!("\t {}\u{A0}\r\n", KEY_TEXT.replace(' ', "\r\n")),
        one_per_line,
        KEY_TEXT.replace(' ', "-"),
        KEY_TEXT.replace(' ', "\u{2010}\u{2011}"),
        format!(
            "\u{FEFF}{}\u{2060}",
            KEY_TEXT.replace(' ', "\u{200B}\u{200C}\u{200D}")
        ),
    ] {
        let read: HostKey = text.parse().unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(read.to_text(), KEY_TEXT);
    }
}

#[test]
fn key_text_with_a_mistake_is_refused() {
    // Every single wrong digit.
    for (index, right) in KEY_TEXT.char_indices().filter(|(_, c)| *c != ' ') {
        for wrong in "0123456789abcdef".chars().filter(|wrong| *wrong != right) {
            let mut text = KEY_TEXT.to_string();
            text.replace_range(index..=index, &wrong.to_string());
            assert!(text.parse::<HostKey>().is_err());
        }
    }
    // Two groups the wrong way round.
    let swapped = KEY_TEXT.replacen("00010203 04050607", "04050607 00010203", 1);
    assert!(swapped.parse::<HostKey>().is_err());

    for text in [
        "",
        " \r\n",
        &KEY_TEXT[..KEY_TEXT.len() - 1],
        &KEY_TEXT[..71],
        &format!("{KEY_TEXT}0"),
        &KEY_TEXT.repeat(1000),
        &KEY_TEXT.replacen('0', "O", 1),
        &KEY_TEXT.replacen('0', "é", 1),
        &KEY_TEXT.replacen('0', "\0", 1),
    ] {
        let error = text
            .parse::<HostKey>()
            .err()
            .expect("a bad key was accepted");
        assert!(!error.contains("0405"), "the error repeats the key");
    }
}

#[test]
fn text_around_the_key_is_explained() {
    for text in [format!("Host key: {KEY_TEXT}"), format!("{KEY_TEXT} 0")] {
        let error = text.parse::<HostKey>().err().unwrap();
        assert!(error.ends_with("Copy only the key."), "{error}");
    }
}

/// One try with the right or the wrong key, `at` seconds after the start.
fn attempt(slow_down: &mut SlowDown, from: IpAddr, start: Instant, at: u64, right: bool) -> u8 {
    let key_used = if right { key() } else { wrong_key() };
    let (proof, _) = start_client(&key_used, &EXPORTED);
    let now = start + Duration::from_secs(at);
    match check_client(&key(), &EXPORTED, &proof, slow_down, from, now) {
        HostCheck::Proved { reply, .. } => reply[0],
        HostCheck::Refused { reply } => reply[0],
    }
}

#[test]
fn repeated_wrong_keys_wait_longer_but_never_too_long() {
    let (slow_down, start) = (&mut SlowDown::default(), Instant::now());
    let mut at = 100;
    for _ in 0..2 {
        assert_eq!(attempt(slow_down, OWNER, start, at, false), 2);
    }
    // The third is the last free one. Each wrong key from then on is followed by a wait.
    for wait in [1, 2, 4, 8, 16, 30, 30, 30] {
        assert_eq!(attempt(slow_down, OWNER, start, at, false), 2);
        // Trying during the wait does not make it longer.
        for _ in 0..10 {
            assert_eq!(attempt(slow_down, OWNER, start, at, false), 3);
        }
        assert_eq!(attempt(slow_down, OWNER, start, at + wait - 1, false), 3);
        at += wait;
    }
    assert_eq!(attempt(slow_down, OWNER, start, at, false), 2);
    // The right key works at once, even during a wait, and clears the mistakes.
    assert_eq!(attempt(slow_down, OWNER, start, at, true), 1);
    for _ in 0..3 {
        assert_eq!(attempt(slow_down, OWNER, start, at, false), 2);
    }
    assert_eq!(attempt(slow_down, OWNER, start, at, false), 3);
}

#[test]
fn a_very_large_number_of_wrong_keys_does_not_overflow() {
    let (slow_down, start) = (&mut SlowDown::default(), Instant::now());
    for turn in 0..200 {
        assert_eq!(attempt(slow_down, OWNER, start, turn * 30, false), 2);
    }
    assert_eq!(attempt(slow_down, OWNER, start, 199 * 30 + 29, false), 3);
    assert_eq!(attempt(slow_down, OWNER, start, 200 * 30, false), 2);
}

#[test]
fn a_wrong_key_from_the_owners_address_does_not_lock_out_the_owner() {
    let (slow_down, start) = (&mut SlowDown::default(), Instant::now());
    for at in 0..1000 {
        for _ in 0..5 {
            attempt(slow_down, OWNER, start, at, false);
        }
        assert_eq!(attempt(slow_down, OWNER, start, at, false), 3);
        assert_eq!(attempt(slow_down, OWNER, start, at, true), 1);
    }
}

#[test]
fn mistakes_are_forgotten_after_a_while() {
    let (slow_down, start) = (&mut SlowDown::default(), Instant::now());
    for at in [0, 0, 0, 1, 3] {
        assert_eq!(attempt(slow_down, OWNER, start, at, false), 2);
    }
    for _ in 0..3 {
        assert_eq!(attempt(slow_down, OWNER, start, 603, false), 2);
    }
    assert_eq!(attempt(slow_down, OWNER, start, 603, false), 3);
}

#[test]
fn other_addresses_do_not_lock_out_the_owner() {
    let (slow_down, start) = (&mut SlowDown::default(), Instant::now());
    for number in 0..1000u32 {
        let attacker = IpAddr::V4(Ipv4Addr::from(0x0A00_0000 + number));
        for _ in 0..3 {
            assert_eq!(attempt(slow_down, attacker, start, 0, false), 2);
        }
        assert_eq!(attempt(slow_down, attacker, start, 0, false), 3);
        assert_eq!(attempt(slow_down, OWNER, start, 0, true), 1);
    }
    // Only the latest are remembered, so memory stays small. Latest first, because a wrong key
    // from a forgotten address replaces the oldest.
    let waiting = (0..1000u32)
        .rev()
        .map(|number| IpAddr::V4(Ipv4Addr::from(0x0A00_0000 + number)))
        .filter(|from| attempt(slow_down, *from, start, 0, false) == 3)
        .count();
    assert_eq!(waiting, MAX_ADDRESSES);
}

#[test]
fn an_ipv4_address_written_as_ipv6_is_the_same_address() {
    let (slow_down, start) = (&mut SlowDown::default(), Instant::now());
    let IpAddr::V4(owner) = OWNER else {
        unreachable!()
    };
    let as_ipv6 = IpAddr::V6(owner.to_ipv6_mapped());
    for from in [OWNER, as_ipv6, OWNER] {
        assert_eq!(attempt(slow_down, from, start, 0, false), 2);
    }
    assert_eq!(attempt(slow_down, as_ipv6, start, 0, false), 3);
}
