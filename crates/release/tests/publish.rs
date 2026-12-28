//! The order of a release, and that any failure leaves nothing published.

mod common;

use common::{Fake, keys};
use wr_connect_release::keys::TEST_PUBLIC_KEYS;
use wr_connect_release::programs;
use wr_connect_release::publish::{Mode, release};
use wr_connect_setup::package::unpack;
use wr_connect_update::keys::PublicKeys;
use wr_connect_update::manifest::{
    CLIENT_PACKAGE, HOST_PACKAGE, verify_package, verify_with_test_keys,
};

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
        "powershell",
        "cargo fmt",
        "cargo clippy",
        "cargo test",
        "--package wr-connect-proof",
        "--package wr-connect-keeper",
        "--package wr-connect-host",
        "--bin wr-connect-client",
        "--bin wr-connect-starter",
        "cargo metadata",
        "--bin wr-connect-setup",
        "wr-connect-host status",
        "wr-connect-keeper version",
        "wr-connect-guest",
        "wr-connect-client --help",
        "wr-connect-setup --check",
        "passphrase",
        "ask",
        "tag -a v0.1.0",
        "push origin refs/tags/v0.1.0",
        "gh release create v0.1.0",
        "--draft=false --latest",
        "releases/download/v0.1.0/release-manifest.json",
        "releases/download/v0.1.0/release-manifest.json.sig",
        "releases/download/v0.1.0/wr-connect-host.exe",
        "releases/download/v0.1.0/WR-Connect-Setup.exe",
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
    for (name, file) in [
        (HOST_PACKAGE, "wr-connect-host.exe"),
        (CLIENT_PACKAGE, "WR-Connect-Setup.exe"),
    ] {
        let package = manifest.package(name).unwrap();
        assert_eq!(package.file, file);
        verify_package(package, &fake.assets[file][..]).unwrap();
    }
    let notices = String::from_utf8(fake.assets["WR-Connect-Notices.txt"].clone()).unwrap();
    for part in [
        "example 1.2.3",
        "ffmpeg/LICENSE.txt",
        "licence of a Go module",
    ] {
        assert!(notices.contains(part), "{part}");
    }
    // What people install has the guest program.
    let package = std::fs::read(fake.repo().join("target/publish/client.package")).unwrap();
    let files = unpack(&package).unwrap();
    let guest = files
        .iter()
        .find(|file| file.name == "wr-connect-guest.exe");
    assert!(guest.unwrap().bytes == fake.guest);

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
        // The client is not in the default members.
        let checking = ["clippy", "test"].contains(&command.args[0].as_str());
        assert_eq!(has("--workspace"), checking);
        assert_eq!(value("CFLAGS"), None);
        let setup = command.args.iter().any(|a| a == "wr-connect-setup");
        let starter = command.args.iter().any(|a| a == "wr-connect-starter");
        let package = value("WR_CONNECT_CLIENT_PACKAGE").is_some();
        assert_eq!(package, setup && !starter);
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
    assert!(tried > 32, "{tried}");
}

#[test]
fn a_bad_public_download_is_taken_back() {
    for file in [
        "release-manifest.json",
        "release-manifest.json.sig",
        "wr-connect-host.exe",
        "WR-Connect-Setup.exe",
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
        ("client", b"C:/Users/someone/ffmpeg.c".to_vec()),
        ("starter", b"by someone.".to_vec()),
        ("setup", b"by someone.".to_vec()),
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
    fake.embed_client = false;
    stops(&mut fake, "setup does not contain the client");

    let mut fake = Fake::new();
    fake.dev_build = true;
    stops(&mut fake, "does not report");
}

#[test]
fn the_guest_program_has_its_own_rule() {
    let good = common::program("kernel32.dll", 0, b"");
    let changed = |at: usize, value: u32| {
        let mut program = good.clone();
        program[at..at + 4].copy_from_slice(&value.to_le_bytes());
        program
    };
    // The header's tables start at 0xc8, 8 bytes each. A second DLL follows the first at 0x314.
    let two = changed(0x314 + 12, 0x1200);
    let none = changed(0xc8 + 8, 0);
    let later = changed(0xc8 + 13 * 8, 0x1100);
    let private = b"at C:/Users/someone/go/x.go";
    for (guest, because) in [
        (
            common::program("USER32.dll", 0, b""),
            "needs [\"USER32.dll\"]",
        ),
        (two, "not only kernel32.dll"),
        (none, "not only kernel32.dll"),
        (later, "to load later"),
        (common::program("kernel32.dll", 0, private), "local path"),
        (
            common::program("kernel32.dll", 0, b"by someone."),
            "user name",
        ),
        (b"not a program".to_vec(), "not a 64-bit"),
    ] {
        let mut fake = Fake::new();
        fake.guest = guest;
        stops(&mut fake, because);
    }
}

#[test]
fn a_missing_go_or_a_failed_build_stops_the_release_early() {
    for text in [None, Some(""), Some(common::COMMIT)] {
        let mut fake = Fake::new();
        let fetched = fake.repo().join("third_party/go/fetched-sha256.txt");
        match text {
            None => std::fs::remove_file(&fetched).unwrap(),
            Some(text) => std::fs::write(&fetched, text).unwrap(),
        }
        stops(&mut fake, "Go, which builds the guest program, is not in");
        assert!(!fake.ran("powershell") && !fake.ran("cargo test"));
    }
    let mut fake = Fake::new();
    fake.fail_text = vec!["powershell"];
    stops(&mut fake, "one of its tests failed");
    assert!(!fake.ran("cargo test"));
}

#[test]
fn only_the_typed_version_publishes() {
    let mut fake = Fake::new();
    fake.answer = "yes";
    stops(&mut fake, "cancelled");
}

#[test]
fn the_clients_libraries_must_be_the_known_ones_and_all_there() {
    let dll = "third_party/ffmpeg/bin/swresample-7.dll";
    let mut fake = Fake::new();
    std::fs::remove_file(fake.repo().join(dll)).unwrap();
    stops(&mut fake, "fetch-libraries.ps1");
    // Before the long part.
    assert!(!fake.ran("cargo test"));

    let mut fake = Fake::new();
    std::fs::write(fake.repo().join(dll), "another").unwrap();
    stops(&mut fake, "is not the file named in");
    assert!(!fake.ran("cargo test"));

    // Known, but forgotten in the list.
    let mut fake = Fake::new();
    let list = fake.repo().join("crates/client/windows-libraries.sha256");
    let text = std::fs::read_to_string(&list).unwrap();
    let kept = text.lines().filter(|line| !line.contains("swresample"));
    std::fs::write(&list, kept.collect::<Vec<_>>().join("\n")).unwrap();
    stops(&mut fake, "avcodec-63.dll needs swresample-7.dll");

    // Not in the package, and not in Windows.
    let mut fake = Fake::new();
    fake.client_dll = "avfilter-12.dll";
    stops(&mut fake, "needs avfilter-12.dll");
}

#[test]
fn a_release_from_before_the_client_is_not_called_wrong() {
    let mut fake = Fake::new();
    fake.release(Mode::Publish).unwrap();
    let text = String::from_utf8(fake.assets["release-manifest.json"].clone()).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
    json["packages"]
        .as_object_mut()
        .unwrap()
        .remove(CLIENT_PACKAGE);
    fake.publish_manifest(json.to_string().as_bytes());
    fake.verify().unwrap();
    assert!(fake.said.contains("before the client"));
}

#[test]
fn a_program_can_be_read_without_what_is_packed_in_it() {
    let program = common::program("VERSION.dll", 0x800, b"");
    // Between the headers and the list of DLLs, which must not move.
    let mut packed = program.clone();
    packed[0x250..0x258].copy_from_slice(b"packaged");
    let blanked = programs::blank(&packed, b"packaged").unwrap();
    assert!(blanked == program);
    assert_eq!(programs::imports(&blanked).unwrap(), ["VERSION.dll"]);
    assert!(programs::blank(&program, b"packaged").is_none());
}
