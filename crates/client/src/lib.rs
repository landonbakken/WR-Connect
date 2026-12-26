//! The client's parts: connecting, decoding, the window, the cursor, mouse positions and input.
//! `session` joins them.
//!
//! Building it needs FFmpeg and SDL3, which `fetch-libraries` in this folder downloads.

pub mod args;
pub mod connect;
pub mod cursor;
pub mod decode;
pub mod input;
pub mod letterbox;
pub mod picture;
pub mod session;
pub mod stats;
pub mod window;
