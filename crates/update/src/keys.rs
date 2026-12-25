//! The two public keys that updates are checked against.

use crate::Outcome;
use minisign_verify::PublicKey;

/// The owner's public keys. If either were empty, a release build would not compile and no update
/// would ever be accepted.
///
/// Each is the one-line base64 text of an Ed25519 minisign public key, which starts with `RW`.
/// Public keys are safe to commit; private keys never are.
///
/// **Hard to change after the first install:** the copy that counts is the one in the installed
/// keeper, and an ordinary update replaces only the host. New keys reach a PC only by running a
/// newer installer there, or once a host release can replace the keeper (see
/// [`crate::contract`]), signed with a key the old keeper knows.
pub const PUBLIC_KEYS: PublicKeys = PublicKeys {
    main: "RWTTS2k7NHqJE6dAgSasLqx4ZuFg1YdZskFDTNoHKxJy1ZicbhD2hsep",
    backup: "RWTEZYPwoS+hqSPOFswhYvlaBoBdUTjOOJrsSEJztDt8c33HeO+1vP4Q",
};

const _: () = assert!(
    !crate::RELEASE_BUILD || !(PUBLIC_KEYS.main.is_empty() || PUBLIC_KEYS.backup.is_empty()),
    "A release needs both public signing keys in crates/update/src/keys.rs."
);

/// Either key may sign an update. Programs always use [`PUBLIC_KEYS`]; tests make their own.
#[derive(Debug, Clone, Copy)]
pub struct PublicKeys<'a> {
    pub main: &'a str,
    /// Kept offline, for when the main key is lost.
    pub backup: &'a str,
}

impl PublicKeys<'_> {
    /// Checks that both keys are present, valid, Ed25519 and different.
    /// The release command must call this on [`PUBLIC_KEYS`] before it does anything else.
    pub fn check(&self) -> Outcome<()> {
        for (name, key) in [("main", self.main), ("backup", self.backup)] {
            if key.is_empty() {
                return Err(format!(
                    "The {name} public signing key is missing from this build."
                ));
            }
            // "RW" marks Ed25519. The minisign crate can also make much larger SLH-DSA keys.
            if !key.starts_with("RW") || PublicKey::from_base64(key).is_err() {
                return Err(format!(
                    "The {name} public signing key is not a valid Ed25519 minisign key."
                ));
            }
        }
        if self.main == self.backup {
            return Err("The main and backup public signing keys are the same key.".into());
        }
        Ok(())
    }
}
