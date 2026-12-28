//! An invite: one text with all that a guest needs to reach the host, for the owner to send. It is
//! [`START`] and then base64url of these bytes:
//!
//! | Bytes | Meaning |
//! |---|---|
//! | 4 | the host's Tailscale address, IPv4 |
//! | 2 | its port, big-endian |
//! | 32 | the host key |
//! | up to 200 | the Tailscale key, without its `tskey-auth-` |
//! | 4 | a checksum: the start of SHA-256 over [`LABEL`] and all before |
//!
//! Whoever has an unused one can control the host. So nothing here has `Debug`, no error repeats any
//! of it, and it is wiped after use.

use std::net::Ipv4Addr;
use std::str::FromStr;

use sha2::{Digest, Sha256};
use wr_connect_protocol::handshake::HostKey;
use zeroize::Zeroizing;

pub const START: &str = "wrc1-";
const LABEL: &[u8] = b"WR-Connect invite checksum";
/// Of Tailscale's kinds of keys, the one that only lets a computer join.
const AUTH_START: &str = "tskey-auth-";
/// How every one of them begins.
const TAILSCALE_START: &str = "tskey-";
const MAX_AUTH: usize = 200;
const HOST: usize = 4 + 2;
const KEY: usize = 32;
const CHECKSUM: usize = 4;
/// The most characters to take, with room for spaces and line ends.
pub const MAX_TEXT: usize = 1000;

pub const NOT_AN_INVITE: &str = "This is not an invite. An invite begins with wrc1-";
pub const NOT_COMPLETE: &str = "This invite is not complete. Copy all of it.";
pub const NOT_USABLE: &str = "This invite cannot be used. Ask for a new one.";
pub const NOT_AN_AUTH_KEY: &str =
    "This is not the key from Tailscale. Copy all of it. It begins with tskey-auth-";

/// A key that lets one computer into the owner's Tailscale network.
pub struct AuthKey(Zeroizing<String>);

impl AuthKey {
    /// Only letters, digits and hyphens.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn after_start(&self) -> &str {
        &self.0[AUTH_START.len()..]
    }
}

impl FromStr for AuthKey {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = without_spaces(text);
        let good = |rest: &str| {
            (1..=MAX_AUTH).contains(&rest.len())
                && rest.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        };
        match text.strip_prefix(AUTH_START).is_some_and(good) {
            true => Ok(Self(text)),
            false => Err(NOT_AN_AUTH_KEY),
        }
    }
}

pub struct Invite {
    host: Ipv4Addr,
    port: u16,
    pub key: HostKey,
    pub auth: AuthKey,
}

impl Invite {
    /// `None` if a guest could not reach a host there.
    pub fn new(host: Ipv4Addr, port: u16, key: HostKey, auth: AuthKey) -> Option<Self> {
        (is_tailscale(host) && port > 0).then_some(Self {
            host,
            port,
            key,
            auth,
        })
    }

    pub fn address(&self) -> (Ipv4Addr, u16) {
        (self.host, self.port)
    }

    pub fn to_text(&self) -> Zeroizing<String> {
        let auth = self.auth.after_start().as_bytes();
        let mut bytes = Zeroizing::new(Vec::with_capacity(HOST + KEY + auth.len() + CHECKSUM));
        bytes.extend(self.host.octets());
        bytes.extend(self.port.to_be_bytes());
        bytes.extend(*key_bytes(&self.key));
        bytes.extend(auth);
        let checksum = checksum(&bytes);
        bytes.extend(checksum);
        encode(&bytes)
    }
}

/// Ignores the spaces, line ends and invisible characters that messages add.
impl FromStr for Invite {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = without_spaces(text);
        let digits = text.strip_prefix(START).ok_or(NOT_AN_INVITE)?;
        let bytes = decode(digits).ok_or(NOT_COMPLETE)?;
        let (bytes, sum) = bytes.split_last_chunk::<CHECKSUM>().ok_or(NOT_COMPLETE)?;
        if checksum(bytes) != *sum {
            return Err(NOT_COMPLETE);
        }
        let (&[a, b, c, d, high, low], rest) =
            bytes.split_first_chunk::<HOST>().ok_or(NOT_USABLE)?;
        let (key, auth) = rest.split_first_chunk::<KEY>().ok_or(NOT_USABLE)?;
        let auth = std::str::from_utf8(auth).map_err(|_| NOT_USABLE)?;
        let auth = Zeroizing::new([AUTH_START, auth].concat());
        let auth = auth.parse().map_err(|_| NOT_USABLE)?;
        let port = u16::from_be_bytes([high, low]);
        Self::new([a, b, c, d].into(), port, HostKey::from_random(*key), auth).ok_or(NOT_USABLE)
    }
}

/// Whether it is one of the addresses that Tailscale gives to computers, 100.64.0.0/10.
pub fn is_tailscale(ip: Ipv4Addr) -> bool {
    matches!(ip.octets(), [100, 64..=127, ..])
}

/// Whether this was meant to be an invite.
pub fn is_invite(text: &str) -> bool {
    starts(text, START)
}

/// Whether this was meant to be an invite or a key of Tailscale's, which could both pass for the name
/// of a computer.
pub fn is_secret(text: &str) -> bool {
    is_invite(text) || starts(text, TAILSCALE_START)
}

fn starts(text: &str, start: &str) -> bool {
    let text = text.trim_start().as_bytes();
    text.get(..start.len())
        .is_some_and(|text| text.eq_ignore_ascii_case(start.as_bytes()))
}

fn without_spaces(text: &str) -> Zeroizing<String> {
    let skipped = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '\u{AD}' | '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FEFF}'
            )
    };
    // As large as it can get, because growing would leave a copy behind.
    let mut kept = Zeroizing::new(String::with_capacity(text.len()));
    kept.extend(text.chars().filter(|c| !skipped(*c)));
    kept
}

/// The key gives itself only as text: hexadecimal, with a checksum of its own at the end.
fn key_bytes(key: &HostKey) -> Zeroizing<[u8; KEY]> {
    let text = Zeroizing::new(key.to_text());
    let mut bytes = Zeroizing::new([0; KEY]);
    let digits = text.chars().filter_map(|c| c.to_digit(16));
    for (index, digit) in digits.take(2 * KEY).enumerate() {
        bytes[index / 2] = bytes[index / 2] << 4 | digit as u8;
    }
    bytes
}

fn checksum(bytes: &[u8]) -> [u8; CHECKSUM] {
    let hash = Sha256::new()
        .chain_update(LABEL)
        .chain_update(bytes)
        .finalize();
    std::array::from_fn(|index| hash[index])
}

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode(bytes: &[u8]) -> Zeroizing<String> {
    let length = START.len() + bytes.len().div_ceil(3) * 4;
    let mut text = Zeroizing::new(String::with_capacity(length));
    text.push_str(START);
    for three in bytes.chunks(3) {
        let part = |index| u32::from(three.get(index).copied().unwrap_or(0));
        let bits = part(0) << 16 | part(1) << 8 | part(2);
        for index in 0..=three.len() {
            let digit = bits >> (18 - 6 * index) & 63;
            text.push(DIGITS[digit as usize].into());
        }
    }
    text
}

fn decode(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(text.len()));
    let (mut bits, mut count) = (0, 0);
    for c in text.bytes() {
        let digit = DIGITS.iter().position(|digit| *digit == c)?;
        bits = bits << 6 | digit;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    (count < 6 && bits == 0).then_some(bytes)
}
