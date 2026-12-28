//! The licences of what is really in the programs, from the real `cargo metadata`.

use std::path::Path;
use std::process::Command;
use wr_connect_release::notices::{crates, notices};

#[test]
fn the_real_programs_have_their_licences() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked", "--offline"])
        .args(["--filter-platform", "x86_64-pc-windows-msvc"])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let metadata = String::from_utf8(output.stdout).unwrap();
    let found = crates(&metadata, &["wr-connect-client", "wr-connect-host"]).unwrap();
    let text = notices(found, &[("FFmpeg", "text of FFmpeg")]).unwrap();
    for part in [
        "text of FFmpeg",
        "GNU GENERAL PUBLIC LICENSE",
        "UBUNTU FONT LICENCE",
        "Bitstream Vera",
        "SIL OPEN FONT LICENSE",
        "Jean-Marc Valin",
        "\r\n  egui 0.",
        "\r\n    by Emil Ernerfeldt",
    ] {
        assert!(text.contains(part), "{part} is missing");
    }
    // Only for tests and building.
    assert!(!text.contains("\r\n  minisign 0.") && !text.contains("\r\n  cc 1."));
}

#[test]
fn a_package_without_any_licence_stops_the_release() {
    let folder = std::env::temp_dir().join(format!("wr-connect-notices-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let metadata = serde_json::json!({
        "packages": [
            {"id": "a", "name": "wr-connect-host", "source": null},
            {"id": "b", "name": "b", "version": "1.0.0", "source": "x", "license": "MIT",
             "authors": [], "manifest_path": folder.join("Cargo.toml")},
        ],
        "resolve": {"nodes": [
            {"id": "a", "deps": [{"pkg": "b", "dep_kinds": [{"kind": null}]}]},
            {"id": "b", "deps": []},
        ]},
    });
    let found = crates(&metadata.to_string(), &["wr-connect-host"]).unwrap();
    let result = notices(found, &[]);
    std::fs::remove_dir(&folder).unwrap();
    assert!(result.unwrap_err().contains("b 1.0.0 has no licence text"));
}
