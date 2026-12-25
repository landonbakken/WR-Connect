//! The M0 screen proof, which only runs when the owner asks here. Its own program does the
//! work; this puts it where only administrators can change it and passes on the command.

use super::machine::{self, PROOF_NAME, PROOF_SERVICE};
use super::{agreed, service, system};
use std::process::{Command, Stdio};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_ProgramData, FOLDERID_ProgramFiles};
use wr_connect_host::{embedded, files, proof_steps, security};
use wr_connect_update::Outcome;
use wr_connect_update::layout::Layout;
use wr_connect_update::source::{UPDATE_REPO, UPDATE_SITE};

const FOLDER: &str = "proof";
const FILE: &str = "wr-connect-proof.exe";

/// Runs one of the proof's own commands in this window. Returns what it printed if `capture`,
/// which it then does not show.
fn proof_command(word: &str, capture: bool) -> Outcome<String> {
    let layout = machine::layout()?;
    let result = launch(&layout, word, capture);
    // The proof installs its own copy elsewhere, so this one is never needed afterwards.
    let folder = &layout.program_folder;
    if let Err(why) = files::remove_tree(&folder.join(FOLDER))
        // Empty only if WR-Connect itself is not installed.
        .and_then(|()| files::remove_if_empty(folder))
    {
        eprintln!("Cleaning up did not finish: {why}");
    }
    result
}

fn launch(layout: &Layout, word: &str, capture: bool) -> Outcome<String> {
    let program = embedded::proof_exe()?;
    security::enable_owner_privileges();
    machine::create(&layout.program_folder)?;
    security::secure_tree(&layout.program_folder, security::PROGRAM_FOLDER)?;
    let folder = layout.program_folder.join(FOLDER);
    machine::create(&folder)?;
    let exe = folder.join(FILE);
    files::write_flushed(&exe, program)?;
    let mut command = Command::new(&exe);
    command.arg(word).stderr(Stdio::inherit());
    if !capture {
        command.stdout(Stdio::inherit());
    }
    let output = command
        .output()
        .map_err(|e| format!("Could not start the screen proof: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!("The screen proof's \"{word}\" did not succeed."))
    }
}

/// Whether the proof's service or its installed copy is there.
fn is_installed() -> Outcome<bool> {
    Ok(service::exists(PROOF_SERVICE)?
        || system::known_folder(&FOLDERID_ProgramFiles)?
            .join(PROOF_NAME)
            .exists())
}

fn has_results() -> Outcome<bool> {
    Ok(system::known_folder(&FOLDERID_ProgramData)?
        .join(PROOF_NAME)
        .exists())
}

fn print_steps(status: &str) {
    println!(
        "Without touching the mouse or keyboard while you wait:\n{}
Full steps and help: proof/README.md at {UPDATE_SITE}/{UPDATE_REPO}
Skip its copy and terminal steps. This menu does them.\n",
        proof_steps::remaining(status)
    );
}

pub fn run() -> Outcome<()> {
    if service::exists(PROOF_SERVICE)? {
        println!("The screen proof is already installed. To start over, remove it first.\n");
        return show_progress();
    }
    println!("This takes about 15 minutes, sitting at this PC, not remotely.");
    println!("It saves pictures of your screen on this PC, so first close anything private.");
    println!("Turn the monitor on, and close other remote desktop programs.\n");
    println!("These are the steps, once it has started.");
    print_steps("");
    println!("TAKE A PHOTO OF THESE STEPS NOW. Signing out in step 5 closes this window.");
    println!("\"Show proof report\" in the menu also shows the steps that are left.\n");
    if !agreed("Have you taken the photo, and shall the screen proof start now?") {
        return Err("The screen proof was not started.".into());
    }
    proof_command("install", false)?;
    println!("\nThe screen proof has started. Do the steps in your photo now, from step 1.");
    Ok(())
}

/// Shows the proof's status, and the steps that are left while it is installed.
fn show_progress() -> Outcome<()> {
    let status = proof_command("status", true)?;
    println!("{status}");
    if service::exists(PROOF_SERVICE)? {
        println!("Steps left. Take a photo of them if one of them is to sign out.");
        print_steps(&status);
    }
    Ok(())
}

pub fn report() -> Outcome<()> {
    if !is_installed()? && !has_results()? {
        return Err("The screen proof is not installed, and there are no results.".into());
    }
    let reported = proof_command("report", false);
    println!();
    show_progress()?;
    reported?;
    if agreed("Copy report.txt and log.txt (no pictures) to your desktop?") {
        let data = system::known_folder(&FOLDERID_ProgramData)?.join(PROOF_NAME);
        let desktop = system::known_folder(&FOLDERID_Desktop)?;
        let to = files::copy_reports(&data, &desktop)?;
        println!("Copied to {}", to.display());
    }
    Ok(())
}

pub fn remove() -> Outcome<()> {
    if is_installed()? {
        return proof_command("uninstall", false).map(|_| ());
    }
    println!("The screen proof is not installed.");
    if has_results()? {
        let data = system::known_folder(&FOLDERID_ProgramData)?.join(PROOF_NAME);
        println!("Its results are still in {}", data.display());
        println!("They can show private things. Delete that folder when you no longer need it.");
    }
    Ok(())
}
