//! The order of a release, and that any failure leaves nothing published.

mod common;

use common::{Fake, keys};
use wr_connect_release::keys::TEST_PUBLIC_KEYS;
use wr_connect_release::publish::{Mode, release};
use wr_connect_update::keys::PublicKeys;
use wr_connect_update::manifest::{HOST_PACKAGE, verify_with_test_keys};

/// Whether anything was changed on GitHub or tagged.
fn touched(fake: &Fake) -> bool {
    [
        "git push",
        " tag -a ",
        "gh release create",
        "gh release edit",
    ]
    .iter()
    .any(|text| fake.ran(text))
}

fn stops(fake: &mut Fake, because: &str) {
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains(because), "{why}");
    assert!(why.contains("Nothing was published"), "{why}");
    assert!(!touched(fake), "{:?}", fake.log);
}

#[test]
fn publishes_in_order() {
    let mut fake = Fake::new();
    fake.release(Mode::Publish).unwrap();
    let order = [
        "gh auth status",
        "status --porcelain",
        "gh release list",
        "passphrase",
        "cargo fmt",
        "cargo clippy",
        "cargo test",
        "--package wr-connect-proof",
        "--package wr-connect-keeper",
        "--package wr-connect-host",
        "wr-connect-host status",
        "wr-connect-keeper version",
        "ask",
        "tag -a v0.1.0",
        "push origin refs/tags/v0.1.0",
        "gh release create v0.1.0",
        "--draft=false --latest",
        "releases/latest/download/release-manifest.json",
        "releases/latest/download/release-manifest.json.sig",
        "releases/download/v0.1.0/wr-connect-host.exe",
    ];
    let mut from = 0;
    for step in order {
        let found = fake.log[from..].iter().position(|line| line.contains(step));
        from += found.unwrap_or_else(|| panic!("{step} is missing or early: {:#?}", fake.log)) + 1;
    }
    assert!(fake.public());

    let keys = PublicKeys {
        main: &keys().main,
        backup: &keys().backup,
    };
    let manifest = verify_with_test_keys(
        &fake.assets["release-manifest.json"],
        &fake.assets["release-manifest.json.sig"],
        &keys,
    )
    .unwrap();
    let package = manifest.package(HOST_PACKAGE).unwrap();
    assert_eq!(package.file, "wr-connect-host.exe");
    assert_eq!(
        package.size,
        fake.assets["wr-connect-host.exe"].len() as u64
    );

    for command in fake.commands.iter().filter(|c| c.program == "cargo") {
        if command.args[0] == "--version" {
            continue;
        }
        assert_eq!(command.dir, Some(fake.repo()));
        let value = |name: &str| {
            let found = command.env.iter().rfind(|(key, _)| key == name);
            found.unwrap().1.clone()
        };
        // The flags in .cargo/config.toml must not be replaced.
        assert_eq!(value("RUSTFLAGS"), None);
        assert_eq!(value("CARGO_ENCODED_RUSTFLAGS"), None);
        let building = command.args[0] == "build";
        assert_eq!(value("WR_CONNECT_RELEASE").is_some(), building);
        let host = command.args.iter().any(|a| a == "wr-connect-host");
        assert_eq!(value("WR_CONNECT_KEEPER_EXE").is_some(), host);
        assert_eq!(value("WR_CONNECT_PROOF_EXE").is_some(), host);
    }
}

#[test]
fn check_signs_and_uploads_nothing() {
    let mut fake = Fake::new();
    fake.release(Mode::Check).unwrap();
    assert!(!touched(&fake) && !fake.ran("passphrase") && !fake.ran("curl -q"));
    assert!(fake.said.contains("Nothing was signed"));
    assert!(!fake.repo().join("target/publish/release-files").exists());
}

#[test]
fn a_failure_at_any_command_publishes_nothing() {
    let mut good = Fake::new();
    good.release(Mode::Publish).unwrap();
    let mut tried = 0;
    for (number, line) in good.log.iter().enumerate() {
        if line == "ask" || line == "passphrase" {
            continue;
        }
        let mut fake = Fake::new();
        fake.fail_at = Some(number);
        let why = fake.release(Mode::Publish).expect_err(line);
        assert!(!fake.public(), "{line}: {why}");
        assert!(!fake.left_over(), "{line}: {why}");
        tried += 1;
    }
    assert!(tried > 25, "{tried}");
}

#[test]
fn a_bad_public_download_is_taken_back() {
    for file in [
        "release-manifest.json",
        "release-manifest.json.sig",
        "wr-connect-host.exe",
    ] {
        let mut fake = Fake::new();
        fake.corrupt = Some(file);
        let why = fake.release(Mode::Publish).unwrap_err();
        assert!(!fake.public() && !fake.left_over(), "{why}");
        assert!(why.contains("raise the version"), "{why}");
    }
}

#[test]
fn says_so_when_it_cannot_take_a_release_back() {
    let mut fake = Fake::new();
    fake.corrupt = Some("wr-connect-host.exe");
    fake.fail_text = vec!["--draft=true"];
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains("IS PUBLISHED") && why.contains("gh release edit v0.1.0"));
}

#[test]
fn a_publish_that_reports_failure_is_looked_up() {
    let mut fake = Fake::new();
    fake.publish_lies = true;
    fake.release(Mode::Publish).unwrap();
    assert!(fake.public());

    let mut fake = Fake::new();
    fake.publish_lies = true;
    fake.fail_text = vec!["--json isDraft"];
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains("NOT KNOWN"), "{why}");
    assert!(!fake.ran("release delete"));
}

#[test]
fn says_how_to_clean_up_when_it_cannot() {
    let mut fake = Fake::new();
    fake.fail_text = vec!["release create", "push origin :"];
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(!fake.public());
    assert!(why.contains("git push origin :refs/tags/v0.1.0"), "{why}");
}

#[test]
fn source_must_be_committed_on_main_and_pushed() {
    let mut fake = Fake::new();
    fake.dirty = " M src/lib.rs";
    stops(&mut fake, "not committed");

    let mut fake = Fake::new();
    fake.branch = "todo/x";
    stops(&mut fake, "from main");

    let mut fake = Fake::new();
    fake.remote_main = "3333333333333333333333333333333333333333";
    stops(&mut fake, "differ");

    let mut fake = Fake::new();
    fake.remote = "https://github.com/someone/else.git";
    stops(&mut fake, "origin");
}

#[test]
fn the_version_must_be_new() {
    for (tag, draft, because) in [
        ("v0.1.0", false, "already released"),
        ("v0.2.0", false, "not newer"),
        ("v0.1.0", true, "gh release delete v0.1.0"),
    ] {
        let mut fake = Fake::new();
        fake.releases.push((tag.into(), draft));
        stops(&mut fake, because);
    }
    let mut fake = Fake::new();
    fake.remote_tags.push("v0.1.0".into());
    stops(&mut fake, "already exists");

    let mut fake = Fake::new();
    fake.visibility = "PRIVATE";
    stops(&mut fake, "not public");
}

#[test]
fn keys_must_be_real_and_match() {
    let publish = |main: &str, backup: &str| {
        let mut fake = Fake::new();
        let mut config = fake.config();
        config.keys = PublicKeys { main, backup };
        let why = release(&mut fake, &config, Mode::Publish).unwrap_err();
        assert!(!touched(&fake) && !fake.ran("cargo build"));
        why
    };
    let real = keys();
    assert!(publish("", "").contains("missing"));
    assert!(publish(&real.main, &real.main).contains("same key"));
    for test in TEST_PUBLIC_KEYS {
        assert!(publish(&real.main, test).contains("test key"));
    }
    // Neither of the compiled-in keys is the one in main.key.
    let other = publish(&real.backup, TEST_PUBLIC_KEYS[0]);
    assert!(other.contains("test key"), "{other}");

    let mut fake = Fake::new();
    std::fs::write(fake.dir.join("main.key"), include_str!("keys/main.testkey")).unwrap();
    stops(&mut fake, "test key");
    assert!(!fake.ran("passphrase"));

    let mut fake = Fake::new();
    fake.passphrase = "something else";
    stops(&mut fake, "Wrong passphrase");

    let mut fake = Fake::new();
    let stranger = include_str!("keys/main.testkey").replace("TEST KEY", "key");
    std::fs::write(fake.dir.join("main.key"), stranger).unwrap();
    fake.passphrase = "test-key-passphrase";
    // Known by its public key even without the comment.
    stops(&mut fake, "test key");

    let mut fake = Fake::new();
    let mut config = fake.config();
    config.keys.main = config.keys.backup;
    config.keys.backup = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    let why = release(&mut fake, &config, Mode::Publish).unwrap_err();
    assert!(why.contains("does not match"), "{why}");
}

#[test]
fn the_backup_key_can_sign() {
    let mut fake = Fake::new();
    std::fs::write(fake.dir.join("main.key"), &keys().backup_file).unwrap();
    fake.release(Mode::Publish).unwrap();
}

#[test]
fn bad_programs_are_refused() {
    let wide: Vec<u8> = "C:\\USERS\\Someone\\x.rs"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    for (name, extra) in [
        ("proof", b"at C:\\Users\\someone\\.cargo\\x.rs".to_vec()),
        ("keeper", b"at c:/users/SOMEONE/x.rs".to_vec()),
        ("host", wide),
        ("host", b"signed by someone.".to_vec()),
    ] {
        let mut fake = Fake::new();
        fake.extra.insert(name, extra);
        stops(&mut fake, &format!("built {name} contains"));
    }

    let mut fake = Fake::new();
    let repo = fake.repo().display().to_string();
    fake.extra.insert("keeper", repo.into_bytes());
    stops(&mut fake, "contains the local path");

    // The repo's owner name is not the user name.
    let mut fake = Fake::new();
    fake.extra
        .insert("host", b"someoneelse/WR-Connect".to_vec());
    fake.release(Mode::Check).unwrap();

    for dll in ["VCRUNTIME140.dll", "api-ms-win-crt-heap-l1-1-0.dll"] {
        let mut fake = Fake::new();
        fake.dll = dll;
        stops(&mut fake, dll);
    }

    let mut fake = Fake::new();
    fake.flags = 0;
    stops(&mut fake, "DEPENDENTLOADFLAG");

    let mut fake = Fake::new();
    fake.embed = false;
    stops(&mut fake, "does not contain");

    let mut fake = Fake::new();
    fake.dev_build = true;
    stops(&mut fake, "does not report");
}

#[test]
fn only_the_typed_version_publishes() {
    let mut fake = Fake::new();
    fake.answer = "yes";
    stops(&mut fake, "cancelled");
}
