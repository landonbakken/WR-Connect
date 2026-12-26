//! The programs that the host consists of while it runs: main, network, agent and
//! user helper. All are this same `.exe`.

#[cfg(windows)]
pub mod agent;
#[cfg(windows)]
pub mod desktop;
#[cfg(windows)]
pub mod helper;
#[cfg(windows)]
pub mod leftovers;
#[cfg(windows)]
pub mod log;
pub mod main_loop;
pub mod network;
#[cfg(windows)]
pub mod no_input;
#[cfg(windows)]
pub mod running;
#[cfg(windows)]
pub mod start;
#[cfg(windows)]
pub mod watch;
