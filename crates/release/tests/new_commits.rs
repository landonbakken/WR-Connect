//! The list of commits since the last release, with the real git.

mod common;

use common::{Fake, git, repos};
use wr_connect_release::publish::Mode;

fn commit(fake: &Fake, subject: &str) {
    git(&fake.repo(), &["commit", "--allow-empty", "-m", subject]);
}

/// Tags the current commit on the stand-in for GitHub only.
fn tag(fake: &Fake, name: &str) {
    git(&fake.repo(), &["tag", "-a", name, "-m", name]);
    git(
        &fake.repo(),
        &["push", "origin", &format!("refs/tags/{name}")],
    );
    git(&fake.repo(), &["tag", "-d", name]);
}

/// Pushes, releases and returns what was shown before the passphrase was asked for.
fn shown(fake: &mut Fake, mode: Mode) -> String {
    git(&fake.repo(), &["push", "origin", "main"]);
    fake.release(mode).unwrap();
    let said = fake.said.split("(passphrase asked)").next().unwrap();
    said.to_string()
}

#[test]
fn says_that_the_first_release_has_nothing_to_compare_with() {
    let mut fake = repos();
    fake.releases.clear();
    let said = shown(&mut fake, Mode::Publish);
    assert!(said.contains("This is the first release"), "{said}");
    assert!(!said.contains("t: start"), "{said}");
}

#[test]
fn lists_the_commits_since_the_last_release() {
    let mut fake = repos();
    tag(&fake, "v0.0.9");
    commit(&fake, "one");
    // Left by a try that published nothing, so it hides no commit.
    tag(&fake, "v0.0.10");
    commit(&fake, "two");
    let said = shown(&mut fake, Mode::Publish);
    assert!(fake.said.contains("(passphrase asked)"));

    assert!(said.contains("Commits since v0.0.9"), "{said}");
    let hash = git(&fake.repo(), &["rev-parse", "--short", "HEAD"]);
    let newest = said.find(&format!("  {hash} t: two\n")).unwrap();
    assert!(newest < said.find("t: one\n").unwrap(), "{said}");
    assert!(!said.contains("t: start"), "{said}");
    assert!(!said.contains("t.invalid"), "{said}");
}

#[test]
fn check_lists_them_too_and_caps_the_list() {
    let mut fake = repos();
    tag(&fake, "v0.0.9");
    for number in 1..=53 {
        commit(&fake, &format!("change {number}."));
    }
    let said = shown(&mut fake, Mode::Check);
    assert!(said.contains("change 53."), "{said}");
    assert!(said.contains("change 4."), "{said}");
    assert!(!said.contains("change 3."), "{said}");
    assert!(said.contains("and 3 more"), "{said}");
}

#[test]
fn removes_control_characters() {
    let mut fake = repos();
    tag(&fake, "v0.0.9");
    git(
        &fake.repo(),
        &[
            "commit",
            "--allow-empty",
            "--author=ev\u{1b}il <t@t.invalid>",
            "-m",
            "hide\u{1b}[2K\rthis\u{9b}1A",
        ],
    );
    let said = shown(&mut fake, Mode::Publish);
    assert!(said.contains(" evil: hide[2Kthis1A\n"), "{said:?}");
    assert!(!said.chars().any(|c| c.is_control() && c != '\n'));
}
