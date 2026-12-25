//! `build.rs` on its own, compiled directly, which is far quicker than building the crate.

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn a_release_without_a_program_is_refused() {
    let folder = std::env::temp_dir().join(format!("wr-host-{}-build", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let script = folder.join(format!("script{}", std::env::consts::EXE_SUFFIX));
    let compiled = Command::new("rustc")
        .args(["--edition", "2024"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs"))
        .arg("-o")
        .arg(&script)
        .status()
        .unwrap();
    assert!(compiled.success());
    let program = folder.join("program.exe");
    fs::write(&program, "MZ pretend").unwrap();

    let run = |release: bool, keeper: Option<&Path>, proof: Option<&Path>| {
        let mut command = Command::new(&script);
        command.env("OUT_DIR", &folder);
        for (name, value) in [
            ("WR_CONNECT_RELEASE", release.then_some(Path::new("1"))),
            ("WR_CONNECT_KEEPER_EXE", keeper),
            ("WR_CONNECT_PROOF_EXE", proof),
        ] {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        let output = command.output().unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    };
    let both = Some(program.as_path());

    assert!(run(false, None, None).0);
    assert!(run(true, both, both).0);
    for (keeper, proof, missing) in [
        (None, both, "WR_CONNECT_KEEPER_EXE is not set"),
        (both, None, "WR_CONNECT_PROOF_EXE is not set"),
    ] {
        let (ok, text) = run(true, keeper, proof);
        assert!(!ok && text.contains(missing), "{text}");
    }
    fs::remove_dir_all(&folder).unwrap();
}
