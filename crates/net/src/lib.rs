//! The QUIC connection between the host and the client, on both Windows and Linux.
//!
//! The host's network process uses [`Host`] and the client [`connect`]. Both can be used from
//! ordinary threads: whatever waits says so, and everything else returns at once. Each has one
//! thread of its own that does all of the network's work.
//!
//! # The streams
//!
//! | Stream | Opened by | Priority | Carries |
//! |---|---|---|---|
//! | the first two-way one | client | 2 | the checks in [`wr_connect_protocol::handshake`], then `Opening` and `Welcome`, then control messages |
//! | the first one-way one | client | 3 | `Input` |
//! | the first one-way one | host | 1 | `Cursor` |
//! | the second one-way one | each | the lowest | [`Clip`](wr_connect_protocol::clipboard::Clip) |
//! | every later one-way one | host | -(frame ID) | one video frame, as in [`wr_connect_protocol::video`] |
//!
//! Datagrams from the host carry sound, as in [`wr_connect_protocol::sound`]. QUIC puts them into the
//! next packet, before any stream, and they count for the congestion control like everything else.
//!
//! Neither side lets the other open a one-way stream before both checks have passed, and QUIC
//! itself ends the connection of one that tries. It does the same for every datagram from a client.
//! The client looks at those from the host only after both checks.
//!
//! # What QUIC may not do
//!
//! - No early data (0-RTT): TLS sessions are never resumed, so there is no key to send it with.
//! - No migration: a connection belongs to the two addresses it began with. Tailscale addresses
//!   stay the same when a computer changes networks. On a LAN the client has to connect again.

mod client;
mod clipboard;
mod host;
mod rate;
#[cfg(test)]
mod tests;
mod tls;
mod wire;
mod worker;

pub use client::{
    Client, ClientEvent, ClientEvents, Clips, Connected, Ended, NotConnected, Sound, Video,
    connect, connect_through,
};
pub use host::{Host, HostEvent, HostEvents};
pub use rate::START_KBPS;
pub use worker::PreciseTimers;
