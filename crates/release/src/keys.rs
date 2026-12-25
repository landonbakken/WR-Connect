//! Making the two signing keys, and opening one to sign with.

use crate::{Cmd, World};
use minisign::{KeyAlgorithm, KeyPair, PublicKey, SecretKey, SecretKeyBox};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use wr_connect_update::keys::PublicKeys;
use wr_connect_update::{Outcome, PRODUCT};

pub const MAIN_KEY_FILE: &str = "main.key";
pub const BACKUP_KEY_FILE: &str = "backup.key";
/// Shortest passphrase accepted, in characters. The key file format slows down guessing only a
/// little (scrypt with 32 MiB), so the passphrase itself must be strong if a drive is lost.
pub const MIN_PASSPHRASE: usize = 20;
/// Fewest different characters in a passphrase. Five random words have more.
const MIN_DIFFERENT: usize = 8;
const PASSPHRASE_TRIES: u32 = 3;

// The one rule for test keys: a key is a test key if its public key is in TEST_PUBLIC_KEYS, or
// its key file's comment line contains TEST_KEY_MARKER. Tests that need keys a release must
// refuse use the files in crates/release/tests/keys, whose passphrase is in the tests.
pub const TEST_KEY_MARKER: &str = "TEST KEY";
pub const TEST_PUBLIC_KEYS: [&str; 2] = [
    "RWQc4a7RjZaaPM4k6v4Yx8QowrNTX8k3DvXKYmYvlSspcwLDAs3hXBtA",
    "RWTHP8YYRQ0CaWQjuiXPBGXz53rd+JATw+RMXmN9oklTYzi7DsmXGKjz",
];

/// Where the main private key lives. Not under AppData: a terminal inside a packaged app gets a
/// private copy of that, which is deleted with the app.
pub fn default_key_folder() -> Outcome<PathBuf> {
    let user = std::env::var_os("USERPROFILE").ok_or("USERPROFILE is not set.")?;
    Ok(PathBuf::from(user).join(format!("{PRODUCT}-signing")))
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
    let mut tries = 1;
    let secret = loop {
        let passphrase = world.secret(&format!("Passphrase for {shown}:"))?;
        match SecretKeyBox::from(text.clone()).into_secret_key(Some(passphrase)) {
            Ok(secret) => break secret,
            Err(_) if tries < PASSPHRASE_TRIES => {
                tries += 1;
                world.say("That did not open the key. Try again.");
            }
            Err(_) => return Err(format!("Wrong passphrase, or {shown} is damaged.")),
        }
    };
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
    warn_about_place(world, folder);

    world.say(&format!(
        "Step 1: choose a passphrase for the MAIN key, at least {MIN_PASSPHRASE} characters.\n\
         Use 5 or 6 words picked at random, such as by a password manager, not a sentence or \
         names. Anyone who finds the file can try billions of guesses.\n\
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
    warn_about_place(world, &backup_folder);
    if folder.exists() && same_folder(folder, &backup_folder) {
        return Err("The backup key must not be kept in the same folder as the main key.".into());
    }
    let backup_file = backup_folder.join(BACKUP_KEY_FILE);
    refuse_existing(&backup_file)?;

    world.say("Step 3: choose a passphrase for the BACKUP key, in the same way.");
    let backup_passphrase = new_passphrase(world, "backup")?;

    world.say("Step 4: making and saving the keys. This takes a moment.");
    let main = generate(main_passphrase, "main")?;
    let backup = generate(backup_passphrase, "backup")?;

    let mut made = Vec::new();
    let saved = save_keys(
        world,
        [(&main_file, &main.1), (&backup_file, &backup.1)],
        &mut made,
    );
    if let Err(why) = saved {
        // Only what was made moments ago. Removing it lets `keys` run again.
        let left: Vec<_> = made
            .iter()
            .rev()
            .filter(|path| {
                let removed = if path.is_dir() {
                    fs::remove_dir(path)
                } else {
                    fs::remove_file(path)
                };
                removed.is_err()
            })
            .map(|path| format!("\n  {}", path.display()))
            .collect();
        return Err(if left.is_empty() {
            format!("{why}\nNo keys were kept. Run \"keys\" again.")
        } else {
            format!(
                "{why}\nThe new keys are not usable. Delete these, then run \"keys\" again:{}",
                left.concat()
            )
        });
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

/// Saves the main and backup key files. Everything it creates is added to `made`.
fn save_keys(
    world: &mut impl World,
    [(main_file, main), (backup_file, backup)]: [(&PathBuf, &String); 2],
    made: &mut Vec<PathBuf>,
) -> Outcome<()> {
    let user = user_id(world)?;
    let folder = main_file.parent().ok_or("The key folder is missing.")?;
    if !folder.exists() {
        fs::create_dir_all(folder)
            .map_err(|e| format!("Could not create {}: {e}.", folder.display()))?;
        made.push(folder.into());
    }
    restrict(world, folder, &format!("*{user}:(OI)(CI)F"))?;
    let file = create_new(main_file, made)?;
    fill(file, main_file, main)?;
    // The file is restricted while still empty. A USB stick often cannot restrict anything.
    let file = create_new(backup_file, made)?;
    if let Err(why) = restrict(world, backup_file, &format!("*{user}:F")) {
        world.say(&format!(
            "Note: the backup drive cannot limit who reads the file, so only its passphrase \
             protects it. Keep the drive somewhere safe. ({why})"
        ));
    }
    fill(file, backup_file, backup)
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
            "That passphrase is too short. Use at least {MIN_PASSPHRASE} characters, such as 5 or \
             6 random words. No keys were made."
        ));
    }
    if repeats(&first) {
        return Err(
            "That passphrase repeats itself, so it is easy to guess. Use 5 or 6 random words. No \
             keys were made."
                .into(),
        );
    }
    if world.secret("The same passphrase again:")? != first {
        return Err("The two passphrases are not the same. No keys were made.".into());
    }
    Ok(first)
}

/// Whether it is one part over and over, or has very few different characters.
fn repeats(passphrase: &str) -> bool {
    let text: Vec<char> = passphrase.trim().to_lowercase().chars().collect();
    let different: BTreeSet<_> = text.iter().collect();
    different.len() < MIN_DIFFERENT
        || (1..=text.len().div_ceil(2)).any(|part| text[part..] == text[..text.len() - part])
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

/// Says so if the key would be copied to the cloud, or could be committed by mistake.
fn warn_about_place(world: &mut impl World, folder: &Path) {
    let real = folder.ancestors().find_map(|path| path.canonicalize().ok());
    let real = real.unwrap_or_else(|| folder.into());
    let in_onedrive = [folder, &real].iter().any(|path| {
        path.components().any(|part| {
            let part = part.as_os_str().to_string_lossy().to_lowercase();
            part.starts_with("onedrive")
        })
    });
    let shown = folder.display();
    if in_onedrive {
        world.say(&format!(
            "WARNING: {shown} is inside OneDrive, so the private key would be copied to the \
             cloud. Press Ctrl+C to stop, unless you want that."
        ));
    }
    if real.ancestors().any(|path| path.join(".git").exists()) {
        world.say(&format!(
            "WARNING: {shown} is inside a git repo, so the private key could be committed by \
             mistake. Press Ctrl+C to stop, unless you want that."
        ));
    }
}

fn same_folder(one: &Path, other: &Path) -> bool {
    matches!((one.canonicalize(), other.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Fails if the file exists, and then does not add it to `made`.
fn create_new(file: &Path, made: &mut Vec<PathBuf>) -> Outcome<File> {
    let opened = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file)
        .map_err(|e| format!("Could not create {}: {e}.", file.display()))?;
    made.push(file.into());
    Ok(opened)
}

/// Writes the text, and waits until it is on the drive. Closes the file.
fn fill(mut to: File, file: &Path, text: &str) -> Outcome<()> {
    to.write_all(text.as_bytes())
        .and_then(|()| to.sync_all())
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
