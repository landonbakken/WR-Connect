//! The programs that the host consists of while it runs: main, network and agent. All are this
//! same `.exe`.

#[cfg(windows)]
pub mod agent;
#[cfg(windows)]
pub mod desktop;
pub mod main_loop;
#[cfg(windows)]
pub mod start;
