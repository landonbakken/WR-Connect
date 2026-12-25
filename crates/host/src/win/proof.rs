//! The M0 screen proof, which only runs when the owner asks here. Its own program does the
//! work; this puts it where only administrators can change it and passes on the command.

use super::machine::{self, PROOF_NAME};
use super::{agreed, system};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_ProgramData};
use wr_connect_host::{embedded, files, security};
use wr_connect_update::Outcome;
use wr_connect_update::source::{UPDATE_REPO, UPDATE_SITE};

const FOLDER: &str = "proof";
const FILE: &str = "wr-connect-proof.exe";

/// Runs one of the proof's own commands in this window.
fn proof_command(word: &str) -> Outcome<()> {
    let program = embedded::proof_exe()?;
    let layout = machine::layout()?;
    security::enable_owner_privileges();
    machine::create(&layout.program_folder)?;
    security::secure_tree(&layout.program_folder, security::PROGRAM_FOLDER)?;
    let folder = layout.program_folder.join(FOLDER);
    machine::create(&folder)?;
    let exe = folder.join(FILE);
    if !files::holds(&exe, program) {
        files::write_flushed(&exe, program)?;
    }
    let status = std::process::Command::new(&exe)
        .arg(word)
        .status()
        .map_err(|e| format!("Could not start the screen proof: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("The screen proof's \"{word}\" did not succeed."))
    }
}

pub fn run() -> Outcome<()> {
    println!("This takes about 15 minutes, sitting at this PC, not remotely.");
    println!("It saves pictures of your screen on this PC, so first close anything private.");
    println!("Turn the monitor on, and close other remote desktop programs.\n");
    if !agreed("Start the screen proof now?") {
        return Err("The screen proof was not started.".into());
    }
    if let Err(why) = proof_command("install") {
        // Most often it is installed already, which its status shows.
        let _ = proof_command("status");
        return Err(why);
    }
    println!(
        "
Now do these, without touching the mouse or keyboard while you wait:
  1. Wait 40 seconds.
  2. UAC: open Command Prompt with \"Run as administrator\". Wait 60 seconds, choose No.
  3. Lock: press Win+L, then Space once. Wait 60 seconds, then sign in.
  4. Open this program again and choose \"Show proof report\" to check those two.
  5. Restart: save your work, SIGN OUT, then choose Restart on the login screen.
  6. On the login screen press Space once. Wait 2 minutes, then sign in.
  7. Open this program again: \"Show proof report\", then \"Remove the proof\".

Full steps and help: proof/README.md at {UPDATE_SITE}/{UPDATE_REPO}
Skip its copy and terminal steps. This menu does them."
    );
    Ok(())
}

pub fn report() -> Outcome<()> {
    proof_command("status")?;
    println!();
    proof_command("report")?;
    if agreed("\nCopy report.txt and log.txt (no pictures) to your desktop?") {
        let data = system::known_folder(&FOLDERID_ProgramData)?.join(PROOF_NAME);
        let desktop = system::known_folder(&FOLDERID_Desktop)?;
        let to = files::copy_reports(&data, &desktop)?;
        println!("Copied to {}", to.display());
    }
    Ok(())
}

pub fn remove() -> Outcome<()> {
    proof_command("uninstall")?;
    files::remove_tree(&machine::layout()?.program_folder.join(FOLDER))
}
