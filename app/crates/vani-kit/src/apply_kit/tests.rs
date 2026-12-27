//! ApplyKitTests.

use super::*;
use crate::jobs::tests::new_job;

fn job(url: Option<&str>, apply: Option<&str>) -> Job {
    let mut j = new_job("k", "Acme", "Engineer");
    j.url = url.map(str::to_owned);
    j.apply_url = apply.map(str::to_owned);
    j
}

fn described(description: &str) -> Job {
    let mut j = job(None, None);
    j.description = Some(description.to_owned());
    j
}

#[test]
fn the_readiness_line() {
    for (total, review, want) in [
        (27, 3, "27 saved answers · 3 to review"),
        (1, 0, "1 saved answer"),
        (0, 0, "No saved answers yet"),
        // Nonsense is clamped.
        (-4, 2, "No saved answers yet"),
        (2, 9, "2 saved answers · 2 to review"),
        (2, -1, "2 saved answers"),
    ] {
        assert_eq!(readiness_line(total, review), want);
        assert_eq!(ApplyKitAnswerCounts::new(total, review).line(), want);
    }
}

#[test]
fn an_apply_link_only_when_distinct() {
    let posting = Some("https://a.example/j/1");
    assert_eq!(distinct_apply_link(&job(None, None)), None);
    for same in [
        "https://a.example/j/1",
        "HTTPS://A.example/j/1/#apply",
        "https://a.example/j/1#a/b?c",
    ] {
        assert_eq!(
            distinct_apply_link(&job(posting, Some(same))),
            None,
            "{same}"
        );
    }
    for other in [
        "https://a.example/j/1/apply",
        "https://a.example/J/1",
        "https://a.example/j/1?apply=1",
    ] {
        assert_eq!(
            distinct_apply_link(&job(posting, Some(other))).as_deref(),
            Some(other)
        );
    }
    // No posting link: the apply link is the only one, so it is offered.
    assert!(distinct_apply_link(&job(None, Some("https://a.example/apply"))).is_some());
    for refused in ["javascript:alert(1)", "file:///etc/passwd", "", "https://"] {
        assert_eq!(distinct_apply_link(&job(posting, Some(refused))), None);
        assert_eq!(distinct_apply_link(&job(None, Some(refused))), None);
    }
    assert_eq!(
        comparable("HTTP://User@Host.example?q=A/"),
        "http://User@host.example?q=A/"
    );
}

/// A list row may carry no description; the detail pane loads it separately and passes it in.
#[test]
fn the_draft_prefill() {
    let p = draft_prefill(&described("Build things"), None);
    assert_eq!(
        (p.company.as_str(), p.title.as_str(), p.posting.as_str()),
        ("Acme", "Engineer", "Build things")
    );
    assert_eq!(draft_prefill(&job(None, None), None).posting, "");
    for row in [job(None, None), described("Row text")] {
        assert_eq!(
            draft_prefill(&row, Some("Loaded text")).posting,
            "Loaded text"
        );
    }
    let huge = "é".repeat(MAX_POSTING_CHARS * 3);
    let cut = "é".repeat(MAX_POSTING_CHARS);
    assert_eq!(draft_prefill(&described(&huge), None).posting, cut);
    assert_eq!(draft_prefill(&job(None, None), Some(&huge)).posting, cut);
}

#[test]
fn the_draft_step() {
    let draft = |answers| {
        steps(
            &job(None, None),
            &answers,
            &ApplyKitResumePresence::default(),
        )[0]
        .state
        .clone()
    };
    let ready = |total, review| Reading::Ready(ApplyKitAnswerCounts::new(total, review));
    assert_eq!(draft(Reading::Pending), ApplyKitStepState::Todo);
    assert_eq!(draft(ready(0, 0)), ApplyKitStepState::Todo);
    assert_eq!(draft(ready(5, 2)), ApplyKitStepState::Todo);
    assert_eq!(draft(ready(5, 0)), ApplyKitStepState::Done);
    assert_eq!(
        draft(Reading::Failed("locked".to_owned())),
        ApplyKitStepState::Unavailable("locked".to_owned()),
        "an unreadable bank is not \"no answers\""
    );
}

#[test]
fn the_steps_order_the_resume_and_the_mark() {
    let states = |mark, resume| {
        let mut j = job(None, None);
        j.set_mark(mark);
        let steps = steps(&j, &Reading::Pending, &resume);
        assert_eq!(
            steps.iter().map(ApplyKitStep::id).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        (steps[1].state.clone(), steps[3].state.clone())
    };
    use ApplyKitResumePresence as Resume;
    use ApplyKitStepState::{Done, Manual, Todo, Unavailable};
    assert_eq!(states(None, Resume::Unknown), (Manual, Todo));
    assert_eq!(states(None, Resume::None), (Manual, Todo));
    assert_eq!(
        states(
            Some(JobMark::Saved),
            Resume::Saved("Resume_Acme.pdf".to_owned())
        ),
        (Done, Todo)
    );
    assert_eq!(
        states(
            Some(JobMark::Applied),
            Resume::Unavailable("locked".to_owned())
        ),
        (Unavailable("locked".to_owned()), Done),
        "a store failure is not \"no resume\", and does not change the other steps"
    );
}

#[test]
fn the_resume_words() {
    assert!(RESUME_NOTE.contains("browser popup") && RESUME_NOTE.contains("View"));
    let detail = |bytes, at| resume_detail("Resume_Acme.pdf", bytes, at);
    assert_eq!(
        detail(1200, "2026-10-23T01:02:03Z"),
        "Resume_Acme.pdf · 1 KB · 2026-10-23"
    );
    assert_eq!(detail(0, "not-a-date"), "Resume_Acme.pdf · 1 KB");
    assert_eq!(detail(-9, "2026-10"), "Resume_Acme.pdf · 1 KB");
    assert_eq!(detail(1_536_000, ""), "Resume_Acme.pdf · 1500 KB");
}
