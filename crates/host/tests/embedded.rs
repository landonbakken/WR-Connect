use wr_connect_host::embedded::{keeper_exe, proof_exe};

/// Holds for a development build and for one with the programs inside.
#[test]
fn each_program_is_whole_or_plainly_missing() {
    for program in [keeper_exe(), proof_exe()] {
        match program {
            Ok(bytes) => assert!(bytes.starts_with(b"MZ")),
            Err(why) => assert!(why.contains("development build"), "{why}"),
        }
    }
}
