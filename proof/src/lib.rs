//! M0 proof: does capture, encoding and input work on the UAC, lock and login screens?
//! Everything outside `win` is plain logic that can be tested without hardware.

pub mod cli;
pub mod frame;
pub mod limits;
pub mod report;
pub mod results;
pub mod screen;
pub mod supervise;
#[cfg(windows)]
pub mod win;

/// The one place the product name lives.
pub const PRODUCT: &str = "WR-Connect";

/// Folder name in Program Files and ProgramData, and the display name of the service.
pub fn proof_name() -> String {
    format!("{PRODUCT} Proof")
}

/// Internal service name (no spaces).
pub fn service_name() -> String {
    format!("{PRODUCT}-Proof")
}
