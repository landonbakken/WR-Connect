//! The parts of the host program that tests can reach. The parts that need Windows services,
//! rights and prompts are in the program's own `win` module.

pub mod args;
pub mod embedded;
pub mod files;
pub mod input;
pub mod install;
pub mod link;
pub mod proof_steps;
pub mod roles;
pub mod run;
pub mod security;
pub mod smart_app_control;
#[cfg(windows)]
pub mod video;
