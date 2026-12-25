//! The other programs carried inside the host's `.exe`, put there by `build.rs`.

use wr_connect_update::Outcome;

// Defines KEEPER and PROOF, each an `Option<&[u8]>`.
include!(concat!(env!("OUT_DIR"), "/embedded.rs"));

/// The keeper program, which the installer writes to Program Files.
pub fn keeper_exe() -> Outcome<&'static [u8]> {
    KEEPER.ok_or_else(|| missing("keeper, so it cannot install"))
}

/// The M0 proof program, started only from the menu.
pub fn proof_exe() -> Outcome<&'static [u8]> {
    PROOF.ok_or_else(|| missing("screen test, so it cannot run it"))
}

fn missing(what: &str) -> String {
    format!(
        "This is a development build without the {what}. \
         Use a host program made by the release command."
    )
}
