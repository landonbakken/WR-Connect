//! The program is only made for Windows yet.

use std::io::{self, Empty};
use std::path::Path;

use super::Why;

pub struct Program;

impl Program {
    pub fn start(_program: &Path, _folder: &Path) -> Result<(Self, Empty), Why> {
        Err(Why::Missing)
    }

    pub fn say(&mut self, _line: &[u8]) -> io::Result<()> {
        Ok(())
    }
}
