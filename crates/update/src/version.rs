//! Version numbers: exactly three plain numbers, such as `1.2.3`.
//!
//! Prereleases do not exist here, so they can never be installed by mistake. The text form has
//! only digits and dots, so it is safe as a folder name.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

/// The version of this program, from the root `Cargo.toml`.
pub const VERSION: Version = {
    assert!(
        env!("CARGO_PKG_VERSION_PRE").is_empty(),
        "the version in Cargo.toml must be plain, such as 1.2.3"
    );
    Version {
        major: number(env!("CARGO_PKG_VERSION_MAJOR")),
        minor: number(env!("CARGO_PKG_VERSION_MINOR")),
        patch: number(env!("CARGO_PKG_VERSION_PATCH")),
    }
};

const fn number(text: &str) -> u32 {
    match u32::from_str_radix(text, 10) {
        Ok(number) => number,
        Err(_) => panic!("a number in the Cargo.toml version is too large"),
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl FromStr for Version {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parse = || {
            let mut parts = text.split('.').map(|part| part.parse().ok());
            let version = Version {
                major: parts.next()??,
                minor: parts.next()??,
                patch: parts.next()??,
            };
            // Comparing the text refuses a fourth part, "+1" and "01".
            (version.to_string() == text).then_some(version)
        };
        // The text is not repeated, because it may be long and come from outside.
        parse().ok_or_else(|| "a version number is not in the form 1.2.3".into())
    }
}

impl TryFrom<String> for Version {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Version> for String {
    fn from(version: Version) -> String {
        version.to_string()
    }
}
