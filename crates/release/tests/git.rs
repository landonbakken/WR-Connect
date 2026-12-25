//! The source checks and tagging with the real git, against a local stand-in for GitHub.

mod common;

use common::Fake;
use std::fs;
use std::path::Path;
use std::process::Command;
use wr_connect_release::publish::Mode;

fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        // Some terminals set this to "explicit", which refuses the stand-in for GitHub.
        .args(["-c", "safe.bareRepository=all"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// A repo with one commit, pushed to a bare repo beside it.
fn repos() -> Fake {
    let mut fake = Fake::new();
    fake.real_git = true;
    let (repo, origin) = (fake.repo(), fake.dir.join("origin.git"));
    git(&fake.dir, &["init", "--bare", "origin.git"]);
    git(&repo, &["init", "--initial-branch=main"]);
    for (name, value) in [
        ("user.name", "t"),
        ("user.email", "t@t.invalid"),
        ("tag.gpgsign", "false"),
    ] {
        git(&repo, &["config", name, value]);
    }
    fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "start"]);
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo, &["push", "origin", "main"]);
    fake
}

#[test]
fn tags_the_exact_commit_on_the_remote() {
    let mut fake = repos();
    fake.release(Mode::Publish).unwrap();
    let origin = fake.dir.join("origin.git");
    let tagged = git(&origin, &["rev-parse", "v0.1.0^{commit}"]);
    assert_eq!(tagged, git(&fake.repo(), &["rev-parse", "HEAD"]));
}

#[test]
fn a_failed_draft_uses_up_the_version() {
    let mut fake = repos();
    fake.fail_text = vec!["release create"];
    fake.release(Mode::Publish).unwrap_err();
    let origin = fake.dir.join("origin.git");
    assert_eq!(git(&origin, &["tag", "--list"]), "v0.1.0");

    // Known from GitHub alone, such as on another computer.
    git(&fake.repo(), &["tag", "-d", "v0.1.0"]);
    fake.fail_text.clear();
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains("already released or tried"), "{why}");
}

#[test]
fn a_tag_that_cannot_be_pushed_is_removed() {
    let mut fake = repos();
    fake.fail_text = vec!["push origin refs/tags"];
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains("same version"), "{why}");
    assert_eq!(git(&fake.repo(), &["tag", "--list"]), "");
}

#[test]
fn refuses_an_untracked_file_and_an_unpushed_commit() {
    let mut fake = repos();
    fs::write(fake.repo().join("new.rs"), "x").unwrap();
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains("not committed"), "{why}");

    git(&fake.repo(), &["add", "."]);
    git(&fake.repo(), &["commit", "-m", "more"]);
    let why = fake.release(Mode::Publish).unwrap_err();
    assert!(why.contains("differ"), "{why}");
}
