//! The service that updates, starts and rolls back the host. Windows only.

// Used once the service is written. Remove these lines then.
#[cfg(windows)]
use windows as _;
#[cfg(test)]
use {minisign as _, serde_json as _};

#[cfg(windows)]
fn main() {
    println!("{}", wr_connect_update::title("keeper"));
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "The {} keeper runs only on Windows.",
        wr_connect_update::PRODUCT
    );
    std::process::ExitCode::FAILURE
}
