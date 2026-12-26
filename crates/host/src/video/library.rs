//! Windows libraries that are loaded when first used. Some Windows editions lack them, and an
//! ordinary import would then keep the whole host from starting.

use super::Explain;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{HSTRING, PCSTR};
use wr_connect_update::Outcome;

/// Finds a function in a library of Windows itself. The library stays loaded.
///
/// # Safety
/// `F` must be the type of a function pointer that matches the function called `name`.
pub unsafe fn function<F: Copy>(library: &str, name: PCSTR) -> Outcome<F> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    // SAFETY: only System32 is searched. The caller vouches for the type.
    unsafe {
        let module = LoadLibraryExW(&HSTRING::from(library), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .explain(&format!("Loading {library}, a part of Windows,"))?;
        let found = GetProcAddress(module, name)
            .ok_or_else(|| format!("{library} in this Windows is too old for this program."))?;
        Ok(std::mem::transmute_copy(&found))
    }
}
