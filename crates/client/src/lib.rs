//! The client's parts: decoding, the window and mouse positions.
//!
//! Building it needs FFmpeg and SDL3, which `fetch-libraries` in this folder downloads.

pub mod decode;
pub mod letterbox;
pub mod picture;
pub mod window;
