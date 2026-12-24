//! The commands the owner types.

use super::run::{self, Checked};
use super::service::Service;
use super::store::{self, Run};
use super::{Explain, Outcome, local_time, security, session, unix_time};
use crate::limits::{self, InstallState};
use crate::report::{overall, verdict};
use crate::results::State;
use crate::screen::ScreenKind;
use std::path::Path;
use std::time::Duration;
use windows::Win32::System::Services::{
    SERVICE_ALL_ACCESS, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
};

fn need_administrator() -> Outcome<()> {
    if security::is_elevated()? {
        return Ok(());
    }
    Err(
        "This needs administrator rights. Right-click Start, choose \"Terminal (Admin)\", \
         and run the same command there."
            .into(),
    )
}

pub fn install() -> Outcome<()> {
    need_administrator()?;
    if Service::exists()? {
        return Err("It is already installed. Run \"uninstall\" first to start over.".into());
    }
    let result = install_steps();
    if result.is_err() {
        // Leave nothing half installed.
        if let Err(why) = remove() {
            eprintln!("Cleaning up also failed: {why}");
        }
    }
    let run = result?;
    println!("Installed and running. It is now testing the normal desktop.");
    println!("Do not touch the mouse or keyboard for 40 seconds.\n");
    println!("Next: follow the steps in README.md for the UAC, lock and login screens.");
    println!("It switches itself off after {} hours.", limits::MAX_HOURS);
    println!("Results: {}", run.folder.display());
    Ok(())
}

fn install_steps() -> Outcome<Run> {
    let exe = store::installed_exe()?;
    let own = std::env::current_exe().explain("finding this program")?;
    let folder = store::program_folder()?;
    std::fs::create_dir_all(&folder).explain(&format!("creating {}", folder.display()))?;
    std::fs::copy(&own, &exe).explain(&format!("copying the program to {}", exe.display()))?;

    let data = store::data_folder()?;
    security::create_private_folder(&data)?;
    let run_folder = format!("run-{}", local_time().replace(' ', "-").replace(':', ""));
    let folder = data.join(&run_folder);
    std::fs::create_dir(&folder).explain(&format!("creating {}", folder.display()))?;
    store::save_state(&InstallState {
        installed_at: unix_time(),
        starts: 0,
        run_folder,
    })?;
    let run = Run::current()?;
    run.log("install", "installed");
    Service::create(&exe)?.start()?;
    Ok(run)
}

pub fn status() -> Outcome<()> {
    need_administrator()?;
    if Service::exists()? {
        let service = Service::open(SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG)?;
        let running = service.state()? == SERVICE_RUNNING;
        let word = if running { "running" } else { "NOT running" };
        println!("Installed, and {word}.");
        if service.is_disabled()? {
            println!("It has switched itself off for good. Run \"uninstall\" to remove it.");
        } else if let Ok(state) = store::load_state() {
            let left = limits::remaining(&state, unix_time());
            println!("Switches itself off after {left}.");
        }
    } else {
        println!("Not installed.");
    }
    let Ok(run) = Run::current() else {
        println!("There are no results yet.");
        return Ok(());
    };
    let results = run.load_results()?;
    println!("\n{}", overall(&results));
    for kind in ScreenKind::REQUIRED.into_iter().chain(ScreenKind::EXTRA) {
        let best = results.best(kind);
        if best.is_some() || ScreenKind::REQUIRED.contains(&kind) {
            println!("  {}: {}", kind.title(), verdict(best));
        }
    }
    Ok(())
}

pub fn report() -> Outcome<()> {
    need_administrator()?;
    let run = Run::current().map_err(|why| format!("There are no results to show: {why}"))?;
    println!("{}", run.write_report(&run.load_results()?)?);
    Ok(())
}

pub fn uninstall() -> Outcome<()> {
    need_administrator()?;
    let exe = store::installed_exe()?;
    let own = std::env::current_exe().explain("finding this program")?;
    if own
        .to_string_lossy()
        .eq_ignore_ascii_case(&exe.to_string_lossy())
    {
        return Err(
            "Run \"uninstall\" from the copy you brought over, not from the installed \
                    one, because a running program cannot delete itself."
                .into(),
        );
    }
    remove()?;
    println!("Removed: the service, the installed copy and its processes.");
    let data = store::data_folder()?;
    if data.exists() {
        println!("Your results are kept in {}", data.display());
        println!("They can show private things. Delete that folder when you no longer need it.");
    }
    Ok(())
}

/// Removes whatever is there, and carries on past a failure so one problem leaves the least
/// behind.
fn remove() -> Outcome<()> {
    let mut problems = Vec::new();
    if Service::exists()? {
        let service = Service::open(SERVICE_ALL_ACCESS)?;
        problems.extend(service.stop().err());
        problems.extend(service.delete().err());
    }
    let exe = store::installed_exe()?;
    problems.extend(session::stop_copies_of(&exe).err());
    let folder = store::program_folder()?;
    if exe.exists() {
        // Windows can hold the file for a moment after its last process ends.
        let mut deleted = std::fs::remove_file(&exe);
        for _ in 0..20 {
            if deleted.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
            deleted = std::fs::remove_file(&exe);
        }
        problems.extend(
            deleted
                .explain(&format!("deleting {}", exe.display()))
                .err(),
        );
    }
    if folder.exists() {
        // Only works when empty, so nothing unexpected is ever deleted.
        let deleted = std::fs::remove_dir(&folder);
        problems.extend(
            deleted
                .explain(&format!("deleting {}", folder.display()))
                .err(),
        );
    }
    // Windows keeps a deleted service while another window, such as Services, has it open.
    let mut gone = !Service::exists()?;
    for _ in 0..20 {
        if gone {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
        gone = !Service::exists()?;
    }
    if !gone {
        problems.push(
            "Windows has not finished removing the service. Close the Services window and Task \
             Manager, or restart the PC"
                .into(),
        );
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

/// Capture and both encoders on the normal desktop. No input, no service, no extra rights.
pub fn self_test(folder: &Path) -> Outcome<()> {
    std::fs::create_dir_all(folder).explain(&format!("creating {}", folder.display()))?;
    let still_here = || true;
    let log = |text: &str| println!("  {text}");
    let show = |what: &str, (state, detail): Checked| {
        let good = state == State::Pass;
        println!("{} {what}: {detail}", if good { "PASS" } else { "FAIL" });
        good
    };
    println!("Testing the normal desktop for about 30 seconds. No input is sent.");
    let visible = show(
        "Screen capture",
        run::capture(&folder.join("selftest.png"), &still_here, &log),
    );
    let hardware = show(
        "Hardware encoding",
        run::encode(
            true,
            true,
            &folder.join("selftest-hardware.mp4"),
            visible,
            &still_here,
            &log,
        ),
    );
    let software = show(
        "Software encoding",
        run::encode(
            false,
            true,
            &folder.join("selftest-software.mp4"),
            visible,
            &still_here,
            &log,
        ),
    );
    println!("Files, which show your screen: {}", folder.display());
    if visible && hardware && software {
        Ok(())
    } else {
        Err("At least one check failed. See the FAIL lines above.".into())
    }
}
