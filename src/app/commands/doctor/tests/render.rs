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
fn section_outcome_is_the_worst_check() {
    let s = section(
        "S",
        vec![check(Outcome::Ok, "a"), check(Outcome::Warn, "b")],
    );
    assert_eq!(s.outcome(), Outcome::Warn);
    let s = section(
        "S",
        vec![check(Outcome::Skip, "a"), check(Outcome::Fail, "b")],
    );
    assert_eq!(s.outcome(), Outcome::Fail);
    // Skips alone stay skipped.
    let s = section("S", vec![check(Outcome::Skip, "a")]);
    assert_eq!(s.outcome(), Outcome::Skip);
    assert_eq!(section("S", vec![]).outcome(), Outcome::Skip);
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

#[test]
fn json_row_shape() {
    let mut c = check(Outcome::Fail, "News").status("rate_limited");
    c.latency_ms = Some(12);
    let value = serde_json::to_value(&c).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "category": "test",
            "name": "News",
            "result": "fail",
            "status": "rate_limited",
            "message": "News message",
            "latency_ms": 12,
        })
    );
}

#[test]
fn failed_check_carries_error_type_and_hint() {
    use aurelia::core::error::{ErrorKind, TypedError};
    let err = anyhow::Error::new(TypedError::new(ErrorKind::AuthRequired, "not logged in"));
    let c = Check::failed("steam_login", "CM logon", &err);
    assert_eq!(c.result, Outcome::Fail);
    assert_eq!(c.status.as_deref(), Some("auth_required"));
    assert_eq!(c.hint.as_deref(), ErrorKind::AuthRequired.hint());
}

#[test]
fn proxy_passwords_are_masked() {
    assert_eq!(
        mask_proxy_url("http://user:secret@proxy:8080"),
        "http://user:***@proxy:8080/"
    );
    assert_eq!(mask_proxy_url("socks5://proxy:1080"), "socks5://proxy:1080");
    // Parses with scheme `user`.
    assert_eq!(mask_proxy_url("user:secret@proxy:8080"), "***@proxy:8080");
}
