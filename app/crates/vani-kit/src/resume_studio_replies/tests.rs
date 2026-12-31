//! Ports `ResumeRedraftTests.swift`.

use serde_json::Value;

use super::*;
use crate::resume_studio::tests::{KEY, decode, strings};
use crate::resume_studio::{ResumeDryRun, ResumeEligibility, ResumeStudioClient, ResumeVersion};
use crate::resume_studio_words as words;

const DIFF: &str = r#"{"key":"gh:acme:1",
 "from":{"version":2,"source":"edited","parent":1,"created":"2026-10-25T10:00:00Z"},
 "to":{"version":5,"source":"tailored","parent":3,"instruction":"prefer the tracing work","scope":"GPU Systems","lock":["Summary","Experience"],"created":"2026-10-25T12:00:00.5Z"},
 "same":false,
 "bullets":{"added":[{"id":"p4","section":"GPU Systems","entry":"projB","index":0}],
            "removed":[{"id":"b2","section":"Experience","entry":"job1","index":1}],
            "moved":[{"id":"p1","from":{"section":"Agent Systems","entry":"projA","index":1},"to":{"section":"GPU Systems","entry":"projB","index":2}}]},
 "overrides":[{"entry":"job1","field":"title","from":"","to":"Principal Engineer"}],
 "section_order":{"from":["Summary","Experience","Agent Systems"],"to":["Summary","Agent Systems","Experience"]},
 "keywords":{"added":["tracing"],"removed":["etl"]}}"#;

const COVERAGE: &str = r#"{"key":"gh:acme:1","version":3,"keywords_source":"posting+jd_keywords",
 "hit":[{"term":"Kubernetes","bullets":["b1","b3"],"n":2},{"term":"CUDA","bullets":["b2"],"n":1}],
 "miss":["Rust","Triton"],"uncovered":["Triton"],"unjudged":["a phrase that is far too long to match"],"unresolved":["b9"],
 "terms_total":6,"gap_missing":["Triton"]}"#;

const DRY: &str = r#"{"key":"gh:acme:1","dry_run":true,"model":"claude-opus-5-5","opus_usable":true,"current":3,"from":2,"scope":"GPU Systems","lock":["Summary"],"instruction_runes":24,
 "budget":{"daily_cap_usd":20},"estimate":{"turns":2,"input_tokens":1,"max_output_tokens":2,"max_usd":0.1}}"#;

fn redraft(
    from: i64,
    scope: Option<&str>,
    lock: &[&str],
    instruction: Option<&str>,
) -> ResumeRedraft {
    ResumeRedraft::new(
        from,
        scope.map(str::to_owned),
        strings(lock),
        instruction.map(str::to_owned),
    )
}

/// `json` without the member at `path`.
fn without(json: &str, path: &[&str]) -> String {
    let mut root: Value = serde_json::from_str(json).unwrap();
    let (last, parents) = path.split_last().unwrap();
    let parent = parents.iter().fold(&mut root, |v, k| &mut v[*k]);
    assert!(
        parent.as_object_mut().unwrap().remove(*last).is_some(),
        "{path:?}"
    );
    root.to_string()
}

// MARK: Eligibility, versions, dry run

#[test]
fn eligibility_names_a_figure_that_no_longer_verifies() {
    let e: ResumeEligibility =
        decode(r#"{"state":"stale","unverified":["b7","b8"],"reworded":["b1"],"why":"rkb no longer double-verifies a figure in b7, b8"}"#).unwrap();
    assert_eq!(e.unverified, ["b7", "b8"]);
    assert_eq!(
        e.summary().unwrap(),
        "1 reworded, 2 with a figure no longer verified"
    );
    assert_eq!(
        e.stale_ids(),
        ["b1", "b7", "b8"],
        "an unverified bullet is stale like any other"
    );
    assert!(
        decode::<ResumeEligibility>(r#"{"state":"current"}"#)
            .unwrap()
            .unverified
            .is_empty()
    );
    let detail = words::eligibility_detail(Some(&e)).unwrap();
    assert!(
        detail.contains("rkb no longer double-verifies a figure in b7, b8"),
        "{detail}"
    );
    assert!(detail.contains("reworded in the bank: b1"), "{detail}");
    let state = |s: &str, why: Option<&str>| ResumeEligibility {
        state: s.into(),
        why: why.map(str::to_owned),
        ..Default::default()
    };
    assert_eq!(
        words::eligibility_detail(Some(&state("current", None))),
        None,
        "a vouched-for version has nothing to explain"
    );
    assert_eq!(
        words::eligibility_detail(Some(&state(
            "unknown",
            Some("the figures could not be re-checked: x")
        )))
        .as_deref(),
        Some("the figures could not be re-checked: x."),
        "a check that could not run says why"
    );
    let many = ResumeEligibility {
        state: "stale".into(),
        gone: (1..=8).map(|n| format!("b{n}")).collect(),
        ..Default::default()
    };
    assert_eq!(
        words::eligibility_detail(Some(&many)).unwrap(),
        "gone from the bank: b1, b2, b3, b4, b5, b6 and 2 more."
    );
}

#[test]
fn a_version_carries_its_instruction_scope_and_locks_or_none() {
    let v = |extra: &str| -> ResumeVersion {
        let checks = crate::resume_studio::tests::CHECKS;
        decode(&format!(
            r#"{{"schema":2,"key":"k","version":4,"parent":3,"source":"tailored","checks":{checks},"created":"2026-10-25T12:00:00Z"{extra}}}"#
        ))
        .unwrap()
    };
    let a =
        v(r#","instruction":"prefer the tracing work","scope":"GPU Systems","lock":["Summary"]"#);
    assert_eq!(a.instruction.as_deref(), Some("prefer the tracing work"));
    assert_eq!(a.scope.as_deref(), Some("GPU Systems"));
    assert_eq!(a.lock, ["Summary"]);
    for none in [v(""), v(r#","instruction":"","scope":"","lock":null"#)] {
        assert_eq!(none.instruction, None);
        assert_eq!(
            none.scope, None,
            "an empty name is none, never a scope called \"\""
        );
        assert!(none.lock.is_empty());
    }
}

#[test]
fn the_dry_run_echoes_the_redraft_and_never_the_instruction_text() {
    let d: ResumeDryRun = decode(DRY).unwrap();
    assert_eq!(
        (d.from, d.scope.as_deref(), d.instruction_runes),
        (Some(2), Some("GPU Systems"), Some(24))
    );
    assert_eq!(d.lock, ["Summary"]);
    let plain: ResumeDryRun = decode(r#"{"opus_usable":false,"no_model":"x"}"#).unwrap();
    assert_eq!(
        (plain.from, plain.scope, plain.instruction_runes),
        (None, None, None)
    );
    assert!(plain.lock.is_empty());
}

// MARK: diff

#[test]
fn a_diff_reads_every_section_of_gos_reply_and_round_trips() {
    let d: ResumeDiff = decode(DIFF).unwrap();
    assert_eq!(d.from.version, 2);
    assert_eq!(d.to.instruction.as_deref(), Some("prefer the tracing work"));
    assert_eq!(d.to.scope.as_deref(), Some("GPU Systems"));
    assert_eq!(d.to.lock, ["Summary", "Experience"]);
    assert!(d.to.created.is_some(), "fractional seconds read");
    let place = |section: &str, entry: &str, index| ResumeDiffPlace {
        section: section.into(),
        entry: Some(entry.into()),
        index,
    };
    assert_eq!(
        d.bullets.added,
        [ResumeDiffBulletAt {
            id: "p4".into(),
            section: "GPU Systems".into(),
            entry: Some("projB".into()),
            index: 0
        }]
    );
    assert_eq!(d.bullets.moved[0].to, place("GPU Systems", "projB", 2));
    let title = ResumeDiffOverride {
        entry: "job1".into(),
        field: "title".into(),
        from: "".into(),
        to: "Principal Engineer".into(),
    };
    assert_eq!(d.overrides, [title]);
    assert_eq!(
        d.section_order.as_ref().unwrap().to,
        ["Summary", "Agent Systems", "Experience"]
    );
    assert_eq!(
        d.keywords,
        ResumeDiffKeywords {
            added: strings(&["tracing"]),
            removed: strings(&["etl"])
        }
    );
    assert!(!d.same && !d.lists_are_empty());
    assert_eq!(
        decode::<ResumeDiff>(&serde_json::to_string(&d).unwrap()).unwrap(),
        d
    );
}

#[test]
fn a_diff_missing_a_list_or_its_verdict_is_not_read_as_nothing_differs() {
    for field in [
        "same",
        "bullets",
        "overrides",
        "keywords",
        "from",
        "to",
        "key",
    ] {
        assert!(
            decode::<ResumeDiff>(&without(DIFF, &[field])).is_err(),
            "without {field}"
        );
    }
    for list in ["added", "removed", "moved"] {
        assert!(
            decode::<ResumeDiff>(&without(DIFF, &["bullets", list])).is_err(),
            "bullets without {list}"
        );
    }
    // A section order the reply leaves out is "the order did not change": it is optional on the wire.
    assert_eq!(
        decode::<ResumeDiff>(&without(DIFF, &["section_order"]))
            .unwrap()
            .section_order,
        None
    );
}

// MARK: current

#[test]
fn current_reads_a_move_and_a_no_op_and_needs_its_verdict() {
    let moved: ResumeCurrentSet =
        decode(r#"{"key":"k","version":2,"previous":3,"changed":true}"#).unwrap();
    assert_eq!((moved.previous, moved.changed), (Some(3), true));
    let same: ResumeCurrentSet = decode(r#"{"key":"k","version":3,"changed":false}"#).unwrap();
    assert_eq!((same.previous, same.changed), (None, false));
    assert!(
        decode::<ResumeCurrentSet>(r#"{"key":"k","version":3}"#).is_err(),
        "without `changed`, a no-op and a move look alike"
    );
    assert!(decode::<ResumeCurrentSet>(r#"{"key":"k","version":0,"changed":true}"#).is_err());
}

// MARK: coverage

#[test]
fn coverage_keeps_miss_uncovered_unjudged_and_unresolved_apart() {
    let c: ResumeCoverage = decode(COVERAGE).unwrap();
    assert_eq!((c.version, c.base), (Some(3), false));
    assert_eq!(
        c.hit.iter().map(|h| h.term.as_str()).collect::<Vec<_>>(),
        ["Kubernetes", "CUDA"]
    );
    assert_eq!(c.hit[0].bullets, ["b1", "b3"]);
    assert_eq!(
        c.judged(),
        4,
        "2 hit and 2 missed; the unjudged phrase is in neither"
    );
    assert_eq!(
        c.swappable(),
        ["Rust"],
        "a swap can fix a miss the bank can cover"
    );
    assert_eq!(c.uncovered, ["Triton"]);
    assert_eq!(c.unjudged.len(), 1);
    assert_eq!(c.unresolved, ["b9"]);
    assert!(!c.terms_truncated);
    let base: ResumeCoverage =
        decode(&COVERAGE.replace(r#""version":3"#, r#""base":true"#)).unwrap();
    assert_eq!((base.version, base.base), (None, true));
}

#[test]
fn coverage_needs_every_list_and_names_what_it_measured() {
    for field in [
        "hit",
        "miss",
        "uncovered",
        "unjudged",
        "unresolved",
        "terms_total",
        "keywords_source",
        "key",
        "version",
    ] {
        assert!(
            decode::<ResumeCoverage>(&without(COVERAGE, &[field])).is_err(),
            "without {field}: a missing list must never read as nothing missed"
        );
    }
    assert!(
        decode::<ResumeCoverage>(&COVERAGE.replace(r#""terms_total":6"#, r#""terms_total":-1"#))
            .is_err()
    );
    let c: ResumeCoverage = decode(COVERAGE).unwrap();
    assert_eq!(
        decode::<ResumeCoverage>(&serde_json::to_string(&c).unwrap()).unwrap(),
        c,
        "round trip"
    );
}

// MARK: gaps

#[test]
fn a_hand_off_needs_its_verdict_and_its_terms() {
    assert!(
        decode::<ResumeGaps>(r#"{"key":"k","terms":[]}"#).is_err(),
        "without `written`, nothing says whether it was"
    );
    assert!(
        decode::<ResumeGaps>(r#"{"key":"k","written":false}"#).is_err(),
        "without `terms`"
    );
}

#[test]
fn every_hand_off_outcome_is_worded_as_what_it_is() {
    let say = |json: &str| words::hand_off(&decode(json).unwrap());
    let sent =
        say(r#"{"key":"k","terms":["a","b"],"written":true,"file":"/s/resumes/gaps.jsonl"}"#);
    assert_eq!(
        sent,
        "Sent 2 terms to your career session: written to gaps.jsonl in Vani's resumes folder. It reads them from there."
    );
    let dry = say(r#"{"key":"k","terms":["a"],"written":false,"dry_run":true}"#);
    assert_eq!(
        dry,
        "1 term would be written. Nothing has been written yet."
    );
    let none = say(
        r#"{"key":"k","terms":[],"written":false,"note":"DevPrism named none: nothing to hand over"}"#,
    );
    assert_eq!(
        none,
        "Nothing was written. DevPrism named none: nothing to hand over"
    );
    let same = say(r#"{"key":"k","terms":["a"],"written":false,"unchanged":true}"#);
    assert!(same.contains("Nothing was added"), "{same}");
    assert_eq!(
        say(r#"{"key":"k","terms":[],"written":false,"dry_run":true}"#),
        "Nothing to hand over."
    );
}

// MARK: the client

#[test]
fn what_go_certainly_refuses_is_refused_here() {
    let refuse = |r: &ResumeRedraft| ResumeStudioClient::refuse_redraft(r, KEY).map(|f| f.code);
    let many = |n: usize| (1..=n).map(|n| format!("S{n}")).collect::<Vec<_>>();
    let (long, wide) = ("é".repeat(501), "x".repeat(121));
    let mut locks = redraft(2, None, &[], None);
    locks.lock = many(17);
    for (name, r, code) in [
        (
            "over 500 characters",
            redraft(2, None, &[], Some(&long)),
            "bad_instruction",
        ),
        (
            "a newline inside",
            redraft(2, None, &[], Some("a\nb")),
            "bad_instruction",
        ),
        (
            "a tab inside",
            redraft(2, None, &[], Some("a\tb")),
            "bad_instruction",
        ),
        (
            "a bidi override",
            redraft(2, None, &[], Some("abc\u{202e}def")),
            "bad_instruction",
        ),
        (
            "a NUL",
            redraft(2, None, &[], Some("a\0b")),
            "bad_instruction",
        ),
        ("an empty lock", redraft(2, None, &[" "], None), "bad_scope"),
        (
            "a 121 character scope",
            redraft(2, Some(&wide), &[], None),
            "bad_scope",
        ),
        (
            "a scope with a newline",
            redraft(2, Some("a\nb"), &[], None),
            "bad_scope",
        ),
        ("17 locks", locks.clone(), "bad_scope"),
        ("version 0", redraft(0, None, &[], None), "bad_request"),
        (
            "version 10000",
            redraft(10_000, None, &[], None),
            "bad_request",
        ),
    ] {
        assert_eq!(refuse(&r).as_deref(), Some(code), "{name}");
    }
    let mut bounds = redraft(2, Some(&wide[..120]), &[], Some(&"é".repeat(500)));
    bounds.lock = many(16);
    assert_eq!(refuse(&bounds), None, "at the bounds, it is sent");
}

#[test]
fn the_flags_are_in_the_equals_form_so_a_value_is_never_a_flag() {
    let r = redraft(
        2,
        Some("GPU Systems"),
        &["Summary", "Experience"],
        Some("  --help -x show v9  "),
    );
    assert_eq!(
        r.arguments(),
        [
            "--from=v2",
            "--scope=GPU Systems",
            "--lock=Summary",
            "--lock=Experience",
            "--instruction=--help -x show v9"
        ],
        "the instruction is trimmed and passed verbatim after =, so a leading dash is a value"
    );
    assert!(r.keeps());
    assert_eq!(
        redraft(4, Some(""), &[], Some("   ")).arguments(),
        ["--from=v4"],
        "whitespace is no instruction"
    );
    assert!(!redraft(4, Some(""), &[], Some("x")).keeps());
}

#[cfg(unix)]
mod with_a_fake_vani {
    use super::*;
    use crate::resume_studio::tests::Fake;

    #[test]
    fn a_redraft_sends_its_flags_and_a_plain_build_none() {
        let f = Fake::new(DRY, 0);
        let c = f.client();
        let sent = |r: Option<&ResumeRedraft>| {
            assert!(c.estimate(KEY, r, None).success().is_some());
            f.argv().unwrap()[5..].to_vec()
        };
        assert_eq!(sent(Some(&redraft(4, None, &[], None))), ["--from=v4", KEY]);
        assert_eq!(sent(None), [KEY], "no redraft, no flags");
        f.reply(r#"{"error":"stopped","code":"bad_scope"}"#, 1);
        let r = redraft(2, Some("GPU Systems"), &["Summary"], Some("-x"));
        assert_eq!(
            c.build(KEY, false, Some(&r), None).failure_code().unwrap(),
            "bad_scope"
        );
        assert_eq!(
            f.argv().unwrap(),
            [
                "jobs",
                "resume",
                "build",
                "--json",
                "--from=v2",
                "--scope=GPU Systems",
                "--lock=Summary",
                "--instruction=-x",
                KEY
            ]
        );
    }

    #[test]
    fn a_scope_or_lock_cannot_be_combined_with_the_base_fallback() {
        let f = Fake::new("{}", 0);
        let c = f.client();
        for r in [
            redraft(2, Some("Summary"), &[], None),
            redraft(2, None, &["Summary"], None),
        ] {
            assert_eq!(
                c.build(KEY, true, Some(&r), None).failure_code().unwrap(),
                "config"
            );
        }
        assert!(f.argv().is_none(), "refused before vani ran");
        let _ = c.build(KEY, true, Some(&redraft(2, None, &[], None)), None);
        assert!(
            f.argv().is_some(),
            "a whole redraft keeps nothing, so the flag is not combined with a kept part"
        );
    }

    #[test]
    fn a_diff_that_contradicts_itself_or_answers_for_other_versions_is_refused() {
        let f = Fake::new(&DIFF.replace(r#""same":false"#, r#""same":true"#), 0);
        let c = f.client();
        assert_eq!(
            c.diff(KEY, 2, 5, None).failure_code().unwrap(),
            "unreadable_reply"
        );
        f.reply(DIFF, 0);
        assert_eq!(
            c.diff(KEY, 1, 5, None).failure_code().unwrap(),
            "unreadable_reply"
        );
        assert_eq!(c.diff(KEY, 2, 5, None).success().unwrap().to.version, 5);
        assert_eq!(
            f.argv().unwrap(),
            ["jobs", "resume", "diff", "--json", KEY, "v2", "v5"]
        );
    }

    #[test]
    fn current_and_coverage_must_answer_for_the_version_asked() {
        let f = Fake::new(r#"{"key":"gh:acme:1","version":4,"changed":true}"#, 0);
        let c = f.client();
        assert_eq!(
            c.make_current(KEY, 2, None).failure_code().unwrap(),
            "unreadable_reply"
        );
        f.reply(
            r#"{"key":"gh:acme:1","version":2,"previous":3,"changed":true}"#,
            0,
        );
        assert_eq!(
            c.make_current(KEY, 2, None).success().unwrap().previous,
            Some(3)
        );
        assert_eq!(
            f.argv().unwrap(),
            ["jobs", "resume", "current", "--json", KEY, "v2"]
        );
        f.reply(COVERAGE, 0);
        assert_eq!(
            c.coverage(KEY, Some(4), None).failure_code().unwrap(),
            "unreadable_reply"
        );
        assert!(c.coverage(KEY, Some(3), None).success().is_some());
        assert_eq!(
            f.argv().unwrap(),
            ["jobs", "resume", "coverage", "--json", KEY, "v3"]
        );
        assert!(c.coverage(KEY, None, None).success().is_some());
        assert_eq!(
            f.argv().unwrap(),
            ["jobs", "resume", "coverage", "--json", KEY],
            "no version asked, none sent"
        );
    }

    #[test]
    fn a_dry_run_never_passes_for_a_write_nor_the_reverse() {
        let f = Fake::new(
            r#"{"key":"gh:acme:1","terms":["Triton","Rust"],"written":false,"file":"/s/gaps.jsonl","dry_run":true}"#,
            0,
        );
        let c = f.client();
        let g = c.gaps(KEY, true, None).success().unwrap();
        assert_eq!(g.terms, ["Triton", "Rust"]);
        assert_eq!(
            f.argv().unwrap(),
            ["jobs", "resume", "gaps", "--json", "--dry-run", KEY]
        );
        assert_eq!(
            c.gaps(KEY, false, None).failure_code().unwrap(),
            "unreadable_reply",
            "a dry run passed for a write"
        );
        assert_eq!(
            f.argv().unwrap(),
            ["jobs", "resume", "gaps", "--json", KEY],
            "the real call has no --dry-run"
        );
        f.reply(
            r#"{"key":"gh:acme:1","terms":["Triton"],"written":true,"file":"/s/gaps.jsonl"}"#,
            0,
        );
        assert_eq!(
            c.gaps(KEY, true, None).failure_code().unwrap(),
            "unreadable_reply",
            "a write passed for a dry run"
        );
        assert!(c.gaps(KEY, false, None).success().unwrap().written);
        f.reply(
            r#"{"key":"gh:acme:1","terms":["x"],"written":true,"dry_run":true}"#,
            0,
        );
        assert_eq!(
            c.gaps(KEY, true, None).failure_code().unwrap(),
            "unreadable_reply",
            "a dry run that says it wrote"
        );
    }

    #[test]
    fn the_new_calls_have_their_own_timeouts_and_never_use_a_model() {
        let c = Fake::new("{}", 0).client();
        // Go's deadlines (docs/RUNTIME.md) plus 15 s: diff 5, current 10, coverage and gaps 45.
        for (call, argv, seconds) in [
            (
                c.diff_call(KEY, 1, 2),
                vec!["diff", "--json", KEY, "v1", "v2"],
                20,
            ),
            (
                c.current_call(KEY, 2),
                vec!["current", "--json", KEY, "v2"],
                25,
            ),
            (
                c.coverage_call(KEY, None),
                vec!["coverage", "--json", KEY],
                60,
            ),
            (
                c.coverage_call(KEY, Some(3)),
                vec!["coverage", "--json", KEY, "v3"],
                60,
            ),
            (
                c.gaps_call(KEY, true),
                vec!["gaps", "--json", "--dry-run", KEY],
                60,
            ),
            (c.gaps_call(KEY, false), vec!["gaps", "--json", KEY], 60),
        ] {
            assert_eq!(
                call.arguments,
                [&["jobs", "resume"], argv.as_slice()].concat()
            );
            assert_eq!(call.timeout.as_secs(), seconds, "{argv:?}");
            assert!(
                !call.uses_model && call.input.is_none(),
                "{argv:?}: nothing here asks a model"
            );
        }
    }
}
