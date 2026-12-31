//! Ports `AuditTests.swift`: the argument lists, the week's session and the card, and the client against a stand-in
//! `vani` that logs every argument list.

use std::path::PathBuf;

use super::*;
use crate::agent::tests::fake_vani;
use crate::jobs::JobsClientOptions;

struct Fake {
    dir: tempfile::TempDir,
    binary: PathBuf,
}

/// What the stand-in answers with, per command.
#[derive(Default)]
struct Replies<'a> {
    draw: &'a str,
    answer: &'a str,
    answer_status: i32,
    show: &'a str,
}

fn fake(r: Replies) -> Fake {
    let dir = tempfile::tempdir().expect("tempdir");
    let Replies {
        draw,
        answer,
        answer_status,
        show,
    } = r;
    let log = dir.path().join("calls.log");
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in\n\
         \"audit answer\"*) cat <<'EOF'\n{answer}\nEOF\nexit {answer_status} ;;\n\
         \"audit --json\"*) cat <<'EOF'\n{draw}\nEOF\nexit 0 ;;\n\
         \"jobs show\"*) cat <<'EOF'\n{show}\nEOF\nexit 0 ;;\nesac\nexit 2\n",
        log.display()
    );
    let binary = fake_vani(dir.path(), &body);
    Fake { dir, binary }
}

impl Fake {
    fn client(&self) -> AuditClient {
        let options = JobsClientOptions {
            timeout: Duration::from_secs(10),
            ..Default::default()
        };
        AuditClient::new(JobsClient::new(self.binary.clone(), options))
    }

    fn calls(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.dir.path().join("calls.log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }
}

const DRAW: &str = r#"{"seed":"2026-W43","blind":true,"picks":[
{"key":"gh:acme:1","stratum":"decile:10","p_select":0.25},
{"key":"gh:acme:2","stratum":"dropped:title:role_fit","p_select":0.5}],
"strata":[{"stratum":"decile:10","pool":4,"taken":1},{"stratum":"dropped:title:role_fit","pool":2,"taken":1}]}"#;

const SHOW: &str = r#"{"key":"gh:acme:1","company":"Acme Corp","title":"Inference Engineer","location":"Remote","status":"dropped",
"description":"Build inference servers.","triage":{"role_fit":"mismatch_domain"},
"row":{"v":1,"key":"gh:acme:1","title":"Inference Engineer (row)","company":"Acme (row)","location":"Berlin","status":"dropped",
"status_label":"Dropped","relevance":10,"priority":5,"fit":"mismatch_domain","fit_label":"Different field","similar":0}}"#;

const ALREADY: &str = r#"{"error":"audit answer: gh:acme:1 is already answered"}"#;

fn pick(key: &str, stratum: &str, p_select: f64) -> AuditPick {
    AuditPick {
        key: key.into(),
        stratum: stratum.into(),
        p_select,
    }
}

fn overlays(
    disagree: Option<i64>,
    neighbours: Option<i64>,
    engineering: Option<i64>,
) -> AuditOverlays {
    AuditOverlays {
        disagree,
        neighbours,
        engineering,
    }
}

// MARK: arguments

#[test]
fn malformed_picks_never_reach_the_command_line() {
    let good = pick("gh:acme:1", "decile:10", 0.25);
    let mut bad: Vec<AuditPick> = [0.0, -0.1, 1.5, f64::NAN, f64::INFINITY]
        .map(|p| AuditPick {
            p_select: p,
            ..good.clone()
        })
        .into();
    bad.extend(["", "k\0x", &"k".repeat(513)].map(|key| pick(key, "decile:10", 0.25)));
    bad.extend(["", "s\0x", &"s".repeat(129)].map(|stratum| pick("gh:acme:1", stratum, 0.25)));
    for p in bad {
        assert!(
            AuditClient::answer_arguments(&p, AuditVerdict::Yes, None).is_err(),
            "{p:?}"
        );
    }
    // A key that looks like a flag stays one argument and cannot be read as a flag.
    let dash = pick("--verdict=yes", "decile:10", 0.25);
    assert_eq!(
        AuditClient::answer_arguments(&dash, AuditVerdict::No, None).expect("args")[3],
        "--key=--verdict=yes"
    );
}

#[test]
fn an_answer_carries_the_drawn_numbers() {
    let p = pick("gh:acme:2", "dropped:title:role_fit", 0.5);
    let args = AuditClient::answer_arguments(&p, AuditVerdict::Maybe, None).expect("args");
    let want = "audit answer --json --key=gh:acme:2 --verdict=maybe --source=dropped:title:role_fit --p-select=0.5";
    assert_eq!(args.join(" "), want);
    // Every digit of the probability is sent, and a whole one is written as Swift writes it.
    for (p, want) in [(1.0 / 3.0, "0.3333333333333333"), (1.0, "1.0")] {
        let args = AuditClient::answer_arguments(&pick("k", "s", p), AuditVerdict::No, None)
            .expect("args");
        assert_eq!(args[6], format!("--p-select={want}"));
    }
}

#[test]
fn a_reason_goes_only_with_maybe_or_no() {
    let p = pick("gh:acme:2", "decile:3", 0.5);
    let last = |verdict, reason| {
        AuditClient::answer_arguments(&p, verdict, reason).map(|args| args[args.len() - 1].clone())
    };
    assert_eq!(
        last(AuditVerdict::No, Some(AuditReason::EmployerType)).expect("args"),
        "--reason=employer_type"
    );
    assert_eq!(
        last(AuditVerdict::Maybe, Some(AuditReason::Level)).expect("args"),
        "--reason=level"
    );
    assert!(
        !last(AuditVerdict::No, None)
            .expect("args")
            .starts_with("--reason")
    );
    assert!(last(AuditVerdict::Yes, Some(AuditReason::Domain)).is_err());
    assert!(last(AuditVerdict::Skip, Some(AuditReason::Other)).is_err());
    // The values are vani's (eval.WouldApplyReasons), in its order, with shortcuts 1 to 5.
    let values = AuditReason::ALL_CASES.map(AuditReason::raw_value);
    assert_eq!(
        values,
        ["level", "domain", "location", "employer_type", "other"]
    );
    assert_eq!(
        AuditReason::ALL_CASES.map(AuditReason::shortcut),
        ['1', '2', '3', '4', '5']
    );
}

#[test]
fn shown_answer_arguments_are_exact_and_carry_no_sample_flags() {
    let args =
        |key: &str, verdict, reason| AuditClient::shown_answer_arguments(key, verdict, reason);
    let shown = args("gh:acme:1", AuditVerdict::Maybe, None).expect("args");
    assert_eq!(
        shown,
        [
            "audit",
            "answer",
            "--json",
            "--shown",
            "--key=gh:acme:1",
            "--verdict=maybe"
        ]
    );
    // A key that looks like a flag stays one `=` argument.
    let dash = args("--verdict=yes", AuditVerdict::No, None).expect("args");
    assert_eq!(
        dash[3..],
        ["--shown", "--key=--verdict=yes", "--verdict=no"]
    );
    let why = args("gh:acme:1", AuditVerdict::No, Some(AuditReason::Location)).expect("args");
    assert_eq!(why[5..], ["--verdict=no", "--reason=location"]);
    for verdict in [AuditVerdict::Yes, AuditVerdict::Skip] {
        assert!(
            args("gh:acme:1", verdict, Some(AuditReason::Level)).is_err(),
            "{verdict:?}"
        );
    }
    for key in ["", "k\0x", &"k".repeat(513)] {
        assert!(args(key, AuditVerdict::Yes, None).is_err(), "{}", key.len());
    }
    assert!(args(&"k".repeat(512), AuditVerdict::Yes, None).is_ok());
}

#[test]
fn overlay_picks_are_sent_when_set_and_bounded() {
    let sent = |o: AuditOverlays| AuditClient::draw_arguments(&o).map(|args| args.join(" "));
    let base = "audit --json --blind --soft-overlays";
    for (o, flags) in [
        (
            overlays(Some(3), Some(4), Some(10)),
            " --disagree=3 --yes-neighbours=4 --engineering=10",
        ),
        (overlays(None, Some(2), None), " --yes-neighbours=2"),
        (
            overlays(None, None, Some(AuditClient::MAX_ENGINEERING)),
            " --engineering=100",
        ),
        (
            overlays(Some(0), Some(0), Some(0)),
            " --disagree=0 --yes-neighbours=0 --engineering=0",
        ),
        (AuditOverlays::default(), ""),
    ] {
        assert_eq!(sent(o).expect("within bounds"), format!("{base}{flags}"));
    }
    for bad in [
        overlays(Some(-1), None, None),
        overlays(Some(AuditClient::MAX_DISAGREE + 1), None, None),
        overlays(None, Some(-1), None),
        overlays(None, Some(AuditClient::MAX_NEIGHBOURS + 1), None),
        overlays(Some(20), Some(11), None), // the two share vani's cap
        overlays(Some(AuditClient::MAX_DISAGREE), None, None), // with the default neighbours, over the cap
        overlays(Some(i64::MAX), Some(i64::MAX), Some(i64::MAX)),
        overlays(None, None, Some(-1)),
        overlays(None, None, Some(AuditClient::MAX_ENGINEERING + 1)),
    ] {
        assert!(sent(bad).is_err(), "{bad:?}");
    }
}

/// A draw scores the whole open pool first (14-18 s on a 31k ledger): it gets at least `DRAW_TIMEOUT` whatever the
/// jobs client's own timeout, and never less than that.
#[test]
fn the_draw_gets_at_least_its_own_timeout() {
    let seconds = |s| AuditClient::draw_timeout(Duration::from_secs(s)).as_secs();
    assert_eq!(
        AuditClient::draw_timeout(JobsClient::TIMEOUT).as_secs(),
        60,
        "the jobs client's 30 s is too near a real draw"
    );
    assert_eq!(
        (seconds(10), seconds(120)),
        (60, 120),
        "a longer client timeout is kept"
    );
}

// MARK: the replies, the session and the card

#[test]
fn a_draw_decodes_whole_or_not_at_all() {
    let decode = |raw: &str| serde_json::from_str::<AuditDraw>(raw);
    let d = decode(DRAW).expect("a draw");
    assert_eq!((d.seed.as_str(), d.blind), ("2026-W43", true));
    let picks = [
        pick("gh:acme:1", "decile:10", 0.25),
        pick("gh:acme:2", "dropped:title:role_fit", 0.5),
    ];
    assert_eq!(d.picks, picks);
    assert!(
        d.skipped.is_empty(),
        "a draw without the field decodes as nothing skipped"
    );
    let refused = "yes-neighbour cell: refused, the taste column does not pass";
    let d = decode(&format!(
        r#"{{"seed":"s","blind":true,"picks":[],"strata":[],"skipped":["{refused}"]}}"#
    ))
    .expect("a draw");
    assert_eq!(d.skipped, [refused]);
    assert!(
        AuditSession::new(d.picks).is_done(),
        "an empty draw has no card"
    );
    let pick_without_a_number = r#"{"seed":"s","blind":true,"picks":[{"key":"k","stratum":"s"}]}"#;
    for bad in [
        "not json",
        "[]",
        "{}",
        r#"{"seed":"s","blind":true}"#,
        pick_without_a_number,
    ] {
        assert!(decode(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_session_advances_only_on_record_and_keeps_the_tally() {
    let (a, b) = (pick("a", "decile:1", 0.5), pick("b", "decile:2", 0.5));
    let mut s = AuditSession::new(vec![a.clone(), b.clone(), a.clone()]); // a duplicate is one card
    assert_eq!(s.picks().len(), 2);
    assert_eq!(
        (s.current(), s.position().as_str(), s.is_done()),
        (Some(&a), "1 of 2", false)
    );
    s.record(AuditVerdict::Yes);
    assert_eq!((s.current(), s.position().as_str()), (Some(&b), "2 of 2"));
    s.record(AuditVerdict::Skip);
    assert!(s.is_done());
    assert_eq!((s.current(), s.answered()), (None, 2));
    assert_eq!(
        [AuditVerdict::Yes, AuditVerdict::Skip, AuditVerdict::No].map(|v| s.count(v)),
        [1, 1, 0]
    );
    s.record(AuditVerdict::No); // past the end: nothing happens
    assert_eq!((s.answered(), s.position().as_str()), (2, "2 of 2"));
}

#[test]
fn one_key_each_for_the_four_verdicts() {
    assert_eq!(
        AuditVerdict::ALL_CASES.map(AuditVerdict::raw_value),
        ["yes", "maybe", "no", "skip"]
    );
    for (key, want) in [
        ('y', Some(AuditVerdict::Yes)),
        ('M', Some(AuditVerdict::Maybe)),
        ('n', Some(AuditVerdict::No)),
        ('s', Some(AuditVerdict::Skip)),
        ('x', None),
        ('ß', None),
    ] {
        assert_eq!(AuditVerdict::from_shortcut(key), want, "{key}");
    }
}

#[test]
fn a_card_without_a_row_falls_back_to_the_jobs_own_fields_and_bounds_the_text() {
    let mut j = Job::new("k", "Co", "T", "");
    j.location = Some("   ".into());
    j.description = Some("é".repeat(AuditCard::MAX_DESCRIPTION + 500));
    let c = AuditCard::new(&j);
    assert_eq!(
        (c.title.as_str(), c.company.as_str(), &c.location),
        ("T", "Co", &None)
    );
    assert_eq!(
        c.description.map(|d| d.chars().count()),
        Some(AuditCard::MAX_DESCRIPTION)
    );
    j.description = Some(" \n ".into());
    assert_eq!(AuditCard::new(&j).description, None);
}

#[test]
fn only_vanis_own_words_mean_already_answered() {
    let error = |text: &str| BankError::new(text, None).into();
    assert!(AuditClient::is_already_answered(&error(
        "audit answer: gh:acme:1 is already answered"
    )));
    assert!(!AuditClient::is_already_answered(&error(
        "vani exited 1 without a reply"
    )));
}

// MARK: against a stand-in vani

#[test]
fn a_draw_is_fetched_blind_and_a_bad_quota_never_reaches_vani() {
    let f = fake(Replies {
        draw: DRAW,
        ..Default::default()
    });
    let d = f.client().draw(&AuditOverlays::default()).expect("a draw");
    assert_eq!(d.picks.len(), 2);
    assert_eq!(
        f.calls(),
        ["audit --json --blind --soft-overlays"],
        "no overlay flag: vani's defaults, which are on"
    );
    assert!(f.client().draw(&overlays(Some(-1), None, None)).is_err());
    assert_eq!(f.calls().len(), 1);
}

#[test]
fn a_draw_with_a_bad_pick_or_too_many_picks_is_refused_whole() {
    let draw = |picks: &str| format!(r#"{{"seed":"s","blind":true,"picks":[{picks}]}}"#);
    let picks = |n: usize| {
        let one = |i| format!(r#"{{"key":"gh:a:{i}","stratum":"decile:1","p_select":0.5}}"#);
        draw(&(0..n).map(one).collect::<Vec<_>>().join(","))
    };
    let asked = |reply: &str| {
        fake(Replies {
            draw: reply,
            ..Default::default()
        })
        .client()
        .draw(&AuditOverlays::default())
    };
    assert!(
        asked(&draw(
            r#"{"key":"gh:a:1","stratum":"decile:1","p_select":2}"#
        ))
        .is_err()
    );
    assert!(asked(&picks(AuditClient::MAX_PICKS + 1)).is_err());
    assert!(asked("not json").is_err());
    assert_eq!(
        asked(&picks(AuditClient::MAX_PICKS))
            .expect("a full draw")
            .picks
            .len(),
        AuditClient::MAX_PICKS
    );
}

#[test]
fn an_answer_is_written_through_vani_and_a_failed_one_surfaces_its_reason() {
    let reply = r#"{"key":"gh:acme:1","verdict":"yes","stratum":"manual","p_select":1}"#;
    let f = fake(Replies {
        answer: reply,
        ..Default::default()
    });
    let p = pick("gh:acme:1", "decile:10", 0.25);
    let a = f
        .client()
        .answer(&p, AuditVerdict::Yes, None)
        .expect("written");
    let stored = AuditAnswered {
        key: "gh:acme:1".into(),
        verdict: "yes".into(),
        reason: None,
        stratum: "manual".into(),
        p_select: 1.0,
    };
    assert_eq!(a, stored);
    assert_eq!(
        f.client()
            .answer_shown("gh:acme:1", AuditVerdict::Yes, None)
            .expect("written"),
        stored
    );
    assert_eq!(
        f.calls(),
        [
            "audit answer --json --key=gh:acme:1 --verdict=yes --source=decile:10 --p-select=0.25",
            "audit answer --json --shown --key=gh:acme:1 --verdict=yes"
        ]
    );
    let f = fake(Replies {
        answer: ALREADY,
        answer_status: 1,
        ..Default::default()
    });
    let failures = [
        f.client().answer(&p, AuditVerdict::Yes, None),
        f.client().answer_shown("gh:acme:1", AuditVerdict::No, None),
    ];
    for failed in failures {
        let error = failed.expect_err("refused");
        assert!(AuditClient::is_already_answered(&error), "{error}");
    }
}

#[test]
fn the_card_comes_from_the_jobs_row_contract_and_shows_no_reading() {
    let f = fake(Replies {
        show: SHOW,
        ..Default::default()
    });
    let p = pick("gh:acme:1", "decile:10", 0.25);
    let card = f.client().card(&p).expect("a card");
    assert_eq!(f.calls(), ["jobs show --json gh:acme:1"]);
    // Naming every field: the card holds no status, fit or stratum, so nothing can leak the model's reading.
    let AuditCard {
        key,
        title,
        company,
        location,
        description,
    } = card;
    assert_eq!(
        [key, title, company],
        ["gh:acme:1", "Inference Engineer (row)", "Acme (row)"]
    );
    assert_eq!(
        (location.as_deref(), description.as_deref()),
        (Some("Berlin"), Some("Build inference servers."))
    );

    let newer = SHOW.replace(r#""v":1"#, r#""v":2"#);
    let f = fake(Replies {
        show: &newer,
        ..Default::default()
    });
    assert!(
        f.client().card(&p).is_err(),
        "a row of an unknown version is refused, not half shown"
    );
}

#[cfg(unix)]
#[test]
fn the_real_vanis_draw_card_and_answer_decode() {
    let Some((_world, vani, config_path, state_dir)) = crate::schedule_agent::tests::demo() else {
        return;
    };
    let client = AuditClient::new(JobsClient::new(
        vani,
        JobsClientOptions {
            config_path,
            state_dir,
            ..Default::default()
        },
    ));
    let draw = client.draw(&AuditOverlays::default()).expect("a draw");
    assert!(draw.blind);
    let pick = draw.picks.first().expect("the demo has roles to draw");
    assert_eq!(client.card(pick).expect("a card").key, pick.key);
    let answered = client
        .answer(pick, AuditVerdict::No, Some(AuditReason::Level))
        .expect("written");
    assert_eq!(
        (answered.key.as_str(), answered.reason.as_deref()),
        (pick.key.as_str(), Some("level"))
    );
    assert_eq!(
        (answered.stratum.as_str(), answered.p_select),
        (pick.stratum.as_str(), pick.p_select)
    );
    let again = client
        .answer(pick, AuditVerdict::Yes, None)
        .expect_err("one answer a role");
    assert!(AuditClient::is_already_answered(&again), "{again}");
}
