//! JobsGapsTests.

use serde_json::json;

use super::*;
use crate::jobs::tests::{
    FakeVani, client_on, event, missing_vani, real_vani, run_vani, state_with,
};

/// The shape cmd/vani/jobsgaps.go writes: the report flat beside the view.
const GAPS_REPLY: &str = r#"{"view":"new","query":"infra","roles":12,"with_missing":4,"target_known":true,"total_gaps":3,
"gaps":[
{"term":"Kubernetes","cat":"infra","roles":3,"missing":2,"weight":151.5,"missing_weight":98.2,"companies":2,
"examples":[{"key":"gh:acme:1","company":"Acme","title":"Platform Engineer"},{"key":"gh:beta:7","company":"Beta","title":"SRE"}]},
{"term":"CUDA","cat":"lang","roles":1,"missing":1,"weight":40.0,"missing_weight":40.0,"companies":1,
"examples":[{"key":"gh:acme:9","company":"Acme","title":"Kernel Engineer"}]},
{"term":"Terraform","cat":"infra","roles":5,"missing":0,"weight":120.3,"missing_weight":0,"companies":4,"examples":[]}],
"insight":{"target":true,"target_terms":9,"half_life_days":14,"vocab":198,"boilerplate":2},
"ledger":"/state/ledger","records":283}"#;

fn read(reply: &str) -> JobsGaps {
    JobsGaps::decode(reply.as_bytes()).unwrap_or_else(|e| panic!("{e}: {reply}"))
}

/// A reply with no gaps listed.
fn empty(roles: i64, with_missing: i64, target_known: bool) -> JobsGaps {
    read(&format!(
        r#"{{"view":"new","roles":{roles},"with_missing":{with_missing},"target_known":{target_known},"total_gaps":0,"gaps":[],"insight":{{"target":{target_known}}}}}"#
    ))
}

// MARK: decoding

#[test]
fn decodes_a_real_reply() {
    let g = read(GAPS_REPLY);
    assert_eq!(
        (g.view.as_str(), g.query.as_deref()),
        ("new", Some("infra"))
    );
    assert_eq!((g.roles, g.with_missing, g.total_gaps), (12, 4, 3));
    assert!(g.target_known);
    let terms: Vec<_> = g.gaps.iter().map(|gap| gap.term.as_str()).collect();
    assert_eq!(
        terms,
        ["Kubernetes", "CUDA", "Terraform"],
        "Vani's order is kept"
    );
    let k = &g.gaps[0];
    assert_eq!(
        (k.category.as_str(), k.missing, k.companies),
        ("infra", 2, 2)
    );
    assert_eq!((k.weight, k.missing_weight), (151.5, 98.2));
    let examples: Vec<_> = k.examples.iter().map(JobsGapsExample::id).collect();
    assert_eq!(examples, ["gh:acme:1", "gh:beta:7"]);
    assert_eq!(k.examples[0].company, "Acme");
    assert_eq!(g.insight.as_ref().unwrap().target_terms, Some(9));
    assert_eq!(g.records, Some(283));
    assert_eq!(g.status(), JobsGapsStatus::Listed);
    assert_eq!(
        (g.status_text(), g.target_note(), g.shown_note()),
        (None, None, None)
    );
}

#[test]
fn labels_say_why_each_skill_is_a_gap() {
    let g = read(GAPS_REPLY);
    let basis: Vec<_> = g.gaps.iter().map(JobsGapsGap::basis_label).collect();
    assert_eq!(
        basis,
        [
            "Found missing by DevPrism in 2 of 3 roles",
            "Found missing by DevPrism in 1 role",
            "Not named by your target summary"
        ]
    );
    assert_eq!(g.gaps[0].reach_label(), "3 roles · 2 companies");
    assert_eq!(g.gaps[1].reach_label(), "1 role · 1 company");
    assert!(g.gaps[0].weight_help().contains("98.2"));
    assert!(
        !g.gaps[2].weight_help().contains("DevPrism"),
        "no DevPrism claim for a keyword-only gap"
    );
    assert_eq!(g.summary_line(), "12 roles, 4 with a DevPrism gap analysis");
}

#[test]
fn what_an_empty_list_means_is_said() {
    let g = empty(6, 2, true);
    assert_eq!(
        g.status(),
        JobsGapsStatus::None {
            keywords_judged: true
        }
    );
    assert_eq!(g.status_text(), Some("No gaps found."));
    assert_eq!(g.target_note(), None);

    // No DevPrism gap either: said as such, and keyword gaps are not claimed absent.
    let none = empty(4, 1, false);
    assert_eq!(
        none.status_text(),
        Some("No DevPrism gaps found. Keyword gaps were not judged.")
    );
    assert!(none.target_note().is_some());

    // Roles, no target, no DevPrism analysis: nothing was judged, which is not "no gaps".
    let unjudged = empty(5, 0, false);
    assert_eq!(unjudged.status(), JobsGapsStatus::Unjudged);
    let text = unjudged.status_text().unwrap();
    assert!(text.starts_with("No gaps could be judged"), "{text}");
    assert!(unjudged.target_note().is_some());

    for target in [true, false] {
        let nothing = empty(0, 0, target);
        assert_eq!(nothing.status(), JobsGapsStatus::NoRoles);
        assert_ne!(nothing.status_text(), Some("No gaps found."));
        assert_eq!(
            nothing.target_note(),
            None,
            "no roles were counted, so nothing was counted by DevPrism alone"
        );
    }
}

#[test]
fn a_target_not_read_counts_only_devprism_gaps_and_says_so() {
    let warn = "no target summary was read, so keywords are not marked";
    let g = read(&format!(
        r#"{{"view":"new","roles":4,"with_missing":2,"target_known":false,"total_gaps":1,
        "gaps":[{{"term":"CUDA","cat":"lang","roles":2,"missing":2,"weight":10,"missing_weight":10,"companies":2,"examples":[]}}],
        "insight":{{"target":false,"warning":"{warn}"}},"ledger":"/l","records":4}}"#
    ));
    assert_eq!(g.status(), JobsGapsStatus::Listed);
    assert_eq!(
        g.target_note(),
        Some("Only DevPrism gaps were counted: your target summary was not read.")
    );
    assert_eq!(g.insight.unwrap().warning.as_deref(), Some(warn));
}

#[test]
fn a_cut_list_and_verbatim_text() {
    let mut gap = one_gap();
    gap["term"] = "**C++** [x](http://evil)".into();
    gap["examples"] = json!([{"key": "k", "company": "A & B <i>", "title": "$(whoami)"}]);
    let mut report = one_report();
    report["total_gaps"] = 61.into();
    report["gaps"] = json!([gap]);
    let g = read(&report.to_string());
    assert_eq!(g.shown_note().as_deref(), Some("Showing 1 of 61"));
    assert_eq!(g.gaps[0].term, "**C++** [x](http://evil)");
    let example = &g.gaps[0].examples[0];
    assert_eq!(
        (example.company.as_str(), example.title.as_str()),
        ("A & B <i>", "$(whoami)")
    );
}

// MARK: refusals

fn one_gap() -> Value {
    json!({
        "term": "Go", "cat": "lang", "roles": 2, "missing": 0, "weight": 5, "missing_weight": 0,
        "companies": 1, "examples": [],
    })
}

fn one_report() -> Value {
    json!({
        "view": "new", "roles": 5, "with_missing": 0, "target_known": true, "total_gaps": 1,
        "gaps": [one_gap()], "insight": {"target": true},
    })
}

fn refused(reply: &str, why: &str) -> String {
    let e = JobsGaps::decode(reply.as_bytes())
        .expect_err(why)
        .to_string();
    assert!(e.contains("gaps reply"), "{why}: {e}");
    e
}

#[test]
fn refuses_malformed_replies() {
    for (reply, why) in [
        ("", "empty"),
        ("not json", "not JSON"),
        ("[]", "wrong top-level type"),
        ("{}", "no fields"),
    ] {
        refused(reply, why);
    }
    for (field, value, why) in [
        ("gaps", Some(Value::Null), "null gaps is not an empty list"),
        ("gaps", None, "absent gaps"),
        ("roles", Some("SECRET".into()), "roles as a string"),
        ("target_known", None, "unjudged must not read as judged"),
        (
            "gaps",
            Some(json!([{"term": "Go"}])),
            "a gap missing its counts",
        ),
    ] {
        let mut report = one_report();
        let fields = report.as_object_mut().unwrap();
        fields.remove(field);
        if let Some(value) = value {
            fields.insert(field.to_owned(), value);
        }
        let e = refused(&report.to_string(), why);
        assert!(!e.contains("SECRET"), "the reply's own text is not quoted");
    }
}

#[test]
fn refuses_counts_that_cannot_add_up() {
    for (fields, gap, why) in [
        (
            json!({"roles": 3, "with_missing": 4}),
            json!({}),
            "more roles analysed than considered",
        ),
        (
            json!({"roles": -1, "total_gaps": 0, "gaps": []}),
            json!({}),
            "negative roles",
        ),
        (
            json!({"total_gaps": 0}),
            json!({}),
            "fewer gaps found than listed",
        ),
        (
            json!({"roles": 0}),
            json!({"roles": 1}),
            "gaps without roles",
        ),
        (
            json!({"roles": 2}),
            json!({"roles": 3}),
            "a gap in more roles than exist",
        ),
        (json!({}), json!({"roles": 0}), "a gap in no role"),
        (
            json!({}),
            json!({"missing": 3}),
            "more roles found missing than roles",
        ),
        (
            json!({}),
            json!({"companies": 3}),
            "more companies than roles",
        ),
        (json!({}), json!({"weight": -1}), "negative weight"),
        (
            json!({}),
            json!({"missing_weight": -0.5}),
            "negative missing weight",
        ),
        (json!({}), json!({"term": ""}), "empty term"),
        (
            json!({"total_gaps": 2, "gaps": [one_gap(), one_gap()]}),
            json!({}),
            "a term listed twice",
        ),
        (
            json!({}),
            json!({"examples": vec![json!({"key": "k", "company": "C", "title": "T"}); 11]}),
            "more examples than Vani ever sends",
        ),
    ] {
        let mut report = one_report();
        let edits = gap.as_object().unwrap().clone();
        report["gaps"][0].as_object_mut().unwrap().extend(edits);
        let edits = fields.as_object().unwrap().clone();
        report.as_object_mut().unwrap().extend(edits);
        refused(&report.to_string(), why);
    }
}

#[test]
fn refuses_more_gaps_than_vani_ever_sends() {
    let with = |n: usize| {
        let gap = |i| {
            let mut gap = one_gap();
            gap["term"] = format!("t{i}").into();
            gap
        };
        let mut report = one_report();
        report["total_gaps"] = n.into();
        report["gaps"] = (0..n).map(gap).collect();
        report.to_string()
    };
    refused(&with(JobsGaps::MAX_GAPS + 1), "201 gaps");
    assert_eq!(read(&with(JobsGaps::MAX_GAPS)).gaps.len(), 200);
}

#[test]
fn refuses_an_oversized_reply_before_parsing_it() {
    let padded = |n: usize| format!("{GAPS_REPLY}{}", " ".repeat(n - GAPS_REPLY.len()));
    refused(
        &padded(JobsGaps::MAX_REPLY_BYTES + 1),
        "valid JSON but past the byte ceiling",
    );
    read(&padded(JobsGaps::MAX_REPLY_BYTES));
}

// MARK: client

#[test]
fn gaps_arguments() {
    let mut f = JobFilter::new();
    assert_eq!(
        JobsClient::gaps_arguments(JobView::New, "", &f).join(" "),
        "jobs gaps --json --view new"
    );
    f.sponsorships.insert("none".to_owned());
    assert_eq!(
        JobsClient::gaps_arguments(JobView::All, " go ", &f).join(" "),
        "jobs gaps --json --view all --q go --sponsorship none",
        "the same selection arguments as the list and the stats, and no --n/--sort"
    );
}

#[test]
#[ignore = "needs vani_process"]
fn the_client_runs_vani_and_reports_its_failures() {
    let gaps = |c: JobsClient| c.gaps(JobView::Saved, "infra", &JobFilter::new(), None);
    let run = |reply: &str, status| gaps(FakeVani::replying(reply, status).client());
    let fake = FakeVani::replying(GAPS_REPLY, 0);
    assert_eq!(gaps(fake.client()).unwrap(), read(GAPS_REPLY));
    assert_eq!(
        fake.argv().unwrap().join(" "),
        "jobs gaps --json --view saved --q infra"
    );
    let too_big = " ".repeat(JobsGaps::MAX_REPLY_BYTES + 10);
    for (reply, status, says) in [
        (
            r#"{"error":"jobs gaps: the ledger is locked"}"#,
            1,
            "ledger is locked",
        ),
        ("vani: unknown command", 2, "too old"),
        // Valid JSON the app would refuse for size: the process layer cuts it off first.
        (&format!("{GAPS_REPLY}{too_big}"), 0, "larger than"),
        // Exit 0 with a self-contradicting reply is an error, never a panel.
        (&GAPS_REPLY.replace("\"roles\":12", "\"roles\":0"), 0, ""),
    ] {
        let e = run(reply, status).unwrap_err().to_string();
        assert!(e.contains(says), "{e}");
    }
    assert!(gaps(missing_vani()).is_err());
}

/// A posting with one gap DevPrism found.
fn ledger_line() -> String {
    let extra = json!({
        "posting": {"description": "Serve models with Kubernetes."},
        "annotations": {"triage.role_fit": "strong_fit", "gap.missing": "Kubernetes"},
    });
    event(
        "gh:acme:1",
        "Inference Engineer",
        "digested",
        "2026-10-18T12:00:00.5Z",
        extra,
    )
}

#[test]
fn the_real_vanis_reply_decodes() {
    let Some(vani) = real_vani() else { return };
    let state = state_with(&[ledger_line()]);
    let args = JobsClient::gaps_arguments(JobView::New, "", &JobFilter::new());
    let g = read(&run_vani(&vani, state.path(), &args, None).unwrap());
    assert_eq!((g.roles, g.with_missing, g.records), (1, 1, Some(1)));
    assert_eq!(g.total_gaps, g.gaps.len() as i64);
}

#[test]
#[ignore = "needs vani_process"]
fn against_the_real_vani() {
    let Some(vani) = real_vani() else { return };
    let state = state_with(&[ledger_line()]);
    let g = client_on(&vani, state.path())
        .gaps(JobView::New, "", &JobFilter::new(), None)
        .unwrap();
    assert_eq!((g.roles, g.with_missing, g.records), (1, 1, Some(1)));
    assert_eq!(g.ledger.as_deref(), state.path().join("ledger").to_str());
}
