//! Everything that talks to Windows, apart from the clock in the log and one rename.

pub mod child;
pub mod fetch;
pub mod folders;
pub mod http;
pub mod service;
pub mod world;

use wr_connect_winproc::raw;
