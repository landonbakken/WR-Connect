//! Keeps the PC awake and its display on while a client is connected. It changes no setting, and
//! the user can still lock the PC or put it to sleep.

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Power::{
    ES_DISPLAY_REQUIRED, PowerCreateRequest, PowerRequestDisplayRequired,
    PowerRequestSystemRequired, PowerSetRequest, SetThreadExecutionState,
};
use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};
use windows::core::PWSTR;
use wr_connect_update::Outcome;
use wr_connect_winproc::explain;

/// A request that `powercfg /requests` shows. It ends when this is dropped, and Windows ends it if
/// the process ends first.
pub struct Awake(HANDLE);

impl Awake {
    pub fn new() -> Outcome<Self> {
        let mut reason: Vec<u16> = "A WR-Connect client is connected.\0"
            .encode_utf16()
            .collect();
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(reason.as_mut_ptr()),
            },
        };
        let failed = || explain("keeping the PC awake");
        // SAFETY: the context and its text live until the call returns, which copies them.
        let awake = Self(unsafe { PowerCreateRequest(&context) }.map_err(failed())?);
        for kind in [PowerRequestDisplayRequired, PowerRequestSystemRequired] {
            // SAFETY: the handle is the open request.
            unsafe { PowerSetRequest(awake.0, kind) }.map_err(failed())?;
        }
        Ok(awake)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: this owns the handle. Closing it ends the request.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Counts as use of the PC for the display's timer, without any input. Windows does not promise
/// that it turns on a display that is already off.
pub fn wake_display() {
    // SAFETY: a plain value. Without `ES_CONTINUOUS` nothing stays set for the thread.
    unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED) };
}
