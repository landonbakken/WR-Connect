//! The client's parts: connecting, decoding, the window, the cursor, mouse positions, input,
//! sound, the clipboard, immersive mode, settings and statistics.
//! `session` joins them.
//!
//! Building it needs FFmpeg and SDL3, which `fetch-libraries` in this folder downloads.

pub mod args;
pub mod clipboard;
pub mod connect;
pub mod cursor;
pub mod decode;
pub mod immersive;
pub mod input;
pub mod letterbox;
#[cfg(windows)]
pub mod media_keys;
pub mod picture;
pub mod session;
pub mod settings;
pub mod sound;
pub mod sound_buffer;
pub mod stats;
pub mod tailscale;
pub mod window;
