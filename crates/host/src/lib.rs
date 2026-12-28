//! The parts of the host program that tests can reach. The parts that need Windows services,
//! rights and prompts are in the program's own `win` module.

pub mod address;
pub mod args;
pub mod config;
pub mod embedded;
pub mod files;
pub mod firewall;
pub mod input;
pub mod install;
pub mod key;
pub mod link;
pub mod proof_steps;
pub mod roles;
#[cfg(windows)]
pub mod run;
pub mod security;
pub mod smart_app_control;
#[cfg(windows)]
pub mod tailscale;
#[cfg(windows)]
pub mod video;
