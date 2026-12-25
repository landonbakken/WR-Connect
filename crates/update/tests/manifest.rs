use minisign::{KeyAlgorithm, KeyPair};
use std::collections::BTreeMap;
use wr_connect_update::keys::{PUBLIC_KEYS, PublicKeys};
use wr_connect_update::manifest::{
    HOST_PACKAGE, MANIFEST_FORMAT, Manifest, Package, sha256, verify_manifest, verify_package,
};
use wr_connect_update::{PRODUCT, VERSION};

fn example() -> Manifest {
    let host = Package {
        file: "wr-connect-host.exe".into(),
        size: 3,
        sha256: sha256(&b"abc"[..]).unwrap(),
    };
    Manifest {
        format: MANIFEST_FORMAT,
        product: PRODUCT.into(),
        version: VERSION,
        packages: BTreeMap::from([(HOST_PACKAGE.into(), host)]),
    }
}

#[test]
fn sha256_matches_the_published_example() {
    assert_eq!(
        sha256(&b"abc"[..]).unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn unknown_fields_are_ignored() {
    let mut json = serde_json::to_value(example()).unwrap();
    json["later"] = 1.into();
    json["packages"][HOST_PACKAGE]["later"] = "x".into();
    assert_eq!(serde_json::from_value::<Manifest>(json).unwrap(), example());
}

#[test]
fn unknown_packages_still_need_all_three_fields() {
    let mut json = serde_json::to_value(example()).unwrap();
    json["packages"]["later"] = json["packages"][HOST_PACKAGE].clone();
    assert!(serde_json::from_value::<Manifest>(json.clone()).is_ok());
    for field in ["file", "size", "sha256"] {
        let mut json = json.clone();
        let package = json["packages"]["later"].as_object_mut().unwrap();
        package.remove(field).unwrap();
        assert!(serde_json::from_value::<Manifest>(json).is_err(), "{field}");
    }
}

/// Until the checks are built, even a properly signed release must be refused.
#[test]
fn nothing_is_accepted_yet() {
    let pair = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
    let key = pair.pk.to_base64();
    let backup = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519)
        .unwrap()
        .pk
        .to_base64();
    let bytes = serde_json::to_vec(&example()).unwrap();
    let signature = minisign::sign(None, &pair.sk, &bytes[..], None, None)
        .unwrap()
        .into_string();
    let keys = PublicKeys {
        main: &key,
        backup: &backup,
    };
    keys.check().unwrap();
    // The signature itself is good, so the two minisign crates work together.
    minisign_verify::PublicKey::from_base64(&key)
        .unwrap()
        .verify(
            &bytes,
            &minisign_verify::Signature::decode(&signature).unwrap(),
            false,
        )
        .unwrap();
    for keys in [keys, PUBLIC_KEYS] {
        let why = verify_manifest(&bytes, signature.as_bytes(), &keys).unwrap_err();
        assert!(why.contains("not built yet"), "{why}");
    }
    assert!(verify_package(&example().packages[HOST_PACKAGE], &b"abc"[..]).is_err());
}
