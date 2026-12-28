//! The host key check and the version check. **Their format never changes**, because they run
//! before the two sides know that their versions match.
//!
//! # Order
//!
//! All of it runs on the first two-way stream, which the client opens inside a TLS 1.3 session
//! with [`ALPN`] and without early data. Numbers are big-endian. Every length is known before
//! reading, so read exactly that many bytes and never wait for the end of the stream.
//!
//! | From | Bytes | Meaning |
//! |---|---|---|
//! | client | 32 | the client's proof |
//! | host | 1 | the result: [`RESULT_OK`], [`RESULT_WRONG_KEY`] or [`RESULT_TRY_LATER`] |
//! | host | 32 | the host's proof, only after [`RESULT_OK`] |
//! | both | 12 | their own version, as three `u32`, without waiting for the other's |
//!
//! If the versions match, both sides hold a [`Ready`] and the stream carries on as the control
//! stream. If not, the client may ask one thing, and then the connection ends:
//!
//! | From | Bytes | Meaning |
//! |---|---|---|
//! | client | 1 | a [`Request`] |
//! | host | 1 | a [`Status`] |
//! | host | 2 | the length of the text, at most [`MAX_TEXT`] |
//! | host | that many | UTF-8 text for the owner |
//!
//! Each step gives the next one, so none can be skipped, and takes an array of exactly the bytes
//! to read for it.
//!
//! # Who closes
//!
//! Closing a QUIC connection drops bytes that have not arrived. So whoever receives the last
//! message closes the connection, and its sender waits for that, but at most 5 seconds. The last
//! message always goes to the client: a refusal, a host's proof that is wrong, a version it asks
//! nothing about, or the text of the answer.
//!
//! # The cryptography
//!
//! Every release must keep offering and accepting all of these with [`ALPN`], or it could not
//! reach an old host to update it. It may offer others too.
//!
//! | | |
//! |---|---|
//! | QUIC | version 1 (RFC 9000) |
//! | TLS | 1.3 |
//! | Cipher suite | `TLS_AES_128_GCM_SHA256` |
//! | Key exchange group | `x25519` |
//! | Certificate | X.509 with an ECDSA P-256 key, signing as `ecdsa_secp256r1_sha256` |
//!
//! The client accepts any certificate, but must verify the host's TLS handshake signature.
//!
//! To change the cryptography later, offer a new ALPN name beside the old one. Two sides that
//! both know the new name use it, and the old name stays for old hosts.
//!
//! # The proofs
//!
//! A proof is HMAC-SHA256 with the host key over the side's label and [`EXPORTED_BYTES`] bytes
//! exported from the TLS session with [`EXPORTER_LABEL`] and an empty context. Every session
//! exports different bytes, so a proof is worthless in any other session, and the labels stop one
//! side's proof from being sent back as the other's.
//!
//! # Room for later
//!
//! - A result this version does not know is a refusal. Whatever follows it is not read.
//! - A request this version does not know is answered with [`Status::UnknownRequest`].
//! - A status this version does not know still comes with its text. It means the same as
//!   [`Status::Fine`]: the client shows the text, and goes on waiting for as long as it does for an
//!   update. So a new status can never mean that the client must stop.
//!
//! # Rules for the caller
//!
//! - Until the client holds a [`Proved`], it knows nothing about who answered. Anyone can send
//!   "wrong key", so never delete the saved key because of a refusal.
//! - Before that, keep everything that names the PC or the owner out of the connection, such as
//!   in the certificate or the TLS server name.
//! - Without a [`Ready`], allow no other stream or datagram. Close if a step takes too long,
//!   also after the key check.
//! - A host that is in use still answers other connections up to here. None of them may end a
//!   session before the versions match.
//! - Until then a client can only learn the host's version, ask how its update stands, and ask it to
//!   check. What else it sends is never read, and the connection ends with the answer.
//!
//! # What all versions share
//!
//! **Everything on this page is hard to change**, because a client must be able to update a host of
//! any age: the order, the lengths, the cryptography, and the numbers and meanings of [`Request`]
//! and [`Status`]. Hosts since 0.1.2 are installed with it. Everything after the version check may
//! change with each release.
//!
//! What a client can rely on, also from a host of version 0.1.6:
//!
//! - [`Request::Check`] once, and then [`Request::Status`] every few seconds on a new connection
//!   each, until the versions match or the client gives up.
//! - [`Status::Failed`] is only for a version that was rolled back, or if the host is overloaded. It
//!   ends the waiting. That the host found nothing newer, or could not download it, is never final,
//!   because a slow check may not have seen the newest release yet. It is [`Status::Fine`], and the
//!   text says it, but not from a host up to 0.1.6.
//! - After [`Request::Retry`], the next answers of a host up to 0.1.6 can still be about the failure
//!   before it.

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use wr_connect_update::Version;

/// The only TLS application protocol name.
pub const ALPN: &[u8] = b"wr-connect";
/// RFC 5705 sets aside labels that begin with "EXPERIMENTAL" for private use.
pub const EXPORTER_LABEL: &[u8] = b"EXPERIMENTAL WR-Connect host key check";
pub const EXPORTED_BYTES: usize = 32;
pub const CLIENT_LABEL: &[u8] = b"WR-Connect client proof";
pub const HOST_LABEL: &[u8] = b"WR-Connect host proof";
pub const PROOF_BYTES: usize = 32;
pub const VERSION_BYTES: usize = 12;

pub const RESULT_OK: u8 = 1;
pub const RESULT_WRONG_KEY: u8 = 2;
/// Also a wrong key, after too many others. The right key is always let in.
pub const RESULT_TRY_LATER: u8 = 3;

/// Longest text in an answer, in bytes.
pub const MAX_TEXT: usize = 512;

const KEY_BYTES: usize = 32;
const CHECKSUM_BYTES: usize = 4;
const KEY_DIGITS: usize = 2 * (KEY_BYTES + CHECKSUM_BYTES);

/// The secret that both sides know. It has no `Debug` or `Display`, so it cannot be logged by
/// mistake.
///
/// It must be random. Someone who pretends to be the host gets a proof to test guesses against,
/// which is hopeless for 32 random bytes but not for a password.
pub struct HostKey([u8; KEY_BYTES]);

impl HostKey {
    /// `bytes` must come from the system's secure random numbers.
    pub fn from_random(bytes: [u8; KEY_BYTES]) -> Self {
        Self(bytes)
    }

    /// The key to show, copy or store: 9 groups of 8 hexadecimal digits. The last group is a
    /// checksum, which catches typing mistakes.
    pub fn to_text(&self) -> String {
        let mut text = String::with_capacity(KEY_DIGITS + 8);
        for (index, byte) in self.0.iter().chain(&self.checksum()).enumerate() {
            if index > 0 && index % 4 == 0 {
                text.push(' ');
            }
            text.push_str(&format!("{byte:02x}"));
        }
        text
    }

    fn checksum(&self) -> [u8; CHECKSUM_BYTES] {
        let hash = Sha256::new()
            .chain_update(b"WR-Connect key checksum")
            .chain_update(self.0)
            .finalize();
        std::array::from_fn(|index| hash[index])
    }

    fn proof(&self, label: &[u8], exported: &[u8; EXPORTED_BYTES]) -> [u8; PROOF_BYTES] {
        Hmac::<Sha256>::new_from_slice(&self.0)
            .expect("HMAC takes a key of any length")
            .chain_update(label)
            .chain_update(exported)
            .finalize()
            .into_bytes()
            .into()
    }
}

/// Reads [`HostKey::to_text`] in upper or lower case, with spaces, line ends, hyphens and the
/// invisible characters that copying can add anywhere. The error never repeats any of the text.
impl FromStr for HostKey {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let mut bytes = [0; KEY_BYTES + CHECKSUM_BYTES];
        let mut digits = 0;
        for character in text.chars().filter(|character| !is_skipped(*character)) {
            let digit = character.to_digit(16).ok_or(
                "The key may only have the digits 0-9 and the letters a-f. Copy only the key.",
            )?;
            if digits == KEY_DIGITS {
                return Err("The key is too long. Copy only the key.".into());
            }
            bytes[digits / 2] = bytes[digits / 2] << 4 | digit as u8;
            digits += 1;
        }
        if digits < KEY_DIGITS {
            return Err("The key is not complete. Copy all of it.".into());
        }
        let key = Self(std::array::from_fn(|index| bytes[index]));
        if key.checksum() != bytes[KEY_BYTES..] {
            return Err("The key has a mistake in it. Check it against the host.".into());
        }
        Ok(key)
    }
}

fn is_skipped(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '-' | '\u{2010}' | '\u{2011}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}'
        )
}

/// Why the client must stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    WrongKey,
    TryLater,
    /// A result from a later version.
    Other(u8),
    /// It said yes, but could not prove that it knows the key.
    NotTheHost,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::WrongKey => write!(f, "The host says that the host key is wrong."),
            Self::TryLater => write!(
                f,
                "The host says that the host key is wrong, like others before it. Check the key, \
                 then try again in {} seconds.",
                MAX_WAIT.as_secs()
            ),
            Self::Other(result) => write!(
                f,
                "The host refused the connection for a reason that this version does not know \
                 ({result}). Update WR-Connect."
            ),
            Self::NotTheHost => write!(
                f,
                "The computer that answered does not know the host key, so it is not your host."
            ),
        }
    }
}

impl std::error::Error for Refused {}

/// The client's first step: the proof to send, and what to do with the reply.
pub fn start_client(
    key: &HostKey,
    exported: &[u8; EXPORTED_BYTES],
) -> ([u8; PROOF_BYTES], AwaitResult) {
    let host_proof = key.proof(HOST_LABEL, exported);
    (
        key.proof(CLIENT_LABEL, exported),
        AwaitResult(AwaitHostProof { host_proof }),
    )
}

/// The client waits for the result.
pub struct AwaitResult(AwaitHostProof);

impl AwaitResult {
    pub fn result(self, [result]: [u8; 1]) -> Result<AwaitHostProof, Refused> {
        match result {
            RESULT_OK => Ok(self.0),
            RESULT_WRONG_KEY => Err(Refused::WrongKey),
            RESULT_TRY_LATER => Err(Refused::TryLater),
            other => Err(Refused::Other(other)),
        }
    }
}

/// The client was let in, and waits for the host to prove itself too.
pub struct AwaitHostProof {
    host_proof: [u8; PROOF_BYTES],
}

impl AwaitHostProof {
    pub fn host_proof(self, proof: &[u8; PROOF_BYTES]) -> Result<Proved, Refused> {
        if self.host_proof.ct_eq(proof).into() {
            Ok(Proved(()))
        } else {
            Err(Refused::NotTheHost)
        }
    }
}

/// What the host found. Send the reply in either case.
pub enum HostCheck {
    Proved {
        reply: [u8; 1 + PROOF_BYTES],
        proved: Proved,
    },
    /// Close the connection after the reply.
    Refused { reply: [u8; 1] },
}

/// The host's first step, once it has read the client's proof. `from` is the client's address.
pub fn check_client(
    key: &HostKey,
    exported: &[u8; EXPORTED_BYTES],
    proof: &[u8; PROOF_BYTES],
    slow_down: &mut SlowDown,
    from: IpAddr,
    now: Instant,
) -> HostCheck {
    if !bool::from(key.proof(CLIENT_LABEL, exported).ct_eq(proof)) {
        let result = if slow_down.must_wait(from, now) {
            RESULT_TRY_LATER
        } else {
            slow_down.wrong_key(from, now);
            RESULT_WRONG_KEY
        };
        return HostCheck::Refused { reply: [result] };
    }
    slow_down.right_key(from);
    let mut reply = [RESULT_OK; 1 + PROOF_BYTES];
    reply[1..].copy_from_slice(&key.proof(HOST_LABEL, exported));
    HostCheck::Proved {
        reply,
        proved: Proved(()),
    }
}

/// The other side knows the host key. Only the checks above can make one:
///
/// ```compile_fail
/// let proved = wr_connect_protocol::handshake::Proved(());
/// ```
pub struct Proved(());

impl Proved {
    /// The bytes to send at once. `ours` is [`wr_connect_update::VERSION`] except in tests.
    pub fn send_version(self, ours: Version) -> ([u8; VERSION_BYTES], AwaitVersion) {
        let mut bytes = [0; VERSION_BYTES];
        bytes[..4].copy_from_slice(&ours.major.to_be_bytes());
        bytes[4..8].copy_from_slice(&ours.minor.to_be_bytes());
        bytes[8..].copy_from_slice(&ours.patch.to_be_bytes());
        (bytes, AwaitVersion { ours })
    }
}

/// Either side waits for the other's version.
pub struct AwaitVersion {
    ours: Version,
}

impl AwaitVersion {
    pub fn version(self, theirs: &[u8; VERSION_BYTES]) -> Versions {
        let number = |part: usize| u32::from_be_bytes(theirs.as_chunks::<4>().0[part]);
        let theirs = Version {
            major: number(0),
            minor: number(1),
            patch: number(2),
        };
        if theirs == self.ours {
            Versions::Same(Ready(()))
        } else {
            Versions::Different(Mismatch { theirs })
        }
    }
}

pub enum Versions {
    Same(Ready),
    Different(Mismatch),
}

/// Both checks passed. Require one wherever other messages, streams or datagrams begin.
/// Only the checks above can make one:
///
/// ```compile_fail
/// let ready = wr_connect_protocol::handshake::Ready(());
/// ```
pub struct Ready(());

/// The other side has the key but another version. The older side is the one to update.
/// Only the checks above can make one:
///
/// ```compile_fail
/// # use wr_connect_protocol::handshake::Mismatch;
/// let mismatch = Mismatch { theirs: wr_connect_update::VERSION };
/// ```
pub struct Mismatch {
    theirs: Version,
}

impl Mismatch {
    pub fn theirs(&self) -> Version {
        self.theirs
    }

    /// For the client: the byte to send. It can ask once per connection.
    pub fn ask(self, request: Request) -> ([u8; 1], AwaitAnswer) {
        ([request as u8], AwaitAnswer(()))
    }

    /// For the host: reads the client's request. The error is the whole answer to one that this
    /// version does not know.
    pub fn request(self, [request]: [u8; 1]) -> Result<Asked, Vec<u8>> {
        let request = match request {
            1 => Request::Status,
            2 => Request::Check,
            3 => Request::Retry,
            4 => Request::TakeOver,
            _ => {
                let text = "The host is too old to understand this request.";
                return Err(answer(Status::UnknownRequest, text));
            }
        };
        Ok(Asked {
            request,
            theirs: self.theirs,
        })
    }
}

/// All that a client may ask of a host with another version. While a computer is connected, the host
/// answers the others with [`Status::InUse`], and the update that `Check` or `Retry` asks for waits
/// until that computer is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Request {
    /// How is the update going?
    Status = 1,
    /// Check for an update now.
    Check = 2,
    /// Try again the version that was rolled back.
    Retry = 3,
    /// The same as `Check`. Hosts up to 0.1.6 also end the session of the computer that is
    /// connected, so clients never send it to a host with another version.
    TakeOver = 4,
}

/// How the host's update stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    /// The host may still update. Show the text, and connect again in a while to see whether the
    /// version has changed.
    Fine = 1,
    /// The update failed or was rolled back. The text says why. Offer *Try again*, which sends
    /// [`Request::Retry`].
    ///
    /// Only for a failed version that is the client's own ([`Asked::theirs`]) or newer. After an
    /// older one failed, the client's version may still work, so the answer is `Fine`.
    Failed = 2,
    /// The host is too old for this request.
    UnknownRequest = 3,
    /// Another computer is connected, which holds the update back. This goes before `Fine` and
    /// `Failed`.
    InUse = 4,
}

/// The host has a request to answer. Only the checks above can make one:
///
/// ```compile_fail
/// # use wr_connect_protocol::handshake::{Asked, Request};
/// let asked = Asked { request: Request::Check, theirs: wr_connect_update::VERSION };
/// ```
pub struct Asked {
    request: Request,
    theirs: Version,
}

impl Asked {
    pub fn request(&self) -> Request {
        self.request
    }

    /// The client's version.
    pub fn theirs(&self) -> Version {
        self.theirs
    }

    /// The bytes to send. Text that is too long is cut off.
    pub fn answer(self, status: Status, text: &str) -> Vec<u8> {
        answer(status, text)
    }
}

fn answer(status: Status, text: &str) -> Vec<u8> {
    let text = one_line(text);
    let text = &text[..text.floor_char_boundary(MAX_TEXT)];
    let mut bytes = vec![status as u8];
    bytes.extend((text.len() as u16).to_be_bytes());
    bytes.extend(text.as_bytes());
    bytes
}

/// Control characters could upset a log or a terminal.
fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// The client waits for the status and the length of the text.
pub struct AwaitAnswer(());

impl AwaitAnswer {
    pub fn header(self, [status, length @ ..]: [u8; 3]) -> Result<AwaitText, String> {
        let length = usize::from(u16::from_be_bytes(length));
        if length > MAX_TEXT {
            return Err("The host sent an answer that is too long.".into());
        }
        let status = match status {
            1 => Some(Status::Fine),
            2 => Some(Status::Failed),
            3 => Some(Status::UnknownRequest),
            4 => Some(Status::InUse),
            _ => None,
        };
        Ok(AwaitText { status, length })
    }
}

/// The client waits for the text.
pub struct AwaitText {
    status: Option<Status>,
    length: usize,
}

impl AwaitText {
    /// How many bytes to read, from 0 to [`MAX_TEXT`].
    pub fn length(&self) -> usize {
        self.length
    }

    /// Damaged text is repaired rather than refused, since it may be all that explains a problem.
    pub fn text(self, bytes: &[u8]) -> Result<Answer, String> {
        if bytes.len() != self.length {
            return Err("The host's answer has the wrong length.".into());
        }
        Ok(Answer {
            status: self.status,
            text: one_line(&String::from_utf8_lossy(bytes)),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// `None` is a status from a later version. Treat it like [`Status::Fine`].
    pub status: Option<Status>,
    /// One line without control characters. It may be empty.
    pub text: String,
}

/// Wrong keys from one address before it has to wait.
pub const FREE_TRIES: u32 = 3;
/// The longest wait. It starts at one second and doubles with each further wrong key.
pub const MAX_WAIT: Duration = Duration::from_secs(30);
/// An address without a wrong key for this long starts afresh.
pub const FORGET_AFTER: Duration = Duration::from_secs(10 * 60);
/// How many addresses are remembered. One more replaces the one that was wrong longest ago.
pub const MAX_ADDRESSES: usize = 64;

/// Slows down repeated wrong keys. The host keeps one for all connections. The right key never
/// has to wait, even from an address that others with a wrong key share.
///
/// The key is far too long to guess, so this only keeps a faulty or hostile client from filling
/// the log: do not log a [`RESULT_TRY_LATER`]. Each address waits only for its own mistakes, never
/// longer than [`MAX_WAIT`], and tries made during a wait do not make it longer.
#[derive(Default)]
pub struct SlowDown {
    addresses: Vec<Mistakes>,
}

struct Mistakes {
    from: IpAddr,
    count: u32,
    last: Instant,
}

impl Mistakes {
    fn wait(&self) -> Duration {
        match self.count.checked_sub(FREE_TRIES) {
            None => Duration::ZERO,
            Some(extra) => Duration::from_secs(2u64.saturating_pow(extra)).min(MAX_WAIT),
        }
    }
}

impl SlowDown {
    fn must_wait(&self, from: IpAddr, now: Instant) -> bool {
        // An IPv4 address can also arrive written as an IPv6 one.
        let from = from.to_canonical();
        self.addresses.iter().any(|mistakes| {
            mistakes.from == from && now.saturating_duration_since(mistakes.last) < mistakes.wait()
        })
    }

    fn wrong_key(&mut self, from: IpAddr, now: Instant) {
        let from = from.to_canonical();
        self.addresses
            .retain(|mistakes| now.saturating_duration_since(mistakes.last) < FORGET_AFTER);
        let known = self.addresses.iter().position(|known| known.from == from);
        // The list is in order of the last mistake, so the first is the oldest.
        let count = match known {
            Some(index) => self.addresses.remove(index).count,
            None => {
                if self.addresses.len() == MAX_ADDRESSES {
                    self.addresses.remove(0);
                }
                0
            }
        };
        self.addresses.push(Mistakes {
            from,
            count: count.saturating_add(1),
            last: now,
        });
    }

    fn right_key(&mut self, from: IpAddr) {
        let from = from.to_canonical();
        self.addresses.retain(|mistakes| mistakes.from != from);
    }
}
