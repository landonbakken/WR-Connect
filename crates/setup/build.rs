//! Puts the packed client inside the setup program. The release command makes it and sets
//! `WR_CONNECT_CLIENT_PACKAGE` to its full path. Without it the setup program still builds, but
//! installs nothing.

use std::path::{Path, PathBuf};
use std::{env, fs, process};

const VARIABLE: &str = "WR_CONNECT_CLIENT_PACKAGE";

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=setup.manifest");
    println!("cargo::rerun-if-env-changed={VARIABLE}");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // From System32 only, because this program is started in Downloads, where anything can lie
        // beside it. The release command checks this.
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        println!("cargo::rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo::rustc-link-arg-bins=/MANIFESTUAC:NO");
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("setup.manifest");
        println!(
            "cargo::rustc-link-arg-bins=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
    if let Err(why) = embed() {
        println!("cargo::error={why}");
        process::exit(1);
    }
}

fn embed() -> Result<(), String> {
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR.")?);
    let value = match env::var_os(VARIABLE).map(PathBuf::from) {
        Some(from) => {
            let shown = from.display();
            if !from.is_absolute() {
                return Err(format!("{VARIABLE} must be a full path, not \"{shown}\"."));
            }
            println!("cargo::rerun-if-changed={shown}");
            fs::copy(&from, out.join("client.package"))
                .map_err(|e| format!("{VARIABLE}: could not copy {shown}: {e}"))?;
            "Some(include_bytes!(\"client.package\"))"
        }
        None => "None",
    };
    let code = format!("const PACKAGE: Option<&[u8]> = {value};\n");
    fs::write(out.join("embedded.rs"), code).map_err(|e| format!("Could not write code: {e}"))
}
