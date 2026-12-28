//! `doctor`: flutter-style health checks.

use crate::app::commands::common::*;
use crate::app::daemon;
use aurelia::doctor::{Check, Outcome, Section};

use anyhow::{Result, anyhow};

/// `aurelia doctor`.
pub(crate) async fn cmd_doctor(json: bool, verbose: bool) -> Result<()> {
    let how = if daemon::in_daemon() {
        "shared daemon session"
    } else {
        "fresh logon"
    };
    let mut sections = aurelia::doctor::run(authed_client(), how).await;
    // Daemon goes before the Wine checks.
    let at = sections.len().saturating_sub(2);
    sections.insert(at, daemon_state().await);

    if json {
        let checks: Vec<&Check> = sections.iter().flat_map(|s| &s.checks).collect();
        print_json(&checks);
    } else {
        cli_print!("{}", render_text(&sections, verbose));
    }

    if sections.iter().any(|s| s.outcome() == Outcome::Fail) {
        // Already printed; exit 1 only.
        return Err(
            aurelia::core::error::Reported(anyhow!("doctor found failing network checks")).into(),
        );
    }
    Ok(())
}

/// Section mark, `flutter doctor` style.
fn section_mark(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Ok => "[✓]",
        Outcome::Warn => "[!]",
        Outcome::Fail => "[✗]",
        Outcome::Skip => "[-]",
    }
}

/// Detail-line mark.
fn check_mark(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Ok | Outcome::Skip => "•",
        Outcome::Warn => "!",
        Outcome::Fail => "✗",
    }
}

/// The text report.
pub(crate) fn render_text(sections: &[Section], verbose: bool) -> String {
    let mut out = String::new();
    if !verbose {
        out.push_str("Doctor summary (to see all details, run aurelia doctor -v):\n");
    }
    for section in sections {
        let outcome = section.outcome();
        out.push_str(section_mark(outcome));
        out.push(' ');
        out.push_str(section.title);
        if let Some(summary) = &section.summary {
            out.push_str(&format!(" ({summary})"));
        }
        out.push('\n');
        for check in &section.checks {
            // Summary view: issues only.
            if !verbose && check.result < Outcome::Warn {
                continue;
            }
            out.push_str(&render_check(check));
        }
    }
    out.push('\n');
    let issues = sections
        .iter()
        .filter(|s| s.outcome() >= Outcome::Warn)
        .count();
    match issues {
        0 => out.push_str("• No issues found!\n"),
        1 => out.push_str("! Doctor found issues in 1 category.\n"),
        n => out.push_str(&format!("! Doctor found issues in {n} categories.\n")),
    }
    out
}

/// One indented detail line, plus hint.
fn render_check(check: &Check) -> String {
    let mut line = format!("    {} {}: ", check_mark(check.result), check.name);
    if check.result == Outcome::Skip {
        line.push_str("skipped, ");
    }
    line.push_str(&check.message);
    let mut extra = Vec::new();
    if let Some(status) = &check.status {
        extra.push(status.clone());
    }
    if let Some(ms) = check.latency_ms {
        extra.push(format!("{ms} ms"));
    }
    if !extra.is_empty() {
        line.push_str(&format!(" ({})", extra.join(", ")));
    }
    line.push('\n');
    if let Some(hint) = &check.hint {
        line.push_str(&format!("      {hint}\n"));
    }
    line
}

/// Daemon reachability and version.
async fn daemon_state() -> Section {
    const CAT: &str = "daemon";
    let mut section = Section::new("Session daemon");
    let version = aurelia::core::version::NUMBER;
    if daemon::in_daemon() {
        section.summary = Some(format!("v{version}"));
        section.push(Check::new(
            CAT,
            "Daemon",
            Outcome::Ok,
            format!(
                "running v{version}, pid {}; this check ran in it",
                std::process::id()
            ),
        ));
        return section;
    }
    let disabled = ["AURELIA_NO_DAEMON", "AURELIA_NO_SPAWN"]
        .into_iter()
        .find(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()));
    let (summary, check) = match daemon::client::probe().await {
        daemon::client::DaemonProbe::Current { pid } => (
            format!("v{version}"),
            Check::new(
                CAT,
                "Daemon",
                Outcome::Ok,
                format!("running v{version}, pid {pid}"),
            ),
        ),
        daemon::client::DaemonProbe::Stale { pid, version: old } => (
            format!("v{old}"),
            Check::new(
                CAT,
                "Daemon",
                Outcome::Warn,
                format!(
                    "running v{old}{} but this binary is v{version}",
                    pid.map_or(String::new(), |p| format!(", pid {p},"))
                ),
            )
            .hint("The next forwarded command replaces it."),
        ),
        daemon::client::DaemonProbe::Unreachable => match disabled {
            Some(name) => (
                "standalone".to_string(),
                Check::new(
                    CAT,
                    "Daemon",
                    Outcome::Ok,
                    format!("not running; {name} is set, commands run standalone"),
                ),
            ),
            None => (
                "unavailable".to_string(),
                Check::new(
                    CAT,
                    "Daemon",
                    Outcome::Warn,
                    "could not be reached or started; commands run standalone".to_string(),
                )
                .hint("Start it with `aurelia daemon`, or see `aurelia daemon list`."),
            ),
        },
    };
    section.summary = Some(summary);
    section.push(check);
    section
}

#[cfg(test)]
mod tests;
