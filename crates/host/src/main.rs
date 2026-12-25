//! The host program, which is also its own installer. Windows only.

#[cfg(windows)]
fn main() {
    println!("{}", wr_connect_update::title("host"));
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "The {} host runs only on Windows.",
        wr_connect_update::PRODUCT
    );
    std::process::ExitCode::FAILURE
}
