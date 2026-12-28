//! Checks on the built `.exe` files, made by reading them.

use wr_connect_update::Outcome;

/// Local names that must not be inside a released program.
pub struct Private<'a> {
    /// Full paths, such as the user's folder and the repo.
    pub folders: &'a [&'a str],
    pub user_name: &'a str,
}

/// Value of `DependentLoadFlags`: load DLLs from System32 only. Each program's build.rs sets it.
pub const SYSTEM32_ONLY: u16 = 0x800;
/// The same, but also from the program's own folder: the client has its libraries there.
pub const SYSTEM32_AND_OWN_FOLDER: u16 = 0xa00;

/// Checks one program: no local paths or user name, no C runtime DLL, and DLLs only from where
/// `load_flags` says. The reason completes the sentence "The program ...".
pub fn check_program(program: &[u8], private: &Private, load_flags: u16) -> Outcome<()> {
    find_private(program, private)?;
    for dll in imports(program)? {
        let lower = dll.to_ascii_lowercase();
        let runtime = ["vcruntime", "msvcp", "msvcr", "ucrtbase", "api-ms-win-crt"];
        if runtime.iter().any(|name| lower.starts_with(name)) {
            return Err(format!(
                "needs {dll}, which a PC without developer tools may not have"
            ));
        }
    }
    if Pe::read(program).and_then(|pe| pe.dependent_load_flags()) != Some(load_flags) {
        return Err("does not have DEPENDENTLOADFLAG set, so a planted DLL could be loaded".into());
    }
    Ok(())
}

/// Checks the guest program. Go cannot set DEPENDENTLOADFLAG, so its rule is stricter: Windows loads
/// nothing for it but kernel32.dll, which is in every process and never comes from another folder. Go
/// itself loads the others by name, only from System32.
pub fn check_go_program(program: &[u8], private: &Private) -> Outcome<()> {
    find_private(program, private)?;
    let pe = Pe::read(program).ok_or(NOT_A_PROGRAM)?;
    let needed = pe.dlls(IMPORTS).ok_or(DAMAGED)?;
    if !matches!(&needed[..], [dll] if dll.eq_ignore_ascii_case("kernel32.dll")) {
        return Err(format!("needs {needed:?}, not only kernel32.dll"));
    }
    if pe.table(DELAYED_IMPORTS.0) != Some(0) {
        return Err("has a list of DLLs to load later, which Go does not make".into());
    }
    Ok(())
}

const NOT_A_PROGRAM: &str = "is not a 64-bit Windows program";
const DAMAGED: &str = "has a damaged list of DLLs";

/// Names of the DLLs that a program or DLL needs, at start or on first use.
pub fn imports(program: &[u8]) -> Outcome<Vec<String>> {
    let pe = Pe::read(program).ok_or(NOT_A_PROGRAM)?;
    let mut names = pe.dlls(IMPORTS).ok_or(DAMAGED)?;
    names.extend(pe.dlls(DELAYED_IMPORTS).ok_or(DAMAGED)?);
    Ok(names)
}

/// Looks for the names as plain and as UTF-16 text, ignoring the case of ASCII letters.
pub fn find_private(program: &[u8], private: &Private) -> Outcome<()> {
    let program = program.to_ascii_lowercase();
    for folder in private.folders {
        let folder = folder.to_lowercase();
        for form in [folder.replace('/', "\\"), folder.replace('\\', "/")] {
            if contains(&program, form.as_bytes()) || contains(&program, &utf16(&form)) {
                return Err(format!("contains the local path {form}"));
            }
        }
    }
    let name = private.user_name.to_lowercase();
    // Too short a name would be found by chance.
    if name.len() < 3 {
        return Ok(());
    }
    // Only as a whole word, so that a user name is allowed inside a longer repo name.
    let word = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
    let plain = program.windows(name.len()).enumerate().any(|(at, part)| {
        part == name.as_bytes()
            && !word(at.checked_sub(1).and_then(|i| program.get(i)))
            && !word(program.get(at + name.len()))
    });
    let paths = ["users\\", "users/", "home/"].iter().any(|parent| {
        let path = format!("{parent}{name}");
        contains(&program, path.as_bytes()) || contains(&program, &utf16(&path))
    });
    if plain || paths {
        return Err(format!("contains the user name \"{name}\""));
    }
    Ok(())
}

pub fn contains(whole: &[u8], part: &[u8]) -> bool {
    find(whole, part).is_some()
}

/// The same program with zeros in place of `part`, or `None` if it is not in it. Nothing moves, so the
/// rest can still be read as a program.
pub fn blank(whole: &[u8], part: &[u8]) -> Option<Vec<u8>> {
    let at = find(whole, part)?;
    let mut blanked = whole.to_vec();
    blanked[at..at + part.len()].fill(0);
    Some(blanked)
}

/// Where `part` starts.
fn find(whole: &[u8], part: &[u8]) -> Option<usize> {
    match part.first() {
        None => Some(0),
        Some(first) => whole
            .windows(part.len())
            .position(|window| window[0] == *first && window == part),
    }
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// A header's table of DLLs: its number, the size of each entry, and where that has the name's address.
type DllTable = (u32, usize, usize);
const IMPORTS: DllTable = (1, 20, 12);
const DELAYED_IMPORTS: DllTable = (13, 32, 4);

/// The few parts of a 64-bit Windows program that are checked.
struct Pe<'a> {
    bytes: &'a [u8],
    /// Where the optional header starts.
    header: usize,
    /// Virtual address, size and file offset of each section.
    sections: Vec<(u32, u32, u32)>,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

impl<'a> Pe<'a> {
    fn read(bytes: &'a [u8]) -> Option<Self> {
        let start = u32_at(bytes, 0x3c)? as usize;
        if !bytes.starts_with(b"MZ") || bytes.get(start..start + 4)? != b"PE\0\0" {
            return None;
        }
        let count = usize::from(u16_at(bytes, start + 6)?);
        let header = start + 24;
        // 0x20b marks a 64-bit program.
        if u16_at(bytes, header)? != 0x20b {
            return None;
        }
        let first = header + usize::from(u16_at(bytes, start + 20)?);
        let sections = (0..count)
            .map(|i| {
                let at = first + i * 40;
                Some((
                    u32_at(bytes, at + 12)?,
                    u32_at(bytes, at + 16)?,
                    u32_at(bytes, at + 20)?,
                ))
            })
            .collect::<Option<_>>()?;
        Some(Self {
            bytes,
            header,
            sections,
        })
    }

    /// File offset of a virtual address.
    fn offset(&self, address: u32) -> Option<usize> {
        self.sections.iter().find_map(|&(from, size, file)| {
            let into = address.checked_sub(from).filter(|into| *into < size)?;
            Some(file as usize + into as usize)
        })
    }

    /// Address of one of the header's tables. 0 means there is none.
    fn table(&self, number: u32) -> Option<u32> {
        if number >= u32_at(self.bytes, self.header + 108)? {
            return Some(0);
        }
        u32_at(self.bytes, self.header + 112 + number as usize * 8)
    }

    /// Names of the DLLs in a table.
    fn dlls(&self, (table, size, name_at): DllTable) -> Option<Vec<String>> {
        let mut names = Vec::new();
        let address = self.table(table)?;
        if address == 0 {
            return Some(names);
        }
        let mut at = self.offset(address)?;
        loop {
            let name = u32_at(self.bytes, at + name_at)?;
            if name == 0 {
                return Some(names);
            }
            let text = self.bytes.get(self.offset(name)?..)?;
            let end = text.iter().position(|byte| *byte == 0)?;
            names.push(String::from_utf8_lossy(&text[..end]).into_owned());
            at += size;
        }
    }

    fn dependent_load_flags(&self) -> Option<u16> {
        let address = self.table(10).filter(|address| *address != 0)?;
        let at = self.offset(address)?;
        // The structure starts with its own size, and the flags are at byte 78.
        if u32_at(self.bytes, at)? < 80 {
            return None;
        }
        u16_at(self.bytes, at + 78)
    }
}
