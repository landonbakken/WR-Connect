//! Adds or repairs the host's firewall rule with the host's own code.
//!
//! ```text
//! firewall-rule <program> <port> [lan]
//! ```
//! Says `changed` or `unchanged`, then any warning. Only install.ps1 runs it, behind guard.ps1,
//! and it refuses by itself anywhere but on GitHub's runners.

use std::path::Path;
use wr_connect_host::firewall::{Rule, ensure};

fn main() -> Result<(), String> {
    if std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted") {
        return Err("Refused: this is not a disposable GitHub-hosted runner.".into());
    }
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (program, port, lan) = match words[..] {
        [program, port] => (program, port, false),
        [program, port, "lan"] => (program, port, true),
        _ => return Err("unknown words".into()),
    };
    let port = port.parse().map_err(|e| format!("{port}: {e}"))?;
    let done = ensure(&Rule::wanted(Path::new(program), port, lan))?;
    println!("{}", if done.changed { "changed" } else { "unchanged" });
    if let Some(warning) = done.warning {
        println!("{warning}");
    }
    Ok(())
}
