use super::super::*;

fn check(result: Outcome, name: &str) -> Check {
    Check::new("test", name, result, format!("{name} message"))
}

fn section(title: &'static str, checks: Vec<Check>) -> Section {
    Section {
        title,
        summary: None,
        checks,
    }
}

#[test]
fn summary_shows_only_issues() {
    let mut ok = section("Good", vec![check(Outcome::Ok, "fine")]);
    ok.summary = Some("all set".to_string());
    let bad = section(
        "Bad",
        vec![
            check(Outcome::Ok, "fine"),
            check(Outcome::Fail, "broken")
                .status("HTTP 503")
                .hint("Try later."),
        ],
    );
    let text = render_text(&[ok, bad], false);
    assert_eq!(
        text,
        "Doctor summary (to see all details, run aurelia doctor -v):\n\
         [✓] Good (all set)\n\
         [✗] Bad\n    \
         ✗ broken: broken message (HTTP 503)\n      \
         Try later.\n\
         \n\
         ! Doctor found issues in 1 category.\n"
    );
}

#[test]
fn verbose_shows_every_check() {
    let s = section(
        "Mixed",
        vec![check(Outcome::Ok, "fine"), check(Outcome::Skip, "later")],
    );
    let text = render_text(&[s], true);
    assert!(!text.contains("Doctor summary"), "{text}");
    assert!(text.contains("[✓] Mixed\n"), "{text}");
    assert!(text.contains("    • fine: fine message\n"), "{text}");
    assert!(
        text.contains("    • later: skipped, later message\n"),
        "{text}"
    );
    assert!(text.ends_with("\n• No issues found!\n"), "{text}");
}

#[test]
fn issues_count_sections_not_checks() {
    let warn = section(
        "A",
        vec![check(Outcome::Warn, "x"), check(Outcome::Warn, "y")],
    );
    let fail = section("B", vec![check(Outcome::Fail, "z")]);
    let text = render_text(&[warn, fail], false);
    assert!(
        text.ends_with("! Doctor found issues in 2 categories.\n"),
        "{text}"
    );
}
