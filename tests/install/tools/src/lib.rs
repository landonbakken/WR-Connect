//! How a stand-in host knows what to do: the last bytes of its own `.exe`. So one build gives a
//! program for every kind of fault, each with its own hash.

pub mod roles;

/// Length of the note at the end of the file.
const NOTE_BYTES: usize = 64;
const MARK: &str = "WR-CONNECT-TEST:";

/// The bytes to add to the end of a stand-in.
pub fn note(behaviour: &str) -> Vec<u8> {
    let text = format!("{MARK}{behaviour:<width$}", width = NOTE_BYTES - MARK.len());
    assert_eq!(text.len(), NOTE_BYTES, "the behaviour is too long");
    text.into_bytes()
}

/// The behaviour noted at the end of a program.
pub fn read_note(program: &[u8]) -> Option<&str> {
    let note = program.get(program.len().checked_sub(NOTE_BYTES)?..)?;
    Some(std::str::from_utf8(note).ok()?.strip_prefix(MARK)?.trim())
}
