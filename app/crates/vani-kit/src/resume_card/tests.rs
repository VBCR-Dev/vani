//! Ports `ResumeCardTests` (ResumeStudioTests.swift).

use super::*;
use crate::resume_studio::ResumeSaved;
use crate::resume_studio::tests::{SAVED, decode};

fn summary(fields: &str) -> ResumeSummary {
    decode(&format!("{{{fields}}}")).unwrap()
}

fn job(extra: &str) -> Job {
    decode(&format!(
        r#"{{"key":"gh:acme:1","company":"Acme","title":"Engineer","status":"scored"{extra}}}"#
    ))
    .unwrap()
}

#[test]
fn no_summary_is_no_resume_and_an_error_is_never() {
    assert_eq!(card(None).kind, ResumeCardKind::None);
    assert_eq!(
        card(Some(&summary(r#""versions":0"#))).kind,
        ResumeCardKind::None
    );
    for error in ["unreadable", "unsupported", "unreadable_reply", "future"] {
        let card = card(Some(&summary(&format!(
            r#""versions":0,"error":"{error}""#
        ))));
        let ResumeCardKind::Unreadable(words) = card.kind else {
            panic!("{error}: {:?}", card.kind)
        };
        assert!(
            words.contains("not the same as having none") || words.contains("newer Vani"),
            "{words}"
        );
        assert_eq!(
            card.r#use,
            ResumeUseAction::None,
            "nothing is offered for a store that cannot be read"
        );
    }
}

#[test]
fn the_current_version_is_summarised_with_honest_states() {
    let soft = card(Some(&summary(
        r#""current":3,"used":2,"versions":3,"pages":2,"fit":"soft","eligibility":"current","source":"tailored""#,
    )));
    assert_eq!(soft.kind, ResumeCardKind::Ready);
    assert_eq!(soft.headline.as_deref(), Some("v3 · 2 pages"));
    assert_eq!(soft.fit.unwrap().level, ResumeCheckLevel::Caution);
    assert_eq!(soft.eligibility.unwrap().short, "Vouched for when built");
    assert_eq!(soft.source_text.as_deref(), Some("tailored"));
    assert_eq!(
        soft.used_line.as_deref(),
        Some("v2 is in use; v3 is the current version.")
    );
    assert_eq!(
        soft.r#use,
        ResumeUseAction::Available { version: 3 },
        "soft fit is usable, with its note"
    );
    let same = card(Some(&summary(
        r#""current":3,"used":3,"versions":3,"pages":2,"fit":"passed","eligibility":"current","source":"edited""#,
    )));
    assert_eq!(same.r#use, ResumeUseAction::InUse { version: 3 });
    assert_eq!(
        same.used_line.as_deref(),
        Some("v3 is in use for this job.")
    );
    let only_used = card(Some(&summary(r#""used":2,"versions":2"#)));
    assert_eq!(
        (only_used.headline, only_used.used_line.as_deref()),
        (None, Some("v2 is in use for this job."))
    );
}

fn blocked(action: ResumeUseAction) -> (String, ResumeOffer) {
    match action {
        ResumeUseAction::Blocked { reason, offer, .. } => (reason, offer),
        other => panic!("not blocked: {other:?}"),
    }
}

#[test]
fn a_version_that_cannot_be_used_offers_the_right_remedy_not_use() {
    let of = |fields: &str| {
        blocked(
            card(Some(&summary(&format!(
                r#""current":3,"versions":3,{fields}"#
            ))))
            .r#use,
        )
    };
    let (why, offer) = of(r#""pages":2,"fit":"passed","eligibility":"stale""#);
    assert_eq!(offer, ResumeOffer::Revalidate, "stale: revalidate, not use");
    assert!(why.contains("no longer vouched for"), "{why}");
    let unknown = of(r#""pages":2,"fit":"passed","eligibility":"unknown""#);
    assert_eq!(
        unknown.1,
        ResumeOffer::Revalidate,
        "an unchecked version is never used; revalidating re-checks it"
    );
    for fit in ["failed", "not_run", "could_not_run"] {
        assert_eq!(
            of(&format!(
                r#""pages":2,"fit":"{fit}","eligibility":"current""#
            ))
            .1,
            ResumeOffer::BuildAgain,
            "{fit}"
        );
    }
    let (why, offer) = of(r#""pages":0,"fit":"passed","eligibility":"current""#);
    assert_eq!(offer, ResumeOffer::BuildAgain);
    assert!(why.contains("no PDF"), "{why}");
    of(r#""pages":2,"eligibility":"current""#); // a missing fit state is not a pass
}

#[test]
fn a_saved_version_is_usable_only_from_the_states_it_was_saved_with() {
    let of = |from: &str, to: &str, in_use| {
        assert!(SAVED.contains(from));
        use_action_for_saved(
            &decode::<ResumeSaved>(&SAVED.replace(from, to))
                .unwrap()
                .version,
            in_use,
        )
    };
    assert_eq!(of("", "", false), ResumeUseAction::Available { version: 3 });
    assert_eq!(of("", "", true), ResumeUseAction::InUse { version: 3 });
    assert_eq!(
        blocked(of(r#""fit":"passed""#, r#""fit":"could_not_run""#, false)).1,
        ResumeOffer::BuildAgain
    );
    assert_eq!(
        blocked(of(
            r#""eligibility":"current""#,
            r#""eligibility":"unknown""#,
            false
        ))
        .1,
        ResumeOffer::Revalidate
    );
    blocked(of(r#""pages":2,"#, "", false)); // an unfitted version has no PDF to use
}

#[test]
fn a_job_whose_detail_has_not_loaded_or_failed_is_unknown_never_no_resume() {
    let row = job("");
    let with = job(r#","resume":{"current":2,"versions":2}"#);
    assert!(with.resume().is_some());
    assert_eq!(
        ResumeKnowledge::of(None, &row, false),
        ResumeKnowledge::Loading,
        "a list row has no summary yet: not 'none'"
    );
    assert_eq!(
        ResumeKnowledge::of(None, &row, true),
        ResumeKnowledge::Failed,
        "a failed show is not 'none' either"
    );
    assert_eq!(ResumeKnowledge::Loading.summary(), None);
    assert_eq!(ResumeKnowledge::Failed.summary(), None);
    assert_eq!(
        ResumeKnowledge::of(Some(&row), &row, false),
        ResumeKnowledge::Known(None),
        "shown, and it has none"
    );
    assert_eq!(
        ResumeKnowledge::of(Some(&with), &row, true),
        ResumeKnowledge::Known(with.resume()),
        "a loaded detail wins over an old failure"
    );
    assert_eq!(
        ResumeKnowledge::of(None, &with, false),
        ResumeKnowledge::Known(with.resume())
    );
}

#[test]
fn the_apply_kit_line_says_what_is_attached() {
    let used = summary(r#""current":3,"used":2,"versions":3"#);
    assert_eq!(
        apply_kit_line(Some(&used), true).unwrap(),
        "Tailored resume v2 is the one attached for this job."
    );
    assert!(
        apply_kit_line(Some(&used), false)
            .unwrap()
            .contains("no saved copy"),
        "a used version with no browser copy is said, not shown as attached"
    );
    let built = summary(r#""current":3,"versions":1"#);
    assert_eq!(
        apply_kit_line(Some(&built), false).unwrap(),
        "A tailored resume (v3) is built but not in use yet."
    );
    assert_eq!(apply_kit_line(None, false), None);
    assert_eq!(
        apply_kit_line(Some(&summary(r#""error":"unreadable""#)), false),
        None
    );
}

#[test]
fn a_jobs_resume_field_decodes_and_an_unreadable_one_is_never_no_resume() {
    assert_eq!(
        job("").resume(),
        None,
        "a job with no resume, or from an older vani"
    );
    assert_eq!(job(r#","resume":null"#).resume(), None);
    let r = job(
        r#","resume":{"current":3,"used":3,"versions":3,"pages":2,"fit":"passed","eligibility":"current","source":"tailored","future":1}"#,
    );
    let want = ResumeSummary {
        current: 3,
        used: 3,
        versions: 3,
        pages: 2,
        fit: Some("passed".into()),
        eligibility: Some("current".into()),
        source: Some("tailored".into()),
        error: None,
    };
    assert_eq!(r.resume(), Some(want));
    assert_eq!(
        job(r#","resume":{"versions":0,"error":"unreadable"}"#)
            .resume()
            .unwrap()
            .error
            .as_deref(),
        Some("unreadable")
    );
    for odd in [r#""garbage""#, "7"] {
        let r = job(&format!(r#","resume":{odd}"#)).resume();
        assert_eq!(
            r,
            Some(ResumeSummary::unreadable_reply()),
            "a value this app cannot read is shown as unreadable, never as no resume"
        );
    }
}
