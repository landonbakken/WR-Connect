//! Everything that talks to Windows, apart from the clock in the log and one rename.

pub mod child;
pub mod fetch;
pub mod folders;
pub mod http;
pub mod service;
pub mod world;

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use windows::Win32::Foundation::HANDLE;

/// The handle in the form that Windows functions take. Valid only while `owner` lives.
fn raw(owner: &impl AsRawHandle) -> HANDLE {
    HANDLE(owner.as_raw_handle())
}

/// Takes ownership of a handle that Windows has just made for this program.
///
/// # Safety
/// Nothing else may close it.
unsafe fn own(handle: HANDLE) -> OwnedHandle {
    use std::os::windows::io::FromRawHandle;
    // SAFETY: promised by the caller.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}
