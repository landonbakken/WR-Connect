//! The parts of the host program that tests can reach.

// Used once the installer is written. Remove this line then.
#[cfg(windows)]
use windows as _;

pub mod embedded;
