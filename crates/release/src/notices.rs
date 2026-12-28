//! The file with the licences of everything by others that is in the programs. It is made from what is
//! really built, so that a new dependency cannot be forgotten.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use wr_connect_update::Outcome;

const HEAD: &str = include_str!("../notices/head.txt");
const GPL: &str = include_str!("../notices/GPL-3.0.txt");

/// This package's fonts have their texts here, and not where other packages have them.
const FONTS: &str = "epaint_default_fonts";
const FONT_TEXTS: [&str; 4] = [
    "Hack-Regular.txt",
    "OFL.txt",
    "UFL.txt",
    "emoji-icon-font-mit-license.txt",
];

/// A package by somebody else.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Crate {
    /// Name and version.
    title: String,
    name: String,
    license: String,
    authors: String,
    folder: PathBuf,
}

/// The packages by others that end up in these programs, from the output of `cargo metadata`.
pub fn crates(metadata: &str, programs: &[&str]) -> Outcome<Vec<Crate>> {
    let bad = || "Could not understand cargo's list of packages.".to_string();
    let metadata: serde_json::Value = serde_json::from_str(metadata).map_err(|_| bad())?;
    let list = |value: &serde_json::Value| value.as_array().cloned().ok_or_else(bad);
    let text = |value: &serde_json::Value| value.as_str().unwrap_or("").to_string();
    let packages: BTreeMap<String, serde_json::Value> = list(&metadata["packages"])?
        .into_iter()
        .map(|package| (text(&package["id"]), package))
        .collect();
    let nodes: BTreeMap<String, serde_json::Value> = list(&metadata["resolve"]["nodes"])?
        .into_iter()
        .map(|node| (text(&node["id"]), node))
        .collect();

    let mut open = Vec::new();
    for program in programs {
        // Only our own packages have no source.
        let found = packages
            .iter()
            .find(|(_, package)| package["name"] == *program && package["source"].is_null());
        open.push(found.ok_or_else(bad)?.0.clone());
    }
    let mut seen = Vec::new();
    while let Some(id) = open.pop() {
        if seen.contains(&id) {
            continue;
        }
        for dependency in list(&nodes.get(&id).ok_or_else(bad)?["deps"])? {
            // Not what is only for building or testing.
            if list(&dependency["dep_kinds"])?
                .iter()
                .any(|kind| kind["kind"].is_null())
            {
                open.push(text(&dependency["pkg"]));
            }
        }
        seen.push(id);
    }
    let mut crates = Vec::new();
    for id in seen {
        let package = packages.get(&id).ok_or_else(bad)?;
        if package["source"].is_null() {
            continue;
        }
        let name = text(&package["name"]);
        let authors: Vec<String> = list(&package["authors"])?.iter().map(text).collect();
        crates.push(Crate {
            title: format!("{name} {}", text(&package["version"])),
            name,
            license: text(&package["license"]),
            authors: authors.join(", "),
            folder: Path::new(&text(&package["manifest_path"]))
                .parent()
                .ok_or_else(bad)?
                .into(),
        });
    }
    Ok(crates)
}

/// The whole file. `libraries` are names and licence texts.
pub fn notices(mut crates: Vec<Crate>, libraries: &[(&str, &str)]) -> Outcome<String> {
    crates.sort();
    crates.dedup();
    let mut list = String::new();
    // Many packages have the same text, which is there once.
    let mut texts: Vec<(String, Vec<String>)> = Vec::new();
    let mut add = |text: &str, user: String| {
        let text = text.replace("\r\n", "\n").trim_end().to_string();
        match texts.iter_mut().find(|(known, _)| *known == text) {
            Some((_, users)) => users.push(user),
            None => texts.push((text, vec![user])),
        }
    };
    for (name, text) in libraries {
        add(text, name.to_string());
    }
    add(GPL, "the GNU General Public License".into());
    let mut apache = false;
    for package in &crates {
        list += &format!("  {}: {}\n", package.title, package.license);
        let files = license_files(package)?;
        if files.is_empty() {
            if !package.license.contains("Apache-2.0") {
                return Err(format!(
                    "The package {} has no licence text. Add it to {}.",
                    package.title, "crates/release/src/notices.rs"
                ));
            }
            list += &format!("    by {}\n", package.authors);
        }
        for file in files {
            let text = fs::read(&file)
                .map_err(|e| format!("Could not read a licence of {}: {e}.", package.title))?;
            let text = String::from_utf8_lossy(&text);
            apache |= text.contains("Apache License") && text.contains("Version 2.0");
            add(&text, package.title.clone());
        }
    }
    if !apache {
        return Err("No package has the text of the Apache License 2.0.".into());
    }
    let mut all = format!("{HEAD}{list}");
    for (text, users) in texts {
        let line = "=".repeat(80);
        all += &format!("\n\n{line}\n{}\n{line}\n\n{text}\n", users.join("\n"));
    }
    // Windows' own editor is what opens it.
    Ok(all.replace('\n', "\r\n"))
}

fn license_files(package: &Crate) -> Outcome<Vec<PathBuf>> {
    let what = |e| format!("Could not look for the licence of {}: {e}.", package.title);
    let mut files = Vec::new();
    for entry in fs::read_dir(&package.folder).map_err(what)? {
        let path = entry.map_err(what)?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = name.to_ascii_uppercase();
        let starts = [
            "LICENSE",
            "LICENCE",
            "COPYING",
            "COPYRIGHT",
            "NOTICE",
            "UNLICENSE",
        ];
        if path.is_file() && starts.iter().any(|start| name.starts_with(start)) {
            files.push(path);
        }
    }
    files.sort();
    if package.name == FONTS {
        files.extend(FONT_TEXTS.map(|name| package.folder.join("fonts").join(name)));
    }
    Ok(files)
}
