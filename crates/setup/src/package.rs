//! The client's files packed as one, which the setup program carries.
//!
//! It is the SHA-256 of the rest as 64 hex digits, then the files, one after the other and compressed
//! by Windows (LZMS). Each file is the length of its name (1 byte), its name, its size (4 bytes,
//! little-endian) and its contents.

use windows::Win32::Storage::Compression::{
    COMPRESS_ALGORITHM_LZMS, COMPRESSOR_HANDLE, CloseCompressor, CloseDecompressor, Compress,
    CreateCompressor, CreateDecompressor, DECOMPRESSOR_HANDLE, Decompress,
};
use wr_connect_update::Outcome;
use wr_connect_update::layout::{CLIENT_FILE, CONTENTS_FILE, STARTER_FILE};
use wr_connect_update::manifest::sha256;

/// Much more than all files together.
const MAX_BYTES: usize = 1024 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub struct File {
    /// A plain name, see [`is_plain`].
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Whether a name is safe to use for a file: 1 to 100 of `A-Z a-z 0-9 . _ -`, with a letter or digit
/// at both ends. So it is never a path, and never what Windows would read as another name.
pub fn is_plain(name: &str) -> bool {
    let ends = |b: Option<&u8>| b.is_some_and(u8::is_ascii_alphanumeric);
    let bytes = name.as_bytes();
    bytes.len() <= 100
        && ends(bytes.first())
        && ends(bytes.last())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
}

/// Refuses a set of files that cannot be installed.
fn check(files: &[File]) -> Outcome<()> {
    for (number, file) in files.iter().enumerate() {
        let twice = files[..number]
            .iter()
            .any(|other| other.name.eq_ignore_ascii_case(&file.name));
        if !is_plain(&file.name) || file.name == CONTENTS_FILE || twice {
            return Err(format!("The client's file {:?} is not allowed.", file.name));
        }
    }
    for name in [CLIENT_FILE, STARTER_FILE] {
        if !files.iter().any(|file| file.name == name) {
            return Err(format!("The client's files are without {name}."));
        }
    }
    Ok(())
}

pub fn pack(files: &[File]) -> Outcome<Vec<u8>> {
    check(files)?;
    let mut raw = Vec::new();
    for file in files {
        let size = u32::try_from(file.bytes.len()).map_err(|_| "A file is too large.")?;
        raw.push(file.name.len() as u8);
        raw.extend(file.name.as_bytes());
        raw.extend(size.to_le_bytes());
        raw.extend(&file.bytes);
    }
    let packed = compress(&raw)?;
    Ok([hash(&packed)?.as_bytes(), &packed].concat())
}

pub fn unpack(package: &[u8]) -> Outcome<Vec<File>> {
    let damaged = || "This program is damaged. Download it again.".to_string();
    let (expected, packed) = package.split_at_checked(64).ok_or_else(damaged)?;
    if hash(packed)?.as_bytes() != expected {
        return Err(damaged());
    }
    let raw = decompress(packed)?;
    let mut rest = &raw[..];
    let mut take = |count: usize| {
        let (taken, after) = rest.split_at_checked(count)?;
        rest = after;
        Some(taken)
    };
    let mut files = Vec::new();
    while let Some(length) = take(1) {
        let mut file = || {
            let name = String::from_utf8(take(length[0].into())?.into()).ok()?;
            let size = u32::from_le_bytes(take(4)?.try_into().ok()?);
            let bytes = take(size as usize)?.to_vec();
            Some(File { name, bytes })
        };
        files.push(file().ok_or_else(damaged)?);
    }
    check(&files)?;
    Ok(files)
}

fn hash(bytes: &[u8]) -> Outcome<String> {
    sha256(bytes).map_err(|e| format!("Could not hash: {e}."))
}

fn compress(raw: &[u8]) -> Outcome<Vec<u8>> {
    let what = |e| format!("Windows could not compress the client: {e}");
    // It grows a little if it cannot be compressed.
    let mut packed = vec![0; raw.len() + raw.len() / 16 + 64 * 1024];
    let mut size = 0;
    let mut handle = COMPRESSOR_HANDLE::default();
    // SAFETY: both buffers have the sizes given, and the handle is closed.
    unsafe {
        CreateCompressor(COMPRESS_ALGORITHM_LZMS, None, &mut handle).map_err(what)?;
        let done = Compress(
            handle,
            Some(raw.as_ptr().cast()),
            raw.len(),
            Some(packed.as_mut_ptr().cast()),
            packed.len(),
            &mut size,
        );
        let _ = CloseCompressor(handle);
        done.map_err(what)?;
    }
    packed.truncate(size);
    Ok(packed)
}

fn decompress(packed: &[u8]) -> Outcome<Vec<u8>> {
    let what = |e| format!("Windows could not unpack the client: {e}");
    let mut raw = Vec::new();
    let mut size = 0;
    let mut handle = DECOMPRESSOR_HANDLE::default();
    // SAFETY: both buffers have the sizes given, and the handle is closed.
    unsafe {
        CreateDecompressor(COMPRESS_ALGORITHM_LZMS, None, &mut handle).map_err(what)?;
        let input = Some(packed.as_ptr().cast());
        // Without room for the result it fails, and only says how large that is.
        let _ = Decompress(handle, input, packed.len(), None, 0, Some(&mut size));
        let done = if size > MAX_BYTES {
            Ok(())
        } else {
            raw.resize(size, 0);
            let output = Some(raw.as_mut_ptr().cast());
            Decompress(handle, input, packed.len(), output, size, Some(&mut size))
        };
        let _ = CloseDecompressor(handle);
        done.map_err(what)?;
    }
    raw.truncate(size);
    Ok(raw)
}
