//! Making keys, and the rule for test keys.

mod common;

use common::Temp;
use minisign::{PublicKey, SecretKeyBox};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;
use wr_connect_release::keys::{TEST_KEY_MARKER, TEST_PUBLIC_KEYS, default_key_folder, make_keys};
use wr_connect_release::{Cmd, Output, World};
use wr_connect_update::Outcome;
use wr_connect_update::keys::PublicKeys;

const MAIN: &str = "copper lantern orbit velvet";
const BACKUP: &str = "walnut glacier pencil thunder";

struct Owner {
    secrets: VecDeque<&'static str>,
    backup_folder: PathBuf,
    said: String,
    commands: Vec<Cmd>,
    fail: &'static str,
    /// Makes writing the backup key fail, after its empty file was created.
    break_backup: bool,
    lock: Option<fs::File>,
}

impl World for Owner {
    fn run(&mut self, cmd: &Cmd) -> Outcome<Output> {
        self.commands.push(cmd.clone());
        let line = format!("{} {}", cmd.program, cmd.args.join(" "));
        if self.break_backup && line.contains("backup.key") {
            // Windows refuses writes to a locked file.
            let file = fs::File::options().write(true).open(&cmd.args[0]).unwrap();
            file.lock().unwrap();
            self.lock = Some(file);
        }
        Ok(Output {
            ok: self.fail.is_empty() || !line.contains(self.fail),
            stdout: "\"pc\\owner\",\"S-1-5-21-1-2-3-1001\"\r\n".into(),
            stderr: String::new(),
        })
    }
    fn say(&mut self, text: &str) {
        self.said += text;
    }
    fn ask(&mut self, _: &str) -> Outcome<String> {
        Ok(self.backup_folder.display().to_string())
    }
    fn secret(&mut self, _: &str) -> Outcome<String> {
        Ok(self.secrets.pop_front().expect("too many questions").into())
    }
    fn wait(&mut self, _: Duration) {}
}

struct Setup {
    dir: Temp,
    owner: Owner,
}

impl Setup {
    fn new(secrets: &[&'static str]) -> Self {
        let dir = Temp::new();
        fs::create_dir(dir.join("repo")).unwrap();
        fs::create_dir(dir.join("usb")).unwrap();
        let owner = Owner {
            secrets: secrets.iter().copied().collect(),
            backup_folder: dir.join("usb"),
            said: String::new(),
            commands: Vec::new(),
            fail: "",
            break_backup: false,
            lock: None,
        };
        Self { dir, owner }
    }

    fn make(&mut self) -> Outcome<()> {
        make_keys(
            &mut self.owner,
            &self.dir.join("repo"),
            &self.dir.join("keys"),
        )
    }

    fn nothing_written(&self) -> bool {
        !self.dir.join("keys/main.key").exists() && !self.dir.join("usb/backup.key").exists()
    }
}

#[test]
fn makes_two_encrypted_ed25519_keys() {
    let mut setup = Setup::new(&[MAIN, MAIN, BACKUP, BACKUP]);
    setup.make().unwrap();
    let mut public = Vec::new();
    for (file, passphrase) in [("keys/main.key", MAIN), ("usb/backup.key", BACKUP)] {
        let text = fs::read_to_string(setup.dir.join(file)).unwrap();
        // Nothing secret is shown.
        assert!(!setup.owner.said.contains(text.lines().nth(1).unwrap()));
        assert!(!setup.owner.said.contains(passphrase));
        let secret = SecretKeyBox::from(text)
            .into_secret_key(Some(passphrase.into()))
            .unwrap();
        public.push(PublicKey::from_secret_key(&secret).unwrap().to_base64());
    }
    let keys = PublicKeys {
        main: &public[0],
        backup: &public[1],
    };
    keys.check().unwrap();
    assert!(
        setup
            .owner
            .said
            .contains(&format!("main: \"{}\"", public[0]))
    );
    assert!(
        setup
            .owner
            .said
            .contains(&format!("backup: \"{}\"", public[1]))
    );
    assert!(setup.owner.said.contains("crates/update/src/keys.rs"));
    // Only this user may read the folder and the backup file.
    let granted: Vec<_> = setup
        .owner
        .commands
        .iter()
        .filter(|cmd| cmd.program == "icacls")
        .map(|cmd| cmd.args[1..].join(" "))
        .collect();
    assert_eq!(
        granted,
        [
            "/inheritance:r /grant:r *S-1-5-21-1-2-3-1001:(OI)(CI)F",
            "/inheritance:r /grant:r *S-1-5-21-1-2-3-1001:F",
        ]
    );
}

#[test]
fn never_overwrites_a_key() {
    for existing in ["keys/main.key", "usb/backup.key"] {
        let mut setup = Setup::new(&[MAIN, MAIN, BACKUP, BACKUP]);
        fs::create_dir_all(setup.dir.join("keys")).unwrap();
        fs::write(setup.dir.join(existing), "old").unwrap();
        let why = setup.make().unwrap_err();
        assert!(why.contains("already exists"), "{why}");
        assert_eq!(fs::read_to_string(setup.dir.join(existing)).unwrap(), "old");
    }
}

#[test]
fn refuses_bad_passphrases() {
    for (secrets, because) in [
        (vec!["", ""], "too short"),
        (vec!["short", "short"], "too short"),
        // One character less than allowed.
        (vec!["Walnut7"], "too short"),
        (vec!["aaaaaaaaaaaaaaaaaaaaaaaa"], "repeats"),
        (vec!["1212121 2121212 1212121"], "repeats"),
        (vec!["password123password123"], "repeats"),
        (vec!["Copper lantern copper lantern"], "repeats"),
        (vec![MAIN, "different one"], "not the same"),
        (vec![MAIN, MAIN, "", ""], "too short"),
    ] {
        let mut setup = Setup::new(&secrets);
        let why = setup.make().unwrap_err();
        assert!(why.contains(because), "{why}");
        assert!(setup.nothing_written());
    }
}

#[test]
fn a_normal_password_is_enough() {
    let mut setup = Setup::new(&["Walnut73", "Walnut73", "Glacier5", "Glacier5"]);
    setup.make().unwrap();
}

#[test]
fn keys_stay_out_of_the_repo_and_apart() {
    for (folder, because) in [("repo", "outside the repo"), ("nowhere", "existing folder")] {
        let mut setup = Setup::new(&[MAIN, MAIN]);
        setup.owner.backup_folder = setup.dir.join(folder);
        let why = setup.make().unwrap_err();
        assert!(why.contains(because), "{why}");
        assert!(setup.nothing_written());
    }
    let mut setup = Setup::new(&[MAIN, MAIN]);
    fs::create_dir(setup.dir.join("keys")).unwrap();
    setup.owner.backup_folder = setup.dir.join("keys");
    assert!(setup.make().unwrap_err().contains("same folder"));

    let mut setup = Setup::new(&[]);
    let inside = setup.dir.join("repo/keys");
    let why = make_keys(&mut setup.owner, &setup.dir.join("repo"), &inside).unwrap_err();
    assert!(why.contains("outside the repo"), "{why}");
}

#[test]
fn a_drive_without_permissions_still_gets_the_backup() {
    let mut setup = Setup::new(&[MAIN, MAIN, BACKUP, BACKUP]);
    setup.owner.fail = "backup.key /inheritance";
    setup.make().unwrap();
    assert!(setup.owner.said.contains("only its passphrase"));
}

#[test]
fn a_failed_backup_leaves_nothing_in_the_way() {
    let mut setup = Setup::new(&[MAIN, MAIN, BACKUP, BACKUP]);
    setup.owner.break_backup = true;
    let why = setup.make().unwrap_err();
    assert!(why.contains("Run \"keys\" again"), "{why}");
    assert!(setup.nothing_written() && !setup.dir.join("keys").exists());

    // The same command then works.
    setup.owner.break_backup = false;
    setup.owner.lock = None;
    setup.owner.secrets = [MAIN, MAIN, BACKUP, BACKUP].into();
    setup.make().unwrap();
}

#[test]
fn cleaning_up_keeps_what_was_there_before() {
    let mut setup = Setup::new(&[MAIN, MAIN, BACKUP, BACKUP]);
    fs::create_dir(setup.dir.join("keys")).unwrap();
    fs::write(setup.dir.join("keys/notes.txt"), "mine").unwrap();
    setup.owner.break_backup = true;
    setup.make().unwrap_err();
    assert!(setup.nothing_written());
    assert!(setup.dir.join("keys/notes.txt").exists());
}

#[test]
fn warns_about_onedrive_and_git_repos() {
    let mut setup = Setup::new(&[MAIN, MAIN, BACKUP, BACKUP]);
    setup.make().unwrap();
    assert!(!setup.owner.said.contains("WARNING"));

    let mut setup = Setup::new(&[MAIN, MAIN, BACKUP, BACKUP]);
    let drive = setup.dir.join("OneDrive - Someone");
    fs::create_dir(&drive).unwrap();
    make_keys(
        &mut setup.owner,
        &setup.dir.join("repo"),
        &drive.join("keys"),
    )
    .unwrap();
    assert!(setup.owner.said.contains("inside OneDrive"));

    let mut setup = Setup::new(&[MAIN, MAIN, BACKUP, BACKUP]);
    fs::create_dir(setup.dir.join("usb/.git")).unwrap();
    setup.make().unwrap();
    assert!(setup.owner.said.contains("inside a git repo"));
}

#[test]
fn the_default_folder_is_not_in_appdata() {
    let folder = default_key_folder().unwrap();
    let user = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    assert_eq!(folder, user.join("WR-Connect-signing"));
}

#[test]
fn no_key_is_saved_unprotected() {
    let mut setup = Setup::new(&[MAIN, MAIN, BACKUP, BACKUP]);
    setup.owner.fail = "(OI)(CI)F";
    setup.make().unwrap_err();
    assert!(setup.nothing_written());
}

#[test]
fn the_test_key_files_follow_the_rule() {
    let files = [
        include_str!("keys/main.testkey"),
        include_str!("keys/backup.testkey"),
    ];
    for (file, listed) in files.into_iter().zip(TEST_PUBLIC_KEYS) {
        assert!(file.lines().next().unwrap().contains(TEST_KEY_MARKER));
        let secret = SecretKeyBox::from(file.to_string())
            .into_secret_key(Some("test-key-passphrase".into()))
            .unwrap();
        assert_eq!(
            PublicKey::from_secret_key(&secret).unwrap().to_base64(),
            listed
        );
    }
}
