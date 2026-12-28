//! What the client's setup program carries, and the checks on it.

use crate::programs;
use std::fs;
use std::path::Path;
use wr_connect_setup::package::File;
use wr_connect_update::Outcome;
use wr_connect_update::manifest::sha256;

/// The files that a release takes from `third_party`, in the form of `sha256sum`.
const LIBRARIES: &str = "crates/client/windows-libraries.sha256";

/// Downloads them and Go, and has the SHA-256 of each download.
const FETCH: &str = "crates/client/fetch-libraries.ps1";
/// How the owner runs it.
const RUN_FETCH: &str = "In the repo's folder, run:\n  \
    powershell -ExecutionPolicy Bypass -File crates\\client\\fetch-libraries.ps1";

/// Refuses if Go, which builds the guest program, is missing or not the version that is asked for.
pub fn check_go(repo: &Path) -> Outcome<()> {
    let script = fs::read_to_string(repo.join(FETCH))
        .map_err(|e| format!("Could not read {FETCH}: {e}."))?;
    // The script writes it once everything is unpacked.
    let fetched = fs::read_to_string(repo.join("third_party/go/fetched-sha256.txt"));
    let fetched = fetched.unwrap_or_default();
    if fetched.trim().len() == 64 && script.contains(fetched.trim()) {
        return Ok(());
    }
    Err(format!(
        "Go, which builds the guest program, is not in third_party/go, or is another version than \
         {FETCH} names. {RUN_FETCH}"
    ))
}

/// Reads them, each with its path in `third_party`. Any that is missing or different is refused.
pub fn libraries(repo: &Path) -> Outcome<Vec<File>> {
    let list = fs::read_to_string(repo.join(LIBRARIES))
        .map_err(|e| format!("Could not read {LIBRARIES}: {e}."))?;
    let mut files = Vec::new();
    for line in list.lines().filter(|line| !line.starts_with('#')) {
        let (hash, path) = line
            .split_once("  ")
            .ok_or_else(|| format!("{LIBRARIES} has a line that is not a hash and a file."))?;
        let bytes = fs::read(repo.join("third_party").join(path))
            .map_err(|e| format!("Could not read third_party/{path}: {e}. {RUN_FETCH}"))?;
        if sha256(&bytes[..]).map_err(|e| format!("Could not hash: {e}."))? != hash {
            return Err(format!(
                "third_party/{path} is not the file named in {LIBRARIES}. Delete its folder in \
                 third_party and run crates\\client\\fetch-libraries.ps1 again."
            ));
        }
        files.push(File {
            name: path.into(),
            bytes,
        });
    }
    Ok(files)
}

/// The text of a licence among them.
pub fn license<'a>(libraries: &'a [File], path: &str) -> Outcome<&'a str> {
    libraries
        .iter()
        .find(|file| file.name == path)
        .and_then(|file| std::str::from_utf8(&file.bytes).ok())
        .ok_or_else(|| format!("{LIBRARIES} does not have the text of {path}."))
}

/// The DLLs among them, by their names alone.
pub fn dlls(libraries: Vec<File>) -> Vec<File> {
    libraries
        .into_iter()
        .filter(|file| file.name.ends_with(".dll"))
        .map(|file| File {
            name: file.name.rsplit('/').next().unwrap_or_default().into(),
            bytes: file.bytes,
        })
        .collect()
}

/// Checks that every DLL that the programs and libraries need is in the package or in Windows.
pub fn check_complete(files: &[File], system32: &Path) -> Outcome<()> {
    for file in files {
        let needed = match file.name.rsplit_once('.') {
            Some((_, "exe" | "dll")) => programs::imports(&file.bytes)
                .map_err(|why| format!("The client's {} {why}.", file.name))?,
            _ => continue,
        };
        for dll in needed {
            let lower = dll.to_ascii_lowercase();
            // Names that Windows itself resolves, without a file.
            let windows = lower.starts_with("api-ms-win-");
            // Of developer tools. Many PCs have them in System32, but not all.
            let runtime = ["vcruntime", "msvcp"]
                .iter()
                .any(|name| lower.starts_with(name));
            let packed = files.iter().any(|f| f.name.eq_ignore_ascii_case(&dll));
            if !packed && !windows && (runtime || !system32.join(&dll).is_file()) {
                return Err(format!(
                    "The client's {} needs {dll}, which is not in the package and not a part of \
                     Windows.",
                    file.name
                ));
            }
        }
    }
    Ok(())
}
