//! What the host and client say to each other. Bytes in, values out: no sockets and no clocks.
//!
//! Works on Windows and Linux, because both programs use it.

#![forbid(unsafe_code)]

pub mod clipboard;
pub mod files;
pub mod framing;
pub mod handshake;
pub mod messages;
pub mod sound;
pub mod video;
