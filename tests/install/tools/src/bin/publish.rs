//! Makes the files of a release for the test server, signed with a test key.
//!
//! ```text
//! publish stand-in <stand-in.exe> <new file> <behaviour> <smallest size in bytes>
//! publish release <site folder> <test key file, or "stranger"> <version> <program> [fault]
//! ```
//! A fault is one of `manifest`, `too-big`, `too-small` and `hash`. The site folder gets
//! `<tag>\` with the three release files, then `latest.txt` with the tag.

use minisign::{KeyAlgorithm, KeyPair, SecretKey, SecretKeyBox};
use std::error::Error;
use std::fs;
use std::path::Path;
use wr_connect_install_test::note;
use wr_connect_update::PRODUCT;
use wr_connect_update::manifest::{
    HOST_PACKAGE, MANIFEST_FORMAT, Manifest, Package, sha256, verify_manifest,
};
use wr_connect_update::source::{HOST_FILE, MANIFEST_FILE, SIGNATURE_FILE, release_tag};

/// Of the keys in crates/release/tests/keys, which a real release refuses.
const PASSPHRASE: &str = "test-key-passphrase";

type Done<T> = Result<T, Box<dyn Error>>;

fn main() -> Done<()> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words[..] {
        ["stand-in", from, to, behaviour, size] => stand_in(from, to, behaviour, size.parse()?),
        ["release", site, key, version, program] => release(site, key, version, program, ""),
        ["release", site, key, version, program, fault] => {
            release(site, key, version, program, fault)
        }
        _ => Err("unknown words".into()),
    }
}

fn stand_in(from: &str, to: &str, behaviour: &str, size: usize) -> Done<()> {
    let mut program = fs::read(from)?;
    program.resize(size.max(program.len()), 0);
    program.extend(note(behaviour));
    Ok(fs::write(to, program)?)
}

fn secret_key(file: &str) -> Done<SecretKey> {
    if file == "stranger" {
        return Ok(KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519)?.sk);
    }
    Ok(SecretKeyBox::from(fs::read_to_string(file)?).into_secret_key(Some(PASSPHRASE.into()))?)
}

fn release(site: &str, key: &str, version: &str, program: &str, fault: &str) -> Done<()> {
    let program = fs::read(program)?;
    let mut package = Package {
        file: HOST_FILE.into(),
        size: program.len() as u64,
        sha256: sha256(program.as_slice())?,
    };
    match fault {
        "" | "manifest" => {}
        "too-big" => package.size -= 1,
        "too-small" => package.size += 1,
        "hash" => package.sha256 = sha256(b"something else".as_slice())?,
        _ => return Err("unknown fault".into()),
    }
    let version = version.parse()?;
    let mut manifest = Manifest {
        format: MANIFEST_FORMAT,
        product: PRODUCT.into(),
        version,
        packages: [(HOST_PACKAGE.to_string(), package)].into(),
    }
    .to_bytes()?;
    let secret = secret_key(key)?;
    let signature = minisign::sign(None, &secret, manifest.as_slice(), None, None)?.into_string();
    // Finds a throwaway checkout whose public keys were not replaced.
    if key != "stranger" {
        verify_manifest(&manifest, signature.as_bytes())?;
    }
    if fault == "manifest" {
        let text = String::from_utf8(manifest)?;
        manifest = text.replace(&version.to_string(), "99.0.0").into_bytes();
    }

    let tag = release_tag(version);
    let folder = Path::new(site).join(&tag);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join(HOST_FILE), program)?;
    fs::write(folder.join(MANIFEST_FILE), manifest)?;
    fs::write(folder.join(SIGNATURE_FILE), signature)?;
    // Last, and in one step, so that the keeper never finds half a release.
    let new = Path::new(site).join("latest.new");
    fs::write(&new, tag)?;
    Ok(fs::rename(new, Path::new(site).join("latest.txt"))?)
}
