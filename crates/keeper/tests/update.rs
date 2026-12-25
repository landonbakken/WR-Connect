//! Downloads, the steps that write a version folder, and the log.
#![cfg(windows)]

mod common;

use common::sim::{Sim, good, minutes};
use common::{Server, TestInstall, program, state, verify, version};
use std::fs;
use wr_connect_keeper::log::{LOG_FILE, Log, MAX_LOG_BYTES, OLD_LOG_FILE};
use wr_connect_keeper::update::{
    Download, Found, INSTALL_STEPS, check, could_not_write, temporary_file, verified,
};
use wr_connect_update::installed::check_program;
use wr_connect_update::state::State;

#[test]
fn helper_understands_its_own_words_and_nothing_else() {
    let package = Download::Package {
        version: version("1.2.3"),
        file: "host-1.2.3.exe".into(),
    };
    for download in [Download::Manifest, Download::Signature, package] {
        let words = download.to_words();
        let words: Vec<&str> = words.split(' ').collect();
        assert_eq!(Download::from_words(&words), Some(download.clone()));
        assert!(download.url().unwrap().starts_with("https://"));
    }
    for bad in [
        "",
        "fetch",
        "fetch https://example.com/",
        "fetch package 1.2.3",
        "fetch package 1.2 host.exe",
        "fetch package 1.2.3 ../host.exe",
        "fetch package 1.2.3 .host",
        "fetch manifest more",
    ] {
        let words: Vec<&str> = bad.split(' ').collect();
        assert_eq!(Download::from_words(&words), None, "{bad}");
    }
}

#[test]
fn only_a_newer_release_is_downloaded() {
    let install = TestInstall::new(&["1.0.0"]);
    let server = Server::default();
    server.publish("1.0.0", b"same");
    let current = state("1.0.0", None, None);
    let found = check(&install, &server, verify, Some(&current)).unwrap();
    assert!(matches!(found, Found::Nothing(_)));
    assert_eq!(server.0.lock().unwrap().downloads.len(), 2);
    // With nothing usable installed, any version will do.
    let found = check(&install, &server, verify, None).unwrap();
    assert!(matches!(found, Found::Ready(_)));
    assert_eq!(fs::read(temporary_file(&install)).unwrap(), b"same");
}

#[test]
fn test_keys_are_not_accepted_by_the_real_check() {
    let server = Server::default();
    server.publish("1.0.0", b"program");
    let published = server.0.lock().unwrap();
    assert!(verify(&published.manifest, &published.signature).is_ok());
    assert!(verified(&published.manifest, &published.signature).is_err());
}

#[test]
fn power_cut_after_any_step_is_recovered_from() {
    // 1.1.0 is taken again after a retry, so its folder already holds a usable older copy.
    for older_copy in [false, true] {
        for done in 0..=INSTALL_STEPS.len() {
            let install = TestInstall::new(&["1.0.0"]);
            let previous = older_copy.then_some("1.1.0");
            if older_copy {
                install.add("1.1.0", b"the older copy");
            }
            state("1.0.0", previous, Some("1.0.0"))
                .save(&install)
                .unwrap();
            let server = Server::default();
            server.publish("1.1.0", &program("1.1.0"));
            let saved = State::load(&install).unwrap().state;
            let found = check(&install, &server, verify, Some(&saved)).unwrap();
            let Found::Ready(release) = found else {
                panic!("not downloaded")
            };
            for step in &INSTALL_STEPS[..done] {
                step(&install, &release).unwrap();
            }

            // Never usable with the wrong program in it.
            if check_program(&install, version("1.1.0")).is_ok() {
                let exe = fs::read(install.host_exe(version("1.1.0"))).unwrap();
                let old = older_copy && done == 0;
                assert_eq!(exe == b"the older copy", old, "after {done} steps");
                assert!(old || done == INSTALL_STEPS.len());
            }
            // The next start runs what is saved, and finishes the update.
            let story = Sim::new(&install, &server, |_, _| good()).run_for(minutes(7));
            assert_eq!(story.starts()[0], (0, "1.0.0"), "after {done} steps");
            assert_eq!(story.starts()[1].1, "1.1.0", "after {done} steps");
            assert_eq!(install.saved().current, version("1.1.0"));
            assert_eq!(check_program(&install, version("1.1.0")), Ok(()));
            assert!(!temporary_file(&install).exists());
        }
    }
}

#[test]
fn full_disk_has_a_clear_reason() {
    // 112 is ERROR_DISK_FULL.
    let why = could_not_write(std::io::Error::from_raw_os_error(112));
    assert!(why.contains("disk is full"), "{why}");
}

#[test]
fn log_stays_small_and_on_one_line_each() {
    let install = TestInstall::new(&[]);
    let folder = install.logs_folder();
    let log = Log::new(&folder);
    log.write("first\r\nsecond");
    let text = fs::read_to_string(folder.join(LOG_FILE)).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert!(text.ends_with(" first  second\r\n"), "{text}");

    let long = "é".repeat(5000);
    for _ in 0..1000 {
        log.write(&long);
    }
    for file in [LOG_FILE, OLD_LOG_FILE] {
        let size = folder.join(file).metadata().unwrap().len();
        assert!(size < MAX_LOG_BYTES + 3000, "{file} has {size} bytes");
    }
}
