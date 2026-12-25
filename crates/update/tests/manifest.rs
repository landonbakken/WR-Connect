use std::collections::BTreeMap;
use wr_connect_update::manifest::{HOST_PACKAGE, MANIFEST_FORMAT, Manifest, Package, sha256};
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
