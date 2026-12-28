//! Every reason to refuse a release. All keys are made here for the test and thrown away.

use minisign::{KeyAlgorithm, KeyPair};
use serde_json::{Value, json};
use std::io::Read;
use wr_connect_update::keys::{PUBLIC_KEYS, PublicKeys};
use wr_connect_update::manifest::{
    CLIENT_PACKAGE, HOST_PACKAGE, Manifest, Package, sha256, verify_manifest, verify_package,
    verify_with_test_keys,
};
use wr_connect_update::source::{
    CLIENT_SETUP_FILE, MAX_MANIFEST_BYTES, MAX_PACKAGE_BYTES, MAX_SIGNATURE_BYTES,
};

struct TestKeys {
    main: KeyPair,
    backup: KeyPair,
}

fn test_key(algorithm: KeyAlgorithm) -> KeyPair {
    KeyPair::generate_unencrypted_keypair(algorithm).unwrap()
}

fn sign(key: &KeyPair, content: &[u8]) -> String {
    minisign::sign(None, &key.sk, content, None, None)
        .unwrap()
        .into_string()
}

impl TestKeys {
    fn new() -> Self {
        Self {
            main: test_key(KeyAlgorithm::Ed25519),
            backup: test_key(KeyAlgorithm::Ed25519),
        }
    }

    fn verify(&self, manifest: &[u8], signature: &[u8]) -> Result<Manifest, String> {
        let keys = PublicKeys {
            main: &self.main.pk.to_base64(),
            backup: &self.backup.pk.to_base64(),
        };
        verify_with_test_keys(manifest, signature, &keys)
    }

    /// The result for a properly signed manifest.
    fn verify_signed(&self, manifest: &[u8]) -> Result<Manifest, String> {
        self.verify(manifest, sign(&self.main, manifest).as_bytes())
    }
}

fn example() -> Value {
    json!({
        "format": 1,
        "product": "WR-Connect",
        "version": "1.2.3",
        "packages": {
            HOST_PACKAGE: {"file": "host.exe", "size": 3, "sha256": sha256(&b"abc"[..]).unwrap()},
        },
    })
}

#[track_caller]
fn assert_says<T>(result: Result<T, String>, expected: &str) {
    let why = result.err().expect("it was accepted");
    assert!(why.contains(expected), "{why}");
}

#[test]
fn either_key_can_sign() {
    let keys = TestKeys::new();
    let bytes = example().to_string().into_bytes();
    for key in [&keys.main, &keys.backup] {
        let manifest = keys.verify(&bytes, sign(key, &bytes).as_bytes()).unwrap();
        assert_eq!(manifest.version.to_string(), "1.2.3");
        assert_eq!(manifest.package(HOST_PACKAGE).unwrap().file, "host.exe");
        assert_says(manifest.package("other"), "no \"other\" package");
    }
}

/// The release command writes with `to_bytes` and must pass the same checks.
#[test]
fn a_written_manifest_is_accepted() {
    let keys = TestKeys::new();
    let mut manifest: Manifest = serde_json::from_value(example()).unwrap();
    let bytes = manifest.to_bytes().unwrap();
    assert_eq!(keys.verify_signed(&bytes).unwrap(), manifest);
    manifest.product = "Other".into();
    assert_says(manifest.to_bytes(), "not for WR-Connect");
}

#[test]
fn a_manifest_too_large_to_accept_is_not_written() {
    let mut manifest: Manifest = serde_json::from_value(example()).unwrap();
    let package = manifest.packages[HOST_PACKAGE].clone();
    for number in 0..1000 {
        manifest
            .packages
            .insert(number.to_string(), package.clone());
    }
    assert_says(manifest.to_bytes(), "larger than");
}

/// A release that is perfect except for its keys is refused by the real check because of the keys.
/// Works both with the empty placeholder keys and once the real ones are compiled in.
#[test]
fn the_real_check_uses_only_the_built_in_keys() {
    let keys = TestKeys::new();
    let bytes = example().to_string().into_bytes();
    let signature = sign(&keys.main, &bytes);
    keys.verify(&bytes, signature.as_bytes()).unwrap();

    let expected = if [PUBLIC_KEYS.main, PUBLIC_KEYS.backup] == ["", ""] {
        "public signing key is missing"
    } else {
        PUBLIC_KEYS
            .check()
            .expect("the built-in keys are not valid");
        // Any use of a key other than the built-in ones would accept it or say something else.
        "not signed with either of this program's signing keys"
    };
    assert_says(verify_manifest(&bytes, signature.as_bytes()), expected);
}

#[test]
fn a_package_listed_twice_is_refused() {
    let keys = TestKeys::new();
    let package = example()["packages"][HOST_PACKAGE].to_string();
    let manifest = |first: &str, second: &str| {
        format!(
            r#"{{"format": 1, "product": "WR-Connect", "version": "1.2.3",
                "packages": {{"{first}": {package}, "{second}": {package}}}}}"#
        )
    };
    let check = |first, second| keys.verify_signed(manifest(first, second).as_bytes());
    assert_eq!(check(HOST_PACKAGE, "later").unwrap().packages.len(), 2);
    assert_says(check(HOST_PACKAGE, HOST_PACKAGE), "listed twice");
    // The same name written in another way, and a package this version does not know.
    assert_says(
        check(HOST_PACKAGE, "\\u0068ost-windows-x64"),
        "listed twice",
    );
    assert_says(check("later", "later"), "listed twice");
}

#[test]
fn both_keys_must_be_valid_even_if_one_signed() {
    let keys = TestKeys::new();
    let slow_key = test_key(KeyAlgorithm::SlhDsa).pk.to_base64();
    let bytes = example().to_string().into_bytes();
    let signature = sign(&keys.main, &bytes);
    let good = keys.main.pk.to_base64();
    for bad in ["", "RWnonsense", &good, &slow_key] {
        for (main, backup) in [(good.as_str(), bad), (bad, good.as_str())] {
            let keys = PublicKeys { main, backup };
            let result = verify_with_test_keys(&bytes, signature.as_bytes(), &keys);
            assert_says(result, "public signing key");
        }
    }
}

#[test]
fn bad_signatures_are_refused() {
    let keys = TestKeys::new();
    let bytes = example().to_string().into_bytes();
    let good = sign(&keys.main, &bytes);

    let stranger = sign(&test_key(KeyAlgorithm::Ed25519), &bytes);
    assert_says(keys.verify(&bytes, stranger.as_bytes()), "not signed with");

    let other_content = sign(&keys.main, b"other");
    assert_says(
        keys.verify(&bytes, other_content.as_bytes()),
        "does not match",
    );
    let mut changed = bytes.clone();
    changed.push(b' ');
    assert_says(keys.verify(&changed, good.as_bytes()), "does not match");

    let comment = good.replace("timestamp:", "timestamp:9");
    assert_ne!(comment, good);
    assert_says(keys.verify(&bytes, comment.as_bytes()), "does not match");

    // "RU" and "RW" are how the prehashed and legacy algorithm marks look in base64.
    let legacy = good.replacen("\nRU", "\nRW", 1);
    assert_ne!(legacy, good);
    assert_says(keys.verify(&bytes, legacy.as_bytes()), "old or unsupported");
}

#[test]
fn damaged_signature_files_are_refused() {
    let keys = TestKeys::new();
    let bytes = example().to_string().into_bytes();
    let good = sign(&keys.main, &bytes);
    let global = good.trim_end().rfind('\n').unwrap();
    for bad in [
        &b""[..],
        b"\n\n\n\n",
        b"nonsense",
        b"\xff\xfe\0",
        &good.as_bytes()[..global],
        &good.as_bytes()[..global + 20],
    ] {
        assert_says(keys.verify(&bytes, bad), "damaged or not");
    }
    let mut long = good.into_bytes();
    long.resize(MAX_SIGNATURE_BYTES as usize + 1, b'\n');
    assert_says(keys.verify(&bytes, &long), "signature is larger");
    long.pop();
    keys.verify(&bytes, &long).unwrap();
}

/// Unsigned content gets the signature error, not one from reading it.
#[test]
fn nothing_is_parsed_before_the_signature_is_checked() {
    let keys = TestKeys::new();
    let signature = sign(&keys.main, b"other");
    assert_says(
        keys.verify(b"not json", signature.as_bytes()),
        "signature does not match",
    );
}

#[test]
fn manifest_size_is_limited() {
    let keys = TestKeys::new();
    let mut bytes = example().to_string().into_bytes();
    bytes.resize(MAX_MANIFEST_BYTES as usize, b' ');
    keys.verify_signed(&bytes).unwrap();
    bytes.push(b' ');
    assert_says(keys.verify_signed(&bytes), "manifest is larger");
}

#[test]
fn signed_but_unreadable_manifests_are_refused() {
    let keys = TestKeys::new();
    let deep = "[".repeat(60_000);
    let twice = r#"{"format": 1, "format": 1, "product": "WR-Connect"}"#;
    for bad in ["", "null", "{}", "[1]", "\0", &deep, twice] {
        assert_says(keys.verify_signed(bad.as_bytes()), "cannot be read");
    }
}

#[test]
fn wrong_fields_are_refused() {
    let hash = sha256(&b"abc"[..]).unwrap();
    let host = format!("/packages/{HOST_PACKAGE}");
    let size = format!("{host}/size");
    let sha = format!("{host}/sha256");
    let keys = TestKeys::new();
    for (field, value, expected) in [
        ("/format", json!(0), "format 0"),
        ("/format", json!(2), "format 2"),
        ("/format", json!("1"), "cannot be read"),
        ("/product", json!("Other"), "not for WR-Connect"),
        ("/product", json!("wr-connect"), "not for WR-Connect"),
        ("/version", json!("1.2.3-beta"), "1.2.3"),
        ("/version", json!("../../x"), "1.2.3"),
        ("/packages", json!([]), "cannot be read"),
        (&host, json!({}), "cannot be read"),
        (&size, json!(MAX_PACKAGE_BYTES + 1), "allowed"),
        (&size, json!(u64::MAX), "allowed"),
        (&size, json!(-1), "cannot be read"),
        (&size, json!(1.5), "cannot be read"),
        (&sha, json!(""), "SHA-256"),
        (&sha, json!(hash[1..]), "SHA-256"),
        (&sha, json!(format!("{hash}0")), "SHA-256"),
        (&sha, json!(hash.to_uppercase()), "SHA-256"),
        (&sha, json!(hash.replace('b', "g")), "SHA-256"),
    ] {
        let mut json = example();
        *json.pointer_mut(field).unwrap() = value;
        assert_says(keys.verify_signed(json.to_string().as_bytes()), expected);
    }
}

/// A later format may differ in every other way, and must still get the clear reason.
#[test]
fn another_format_is_named_even_if_the_rest_is_different() {
    let json = json!({"format": 7, "product": "WR-Connect", "packages": 1}).to_string();
    assert_says(TestKeys::new().verify_signed(json.as_bytes()), "format 7");
}

#[test]
fn file_names_are_limited() {
    let keys = TestKeys::new();
    let check = |name: &str| {
        let mut json = example();
        json["packages"][HOST_PACKAGE]["file"] = name.into();
        keys.verify_signed(json.to_string().as_bytes())
    };
    let longest = "a".repeat(100);
    for good in ["a", "A-b_c.1.exe", &longest] {
        check(good).unwrap();
    }
    let too_long = "a".repeat(101);
    for bad in [
        "", ".", "..", ".a", "a/b", "a\\b", "../a", "C:a", "a b", "a?b", "a%2fb", "a\0", "a\n",
        "é", &too_long,
    ] {
        assert_says(check(bad), "file name");
    }
}

#[test]
fn unknown_fields_and_packages_are_allowed_but_still_checked() {
    let keys = TestKeys::new();
    let mut json = example();
    json["later"] = json!({"a": [1, 2]});
    json["packages"]["mac arm64 /../"] = json["packages"][HOST_PACKAGE].clone();
    keys.verify_signed(json.to_string().as_bytes()).unwrap();
    json["packages"]["mac arm64 /../"]["file"] = "../x".into();
    assert_says(
        keys.verify_signed(json.to_string().as_bytes()),
        "mac arm64 /../",
    );
}

/// Installed hosts have exactly these parsing rules: they did not change since 0.1.6.
#[test]
fn a_host_finds_its_package_in_a_release_that_also_has_the_client() {
    let keys = TestKeys::new();
    let old = keys
        .verify_signed(example().to_string().as_bytes())
        .unwrap();
    let mut both = old.clone();
    let client = Package {
        file: CLIENT_SETUP_FILE.into(),
        ..package(b"the client")
    };
    both.packages.insert(CLIENT_PACKAGE.into(), client.clone());
    let both = keys.verify_signed(&both.to_bytes().unwrap()).unwrap();
    let host = both.package(HOST_PACKAGE).unwrap();
    assert_eq!(host, old.package(HOST_PACKAGE).unwrap());
    verify_package(host, &b"abc"[..]).unwrap();
    assert_eq!(both.package(CLIENT_PACKAGE).unwrap(), &client);
}

fn package(content: &[u8]) -> Package {
    Package {
        file: "host.exe".into(),
        size: content.len() as u64,
        sha256: sha256(content).unwrap(),
    }
}

#[test]
fn a_package_must_match_exactly() {
    let content = vec![7; 200_000];
    let package = package(&content);
    verify_package(&package, &content[..]).unwrap();
    assert_says(
        verify_package(&package, &content[1..]),
        "incomplete: 199999 of 200000",
    );
    assert_says(verify_package(&package, &b""[..]), "incomplete");
    assert_says(
        verify_package(&package, content.chain(&b"x"[..])),
        "larger than",
    );
    let mut changed = vec![7; 200_000];
    changed[199_999] = 8;
    assert_says(verify_package(&package, &changed[..]), "SHA-256");
}

#[test]
fn an_endless_package_stops_and_bad_package_details_are_refused() {
    let mut package = package(b"abc");
    assert_says(verify_package(&package, std::io::repeat(1)), "larger than");
    package.size = u64::MAX;
    assert_says(verify_package(&package, std::io::repeat(1)), "allowed");
}

#[test]
fn a_package_that_cannot_be_read_is_refused() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk error"))
        }
    }
    assert_says(verify_package(&package(b"abc"), Broken), "disk error");
}

#[test]
fn damaged_input_never_panics() {
    let keys = TestKeys::new();
    let bytes = example().to_string().into_bytes();
    let signature = sign(&keys.main, &bytes).into_bytes();
    let untrusted_comment = signature.iter().position(|b| *b == b'\n').unwrap();
    for position in 0..signature.len() {
        for value in [0, b'\n', b'A', b'=', 0xff] {
            let mut damaged = signature.clone();
            damaged[position] = value;
            let accepted = keys.verify(&bytes, &damaged).is_ok();
            // Only the untrusted comment and the final line end may change.
            assert!(
                !accepted
                    || damaged == signature
                    || position <= untrusted_comment
                    || position == signature.len() - 1,
                "{position} {value}"
            );
        }
    }
}
