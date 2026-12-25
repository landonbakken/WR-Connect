//! Set `WR_CONNECT_KEEPER_EXE` and `WR_CONNECT_PROOF_EXE` to test with the programs inside.

use wr_connect_host::embedded::{keeper_exe, proof_exe};
use wr_connect_update::Outcome;

/// `source` is what the variable held when this was built, as for the program itself.
fn check(program: Outcome<&[u8]>, source: Option<&str>, name: &str) {
    match source {
        Some(path) => {
            let expected = std::fs::read(path).unwrap();
            assert!(
                program.unwrap() == expected,
                "the {name} inside is not {path}"
            );
        }
        None => {
            let why = program.unwrap_err();
            for part in ["development build", name, "release command"] {
                assert!(why.contains(part), "{why}");
            }
        }
    }
}

#[test]
fn the_keeper_is_exact_or_plainly_missing() {
    check(keeper_exe(), option_env!("WR_CONNECT_KEEPER_EXE"), "keeper");
}

#[test]
fn the_proof_is_exact_or_plainly_missing() {
    check(
        proof_exe(),
        option_env!("WR_CONNECT_PROOF_EXE"),
        "screen test",
    );
}
