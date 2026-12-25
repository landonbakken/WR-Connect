//! What every WR-Connect program shares: names, the version, update checks and the contract
//! between the keeper and the host.
//!
//! Works on Windows and Linux, because the client will use it too. It never touches the network.

#![forbid(unsafe_code)]

pub mod contract;
pub mod keys;
pub mod layout;
pub mod manifest;
pub mod source;
pub mod state;
pub mod version;

pub use version::{VERSION, Version};

/// The one place the product name lives. Also the folder name and the Windows service name,
/// so it cannot change after the first install.
pub const PRODUCT: &str = "WR-Connect";

/// True in a program built by the release command, which sets `WR_CONNECT_RELEASE=1` for the
/// whole build. Such a build fails if a signing key or an embedded program is missing.
/// This is not the same as `cargo build --release`.
pub const RELEASE_BUILD: bool = option_env!("WR_CONNECT_RELEASE").is_some();

/// Either a result or a plain-English reason, ready to show to the owner.
pub type Outcome<T> = Result<T, String>;

/// For example `WR-Connect host 0.1.0`.
pub fn title(program: &str) -> String {
    let note = if RELEASE_BUILD {
        ""
    } else {
        " (development build)"
    };
    format!("{PRODUCT} {program} {VERSION}{note}")
}

fn not_built_yet<T>(what: &str) -> Outcome<T> {
    Err(format!("{what} is not built yet, so nothing was accepted."))
}
