//! The service that updates, starts and rolls back the host. Windows only.

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use std::io::IsTerminal;
    use wr_connect_keeper::update::Download;
    use wr_connect_keeper::win::{http, service};
    use wr_connect_update::layout::KEEPER_SERVICE_ARGUMENT;

    let words: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    if words == [KEEPER_SERVICE_ARGUMENT] && service::run() {
        return std::process::ExitCode::SUCCESS;
    }
    // The release command checks this.
    if words == ["version"] {
        println!("{}", wr_connect_update::title("keeper"));
        return std::process::ExitCode::SUCCESS;
    }
    // Only the keeper starts it this way, with a pipe to write to.
    if let Some(download) = Download::from_words(&words)
        && !std::io::stdout().is_terminal()
    {
        std::process::exit(http::helper(&download) as i32);
    }
    println!(
        "{}\n\nThis program is a Windows service. It keeps the {} host running and up to date.\n\
         Windows starts it by itself, so there is nothing to do here.\n\
         To install, repair or remove it, use the host program instead.",
        wr_connect_update::title("keeper"),
        wr_connect_update::PRODUCT
    );
    std::process::ExitCode::FAILURE
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "The {} keeper runs only on Windows.",
        wr_connect_update::PRODUCT
    );
    std::process::ExitCode::FAILURE
}
