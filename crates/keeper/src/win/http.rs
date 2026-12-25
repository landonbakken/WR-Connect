//! The download helper: one HTTPS download, written to standard output. It runs in its own
//! process with almost no rights, so a flaw in reading a server's answer gives nothing away.

use crate::update::Download;
use std::io::Write;
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};
use wr_connect_update::Outcome;

// Exit codes. Others are the HTTP status, or the Windows error code if that is 1000 or more.
const DONE: u32 = 0;
const TOO_LARGE: u32 = 1;
const NOBODY_READS: u32 = 2;
const NOT_HTTPS: u32 = 3;
/// A Windows error whose number would be mistaken for another code.
const OTHER: u32 = 4;

/// In milliseconds, for finding, reaching, asking and hearing from the server. The keeper also
/// limits the whole download.
const TIMEOUT: i32 = 30_000;

/// Runs the helper. Returns its exit code.
pub fn helper(what: &Download) -> u32 {
    let Some(url) = what.url() else {
        return OTHER;
    };
    let mut out = std::io::stdout().lock();
    match get(&url, what.max_bytes(), &mut out).and_then(|()| out.flush().or(Err(NOBODY_READS))) {
        Ok(()) => DONE,
        Err(code) => code,
    }
}

/// What a helper's exit code means.
pub fn explain(code: u32) -> Outcome<()> {
    Err(match code {
        DONE => return Ok(()),
        TOO_LARGE => "The download is larger than allowed.".into(),
        NOT_HTTPS => "The download address does not use HTTPS.".into(),
        100..=599 => format!("The update server answered with error {code}."),
        ERROR_WINHTTP_NAME_NOT_RESOLVED
        | ERROR_WINHTTP_CANNOT_CONNECT
        | ERROR_WINHTTP_CONNECTION_ERROR
        | ERROR_WINHTTP_TIMEOUT => {
            format!("The update server could not be reached (error {code}).")
        }
        ERROR_WINHTTP_SECURE_FAILURE => {
            "The update server could not prove who it is. Is the PC's clock right?".into()
        }
        ERROR_WINHTTP_REDIRECT_FAILED => "The update server sent the download elsewhere in a way \
             that is not allowed."
            .into(),
        _ => format!("The download helper failed with code {code:#x}."),
    })
}

struct Internet(*mut core::ffi::c_void);

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: this guard owns the handle, and handles made from it are dropped first.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn opened(handle: *mut core::ffi::c_void) -> Result<Internet, u32> {
    if handle.is_null() {
        Err(code(windows::core::Error::from_thread()))
    } else {
        Ok(Internet(handle))
    }
}

/// The Windows error number inside an error.
fn code(e: windows::core::Error) -> u32 {
    match e.code().0 as u32 & 0xFFFF {
        number if number < 1000 => OTHER,
        number => number,
    }
}

/// Downloads one address with HTTPS and only HTTPS, also after redirects. There is no setting to
/// relax that: a test server needs a certificate that the test PC trusts.
pub fn get(url: &str, max_bytes: u64, out: &mut dyn Write) -> Result<(), u32> {
    let url: Vec<u16> = url.encode_utf16().collect();
    // The largest length asks for a pointer into `url` instead of a copy.
    let mut parts = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        dwHostNameLength: u32::MAX,
        dwUrlPathLength: u32::MAX,
        dwExtraInfoLength: u32::MAX,
        ..Default::default()
    };
    // SAFETY: the address outlives every use of `parts`, and the two texts copied from it have
    // the lengths that Windows filled in.
    let (host, path) = unsafe {
        WinHttpCrackUrl(&url, 0, &mut parts).map_err(code)?;
        let text = |start: *const u16, length: u32| {
            HSTRING::from_wide(std::slice::from_raw_parts(start, length as usize))
        };
        (
            text(parts.lpszHostName.0, parts.dwHostNameLength),
            // The extra part (after a "?") follows the path directly.
            text(
                parts.lpszUrlPath.0,
                parts.dwUrlPathLength + parts.dwExtraInfoLength,
            ),
        )
    };
    if parts.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
        return Err(NOT_HTTPS);
    }

    // SAFETY: every string outlives its call; each handle is owned by a guard, and later ones
    // are dropped before the ones they came from; buffers are passed with their real sizes.
    unsafe {
        let session = opened(WinHttpOpen(
            w!("updater"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, TIMEOUT, TIMEOUT, TIMEOUT, TIMEOUT).map_err(code)?;
        let connection = opened(WinHttpConnect(session.0, &host, parts.nPort, 0))?;
        let request = opened(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &path,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            // Refresh: a proxy must not answer with an old "latest" release.
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
        ))?;
        for (option, value) in [
            (
                WINHTTP_OPTION_REDIRECT_POLICY,
                WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
            ),
            (
                WINHTTP_OPTION_DISABLE_FEATURE,
                WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION,
            ),
        ] {
            let value = value.to_ne_bytes();
            WinHttpSetOption(Some(request.0), option, Some(&value)).map_err(code)?;
        }
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(code)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(code)?;

        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut _),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(code)?;
        if status != HTTP_STATUS_OK {
            return Err(if (100..600).contains(&status) {
                status
            } else {
                OTHER
            });
        }

        let mut buffer = vec![0u8; 64 * 1024];
        let mut left = max_bytes;
        loop {
            let mut count = 0;
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr() as *mut _,
                buffer.len() as u32,
                &mut count,
            )
            .map_err(code)?;
            if count == 0 {
                return Ok(());
            }
            left = left.checked_sub(u64::from(count)).ok_or(TOO_LARGE)?;
            out.write_all(&buffer[..count as usize])
                .or(Err(NOBODY_READS))?;
        }
    }
}
