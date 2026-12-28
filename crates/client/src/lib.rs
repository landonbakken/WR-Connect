//! The client's parts: the menu, connecting, decoding, the window, the cursor, mouse positions, input,
//! the session's menu, sound, the clipboard, immersive mode, settings, statistics, updates, and invites
//! for guests.
//! `menu` starts sessions, and `session` joins the rest.
//!
//! Building it needs FFmpeg and SDL3, which `fetch-libraries` in this folder downloads.

pub mod args;
pub mod attempt;
pub mod clipboard;
pub mod connect;
#[cfg(windows)]
pub mod console;
pub mod cursor;
pub mod decode;
pub mod guest;
pub mod immersive;
pub mod input;
pub mod invite;
pub mod letterbox;
#[cfg(windows)]
pub mod media_keys;
pub mod menu;
pub mod picture;
pub mod session;
pub mod session_menu;
pub mod settings;
pub mod sound;
pub mod sound_buffer;
pub mod stats;
pub mod tailscale;
#[cfg(windows)]
pub mod title_bar;
pub mod ui;
pub mod update;
pub mod window;
