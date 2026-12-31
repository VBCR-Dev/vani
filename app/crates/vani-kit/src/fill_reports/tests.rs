// Ports FillReportsTests: the check and its log, against the vectors the extension pins
// (extension/test/vectors/fill-report.json). testProtocolRoundTrip goes through native_protocol, which is where the
// "bad_request" replies are made: its store half is here, its replies are native_protocol's to test.

use std::fs;
use std::path::Path;

use serde_json::json;
use tempfile::TempDir;
use time::macros::datetime;

use super::*;
use crate::bank_store::BankStore;
use crate::bank_store::tests::{store_at, temp_store};

type Check = fn(Option<&Value>) -> Option<Map<String, Value>>;

fn vectors() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../extension/test/vectors/fill-report.json");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn canon(x: impl serde::Serialize) -> String {
    String::from_utf8(sorted_json(&x).unwrap()).unwrap()
}

/// The `in` of the vector with this name.
fn case(name: &str) -> Value {
    let all = vectors();
    all["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap()["in"]
        .clone()
}

fn minimal() -> Value {
    case("minimal fill report")
}

fn valid(report: &Value) -> bool {
    validate(Some(report)).is_some()
}

fn with(base: &Value, key: &str, value: Value) -> Value {
    let mut b = base.clone();
    b[key] = value;
    b
}

fn full_case() -> (Map<String, Value>, Map<String, Value>) {
    let meta = vectors()["meta"][0]["in"].clone();
    (
        validate(Some(&case("full report"))).unwrap(),
        validate_meta(Some(&meta)).unwrap(),
    )
}

fn lines(path: &Path) -> Vec<Map<String, Value>> {
    let raw = fs::read(path).unwrap();
    assert_eq!(raw.last(), Some(&b'\n'), "a line is written whole");
    raw.split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect()
}

struct Log {
    _dir: TempDir,
    store: BankStore,
    report: Map<String, Value>,
    meta: Map<String, Value>,
}

impl Log {
    fn new() -> Self {
        let (dir, store) = temp_store();
        let (report, meta) = full_case();
        Self {
            _dir: dir,
            store,
            report,
            meta,
        }
    }

    fn write(&self, source: Source, max_bytes: usize) -> anyhow::Result<()> {
        self.store.log_fill_report(
            &self.report,
            &self.meta,
            source,
            OffsetDateTime::now_utc(),
            max_bytes,
        )
    }

    fn line_bytes(&self) -> usize {
        line(
            &self.report,
            &self.meta,
            Source::Chrome,
            OffsetDateTime::now_utc(),
        )
        .unwrap()
        .len()
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.store.directory.join(name)
    }
}

const LIVE: &str = "fill-reports.jsonl";
const OLD: &str = "fill-reports.1.jsonl";
const CAP: usize = BankStore::DEFAULT_MAX_FILL_REPORT_BYTES;

#[test]
fn report_and_meta_vectors() {
    let all = vectors();
    let check = |which: &str, more_than: usize, validate: Check| {
        let cases = all[which].as_array().unwrap();
        assert!(cases.len() > more_than, "vector file looks truncated");
        for c in cases {
            let want = c.get("out").filter(|out| !out.is_null()).map(canon);
            assert_eq!(validate(c.get("in")).map(canon), want, "{}", c["name"]);
        }
    };
    check("cases", 20, validate);
    check("meta", 4, validate_meta);
}

#[test]
fn adversarial_shapes() {
    let base = minimal();
    assert!(valid(&base));
    assert_eq!(validate(None), None);
    for bad in [
        json!([]),
        json!(null),
        with(&base, "filled", json!(true)), // a boolean is not an integer
        with(&base, "filled", json!(1.5)),
        with(&base, "filled", json!(null)),
        with(&base, "filled", json!(-1)),
        with(&base, "filled", json!(1e300)),
        with(&base, "rows", json!([null])),
        with(&base, "v", json!(true)),
        with(&base, "portal", json!("workday\n")), // a trailing newline is not a portal id
        with(&base, "extra", json!(1)),
    ] {
        assert!(!valid(&bad), "{bad}");
    }
    assert!(
        valid(&with(&base, "v", json!(1.0))),
        "a whole number written as a double is one"
    );

    let rows = |row: &Value, n: usize| with(&base, "rows", json!(vec![row; n]));
    let row = with(&base["rows"][0], "kind", json!("select"));
    assert!(!valid(&rows(&with(&row, "kind", json!("select\n")), 1)));
    assert!(!valid(&rows(
        &with(&row, "label", json!("a".repeat(8001))),
        1
    )));
    let row = with(&row, "label", json!("x"));
    assert!(
        !valid(&rows(&with(&row, "via", json!(null)), 1)),
        "a null optional is not an absent one"
    );
    // Over the host's byte bound with every string inside its own bound.
    assert!(!valid(&rows(
        &with(&row, "label", json!("a".repeat(7000))),
        7
    )));
}

#[test]
fn learned_rows_and_bank_read_timing() {
    let base = minimal();
    let mut row = with(&base["rows"][0], "reason", json!("learned"));
    row["label"] = json!("Reach me at jane.doe@example.com or 555 123 4567");
    let mut capture = with(&base, "trigger", json!("capture"));
    capture["rows"] = json!([row]);
    let kept = validate(Some(&capture)).unwrap();
    assert_eq!(
        kept["rows"][0]["label"], "Reach me at [email] or [number]",
        "a learned row is scrubbed like any other"
    );
    assert!(
        !valid(&with(&capture, "trigger", json!("captured"))),
        "an unknown trigger is refused"
    );
    capture["rows"][0]["reason"] = json!("learnt");
    assert!(!valid(&capture), "an unknown reason is refused");

    let timed = |extra: Value| {
        let mut ms = json!({ "total": 9400, "firstWrite": 6100, "bank": 2100, "scan": 120, "meaning": 5900,
                             "contacts": 800, "choose": 0, "rounds": [] });
        for (k, v) in extra.as_object().unwrap() {
            ms[k] = v.clone();
        }
        valid(&with(&base, "ms", ms))
    };
    assert!(timed(json!({})), "an older build sends neither field");
    assert!(timed(json!({ "bankNative": 1900, "bankChunks": 3 })));
    assert!(timed(json!({ "bankNative": 0, "bankChunks": 1 })));
    assert!(
        !timed(json!({ "bankNative": 1900 })),
        "native time needs its chunk count"
    );
    assert!(
        !timed(json!({ "bankChunks": 3 })),
        "a chunk count needs its native time"
    );
    for bad in [
        json!(-1),
        json!(1.5),
        json!(600_001),
        json!("1900"),
        json!(true),
        json!(null),
    ] {
        assert!(
            !timed(json!({ "bankNative": bad, "bankChunks": 3 })),
            "{bad}"
        );
    }
    for bad in [0, 1001] {
        assert!(
            !timed(json!({ "bankNative": 10, "bankChunks": bad })),
            "{bad}"
        );
    }
}

#[test]
fn clean_is_as_the_contract_says() {
    assert_eq!(clean("  a\u{200B}\u{00A0}b\t c ", 200), "a b c");
    assert_eq!(
        clean("call 555 123 4567 now, room 12-34", 200),
        "call [number] now, room 12-34"
    );
    assert_eq!(clean("a@b.co and c@d.org", 200), "[email] and [email]");
    assert_eq!(clean("abc def", 4), "abc");
    assert_eq!(
        clean("\u{1F600}\u{1F600}\u{1F600}", 2),
        "\u{1F600}\u{1F600}"
    );
    assert_eq!(clean_ident("a b"), "");
    assert_eq!(clean_ident("a[0].b:c-d_e"), "a[0].b:c-d_e");
}

#[test]
fn the_line_matches_the_vector() {
    let log = Log::new();
    let at = datetime!(2026-12-03 20:00 UTC);
    log.store
        .log_fill_report(&log.report, &log.meta, Source::Chrome, at, CAP)
        .unwrap();
    let written = lines(&log.path(LIVE));
    assert_eq!(written.len(), 1);
    assert_eq!(canon(&written[0]), canon(&vectors()["line"]["value"]));
    let raw = fs::read_to_string(log.path(LIVE)).unwrap();
    assert_eq!(
        raw,
        canon(&written[0]) + "\n",
        "keys are sorted and slashes are not escaped"
    );
    assert!(
        !log.path("activity.jsonl").exists(),
        "a fill report is not an activity entry"
    );
}

#[test]
fn rotation_keeps_two_generations() {
    let log = Log::new();
    let cap = log.line_bytes() * 2 + 1;
    for _ in 0..2 {
        log.write(Source::Chrome, cap).unwrap();
    }
    assert!(!log.path(OLD).exists());
    log.write(Source::Safari, cap).unwrap();
    assert_eq!(
        (lines(&log.path(OLD)).len(), lines(&log.path(LIVE)).len()),
        (2, 1)
    );
    for _ in 0..5 {
        log.write(Source::Chrome, cap).unwrap();
    }
    assert!(lines(&log.path(LIVE)).len() <= 2 && lines(&log.path(OLD)).len() <= 2);
    let mut names: Vec<String> = fs::read_dir(&log.store.directory)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("fill-reports"))
        .collect();
    names.sort();
    assert_eq!(names, [OLD, LIVE, "fill-reports.lock"]);
    #[cfg(unix)]
    for name in names {
        assert_eq!(
            crate::bank_store::tests::mode(&log.path(&name)),
            0o600,
            "{name}"
        );
    }
}

#[test]
fn the_default_cap_is_two_mib() {
    let log = Log::new();
    fs::write(
        log.path(LIVE),
        vec![b'\n'; 2 * 1024 * 1024 - log.line_bytes()],
    )
    .unwrap();
    log.write(Source::Chrome, CAP).unwrap();
    assert!(
        !log.path(OLD).exists(),
        "exactly at the cap does not rotate"
    );
    log.write(Source::Chrome, CAP).unwrap();
    assert!(log.path(OLD).exists());
    assert_eq!(lines(&log.path(LIVE)).len(), 1);
}

#[test]
fn paths_that_are_not_regular_files_are_refused() {
    let log = Log::new();
    fs::create_dir(log.path(LIVE)).unwrap();
    assert!(log.write(Source::Chrome, CAP).is_err());
    #[cfg(unix)]
    {
        let log = Log::new();
        fs::write(log.path("victim.txt"), "keep\n").unwrap();
        std::os::unix::fs::symlink(log.path("victim.txt"), log.path(LIVE)).unwrap();
        // A cap of nothing would rotate: the link must not be followed for that either.
        for cap in [CAP, 0] {
            assert!(log.write(Source::Chrome, cap).is_err());
            assert_eq!(
                fs::read_to_string(log.path("victim.txt")).unwrap(),
                "keep\n"
            );
        }
    }
}

#[test]
fn concurrent_writers_leave_whole_lines() {
    let log = Log::new();
    std::thread::scope(|s| {
        for source in [Source::Chrome, Source::Safari] {
            let log = &log;
            s.spawn(move || {
                for _ in 0..200 {
                    log.write(source, 64 * 1024).unwrap();
                }
            });
        }
    });
    let kept: usize = [LIVE, OLD]
        .map(|name| log.path(name))
        .iter()
        .filter(|p| p.exists())
        .map(|p| lines(p).len())
        .sum();
    assert!(kept > 0);
}

#[test]
fn a_withheld_personal_row_validates() {
    let mut row = minimal()["rows"][0].clone();
    for (key, value) in [
        ("cls", "standard"),
        ("label", ""),
        ("name", ""),
        ("automationId", ""),
        ("autocomplete", "street-address"),
    ] {
        row[key] = json!(value);
    }
    let kept = validate(Some(&with(&minimal(), "rows", json!([row])))).unwrap();
    let kept = &kept["rows"][0];
    assert_eq!(
        [&kept["label"], &kept["name"], &kept["automationId"]],
        ["", "", ""]
    );
    assert_eq!(kept["autocomplete"], "street-address");
}

#[test]
fn the_activity_log_is_unchanged() {
    use crate::bank_store::{ActivityEntry, ActivityEntryEvent};
    let dir = tempfile::tempdir().unwrap();
    let store = BankStore::new(dir.path(), 400, BankStore::DEFAULT_LOCK_WAIT);
    let counts = [("filled".to_owned(), 1)].into();
    let at = iso_now(OffsetDateTime::now_utc());
    let host = Some("a.example".to_owned());
    let entry = ActivityEntry::new(
        at,
        Source::Chrome,
        ActivityEntryEvent::Fill,
        host,
        Some(counts),
    );
    for _ in 0..6 {
        store.log(&entry).unwrap();
    }
    assert!(!dir.path().join(LIVE).exists());
    let kept: usize = ["activity.jsonl", "activity.1.jsonl"]
        .iter()
        .map(|n| lines(&dir.path().join(n)).len())
        .sum();
    assert_eq!(
        store_at(dir.path()).recent_activity(500).unwrap().len(),
        kept
    );
    assert!((1..7).contains(&kept));
}

#[test]
fn sensitive_rows_reject_non_empty_attributes() {
    for cls in ["self_id", "secret"] {
        let row = json!({ "reason": "manual", "kind": "text", "widget": "native", "cls": cls, "label": "", "name": "",
                          "automationId": "", "autocomplete": "", "required": false, "options": 0 });
        let holds = |row: Value| valid(&with(&minimal(), "rows", json!([row])));
        assert!(holds(row.clone()));
        for (attr, value) in [
            ("label", "Gender"),
            ("name", "gender"),
            ("automationId", "genderDD"),
            ("autocomplete", "bday"),
        ] {
            assert!(
                !holds(with(&row, attr, json!(value))),
                "{cls} with non-empty {attr} must be rejected"
            );
        }
    }
}

#[test]
fn submit_block_validation() {
    let holds = |submit: Value| {
        let mut r = with(&minimal(), "trigger", json!("submit"));
        r["rows"] = json!([]);
        r["submit"] = submit;
        valid(&r)
    };
    for good in [
        json!({ "outcome": "confirmed", "controls": 1, "confirmVia": "url", "confirmMs": 350 }),
        json!({ "outcome": "blocked", "gate": "readback", "controls": 1 }),
        json!({ "outcome": "unconfirmed", "confirmVia": "none", "confirmMs": 4000, "postClickMissed": 3 }),
    ] {
        assert!(holds(good.clone()), "{good}");
    }
    for bad in [
        json!({ "outcome": "confirmed", "url": "https://jobs.example/secret" }),
        json!({ "outcome": "blocked", "gate": "unknown" }),
        json!({ "outcome": "confirmed", "confirmVia": "unknown" }),
        json!({ "outcome": "confirmed", "controls": true }),
        json!({ "outcome": "confirmed", "confirmMs": null }),
        json!(null),
    ] {
        assert!(!holds(bad.clone()), "{bad}");
    }
}

#[test]
fn v2_schema_and_caps() {
    let row = json!({
        "reason": "filled", "kind": "text", "widget": "native", "cls": "standard", "label": "Company", "name": "company",
        "automationId": "", "autocomplete": "", "required": true, "options": 0, "round": 1,
        "section": "Work Experience", "entryIndex": 1, "fieldIndex": 0,
    });
    let v1 = minimal();
    let mut v2 = with(&v1, "v", json!(2));
    v2["attemptId"] = json!("att_abc-123");
    v2["roundsDetail"] = json!([
        { "scanned": 5, "untried": 5, "filled": 4, "mutated": true, "fillMs": 120, "settleMs": 30 },
        { "scanned": 5, "untried": 1, "filled": 0, "mutated": false, "stop": "quiet", "fillMs": 15, "settleMs": 0 },
    ]);
    v2["frameTopology"] = json!({ "frames": 2, "crossOrigin": 1, "shadowRoots": 4 });
    v2["rows"] = json!([row]);
    let kept = validate(Some(&v2)).unwrap();
    assert_eq!(
        (&kept["v"], &kept["attemptId"]),
        (&json!(2), &json!("att_abc-123"))
    );

    // v2 allows up to 250 rows; 251 is refused. v1 still caps at 80.
    let rows =
        |base: &Value, row: &Value, n: usize| valid(&with(base, "rows", json!(vec![row; n])));
    assert!(rows(&v2, &row, 250) && !rows(&v2, &row, 251));
    assert!(rows(&v1, &v1["rows"][0], 80) && !rows(&v1, &v1["rows"][0], 81));

    // v1 refuses v2-only fields and v2-only row reasons.
    assert!(!valid(&with(&v1, "attemptId", json!("att_1"))));
    let mut plain = row.clone();
    for key in ["round", "section", "entryIndex", "fieldIndex"] {
        plain.as_object_mut().unwrap().remove(key);
    }
    assert!(!rows(&v1, &plain, 1));
    assert!(rows(&v1, &with(&plain, "reason", json!("manual")), 1));

    // A self_id row with a section is refused in v2.
    let mut self_id = plain;
    for (key, value) in [("cls", "self_id"), ("label", ""), ("name", "")] {
        self_id[key] = json!(value);
    }
    assert!(rows(&v2, &self_id, 1));
    assert!(!rows(
        &v2,
        &with(&self_id, "section", json!("Voluntary Self-ID")),
        1
    ));

    assert!(!valid(&with(&v2, "v", json!(3))), "version 3 is refused");
}

/// The seeded demo's own fill reports are ones this check accepts.
#[test]
fn the_seeded_demos_fill_reports_validate() {
    let Some(demo) = std::env::var_os("VANI_TEST_DEMO") else {
        eprintln!("SKIPPED, not passed: VANI_TEST_DEMO names no seeded demo folder");
        return;
    };
    let all = lines(&Path::new(&demo).join("store").join(LIVE));
    assert!(!all.is_empty());
    for l in all {
        assert_eq!(
            validate(l.get("report")).map(canon),
            Some(canon(&l["report"]))
        );
    }
}
