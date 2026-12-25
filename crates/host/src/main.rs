//! The host program, which is also its own menu and installer. Windows only.

#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    win::main()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "The {} host runs only on Windows.",
        wr_connect_update::PRODUCT
    );
    std::process::ExitCode::FAILURE
}
