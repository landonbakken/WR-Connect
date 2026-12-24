//! The plain-English report.

use crate::results::{Attempt, Results, State, Step};
use crate::screen::ScreenKind;

pub fn word(state: State) -> &'static str {
    match state {
        State::Pass => "PASS",
        State::Fail => "FAIL",
        State::Unverified => "NOT VERIFIED",
        State::Interrupted | State::Running => "NOT FINISHED",
        State::NotNeeded => "NOT NEEDED",
    }
}

/// One line that says what the result means for the real program.
pub fn verdict(attempt: Option<&Attempt>) -> String {
    let Some(a) = attempt else {
        return "NOT TESTED YET - this screen has not been seen".into();
    };
    if a.open {
        return "STILL RUNNING - wait, then ask for the report again".into();
    }
    let failed: Vec<&str> = [Step::Mouse, Step::Keyboard, Step::Capture]
        .into_iter()
        .filter(|s| a.state(*s) == Some(State::Fail))
        .map(Step::title)
        .collect();
    let hardware = a.state(Step::HardwareEncode);
    let software = a.state(Step::SoftwareEncode);
    let no_encoder = hardware == Some(State::Fail) && software == Some(State::Fail);
    if !failed.is_empty() || no_encoder {
        let mut what = failed;
        if no_encoder {
            what.push("Encoding");
        }
        return format!("PROBLEM - did not work: {}", what.join(", "));
    }
    if a.interrupted() {
        return "NOT FINISHED - the screen closed too early, please show it again for longer"
            .into();
    }
    match (hardware, software) {
        (Some(State::Pass), _) => "WORKS with hardware encoding",
        (Some(State::Unverified), Some(State::Pass)) => {
            "WORKS with software encoding. Hardware encoding ran, but its video could not be checked"
        }
        (_, Some(State::Pass)) => "WORKS, but only with software encoding",
        _ => "NOT VERIFIED - video was encoded, but could not be checked",
    }
    .into()
}

pub fn overall(results: &Results) -> String {
    let verdicts: Vec<String> = ScreenKind::REQUIRED
        .iter()
        .map(|k| verdict(results.best(*k)))
        .collect();
    let count = |start: &str| verdicts.iter().filter(|v| v.starts_with(start)).count();
    let problems = count("PROBLEM");
    let works = count("WORKS");
    let unverified = count("NOT VERIFIED");
    if problems > 0 {
        format!("{problems} of 3 screens have a problem. See the FAIL lines below.")
    } else if unverified > 0 {
        format!(
            "{unverified} of 3 screens made video that could not be checked. \
             See the NOT VERIFIED lines below."
        )
    } else if works < 3 {
        format!("Not complete: {works} of 3 screens are done. See which ones are missing below.")
    } else if count("WORKS with hardware") == 3 {
        "All 3 screens work with hardware encoding.".into()
    } else {
        "All 3 screens work, but at least one needs software encoding.".into()
    }
}

pub fn render(results: &Results, about: &[String]) -> String {
    let mut out = format!("{} report\n", crate::proof_name());
    for line in about {
        out += &format!("{line}\n");
    }
    out += &format!("\nRESULT: {}\n", overall(results));
    for kind in ScreenKind::REQUIRED {
        section(&mut out, results, kind);
    }
    let extra: Vec<_> = ScreenKind::EXTRA
        .into_iter()
        .filter(|k| results.best(*k).is_some())
        .collect();
    if !extra.is_empty() {
        out += "\n\nExtra screens, for comparison only\n";
        for kind in extra {
            section(&mut out, results, kind);
        }
    }
    out += "\nNotes\n\
        - A still screen gives few new images, so a low number of screen changes is normal.\n\
        - Encoding is always driven at 60 frames a second, repeating the last image if needed.\n\
        - A mostly still screen is easy to encode. This does not prove speed in a fast game.\n";
    out
}

fn section(out: &mut String, results: &Results, kind: ScreenKind) {
    let best = results.best(kind);
    *out += &format!("\n== {} ==\n{}\n", kind.title(), verdict(best));
    let Some(a) = best else {
        return;
    };
    let signed_in = if a.signed_in { "yes" } else { "no" };
    *out += &format!(
        "Windows desktop \"{}\", session {}, signed in: {signed_in}, tested {}\n",
        a.desktop, a.session, a.started
    );
    for step in Step::ORDER {
        let (state, detail) = match a.steps.iter().find(|s| s.step == step) {
            Some(s) => (word(s.state), s.detail.as_str()),
            None => ("NOT TESTED", "the screen closed too early"),
        };
        *out += &format!(
            "{state:<12} {} - {}: {detail}\n",
            kind.title(),
            step.title()
        );
    }
    let tries = results.attempts.iter().filter(|x| x.kind == kind).count();
    if tries > 1 {
        *out += &format!(
            "This is try {} of {tries}, the best one. The others are in results.json.\n",
            a.number
        );
    }
}
