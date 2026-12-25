use minisign::{KeyAlgorithm, KeyPair};
use wr_connect_update::keys::PublicKeys;

fn new_key(algorithm: KeyAlgorithm) -> String {
    KeyPair::generate_unencrypted_keypair(algorithm)
        .unwrap()
        .pk
        .to_base64()
}

fn why_refused(main: &str, backup: &str) -> String {
    PublicKeys { main, backup }.check().unwrap_err()
}

#[test]
fn two_different_ed25519_keys_are_accepted() {
    let (main, backup) = (
        new_key(KeyAlgorithm::Ed25519),
        new_key(KeyAlgorithm::Ed25519),
    );
    PublicKeys {
        main: &main,
        backup: &backup,
    }
    .check()
    .unwrap();
}

#[test]
fn missing_damaged_and_repeated_keys_are_refused() {
    let good = new_key(KeyAlgorithm::Ed25519);
    assert!(why_refused("", "").contains("main public signing key is missing"));
    assert!(why_refused(&good, "").contains("backup public signing key is missing"));
    assert!(why_refused(&good, &good).contains("same key"));
    assert!(why_refused(&good, &good[..20]).contains("backup"));
    assert!(why_refused("RWnonsense", &good).contains("main"));
}

#[test]
fn other_kinds_of_key_are_refused() {
    let good = new_key(KeyAlgorithm::Ed25519);
    assert!(why_refused(&good, &new_key(KeyAlgorithm::SlhDsa)).contains("not a valid Ed25519"));
}
