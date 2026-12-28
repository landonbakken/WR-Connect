//! The owner's release command. Everything that touches another program, the keyboard or the
//! screen goes through [`World`], so that tests can stand in for git, gh, cargo and curl.

#![forbid(unsafe_code)]

pub mod client;
pub mod keys;
pub mod notices;
pub mod programs;
pub mod publish;
mod world;

pub use world::{Cmd, Output, Real, World};
