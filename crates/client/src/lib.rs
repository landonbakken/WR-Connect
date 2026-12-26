//! The client's parts: decoding, the window, the cursor, mouse positions and input.
//!
//! Building it needs FFmpeg and SDL3, which `fetch-libraries` in this folder downloads.

pub mod cursor;
pub mod decode;
pub mod input;
pub mod letterbox;
pub mod picture;
pub mod window;
