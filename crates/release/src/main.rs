//! The owner's command that builds, signs and publishes a release.

#![forbid(unsafe_code)]

// Used once the command is written. Remove these lines then.
use minisign as _;
use serde_json as _;

fn main() {
    println!("{}", wr_connect_update::title("release"));
}
