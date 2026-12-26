//! Puts the keeper and the M0 proof inside the host's `.exe`.
//!
//! The release command builds both first, then builds the host with these environment variables:
//! - `WR_CONNECT_KEEPER_EXE`: full path of `wr-connect-keeper.exe`
//! - `WR_CONNECT_PROOF_EXE`: full path of `wr-connect-proof.exe`
//! - `WR_CONNECT_RELEASE=1`: refuse to build if either is missing
//!
//! Without them the host still builds, and says what is missing when it is needed.
//!
//! It also limits where Windows may load the host's DLLs from, and loads those that need a desktop
//! only when they are first used.

use std::path::{Path, PathBuf};
use std::{env, fs, process};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // 0x800 makes Windows load this program's DLLs from System32 only, so a DLL dropped next
        // to the .exe is never loaded with full rights. The release command checks this.
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        // `user32.dll` connects to a desktop as it loads, and the others bring it in. The network
        // role runs as an account that may have no access to one, and would then fail to start.
        // The flag above is not for DLLs that are loaded later, so only those that Windows always
        // takes from System32 may be here (its "KnownDLLs"). Load any other with
        // `video::library`.
        for dll in ["shell32.dll", "user32.dll", "ole32.dll"] {
            println!("cargo::rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
        println!("cargo::rustc-link-arg-bins=delayimp.lib");
        // Not every one has to be in use.
        println!("cargo::rustc-link-arg-bins=/IGNORE:4199");
    }
    if let Err(why) = embed() {
        println!("cargo::error={why}");
        process::exit(1);
    }
}

fn embed() -> Result<(), String> {
    println!("cargo::rerun-if-env-changed=WR_CONNECT_RELEASE");
    let release = env::var_os("WR_CONNECT_RELEASE").is_some();
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR.")?);
    let mut code = String::new();
    for (name, variable) in [
        ("KEEPER", "WR_CONNECT_KEEPER_EXE"),
        ("PROOF", "WR_CONNECT_PROOF_EXE"),
    ] {
        println!("cargo::rerun-if-env-changed={variable}");
        let value = match env::var_os(variable) {
            Some(path) => {
                let file = format!("{name}.exe");
                copy_program(variable, Path::new(&path), &out.join(&file))?;
                format!("Some(include_bytes!({file:?}))")
            }
            None if release => {
                return Err(format!(
                    "{variable} is not set. A release must contain that program."
                ));
            }
            None => "None".into(),
        };
        code += &format!("const {name}: Option<&[u8]> = {value};\n");
    }
    fs::write(out.join("embedded.rs"), code).map_err(|e| format!("Could not write code: {e}"))
}

fn copy_program(variable: &str, from: &Path, to: &Path) -> Result<(), String> {
    let shown = from.display();
    if !from.is_absolute() {
        return Err(format!("{variable} must be a full path, not \"{shown}\"."));
    }
    println!("cargo::rerun-if-changed={shown}");
    let bytes = fs::read(from).map_err(|e| format!("{variable}: could not read {shown}: {e}"))?;
    if !bytes.starts_with(b"MZ") {
        return Err(format!("{variable}: {shown} is not a Windows program."));
    }
    fs::write(to, bytes).map_err(|e| format!("Could not copy {shown}: {e}"))
}
