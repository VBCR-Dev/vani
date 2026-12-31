// SimilarLabelsTests and SimilarOpTests. testTheOpChecksTheRequestAndHasAnAnswerWithoutABackend is in
// native_protocol's tests, and the resident's own are in similar_resident's. A NaN min_cos is left
// out: JSON has none.

use std::path::Path;

use super::*;
use crate::bank::{Answer, FieldKind, Sensitivity, Settings};

fn object(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        v => panic!("not an object: {v}"),
    }
}

fn answer(key: &str, labels: &[&str], value: &str, sensitivity: Sensitivity) -> (String, Answer) {
    let answer = Answer {
        key: key.into(),
        labels: labels.iter().map(|l| l.to_string()).collect(),
        kind: FieldKind::Text,
        value: vec![value.into()],
        sensitivity,
        signatures: vec![],
        uses: 1,
        fills: 0,
        updated_at: "2026-10-18T00:00:00.000Z".into(),
        review: false,
        posting_key: None,
    };
    (key.into(), answer)
}

fn bank() -> Bank {
    let rows = [
        answer(
            "alpha",
            &["alpha", "alpha one"],
            "TOP-SECRET-VALUE-111",
            Sensitivity::Standard,
        ),
        answer(
            "beta",
            &["beta"],
            "ANOTHER-VALUE-222",
            Sensitivity::Standard,
        ),
    ];
    Bank::new(rows.into(), Settings::default())
}

/// The request `bank()` makes, without asking `dedup` which rows are offered.
fn sent() -> SimilarLabelsRequest {
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    SimilarLabelsRequest {
        texts: s(&["alpha", "alpha one", "beta"]),
        owners: vec![s(&["alpha"]), s(&["alpha"]), s(&["beta"])],
    }
}

fn read(reply: Value) -> Result<SimilarResult, String> {
    SimilarLabels::pairs(&sent(), serde_json::from_value(reply).unwrap())
}

#[test]
fn a_valid_reply_becomes_pairs_by_key() {
    let r = read(
        json!({ "available": true, "model": "tessl-embed", "pairs": [
        { "a": 0, "b": 2, "cos": 0.93, "tier": "high" }, { "a": 1, "b": 2, "cos": 0.9 },
        { "a": 2, "b": 0, "cos": 0.93 }, { "a": 0, "b": 1, "cos": 0.99 }] }),
    );
    let pair = SimilarPair::new("alpha".into(), "beta".into(), 0.93, Some("high".into()));
    // Pairs name rows; repeats and a row's own wordings collapse.
    assert_eq!(
        r,
        Ok(SimilarResult::Available(
            vec![pair],
            Some("tessl-embed".into())
        ))
    );
}

#[test]
fn a_reply_that_cannot_be_trusted_is_unavailable() {
    for (a, b) in [(0, 3), (-1, 1), (1, 1), (i64::MAX, 0), (i64::MIN, 0)] {
        let r = read(json!({ "available": true, "pairs": [{ "a": a, "b": b, "cos": 0.9 }] }));
        assert_eq!(
            r,
            Err("vani's reply named a wording that was not sent".into()),
            "{a} {b}"
        );
    }
    let why = |r: Value| read(r).unwrap_err();
    assert_eq!(
        why(json!({ "available": false, "reason": "no model" })),
        "no model"
    );
    assert_eq!(
        why(json!({ "available": false, "reason": "" })),
        "vani reported no reason"
    );
    assert_eq!(
        why(json!({ "available": false })),
        "vani reported no reason"
    );
    assert_eq!(
        why(json!({ "available": false, "reason": "r".repeat(500) })).len(),
        200
    );
    assert_eq!(
        why(json!({ "available": true })),
        "vani's reply had no pairs"
    );
}

#[test]
fn only_the_wordings_are_on_stdin() {
    assert_eq!(sent().stdin(), br#"{"texts":["alpha","alpha one","beta"]}"#);
}

#[test]
fn secret_and_hidden_self_id_rows_are_not_sent() {
    let mut b = bank();
    assert_eq!(SimilarLabels::request(&b), sent());
    let text = String::from_utf8(SimilarLabels::request(&b).stdin()).unwrap();
    assert!(
        !text.contains("VALUE"),
        "an answer's value was sent: {text}"
    );
    b.answers.extend([
        answer("passport", &["passport"], "P1", Sensitivity::Secret),
        answer("gender", &["gender"], "G", Sensitivity::SelfID),
    ]);
    assert_eq!(
        SimilarLabels::request(&b).texts,
        ["alpha", "alpha one", "beta"]
    );
    b.settings.capture_self_id = true;
    assert_eq!(
        SimilarLabels::request(&b).texts,
        ["alpha", "alpha one", "beta", "gender"]
    );
}

fn labels(vani: impl Into<PathBuf>, timeout: Duration) -> SimilarLabels {
    SimilarLabels::new(
        vani.into(),
        SimilarLabelsOptions {
            timeout,
            ..Default::default()
        },
    )
}

#[test]
fn fewer_than_two_wordings_need_no_call() {
    let none = Bank::new(BTreeMap::new(), Settings::default());
    let r = labels("/nonexistent/vani", SimilarLabels::TIMEOUT).find(&none);
    assert_eq!(r, SimilarResult::Available(vec![], None));
}

/// A stand-in for `vani` in `dir`. A child writes it, so no fork of another test can hold it open for writing.
#[cfg(unix)]
pub(crate) fn write_script(path: &Path, text: &str) {
    let status = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            r#"printf %s "$2" > "$1.new" && chmod 755 "$1.new" && mv "$1.new" "$1""#,
            "sh",
        ])
        .arg(path)
        .arg(text)
        .status()
        .unwrap();
    assert!(status.success());
}

/// It writes its arguments to `args` and its stdin to `stdin.json`, then runs `body`.
#[cfg(unix)]
fn fake_vani(dir: &Path, body: &str) -> PathBuf {
    let d = dir.display();
    write_script(
        &dir.join("vani"),
        &format!("#!/bin/sh\necho \"$@\" > '{d}/args'\ncat > '{d}/stdin.json'\n{body}\n"),
    );
    dir.join("vani")
}

#[cfg(unix)]
#[test]
fn find_asks_vani_and_never_reads_a_failure_as_no_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let find = |body: &str, timeout| labels(fake_vani(dir.path(), body), timeout).find(&bank());
    let secs = Duration::from_secs;
    let r = find(
        r#"echo '{"available":true,"pairs":[{"a":0,"b":2,"cos":0.93}]}'"#,
        secs(10),
    );
    let pair = SimilarPair::new("alpha".into(), "beta".into(), 0.93, None);
    assert_eq!(r, SimilarResult::Available(vec![pair], None));
    assert_eq!(
        std::fs::read(dir.path().join("stdin.json")).unwrap(),
        sent().stdin()
    );

    for (body, timeout, needle) in [
        (
            "echo 'unknown command \"answers\"' >&2; exit 2",
            secs(10),
            "exited 2",
        ),
        (
            "exec /bin/sleep 30",
            Duration::from_millis(500),
            "did not finish",
        ),
        ("echo 'not json'", secs(10), ""),
        (r#"echo '{"available":true}'"#, secs(10), "no pairs"),
        ("echo '[]'", secs(10), ""),
        ("printf ''", secs(10), ""),
        ("exit 3", secs(10), ""),
        (
            r#"echo '{"available":true,"pairs":[{"a":"x","b":1,"cos":0.9}]}'"#,
            secs(10),
            "",
        ),
        (
            r#"echo '{"error":"model failed to load"}'; exit 1"#,
            secs(10),
            "model failed to load",
        ),
        (
            "head -c 9000000 /dev/zero | tr '\\0' ' '",
            secs(20),
            "larger",
        ),
    ] {
        let started = Instant::now();
        match find(body, timeout) {
            SimilarResult::Unavailable(why) => {
                assert!(!why.is_empty() && why.contains(needle), "{body}: {why}");
            }
            r => panic!("{body}: {r:?}"),
        }
        assert!(started.elapsed() < secs(10), "{body}");
    }
    match labels("/nonexistent/vani", secs(10)).find(&bank()) {
        SimilarResult::Unavailable(why) => assert!(why.contains("missing"), "{why}"),
        r => panic!("{r:?}"),
    }
}

// MARK: the op

fn page(patch: Value) -> Map<String, Value> {
    let mut o = object(
        json!({ "op": "similar", "texts": ["a question", "a saved wording"],
        "split": 1, "private": false, "min_cos": 0.5 }),
    );
    o.extend(object(patch));
    o
}

fn r3() -> SimilarOpRequest {
    SimilarOpRequest {
        texts: ["value", "option one", "option two"]
            .map(str::to_owned)
            .into(),
        split: 1,
        is_private: true,
        min_cos: 0.0,
    }
}

#[test]
fn the_request_is_bounded_and_typed() {
    let want = SimilarOpRequest {
        texts: vec!["a question".into(), "a saved wording".into()],
        split: 1,
        is_private: false,
        min_cos: 0.5,
    };
    assert_eq!(request(&page(json!({}))), Some(want));
    let long = "x".repeat(MAX_TEXT_SCALARS);
    assert!(request(&page(json!({ "texts": [long, "b"], "min_cos": 1 }))).is_some());
    let padded = "é".repeat(10) + &" ".repeat(4 * MAX_TEXT_SCALARS);
    for bad in [
        json!({ "texts": ["only one"] }),
        json!({ "texts": [] }),
        json!({ "texts": vec!["t"; MAX_TEXTS + 1] }),
        json!({ "texts": ["a", ""] }),
        json!({ "texts": ["a", "   "] }),
        json!({ "texts": ["a", long.clone() + "x"] }),
        json!({ "texts": ["a", padded] }),
        json!({ "texts": ["a", 7] }),
        json!({ "texts": "not a list" }),
        json!({ "split": 0 }),
        json!({ "split": 2 }),
        json!({ "split": -1 }),
        json!({ "split": 1.5 }),
        json!({ "split": true }),
        json!({ "split": "1" }),
        json!({ "split": null }),
        json!({ "private": "yes" }),
        json!({ "private": 1 }),
        json!({ "private": null }),
        json!({ "min_cos": -0.1 }),
        json!({ "min_cos": 1.1 }),
        json!({ "min_cos": "0.5" }),
        json!({ "min_cos": true }),
    ] {
        assert_eq!(request(&page(bad.clone())), None, "{bad}");
    }
    for key in ["texts", "split", "private", "min_cos"] {
        let mut o = page(json!({}));
        o.remove(key);
        assert_eq!(request(&o), None, "no {key}");
    }
}

#[test]
fn a_request_survives_the_trip_to_the_agent() {
    assert_eq!(request_from_data(&data(&r3())), Some(r3()));
    let big = SimilarOpRequest {
        texts: vec!["\u{1F600}".repeat(300); 600],
        ..r3()
    };
    assert!(data(&big).len() < 1 << 20);
    assert_eq!(request_from_data(&data(&big)), Some(big));
    for bad in [&b"not json"[..], b"[]", b"{}", &vec![b' '; (1 << 20) + 1]] {
        assert_eq!(request_from_data(bad), None);
    }
}

fn pair(a: impl Into<Value>, b: impl Into<Value>, cos: impl Into<Value>, tier: &str) -> Value {
    json!({ "a": a.into(), "b": b.into(), "cos": cos.into(), "tier": tier })
}

#[test]
fn a_reply_is_trusted_only_when_every_pair_crosses_the_split_and_privacy_is_confirmed() {
    let reply =
        |pairs: Value| json!({ "available": true, "split": 1, "private": true, "pairs": pairs });
    let good = object(reply(json!([
        pair(0, 1, 0.9, "possible"),
        pair(0, 2, 0.97, "likely")
    ])));
    let ok = checked(&good, &r3());
    assert_eq!(ok, good);
    // The closed reply passes its own check again (the agent relays it to Safari's client).
    assert_eq!(checked(&ok, &r3()), ok);

    let one = |p: Value| reply(json!([p]));
    let refused = [
        json!({ "split": 1, "private": true, "pairs": [] }), // no availability
        json!({ "available": "true", "split": 1, "private": true, "pairs": [] }),
        json!({ "available": true, "private": true, "pairs": [] }), // an old vani: no split echoed
        json!({ "available": true, "split": 1, "pairs": [] }),      // privacy not confirmed
        json!({ "available": true, "split": 1, "private": false, "pairs": [] }),
        json!({ "available": true, "split": 1, "private": 1, "pairs": [] }),
        json!({ "available": true, "split": 2, "private": true, "pairs": [] }),
        json!({ "available": true, "split": 1, "private": true }), // no pairs
        one(pair(1, 2, 0.9, "possible")),                          // within the second side
        one(pair(0, 3, 0.9, "possible")),                          // a text not sent
        one(pair(-1, 1, 0.9, "possible")),
        one(pair(0, 1, 1.5, "possible")),
        one(pair(0, 1, "0.9", "possible")),
        one(pair(0, 1, 0.9, "same")),
        one(pair(0.5, 1, 0.9, "possible")),
        one(pair(true, 1, 0.9, "possible")),
        one(json!("not a pair")),
        reply(json!(vec![pair(0, 1, 0.9, "possible"); MAX_PAIRS + 1])),
        // One bad pair among good ones: no partial list.
        reply(json!([
            pair(0, 1, 0.9, "possible"),
            pair(0, 3, 0.9, "possible")
        ])),
    ];
    for (i, o) in refused.into_iter().enumerate() {
        let r = checked(&object(o), &r3());
        assert_eq!(r["available"], false, "case {i}");
        assert_eq!(
            r.get("pairs"),
            None,
            "case {i}: a refused reply carries no partial list"
        );
        assert!(!r["reason"].as_str().unwrap().is_empty(), "case {i}");
    }
    // vani's own "did not run" passes through with its reason, cut to 200 characters.
    let down = |o| {
        checked(&object(o), &r3())["reason"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        down(json!({ "available": false, "reason": "r".repeat(500), "pairs": [] })).len(),
        200
    );
    assert_eq!(
        down(json!({ "available": false, "pairs": [] })),
        "vani reported no reason"
    );
}

/// Bytes a real `-tags tessl` vani printed on 2026-12-03 (no pairs at 0.95; identical texts, which Go clamps to
/// exactly 1): both must pass `checked`, or a page with no near wording would read as "the check did not run".
#[test]
fn real_vani_replies_pass_the_check() {
    let none = r#"{"available":true,"model":"tessl/embeddinggemma-2@914f7f89142e33e77833254d9c9b90c3cef7303b/f32/d768","pairs":[],"split":1,"private":true}"#;
    let some = r#"{"available":true,"model":"tessl/embeddinggemma-2@914f7f89142e33e77833254d9c9b90c3cef7303b/f32/d768","pairs":[{"a":0,"b":1,"cos":1,"tier":"likely"},{"a":0,"b":2,"cos":0.808408386940501,"tier":"possible"}],"split":1,"private":true}"#;
    let c = checked(&serde_json::from_str(none).unwrap(), &r3());
    assert_eq!((&c["available"], &c["pairs"]), (&json!(true), &json!([])));
    let c = checked(&serde_json::from_str(some).unwrap(), &r3());
    assert_eq!(c["available"], true);
    assert_eq!(c["pairs"][0]["cos"].as_f64(), Some(1.0));
    assert_eq!(c["pairs"][1]["cos"].as_f64(), Some(0.808408386940501));
}

/// The vani built in the main checkout, asked by hand: its refusal, or its reply, reads as one of the two.
#[test]
#[ignore = "needs vani_process, demo_mode, and VANI_TEST_BINARY, VANI_CONFIG, VANI_STATE_DIR set"]
fn the_real_vani_answers_a_similar_request() {
    let env = |k| std::env::var(k).unwrap_or_else(|_| panic!("SKIPPED LOUDLY: {k} is not set"));
    let options = SimilarLabelsOptions {
        config_path: Some(env("VANI_CONFIG")),
        state_dir: Some(env("VANI_STATE_DIR")),
        ..Default::default()
    };
    let r = SimilarLabels::new(env("VANI_TEST_BINARY").into(), options).similar(&r3());
    eprintln!("{r:?}");
    assert!(r["available"].is_boolean() && r["timing"]["via"] == "oneshot");
}

#[cfg(unix)]
#[test]
fn similar_runs_vani_with_the_request_on_stdin_and_a_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let vani = fake_vani(
        dir.path(),
        r#"/bin/sleep 0.3; echo '{"available":true,"model":"m","split":1,"private":true,"pairs":[{"a":0,"b":1,"cos":0.93,"tier":"possible"}]}'"#,
    );
    let r = labels(vani, SimilarLabels::TIMEOUT).similar(&r3());
    assert_eq!(r["available"], true, "{r:?}");
    let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
    assert_eq!(args.trim(), "answers similar --json --timeout 5s");
    assert_eq!(
        std::fs::read(dir.path().join("stdin.json")).unwrap(),
        data(&r3())
    );
    // The reply says how long the vani call took and what answered it. A one-shot always loads the model: no warm.
    let t = SimilarOpTiming::from_value(r.get("timing")).unwrap();
    assert_eq!((t.via, t.warm), (SimilarOpTimingVia::Oneshot, None));
    assert!((250..9000).contains(&t.ms), "{}", t.ms);
}

#[cfg(unix)]
#[test]
fn a_vani_that_fails_is_the_check_not_running_never_no_pairs() {
    let dir = tempfile::tempdir().unwrap();
    for (body, timeout) in [
        (
            r#"echo '{"error":"answers similar: request is not ...","code":"runtime"}'; exit 1"#,
            7,
        ),
        ("exit 2", 7),
        ("echo 'not json'", 7),
        (r#"echo '{"available":true,"pairs":[]}'"#, 7), // an old vani that ignored split and private
        ("sleep 30", 1),                                // stopped at the deadline
    ] {
        let started = Instant::now();
        let r = labels(fake_vani(dir.path(), body), Duration::from_secs(timeout)).similar(&r3());
        assert_eq!(r["available"], false, "{body}");
        assert_eq!(r.get("pairs"), None, "{body}");
        assert_eq!(
            r["timing"]["via"], "oneshot",
            "{body}: a check that did not run is timed too"
        );
        assert!(started.elapsed() < Duration::from_secs(5), "{body}");
    }
    let missing = labels("/nonexistent/vani", SimilarLabels::TIMEOUT).similar(&r3());
    assert_eq!(missing["available"], false);
}

#[test]
fn unreadable_settings_refuse_every_request() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("draft-settings.json"), "{not json").unwrap();
    let vani = Path::new("/nonexistent/vani");
    let r =
        crate::draft_settings::DraftSettings::similar(dir.path(), vani, false, None).similar(&r3());
    assert_eq!(r["available"], false);
    assert!(r["reason"].as_str().unwrap().contains("settings"), "{r:?}");
}

#[test]
fn an_agent_that_is_not_running_is_unavailable() {
    let r = XPCAgentClient::new("dev.vbcr.vani.no-such-service").similar(&r3());
    assert_eq!(r["available"], false);
    assert_eq!(r.get("pairs"), None);
}

#[test]
fn the_agent_checks_the_request_again() {
    struct Echo;
    impl SimilarBackend for Echo {
        fn similar(&self, r: &SimilarOpRequest) -> Map<String, Value> {
            object(json!({ "available": true, "split": r.split }))
        }
    }
    let reply = agent_reply(&data(&r3()), &Echo).unwrap();
    assert_eq!(reply, br#"{"available":true,"split":1}"#);
    assert!(
        agent_reply(br#"{"texts":["one"]}"#, &Echo)
            .unwrap_err()
            .contains("not a similar request")
    );
    let refusing = RefusingSimilarBackend {
        reason: "no settings".into(),
    };
    let reply = agent_reply(&data(&r3()), &refusing).unwrap();
    assert_eq!(reply, br#"{"available":false,"reason":"no settings"}"#);
}

// MARK: native timing (the fill report's ms.similar)

/// Safari's client relays the agent's reply through the same check; a well-formed timing goes with it, anything
/// else is dropped (the reply itself is unchanged by a bad timing).
#[test]
fn the_relay_keeps_only_a_well_formed_timing() {
    let with = |timing: &Value| {
        let mut o = object(json!({ "available": true, "split": 1, "private": true,
            "pairs": [pair(0, 1, 0.9, "possible")] }));
        o.insert("timing".into(), timing.clone());
        relayed(&o, &r3())
    };
    for good in [
        json!({ "ms": 960, "via": "oneshot" }),
        json!({ "ms": 95, "via": "resident", "warm": true }),
        json!({ "ms": 0, "via": "resident", "warm": false }),
        json!({ "ms": 1890, "via": "fallback" }),
    ] {
        let r = with(&good);
        assert_eq!((&r["available"], &r["timing"]), (&json!(true), &good));
    }
    for bad in [
        json!(7),
        json!("960"),
        json!({}),
        json!({ "ms": -1, "via": "oneshot" }),
        json!({ "ms": 1.5, "via": "oneshot" }),
        json!({ "ms": "9", "via": "oneshot" }),
        json!({ "ms": 600_001, "via": "oneshot" }),
        json!({ "ms": 9, "via": "cache" }),
        json!({ "ms": 9, "via": "resident" }),
        json!({ "ms": 9, "via": "resident", "warm": 1 }),
        json!({ "ms": 9, "via": "oneshot", "warm": true }),
        json!({ "ms": true, "via": "oneshot" }),
        json!({ "ms": 9, "via": "oneshot", "extra": 1 }),
    ] {
        let r = with(&bad);
        assert_eq!(r["available"], true, "{bad}");
        assert_eq!(r.get("timing"), None, "{bad}");
    }
    // A refused reply keeps its timing: the call still took that long.
    let refused =
        json!({ "available": true, "pairs": [], "timing": { "ms": 12, "via": "oneshot" } });
    let refused = relayed(&object(refused), &r3());
    assert_eq!(
        (&refused["available"], &refused["timing"]["ms"]),
        (&json!(false), &json!(12))
    );
}
