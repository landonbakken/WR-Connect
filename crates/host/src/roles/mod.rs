//! The programs that the host consists of while it runs: main, network and agent. All are this
//! same `.exe`.

#[cfg(windows)]
pub mod desktop;
#[cfg(windows)]
pub mod start;
