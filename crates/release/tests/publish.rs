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
        "passphrase",
        "ask",
        "tag -a v0.1.0",
        "push origin refs/tags/v0.1.0",
        "gh release create v0.1.0",
        "--draft=false --latest",
        "releases/download/v0.1.0/release-manifest.json",
        "releases/download/v0.1.0/release-manifest.json.sig",
        "releases/download/v0.1.0/wr-connect-host.exe",
        "releases/latest/download/release-manifest.json",
        "releases/latest/download/release-manifest.json.sig",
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
        // Everything but formatting uses exactly the versions in Cargo.lock.
        let has = |arg: &str| command.args.iter().any(|a| a == arg);
        assert_eq!(has("--locked"), command.args[0] != "fmt", "{command:?}");
        let building = command.args[0] == "build";
        assert_eq!(has("profile.release.trim-paths=\"all\""), building);
        assert_eq!(has("profile.release.strip=\"symbols\""), building);
        if building {
            let settings = command.args.iter().filter(|a| *a == "--config").count();
            assert_eq!(settings, 3);
        }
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
        if line.starts_with("curl -q") {
            // Not being able to check is no reason to take a release back.
            assert!(fake.public() && fake.tagged(), "{line}: {why}");
            assert!(why.contains("not checked yet"), "{line}: {why}");
        } else {
            assert!(!fake.on_github(), "{line}: {why}");
            assert!(why.contains("Nothing was published"), "{line}: {why}");
            // The version stays used up exactly when its tag reached GitHub.
            assert_eq!(fake.local_tags, fake.remote_tags, "{line}: {why}");
            assert_eq!(
                fake.tagged(),
                why.contains("Never use 0.1.0 again"),
                "{why}"
            );
        }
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
        assert!(!fake.on_github(), "{why}");
        assert!(why.contains("taken back"), "{why}");
        assert!(why.contains("Never use 0.1.0 again"), "{why}");
        // No waiting while a wrong file is public.
        assert_eq!(fake.waits, 0);

        // The tag stays, so the same version cannot be released with other contents.
        assert!(!fake.local_tags.is_empty() && !fake.remote_tags.is_empty());
        fake.corrupt = None;
        let why = fake.release(Mode::Publish).unwrap_err();
        assert!(why.contains("already released or tried"), "{why}");
        assert!(!fake.on_github());
    }
}

#[test]
fn a_slow_or_unreachable_github_is_waited_for() {
    for (offline_for, latest_after) in [(3, 0), (0, 3), (2, 15)] {
        let mut fake = Fake::new();
        fake.offline_for = offline_for;
        fake.latest_after = latest_after;
        fake.release(Mode::Publish).unwrap();
        assert!(fake.public() && !fake.ran("--draft=true"));
        assert_eq!(fake.waits, offline_for.max(latest_after));
        assert!(fake.said.contains("Try 2 of"), "{}", fake.said);
        // The large file is not downloaded again while only `latest` is behind.
        let host = |line: &&String| line.ends_with("v0.1.0/wr-connect-host.exe");
        assert_eq!(fake.log.iter().filter(host).count(), 1);
    }
}

#[test]
fn a_release_that_cannot_be_checked_stays_and_can_be_verified_later() {
    for (offline_for, latest_after) in [(u32::MAX, 0), (0, u32::MAX)] {
        let mut fake = Fake::new();
        fake.offline_for = offline_for;
        fake.latest_after = latest_after;
        let why = fake.release(Mode::Publish).unwrap_err();
        assert!(why.contains("IS PUBLISHED, but"), "{why}");
        assert!(why.contains("-- verify"), "{why}");
        assert!(fake.public() && fake.tagged() && !fake.ran("--draft=true"));
        // At least four minutes of 15 second pauses.
        assert!(fake.waits >= 16, "{}", fake.waits);

        let why = fake.verify().unwrap_err();
        assert!(why.contains("does not mean it is wrong"), "{why}");
        fake.offline_for = 0;
        fake.latest_after = 0;
        fake.log.clear();
        fake.verify().unwrap();
        assert!(fake.said.contains("public download is correct"));
        // It only downloads.
        assert!(fake.log.iter().all(|line| line.starts_with("curl -q")));

        fake.corrupt = Some("wr-connect-host.exe");
        let why = fake.verify().unwrap_err();
        assert!(why.contains("IS WRONG"), "{why}");
        assert!(why.contains("gh release delete v0.1.0"), "{why}");
        assert!(fake.public());
    }
}

#[test]
fn says_so_when_it_cannot_take_a_release_back() {
    let mut fake = Fake::new();
    fake.corrupt = Some("wr-connect-host.exe");
    fake.fail_text = vec!["--draft=true"];
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains("IS PUBLISHED"), "{why}");
    assert!(why.contains("immutable releases"), "{why}");
    // This works for an immutable release too, and leaves the tag.
    assert!(why.contains("gh release delete v0.1.0 --yes"), "{why}");
    assert!(!why.contains("cleanup-tag") && !why.contains("--draft=true --repo"));
    assert!(why.contains("Never use 0.1.0 again"), "{why}");
    assert!(fake.public() && fake.tagged());
}

#[test]
fn a_push_that_reports_failure_is_looked_up() {
    // It arrived.
    let mut fake = Fake::new();
    fake.push_lies = true;
    fake.release(Mode::Publish).unwrap();
    assert!(fake.public());

    // It did not, so the same version can be tried again.
    let mut fake = Fake::new();
    fake.fail_text = vec!["push origin refs/tags"];
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains("same version") && !fake.tagged(), "{why}");
    fake.fail_text.clear();
    fake.release(Mode::Publish).unwrap();

    // Nobody knows, so the version counts as used.
    let mut fake = Fake::new();
    fake.push_lies = true;
    fake.fail_text = vec!["ls-remote origin refs/tags"];
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains("may be on GitHub"), "{why}");
    assert!(why.contains("Never use 0.1.0 again"), "{why}");
    assert!(fake.tagged() && !fake.on_github());
}

#[test]
fn source_changed_during_the_build_is_refused() {
    let other = "4444444444444444444444444444444444444444";
    for change in [(" M src/lib.rs", common::COMMIT), ("", other)] {
        let mut fake = Fake::new();
        fake.changed_by_build = Some(change);
        stops(&mut fake, "changed while the release was being built");
    }
}

#[test]
fn a_mistyped_passphrase_can_be_typed_again() {
    let mut fake = Fake::new();
    fake.typos = 2;
    fake.release(Mode::Publish).unwrap();
    // Two mistakes, once before the build and once to sign.
    let asked = fake.log.iter().filter(|line| *line == "passphrase").count();
    assert_eq!(asked, 4);

    let mut fake = Fake::new();
    fake.typos = 3;
    stops(&mut fake, "Wrong passphrase");
    assert!(!fake.ran("cargo test"));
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
    // The upload fails after making the draft, which then cannot be deleted.
    fake.fail_text = vec!["--json assets", "release delete"];
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(!fake.public());
    assert!(why.contains("gh release delete v0.1.0"), "{why}");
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
        ("v0.1.0", true, "Never use 0.1.0 again"),
        ("v0.2.0", false, "not newer"),
        ("v0.1.0", true, "gh release delete v0.1.0"),
    ] {
        let mut fake = Fake::new();
        fake.releases.push((tag.into(), draft));
        stops(&mut fake, because);
    }
    let mut fake = Fake::new();
    fake.remote_tags.push("v0.1.0".into());
    stops(&mut fake, "already released or tried");

    let mut fake = Fake::new();
    fake.local_tags.push("v0.1.0".into());
    stops(&mut fake, "already released or tried");

    // Taken back, so it has no release. A host that has it would ignore 0.1.0.
    let mut fake = Fake::new();
    fake.remote_tags.push("v0.2.0".into());
    stops(&mut fake, "not newer than 0.2.0");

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
