//! The owner's command that builds, signs and publishes a release.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use wr_connect_release::publish::{self, Config, Mode};
use wr_connect_release::{Cmd, Real, World, keys};
use wr_connect_update::keys::PUBLIC_KEYS;
use wr_connect_update::{Outcome, VERSION};

const HELP: &str = "\
Run from the repo folder:
  cargo run -p wr-connect-release -- keys      make the two signing keys (once)
  cargo run -p wr-connect-release -- check     everything but signing and uploading
  cargo run -p wr-connect-release -- publish   release the version in Cargo.toml
  cargo run -p wr-connect-release -- publish --key E:\\backup.key
                                               the same, signed with the backup key
  cargo run -p wr-connect-release -- verify    download the published release and check it";

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let result = match words[..] {
        ["keys"] => {
            repo().and_then(|repo| keys::make_keys(&mut Real, &repo, &keys::default_key_folder()?))
        }
        ["check"] => release(Mode::Check, None),
        ["publish"] => release(Mode::Publish, None),
        ["verify"] => config(None).and_then(|config| publish::verify_public(&mut Real, &config)),
        ["publish", "--key", file] => release(Mode::Publish, Some(file.into())),
        _ => {
            println!("{}\n\n{HELP}", wr_connect_update::title("release"));
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("\nSTOPPED: {why}");
            ExitCode::FAILURE
        }
    }
}

fn repo() -> Outcome<PathBuf> {
    let output = Real.run(&Cmd::new("git", &["rev-parse", "--show-toplevel"]))?;
    if !output.ok {
        return Err("Run this from inside the WR-Connect repo folder.".into());
    }
    // Git answers with forward slashes, which `components` turns into Windows ones.
    Ok(Path::new(output.stdout.trim()).components().collect())
}

fn release(mode: Mode, key_file: Option<PathBuf>) -> Outcome<()> {
    publish::release(&mut Real, &config(key_file)?, mode)
}

fn config(key_file: Option<PathBuf>) -> Outcome<Config<'static>> {
    let key_file = match key_file {
        Some(file) => file,
        None => keys::default_key_folder()?.join(keys::MAIN_KEY_FILE),
    };
    let folder = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let user_folder = folder("USERPROFILE").ok_or("USERPROFILE is not set.")?;
    Ok(Config {
        repo: repo()?,
        keys: PUBLIC_KEYS,
        version: VERSION,
        key_file,
        cargo: folder("CARGO").unwrap_or_else(|| "cargo".into()),
        cargo_home: folder("CARGO_HOME").unwrap_or_else(|| format!("{user_folder}\\.cargo")),
        user_name: folder("USERNAME").ok_or("USERNAME is not set.")?,
        user_folder,
    })
}
