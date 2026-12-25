//! Making the two signing keys, and opening one to sign with.

use crate::{Cmd, World};
use minisign::{KeyAlgorithm, KeyPair, PublicKey, SecretKey, SecretKeyBox};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use wr_connect_update::keys::PublicKeys;
use wr_connect_update::{Outcome, PRODUCT};

pub const MAIN_KEY_FILE: &str = "main.key";
pub const BACKUP_KEY_FILE: &str = "backup.key";
/// Shortest passphrase accepted, in characters.
pub const MIN_PASSPHRASE: usize = 10;

// The one rule for test keys: a key is a test key if its public key is in TEST_PUBLIC_KEYS, or
// its key file's comment line contains TEST_KEY_MARKER. Tests that need keys a release must
// refuse use the files in crates/release/tests/keys, whose passphrase is in the tests.
pub const TEST_KEY_MARKER: &str = "TEST KEY";
pub const TEST_PUBLIC_KEYS: [&str; 2] = [
    "RWQc4a7RjZaaPM4k6v4Yx8QowrNTX8k3DvXKYmYvlSspcwLDAs3hXBtA",
    "RWTHP8YYRQ0CaWQjuiXPBGXz53rd+JATw+RMXmN9oklTYzi7DsmXGKjz",
];

/// Where the main private key lives: a folder only this Windows user can read.
pub fn default_key_folder() -> Outcome<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set.")?;
    Ok(PathBuf::from(local).join(format!("{PRODUCT}-signing")))
}

/// Refuses public keys that are only for tests.
pub fn refuse_test_keys(keys: &PublicKeys) -> Outcome<()> {
    for (name, key) in [("main", keys.main), ("backup", keys.backup)] {
        if TEST_PUBLIC_KEYS.contains(&key) {
            return Err(format!(
                "The {name} public key in crates/update/src/keys.rs is a test key."
            ));
        }
    }
    Ok(())
}

/// Opens a private key file, and checks that it belongs to one of `keys`.
pub fn open_signing_key(
    world: &mut impl World,
    file: &Path,
    keys: &PublicKeys,
) -> Outcome<(SecretKey, PublicKey)> {
    let shown = file.display();
    let text = fs::read_to_string(file)
        .map_err(|e| format!("Could not read the signing key {shown}: {e}."))?;
    if text.lines().next().unwrap_or("").contains(TEST_KEY_MARKER) {
        return Err(format!("{shown} is a test key. It cannot sign a release."));
    }
    let passphrase = world.secret(&format!("Passphrase for {shown}:"))?;
    let secret = SecretKeyBox::from(text)
        .into_secret_key(Some(passphrase))
        .map_err(|_| format!("Wrong passphrase, or {shown} is damaged."))?;
    let public = PublicKey::from_secret_key(&secret).map_err(|_| format!("{shown} is damaged."))?;
    let encoded = public.to_base64();
    if TEST_PUBLIC_KEYS.contains(&encoded.as_str()) {
        return Err(format!("{shown} is a test key. It cannot sign a release."));
    }
    if encoded != keys.main && encoded != keys.backup {
        return Err(format!(
            "{shown} does not match either public key in crates/update/src/keys.rs, so installed \
             programs would refuse what it signs."
        ));
    }
    Ok((secret, public))
}

/// The `keys` command: makes the main key in `folder` and the backup key where the owner says.
/// Nothing is ever overwritten.
pub fn make_keys(world: &mut impl World, repo: &Path, folder: &Path) -> Outcome<()> {
    let main_file = folder.join(MAIN_KEY_FILE);
    refuse_existing(&main_file)?;
    outside(repo, folder)?;

    world.say(&format!(
        "Step 1: choose a passphrase for the MAIN key, at least {MIN_PASSPHRASE} characters.\n\
         You will type it for every release. Nothing shows while you type."
    ));
    let main_passphrase = new_passphrase(world, "main")?;

    world.say("Step 2: choose where the BACKUP key goes, such as a USB stick (E:\\).");
    let answer = world.ask("Folder for the backup key:")?;
    let backup_folder = PathBuf::from(answer.trim_matches('"'));
    if !backup_folder.is_absolute() || !backup_folder.is_dir() {
        return Err("That is not an existing folder. Give a full path, such as E:\\.".into());
    }
    outside(repo, &backup_folder)?;
    if folder.exists() && same_folder(folder, &backup_folder) {
        return Err("The backup key must not be kept in the same folder as the main key.".into());
    }
    let backup_file = backup_folder.join(BACKUP_KEY_FILE);
    refuse_existing(&backup_file)?;

    world.say("Step 3: choose a passphrase for the BACKUP key.");
    let backup_passphrase = new_passphrase(world, "backup")?;

    world.say("Step 4: making and saving the keys. This takes a moment.");
    let main = generate(main_passphrase, "main")?;
    let backup = generate(backup_passphrase, "backup")?;

    fs::create_dir_all(folder)
        .map_err(|e| format!("Could not create {}: {e}.", folder.display()))?;
    let user = user_id(world)?;
    restrict(world, folder, &format!("*{user}:(OI)(CI)F"))?;
    write_new(&main_file, &main.1)?;
    // The file is restricted while still empty. A USB stick often cannot restrict anything.
    let saved = write_new(&backup_file, "").and_then(|()| {
        if let Err(why) = restrict(world, &backup_file, &format!("*{user}:F")) {
            world.say(&format!(
                "Note: the backup drive cannot limit who reads the file, so only its passphrase \
                 protects it. Keep the drive somewhere safe. ({why})"
            ));
        }
        fs::write(&backup_file, &backup.1)
            .map_err(|e| format!("Could not write {}: {e}.", backup_file.display()))
    });
    if let Err(why) = saved {
        // Made moments ago, and useless without its backup. Removing it lets `keys` run again.
        let _ = fs::remove_file(&main_file);
        return Err(format!("{why}\nNo keys were kept. Run \"keys\" again."));
    }
    // Public copies, only so that they can be looked up later.
    for (file, key) in [(&main_file, &main.0), (&backup_file, &backup.0)] {
        if fs::write(file.with_extension("pub"), format!("{key}\n")).is_err() {
            world.say("Note: a copy of a public key could not be saved. It is shown below.");
        }
    }

    world.say(&format!(
        "\nDone.\n\
         Main private key:   {}\n\
         Backup private key: {}\n\
         Take the backup drive out and keep it somewhere else. On another PC, Windows may make \
         you take ownership of the file before you can read it.\n\n\
         Now put the two PUBLIC keys into crates/update/src/keys.rs, so that PUBLIC_KEYS reads:\n\n\
         pub const PUBLIC_KEYS: PublicKeys = PublicKeys {{\n    main: \"{}\",\n    \
         backup: \"{}\",\n}};\n\n\
         Then commit that change and push it.",
        main_file.display(),
        backup_file.display(),
        main.0,
        backup.0,
    ));
    Ok(())
}

/// The public key, and the text of the encrypted private key file.
fn generate(passphrase: String, name: &str) -> Outcome<(String, String)> {
    let failed = |_| format!("Could not make the {name} key.");
    let pair = KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, Some(passphrase))
        .map_err(failed)?;
    let comment = format!("{PRODUCT} {name} signing key (encrypted)");
    let secret = pair.sk.to_box(Some(&comment)).map_err(failed)?;
    Ok((pair.pk.to_base64(), secret.into_string()))
}

fn new_passphrase(world: &mut impl World, name: &str) -> Outcome<String> {
    let first = world.secret(&format!("New passphrase for the {name} key:"))?;
    if first.trim().chars().count() < MIN_PASSPHRASE {
        return Err(format!(
            "That passphrase is too short. Use at least {MIN_PASSPHRASE} characters. No keys were \
             made."
        ));
    }
    if world.secret("The same passphrase again:")? != first {
        return Err("The two passphrases are not the same. No keys were made.".into());
    }
    Ok(first)
}

fn refuse_existing(file: &Path) -> Outcome<()> {
    if file.symlink_metadata().is_ok() {
        return Err(format!(
            "A key already exists at {}. It is never overwritten. Its public key is in the .pub \
             file beside it.",
            file.display()
        ));
    }
    Ok(())
}

fn outside(repo: &Path, folder: &Path) -> Outcome<()> {
    // The deepest part that exists, since the folder may not yet.
    let real = folder.ancestors().find_map(|path| path.canonicalize().ok());
    let repo = repo
        .canonicalize()
        .map_err(|e| format!("Could not find the repo folder: {e}."))?;
    if real.is_some_and(|real| real.starts_with(repo)) {
        return Err("Private keys must be kept outside the repo folder.".into());
    }
    Ok(())
}

fn same_folder(one: &Path, other: &Path) -> bool {
    matches!((one.canonicalize(), other.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn write_new(file: &Path, text: &str) -> Outcome<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .map_err(|e| format!("Could not write {}: {e}.", file.display()))
}

/// This user's security identifier, such as `S-1-5-21-...`.
fn user_id(world: &mut impl World) -> Outcome<String> {
    let output = world.run(&Cmd::new("whoami", &["/user", "/fo", "csv", "/nh"]))?;
    let id = output.stdout.trim().rsplit(',').next().unwrap_or("");
    let id = id.trim_matches('"');
    if !output.ok || !id.starts_with("S-1-") {
        return Err("Could not find out which Windows user this is.".into());
    }
    Ok(id.to_string())
}

/// Leaves `grant` as the only permission on `path`.
fn restrict(world: &mut impl World, path: &Path, grant: &str) -> Outcome<()> {
    let path = path.display().to_string();
    let args = [path.as_str(), "/inheritance:r", "/grant:r", grant];
    if !world.run(&Cmd::new("icacls", &args))?.ok {
        return Err(format!("Could not limit who can read {path}."));
    }
    Ok(())
}
