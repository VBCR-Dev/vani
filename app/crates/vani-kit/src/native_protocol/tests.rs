// ProtocolTests, the protocol half of AdversarialChunkTests, and SimilarOpTests' check of the op. The chunk
// arithmetic itself is tested in native_messaging. The op tests kept with another type in Swift (jobs, jobs
// ingest, resumes, cover letters, credentials, drafts, fill reports) are ported beside that type; what each op
// refuses, and that an op without its backend says so, is here.

use std::collections::BTreeSet;
use std::sync::Mutex;

use super::*;
use crate::bank::{Bank, Sensitivity, Settings};
use crate::draft_settings::base64_encode;
use crate::drafting::{DraftRunnerKeySource, DraftRunnerOptions};
use crate::job_applied::JobMatch;
use crate::native_messaging::{CHUNK_THRESHOLD, MAX_REPLY_BYTES, chunk_ranges, encode_reply};
use crate::similar_labels::SimilarOpRequest;

pub(crate) fn answer_json(key: &str) -> Value {
    json!({ "key": key, "labels": [key], "kind": "text", "value": ["v"], "sensitivity": "standard",
        "signatures": [], "uses": 1, "fills": 0, "updatedAt": "2026-10-01T00:00:00.000Z", "review": false })
}

pub(crate) fn bank_json(keys: &[&str]) -> Value {
    let answers: Map<String, Value> = keys
        .iter()
        .map(|k| ((*k).to_owned(), answer_json(k)))
        .collect();
    json!({ "version": 1, "answers": answers, "settings": {} })
}

pub(crate) fn store_in(dir: &Path) -> BankStore {
    BankStore::new(
        dir,
        BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
        BankStore::DEFAULT_LOCK_WAIT,
    )
}

/// A store in a folder of its own, removed with it.
struct Fixture {
    _dir: tempfile::TempDir,
    store: BankStore,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            store: store_in(dir.path()),
            _dir: dir,
        }
    }

    /// For an op that does not read the bank.
    fn without_mirror() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = BankStore {
            directory: dir.path().to_owned(),
            max_activity_bytes: BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
            lock_wait: BankStore::DEFAULT_LOCK_WAIT,
            sqlite: None,
        };
        Self { store, _dir: dir }
    }

    fn holding(bank: &Bank) -> Self {
        let f = Self::new();
        f.store.put_bank(0, bank).unwrap();
        f
    }

    fn ask(&self, request: Value) -> Value {
        self.ask_with(request, &NativeProtocolOptions::default())
    }

    fn ask_with(&self, request: Value, options: &NativeProtocolOptions) -> Value {
        Value::Object(handle(&request, &self.store, Source::Chrome, options, None))
    }

    fn rev(&self) -> i64 {
        self.store.read().unwrap().rev
    }

    fn keys(&self) -> Vec<String> {
        self.store
            .read()
            .unwrap()
            .bank
            .answers
            .into_keys()
            .collect()
    }
}

fn answer(key: &str, value: &str) -> Answer {
    Answer {
        key: key.to_owned(),
        labels: vec!["label".to_owned()],
        kind: FieldKind::Text,
        value: vec![value.to_owned()],
        sensitivity: Sensitivity::Standard,
        signatures: vec![],
        uses: 0,
        fills: 0,
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
        review: false,
        posting_key: None,
    }
}

fn bank_of(answers: impl IntoIterator<Item = Answer>) -> Bank {
    Bank::new(
        answers.into_iter().map(|a| (a.key.clone(), a)).collect(),
        Settings::default(),
    )
}

/// `count` answers of the same value, over the chunk threshold for the counts used here.
fn repeated(value: &str, count: usize) -> Bank {
    bank_of((0..count).map(|i| answer(&format!("k{i:04}"), value)))
}

#[test]
fn ping_get_put_conflict() {
    let f = Fixture::new();
    assert_eq!(
        f.ask(json!({ "op": "ping" })),
        json!({ "ok": true, "protocol": 1, "rev": 0 })
    );

    let get = f.ask(json!({ "op": "get" }));
    assert_eq!(
        (&get["rev"], &get["bank"]["version"]),
        (&json!(0), &json!(1))
    );

    let put = f.ask(json!({ "op": "put", "baseRev": 0, "bank": bank_json(&["aa", "ssn"]) }));
    assert_eq!(put, json!({ "rev": 1, "droppedSecret": 1 }));

    let stale = f.ask(json!({ "op": "put", "baseRev": 0, "bank": bank_json(&[]) }));
    assert_eq!(
        (&stale["conflict"], &stale["rev"]),
        (&json!(true), &json!(1))
    );
    assert!(stale["bank"]["answers"]["aa"].is_object());
}

#[test]
fn refusals() {
    let f = Fixture::new();
    for request in [
        json!([1]),
        json!(null),
        json!({ "op": 3 }),
        json!({ "op": "drop" }),
        json!({ "op": "put", "bank": bank_json(&[]) }),
        json!({ "op": "put", "baseRev": -1, "bank": bank_json(&[]) }),
        json!({ "op": "put", "baseRev": true, "bank": bank_json(&[]) }),
        json!({ "op": "put", "baseRev": 0 }),
        json!({ "op": "put", "baseRev": 0, "bank": null }),
        json!({ "op": "log" }),
        json!({ "op": "log", "entry": { "event": "steal" } }),
    ] {
        let reply = f.ask(request.clone());
        assert!(
            reply["error"].is_string(),
            "{request} should be refused, got {reply}"
        );
    }
    assert_eq!(f.rev(), 0);
}

#[test]
fn an_unknown_op_is_named_only_in_part() {
    let f = Fixture::without_mirror();
    assert_eq!(
        f.ask(json!([])),
        json!({ "error": "request is not an object with an op" })
    );
    let reply = f.ask(json!({ "op": "\u{e9}".repeat(1000) }));
    assert_eq!(
        reply,
        json!({ "error": format!("unknown op {}", "\u{e9}".repeat(40)) })
    );
}

/// An op this caller has no backend for says so, and never falls back to another one.
#[test]
fn ops_without_their_backend_are_unsupported() {
    let f = Fixture::without_mirror();
    for op in [
        "jobStart",
        "jobResult",
        "jobFind",
        "jobMark",
        "jobsIngest",
        "draft",
        "credPut",
        "credGet",
        "credListOrigins",
        "credDelete",
        "diagnosticBundleChunk",
        "diagnosticBundleFinish",
        "resumeOpenData",
    ] {
        assert_eq!(f.ask(json!({ "op": op }))["code"], "unsupported", "{op}");
    }
    assert_eq!(
        std::fs::read_dir(&f.store.directory).unwrap().count(),
        0,
        "a refused op wrote something"
    );
}

#[test]
fn log_accepts_only_names_hosts_and_counts() {
    let f = Fixture::new();
    let good =
        json!({ "event": "capture", "host": "Boards.Greenhouse.io", "counts": { "added": 3 } });
    assert_eq!(
        f.ask(json!({ "op": "log", "entry": good })),
        json!({ "ok": true })
    );
    let many: Map<String, Value> = ('a'..='k').map(|c| (c.to_string(), json!(1))).collect();
    for entry in [
        json!({ "event": "capture", "host": "not a host" }),
        json!({ "event": "capture", "host": "evil.example/path?q=Ada" }),
        json!({ "event": "capture", "host": "" }),
        json!({ "event": "capture", "host": null }),
        json!({ "event": "capture", "host": "a".repeat(254) }),
        json!({ "event": "capture", "counts": { "first name: Ada": 1 } }),
        json!({ "event": "capture", "counts": { "added": "Ada" } }),
        json!({ "event": "capture", "counts": { "added": -1 } }),
        json!({ "event": "capture", "counts": { "added": 1.5 } }),
        json!({ "event": "capture", "counts": { "added": 1_000_001 } }),
        json!({ "event": "capture", "counts": { "": 1 } }),
        json!({ "event": "capture", "counts": { "a".repeat(33): 1 } }),
        json!({ "event": "capture", "counts": many }),
        json!({ "event": "capture", "counts": null }),
    ] {
        let reply = f.ask(json!({ "op": "log", "entry": entry }));
        assert!(reply["error"].is_string(), "{entry} should be refused");
    }
    let logged = f
        .store
        .recent_activity(BankStore::DEFAULT_ACTIVITY_LIMIT)
        .unwrap();
    assert_eq!(logged.len(), 1);
    assert_eq!(
        (logged[0].host.as_deref(), logged[0].source),
        (Some("boards.greenhouse.io"), Source::Chrome)
    );
    assert_eq!(
        logged[0].counts,
        Some(BTreeMap::from([("added".to_owned(), 3)]))
    );
}

// MARK: patch

#[test]
fn granular_patch_upsert_and_delete() {
    let f = Fixture::new();
    let first = json!({ "key": "first_name", "kind": "text", "value": ["Ada"],
        "labels": ["first name", "given name"], "signatures": ["gh:fn:1"] });
    let email = json!({ "key": "email", "kind": "email", "value": ["ada@example.com"],
        "labels": ["email address"], "signatures": ["gh:em:2"] });
    let patched = f.ask(json!({ "op": "patch", "upsert": [first, email], "delete": [] }));
    assert_eq!(patched, json!({ "ok": true, "rev": 1, "droppedSecret": 0 }));
    let deleted = f.ask(json!({ "op": "patch", "upsert": [], "delete": ["first_name"] }));
    assert_eq!((&deleted["ok"], &deleted["rev"]), (&json!(true), &json!(2)));
    assert_eq!(f.keys(), ["email"]);
}

#[test]
fn a_patch_with_any_bad_row_applies_nothing_and_keeps_the_revision() {
    let f = Fixture::new();
    let good = json!({ "key": "good", "kind": "text", "value": ["x"], "labels": ["good"] });
    f.ask(json!({ "op": "patch", "upsert": [good], "delete": [] }));
    assert_eq!(f.rev(), 1);

    let fresh = json!({ "key": "fresh", "kind": "text", "value": ["y"] });
    let with = |field: &str, v: Value| {
        let mut row = json!({ "key": "k", "kind": "text", "value": ["a"] });
        row[field] = v;
        json!([fresh, row])
    };
    let bad_rows = [
        json!([fresh, { "key": "nokind", "value": ["z"] }, good]),
        json!("not an array"),
        json!({ "key": "x" }),
        json!(null),
        json!([fresh, "oops"]),
        json!([fresh, null]),
        with("kind", json!("telepathy")),
        with("value", json!(["a", 1])),
        with("value", json!("a")),
        with("key", json!(7)),
        with("labels", json!("l")),
        with("labels", json!(null)),
        with("uses", json!("many")),
        with("updatedAt", json!(7)),
        with("review", json!("yes")),
        with("postingKey", json!(["k"])),
    ];
    for upsert in bad_rows {
        let reply = f.ask(json!({ "op": "patch", "upsert": upsert, "delete": ["good"] }));
        assert_eq!(reply["code"], "bad_request", "{upsert}: {reply}");
        assert!(
            reply["error"].is_string() && reply.get("ok").is_none(),
            "{upsert}: {reply}"
        );
        assert_eq!(f.rev(), 1, "{upsert}: rev must not move");
        assert_eq!(
            f.keys(),
            ["good"],
            "{upsert}: nothing applied, and the delete in the same patch did not run"
        );
    }
    for request in [
        json!({ "op": "patch", "upsert": [fresh], "delete": "good" }),
        json!({ "op": "patch", "upsert": [fresh], "delete": ["good", 3] }),
        json!({ "op": "patch", "upsert": [fresh], "baseRev": "1" }),
    ] {
        assert_eq!(f.ask(request.clone())["code"], "bad_request", "{request}");
        assert_eq!(f.rev(), 1, "{request}");
    }
    // A valid patch, and a delete-only one with no upsert key, still apply.
    assert_eq!(f.ask(json!({ "op": "patch", "upsert": [fresh] }))["rev"], 2);
    assert_eq!(
        f.ask(json!({ "op": "patch", "delete": ["fresh"] }))["rev"],
        3
    );
}

/// A row's own fields reach the bank, and what it leaves out has a default.
#[test]
fn a_patched_row_keeps_its_fields() {
    let f = Fixture::new();
    let row = json!({ "key": "why us", "kind": "textarea", "value": ["a"], "labels": ["why us"], "uses": 3, "fills": 2,
        "review": true, "postingKey": "p".repeat(3000), "updatedAt": "2026-10-01T00:00:00.000Z" });
    let plain = json!({ "key": "plain", "kind": "text", "value": ["b"], "postingKey": "" });
    assert_eq!(
        f.ask(json!({ "op": "patch", "upsert": [row, plain] }))["ok"],
        true
    );
    let answers = f.store.read().unwrap().bank.answers;
    let a = &answers["why us"];
    assert_eq!(
        (a.uses, a.fills, a.review, a.updated_at.as_str()),
        (3, 2, true, "2026-10-01T00:00:00.000Z")
    );
    assert_eq!(a.posting_key.as_ref().map(String::len), Some(2048));
    let b = &answers["plain"];
    assert_eq!(
        (b.uses, b.fills, b.review, b.posting_key.as_ref()),
        (0, 0, false, None)
    );
    assert!(!b.updated_at.is_empty());
}

#[test]
fn patch_duplicate_and_overlapping_keys_and_huge_batch() {
    let f = Fixture::new();
    let row = |k: &str, v: &str| json!({ "key": k, "kind": "text", "value": [v] });
    let twice =
        f.ask(json!({ "op": "patch", "upsert": [row("dup", "first"), row("dup", "second")] }));
    assert_eq!(twice["ok"], true);
    assert_eq!(
        f.store.read().unwrap().bank.answers["dup"].value,
        ["second"]
    );
    // delete and upsert of the same key in one patch: delete runs first, so the row survives
    let both =
        f.ask(json!({ "op": "patch", "upsert": [row("both", "kept")], "delete": ["both", "dup"] }));
    assert_eq!(both["ok"], true);
    assert_eq!(f.keys(), ["both"]);
    // Refused as a whole by the answer cap: nothing applied, rev unchanged, prompt.
    let before = f.rev();
    let start = std::time::Instant::now();
    let rows: Vec<Value> = (0..30_000).map(|i| row(&format!("r{i}"), "v")).collect();
    assert!(f.ask(json!({ "op": "patch", "upsert": rows }))["error"].is_string());
    assert!(start.elapsed().as_secs() < 60);
    assert_eq!((f.rev(), f.keys()), (before, vec!["both".to_owned()]));
    let gone: Vec<String> = (0..100_000).map(|i| format!("gone{i}")).collect();
    assert_eq!(f.ask(json!({ "op": "patch", "delete": gone }))["ok"], true);
}

#[test]
fn patch_base_rev_hostile_values() {
    let f = Fixture::new();
    f.ask(json!({ "op": "put", "baseRev": 0, "bank": bank_json(&["aa"]) }));
    let row = json!({ "key": "bb", "kind": "text", "value": ["x"] });
    for bad in [
        json!("1"),
        json!(-1),
        json!(true),
        json!(null),
        json!([1]),
        json!({ "a": 1 }),
        json!(1e300),
        json!(1e19),
        json!(9.3e18),
    ] {
        let reply = f.ask(json!({ "op": "patch", "upsert": [row], "baseRev": bad }));
        assert!(
            reply["error"].is_string() && reply.get("ok").is_none(),
            "baseRev {bad} -> {reply}"
        );
        assert_eq!(f.rev(), 1, "baseRev {bad} must not apply");
    }
    let stale = f.ask(json!({ "op": "patch", "upsert": [row], "baseRev": 0 }));
    assert_eq!(stale, json!({ "conflict": true, "rev": 1 }));
}

// MARK: chunked get

/// The bank fetched the way the extension does: get, then getChunk 1..chunkCount, joined. Every framed reply
/// must fit Chrome's limit.
#[track_caller]
fn fetch_chunked(f: &Fixture) -> Vec<u8> {
    let first = f.ask(json!({ "op": "get" }));
    assert_eq!(
        (&first["chunked"], &first["chunkIndex"]),
        (&json!(true), &json!(0))
    );
    let count = first["chunkCount"].as_u64().unwrap();
    let mut joined = Vec::new();
    for i in 0..count {
        let reply = match i {
            0 => first.clone(),
            _ => f.ask(json!({ "op": "getChunk", "rev": first["rev"], "chunkIndex": i })),
        };
        assert_eq!(
            (&reply["chunkCount"], &reply["chunkIndex"]),
            (&json!(count), &json!(i))
        );
        joined.extend_from_slice(reply["chunk"].as_str().unwrap().as_bytes());
        let framed = encode_reply(reply.as_object().unwrap(), None);
        assert!(framed.len() - 4 <= MAX_REPLY_BYTES);
        assert!(!String::from_utf8_lossy(&framed).contains("too large"));
    }
    assert_eq!(first["totalBytes"], joined.len());
    joined
}

#[test]
fn chunked_get_round_trips_values_that_escape_and_special_scalars() {
    for text in [
        "a",
        "\"\\",
        "\u{1}\u{2}\u{1F}",
        "\u{7F}",
        "\u{2028}\u{2029}",
        "\"\\/",
        "\u{1F600}\u{20AC}\u{E9}",
        "\0",
    ] {
        let value = text.repeat(7000 / text.encode_utf16().count());
        let f = Fixture::holding(&repeated(&value, 120));
        let want = f.store.read().unwrap().bank.encoded().unwrap();
        assert!(
            want.len() > CHUNK_THRESHOLD,
            "bank too small for {text:?}: {}",
            want.len()
        );
        let got = fetch_chunked(&f);
        assert!(got == want, "{text:?} did not round-trip");
        let bank: Bank = serde_json::from_slice(&got).unwrap();
        assert_eq!(bank.answers["k0000"].value, [value]);
    }
}

#[test]
fn a_scalar_across_a_chunk_boundary_round_trips_byte_identical() {
    let find = |bank: &Bank, scalar: &str| {
        let data = bank.encoded().unwrap();
        data.windows(scalar.len())
            .position(|w| w == scalar.as_bytes())
            .unwrap()
    };
    for scalar in ["\u{E9}", "\u{20AC}", "\u{1F600}"] {
        // 60 answers before the marked one and 40 after, with the scalar starting at `offset` of encoded().
        let build = |pad: usize| {
            let before = (0..60).map(|i| answer(&format!("f{i:02}"), &"a".repeat(8000)));
            let after = (0..40).map(|i| answer(&format!("zzt{i:02}"), &"c".repeat(8000)));
            let marked = answer("zmark", &format!("{}{scalar}b", "b".repeat(pad)));
            bank_of(before.chain([marked]).chain(after))
        };
        let unpadded = find(&build(0), scalar);
        for offset in 499_998..=500_002 {
            let bank = build(offset - unpadded);
            assert_eq!(find(&bank, scalar), offset);
            let f = Fixture::holding(&bank);
            let want = f.store.read().unwrap().bank.encoded().unwrap();
            let got = fetch_chunked(&f);
            assert!(
                got == want,
                "{}-byte scalar at {offset} did not round-trip",
                scalar.len()
            );
            assert!(!String::from_utf8_lossy(&got).contains('\u{FFFD}'));
        }
    }
}

#[test]
fn a_bank_exactly_at_and_around_the_chunk_threshold() {
    // Padding is spread over answers of at most 7,000 bytes, as each value is capped.
    let make = |pad: usize| {
        let filler = (0..90).map(|i| answer(&format!("f{i:02}"), &"a".repeat(8000)));
        let padding = (0..pad.div_ceil(7000)).map(|i| {
            answer(
                &format!("zpad{i:02}"),
                &"b".repeat((pad - i * 7000).min(7000)),
            )
        });
        bank_of(filler.chain(padding))
    };
    let size = |pad: usize| make(pad).encoded().unwrap().len();
    for target in [CHUNK_THRESHOLD - 1, CHUNK_THRESHOLD, CHUNK_THRESHOLD + 1] {
        let mut pad = target - size(0);
        while size(pad) > target {
            pad -= size(pad) - target;
        }
        let f = Fixture::holding(&make(pad));
        let encoded = f.store.read().unwrap().bank.encoded().unwrap();
        assert_eq!(encoded.len(), target, "exact size reachable");
        let got = f.ask(json!({ "op": "get" }));
        assert_eq!(
            got.get("chunked").is_some(),
            target > CHUNK_THRESHOLD,
            "{target}"
        );
        assert!(encode_reply(got.as_object().unwrap(), None).len() - 4 <= MAX_REPLY_BYTES);
        if target > CHUNK_THRESHOLD {
            assert!(fetch_chunked(&f) == encoded);
        }
    }
}

#[test]
fn get_chunk_index_abuse() {
    let f = Fixture::holding(&repeated(&"x".repeat(8000), 120));
    let count = f.ask(json!({ "op": "get" }))["chunkCount"]
        .as_i64()
        .unwrap();
    assert!(count > 1);
    let chunk = |rev: i64, index: Value| {
        f.ask(json!({ "op": "getChunk", "rev": rev, "chunkIndex": index }))
    };
    for index in [
        json!(count),
        json!(count + 1),
        json!(-1),
        json!(i64::MAX),
        json!(i64::MIN),
        json!("1"),
        json!(null),
        json!([1]),
        json!({ "a": 1 }),
    ] {
        let reply = chunk(1, index.clone());
        assert!(
            reply["error"].is_string() && reply.get("chunk").is_none(),
            "{index}"
        );
    }
    assert_eq!(chunk(1, json!(count - 1))["chunkIndex"], count - 1);
    assert_eq!(chunk(1, json!(0))["chunkIndex"], 0);
    for index in [1, i64::MAX] {
        assert_eq!(
            chunk(0, json!(index)),
            json!({ "conflict": true, "rev": 1 })
        );
    }
}

#[test]
fn a_change_mid_transfer_is_a_conflict_even_when_the_total_length_would_match() {
    let (a, b) = (
        repeated(&"a".repeat(8000), 120),
        repeated(&"b".repeat(8000), 120),
    );
    let f = Fixture::holding(&a);
    assert_eq!(
        f.ask(json!({ "op": "get" }))["totalBytes"],
        b.encoded().unwrap().len()
    );
    let chunk = json!({ "op": "getChunk", "rev": 1, "chunkIndex": 1 });
    f.store.put_bank(1, &b).unwrap();
    assert_eq!(f.ask(chunk.clone()), json!({ "conflict": true, "rev": 2 }));
    f.store.put_bank(2, &a).unwrap(); // A -> B -> A
    assert_eq!(f.ask(chunk), json!({ "conflict": true, "rev": 3 }));
    // A conflicting put on a bank this large names the revision and leaves the bank to a chunked get.
    let stale = f.ask(json!({ "op": "put", "baseRev": 0, "bank": bank_json(&[]) }));
    assert_eq!(
        stale,
        json!({ "conflict": true, "rev": 3, "chunked": true })
    );
}

#[test]
fn racing_get_chunk_with_put_never_mixes_banks() {
    let f = Fixture::holding(&repeated(&"a".repeat(8000), 120));
    let encoded = f.store.read().unwrap().bank.encoded().unwrap();
    let served = Mutex::new(0);
    std::thread::scope(|s| {
        for i in 1..chunk_ranges(&encoded).len() {
            let (f, served) = (&f, &served);
            s.spawn(move || {
                for _ in 0..20 {
                    let reply = f.ask(json!({ "op": "getChunk", "rev": 1, "chunkIndex": i }));
                    match reply["chunk"].as_str() {
                        Some(chunk) => {
                            assert!(reply["rev"] == 1 && !chunk.contains(&"b".repeat(50)));
                            *served.lock().unwrap() += 1;
                        }
                        None => assert_eq!(reply["conflict"], true, "neither chunk nor conflict"),
                    }
                }
            });
        }
        s.spawn(|| {
            f.store
                .put_bank(1, &repeated(&"b".repeat(8000), 120))
                .unwrap()
        });
    });
    assert_eq!(f.rev(), 2);
}

// MARK: contacts, jobs and similar

/// Counts what reaches it. Contacts are answered by `contacts`.
struct Recording {
    calls: Mutex<Vec<&'static str>>,
    contacts: fn(&Map<String, Value>) -> Value,
}

impl Recording {
    fn new(contacts: fn(&Map<String, Value>) -> Value) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::default(),
            contacts,
        })
    }

    fn seen(&self, call: &'static str) {
        self.calls.lock().unwrap().push(call);
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }
}

impl AgentClient for Recording {
    fn start(&self, _: &str, request: &[u8]) -> Map<String, Value> {
        self.seen("start");
        assert!(serde_json::from_slice::<Value>(request).is_ok());
        object(json!({ "job": "j1" }))
    }
    fn result(&self, _: &str) -> Map<String, Value> {
        self.seen("result");
        object(json!({ "pending": true }))
    }
}

impl JobsBackend for Recording {
    fn find(&self, _: &str) -> anyhow::Result<JobMatch> {
        self.seen("find");
        Err(bad("no tracked posting").into())
    }
    fn mark_applied(&self, _: &str) -> anyhow::Result<()> {
        self.seen("mark");
        Ok(())
    }
    fn ingest(&self, _: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.seen("ingest");
        Err(BankError::new("too many", Some("too_large".to_owned())).into())
    }
}

impl SimilarBackend for Recording {
    fn similar(&self, _: &SimilarOpRequest) -> Map<String, Value> {
        self.seen("similar");
        object(json!({ "available": true, "pairs": [] }))
    }
}

impl ContactsRunning for Recording {
    fn run(&self, request: &Map<String, Value>) -> Map<String, Value> {
        self.seen("contacts");
        object((self.contacts)(request))
    }
}

fn similar_request(texts: &[&str]) -> Value {
    json!({ "op": "similar", "texts": texts, "split": 1, "private": false, "min_cos": 0.9 })
}

#[test]
fn the_similar_op_checks_the_request_and_has_an_answer_without_a_backend() {
    let f = Fixture::without_mirror();
    let backend = Recording::new(|_| json!({}));
    let options = NativeProtocolOptions {
        similar: Some(backend.clone()),
        ..Default::default()
    };
    let asked = similar_request(&["Why us?", "Why this company?"]);
    assert_eq!(f.ask_with(asked.clone(), &options)["available"], true);
    let one = f.ask_with(similar_request(&["one"]), &options);
    assert_eq!(one["code"], "bad_request");
    assert_eq!(
        one["error"],
        "similar needs 2 to 600 texts of 1 to 300 characters, a split inside them, private and min_cos"
    );
    assert_eq!(
        backend.calls(),
        ["similar"],
        "a bad request never reaches the backend"
    );
    // No backend, whatever else is there: unavailable, never "no pairs".
    let agent = NativeProtocolOptions {
        agent: Some(backend.clone()),
        ..Default::default()
    };
    let none = f.ask_with(asked, &agent);
    assert_eq!(
        (&none["available"], &none["reason"]),
        (&json!(false), &json!("unsupported"))
    );
    assert!(none.get("pairs").is_none());
    assert_eq!(backend.calls().len(), 1);
    // The retired on-device op is an unknown op now.
    assert!(f.ask(json!({ "op": "sameQuestion", "a": "x", "b": "y" }))["error"].is_string());
}

#[test]
fn job_ops_check_the_request_and_log_only_a_count() {
    let f = Fixture::new();
    let jobs = Recording::new(|_| json!({}));
    let options = NativeProtocolOptions {
        agent: Some(jobs.clone()),
        jobs: Some(jobs.clone()),
        ..Default::default()
    };
    for request in [
        json!({ "op": "jobStart", "kind": "steal", "request": {} }),
        json!({ "op": "jobStart", "kind": "suggest" }),
        json!({ "op": "jobStart", "kind": "suggest", "request": "x" }),
        json!({ "op": "jobResult" }),
        json!({ "op": "jobResult", "job": "" }),
        json!({ "op": "jobResult", "job": "j".repeat(65) }),
        json!({ "op": "jobFind", "url": "javascript:x" }),
        json!({ "op": "jobMark" }),
        json!({ "op": "jobsIngest" }),
    ] {
        assert_eq!(
            f.ask_with(request.clone(), &options)["code"],
            "bad_request",
            "{request}"
        );
    }
    assert!(
        jobs.calls().is_empty(),
        "a bad request never reaches the backend"
    );

    let ask = |request: Value| f.ask_with(request, &options);
    let ingest = json!({ "op": "jobsIngest", "page": { "url": "https://careers.acme.com/search" },
        "jobs": [{ "title": "Engineer", "url": "https://careers.acme.com/jobs/1" }] });
    let find = json!({ "op": "jobFind", "url": "https://boards.greenhouse.io/acme/jobs/1" });
    assert_eq!(
        ask(json!({ "op": "jobStart", "kind": "suggest", "request": { "fields": [] } })),
        json!({ "job": "j1" })
    );
    assert_eq!(
        ask(json!({ "op": "jobResult", "job": "j1" })),
        json!({ "pending": true })
    );
    assert_eq!(
        ask(find.clone()),
        json!({ "error": "no tracked posting", "code": "jobs" })
    );
    assert_eq!(
        ask(json!({ "op": "jobMark", "key": "gh:acme:1" })),
        json!({ "ok": true, "key": "gh:acme:1", "mark": "applied" })
    );
    assert_eq!(
        ask(ingest.clone()),
        json!({ "error": "too many", "code": "too_large" }),
        "the refusal's own code"
    );
    assert_eq!(jobs.calls(), ["start", "result", "find", "mark", "ingest"]);
    let logged = f.store.recent_activity(10).unwrap();
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0].event, ActivityEntryEvent::Draft);
    assert_eq!(
        logged[0].counts,
        Some(BTreeMap::from([("started".to_owned(), 1)]))
    );

    // `jobs: None` never falls back to the agent.
    let agent = NativeProtocolOptions {
        agent: Some(jobs.clone()),
        ..Default::default()
    };
    for request in [find, json!({ "op": "jobMark", "key": "gh:acme:1" }), ingest] {
        assert_eq!(f.ask_with(request, &agent)["code"], "unsupported");
    }
    assert_eq!(jobs.calls().len(), 5);
}

fn contact(op: Value) -> Value {
    json!({ "op": "contacts", "request": op })
}

#[test]
fn contacts_not_run_says_whether_jarvis_holds_the_contacts() {
    let owns = |reply: &Value| reply.get(contacts::JARVIS_OWNS_CONTACTS_KEY).cloned();
    let f = Fixture::new();
    let get = contact(json!({ "op": "get", "key": "email" }));
    // No contacts backend, nothing set up: the bank is the only owner.
    let reply = f.ask(get.clone());
    assert_eq!(
        (&reply["status"], &reply["code"]),
        (&json!("not_run"), &json!("unsupported"))
    );
    assert_eq!(owns(&reply), Some(json!(false)));
    // A jarvis.json whose binary is gone is a broken Jarvis that may hold newer contacts, not no Jarvis.
    let jarvis = f.store.directory.join(JarvisLocation::FILE_NAME);
    std::fs::write(
        &jarvis,
        r#"{"binary":"/nonexistent/jarvis","root":"/nonexistent"}"#,
    )
    .unwrap();
    assert_eq!(owns(&f.ask(get.clone())), Some(json!(true)));
    std::fs::remove_file(&jarvis).unwrap();
    // After an import copied them to Jarvis, a bank copy may be the older one.
    contacts::write(&f.store.directory);
    assert_eq!(owns(&f.ask(get.clone())), Some(json!(true)));
    // A backend that answers is passed through untouched, and one that did not run carries the flag too.
    let answers = Recording::new(|_| json!({ "text": "a@example.com" }));
    let down = Recording::new(|_| json!({ "status": "not_run", "note": "the check did not run" }));
    let with = |contacts| NativeProtocolOptions {
        contacts: Some(contacts),
        ..Default::default()
    };
    assert_eq!(
        f.ask_with(get.clone(), &with(answers)),
        json!({ "text": "a@example.com" })
    );
    assert_eq!(owns(&f.ask_with(get, &with(down))), Some(json!(true)));
}

#[test]
fn a_contact_import_is_marked_only_when_every_value_was_stored() {
    type ContactReply = fn(&Map<String, Value>) -> Value;
    let replies: [(ContactReply, bool); 5] = [
        (
            |_| json!({ "stored": ["email"], "failed": ["phone"] }),
            false,
        ),
        (|_| json!({ "stored": ["email"], "error": "x" }), false),
        (|_| json!({ "failed": [] }), false),
        (|_| json!({ "stored": ["email"] }), true),
        (|_| json!({ "stored": ["email"], "failed": [] }), true),
    ];
    for (answer, marked) in replies {
        let f = Fixture::new();
        let backend = Recording::new(answer);
        let options = NativeProtocolOptions {
            contacts: Some(backend.clone()),
            ..Default::default()
        };
        for op in [
            json!({ "op": "get" }),
            json!({ "op": "import", "items": [] }),
        ] {
            assert!(
                !contacts::exists(&f.store.directory),
                "only an import writes it"
            );
            f.ask_with(contact(op), &options);
        }
        assert_eq!(contacts::exists(&f.store.directory), marked);
        for bad in [
            json!(null),
            json!({}),
            json!({ "op": "" }),
            json!({ "op": 3 }),
        ] {
            assert_eq!(f.ask_with(contact(bad), &options)["code"], "E_BAD_REQUEST");
        }
        assert_eq!(backend.calls().len(), 2);
    }
}

#[test]
fn a_broken_jarvis_is_unavailable_and_owns_the_contacts() {
    let f = Fixture::new();
    let file = f.store.directory.join(JarvisLocation::FILE_NAME);
    std::fs::write(
        file,
        r#"{"binary":"/nonexistent/jarvis","root":"/nonexistent"}"#,
    )
    .unwrap();
    let runner = DraftRunner::new("/nonexistent/vani", no_key());
    let contacts = contacts::client(&f.store.directory, runner, &BTreeMap::new());
    assert!(contacts.is_some());
    let spy = Recording::new(|_| json!({}));
    let options = NativeProtocolOptions {
        agent: Some(spy.clone()),
        contacts,
        ..Default::default()
    };
    let reply = f.ask_with(contact(json!({ "op": "get", "key": "email" })), &options);
    assert_eq!(
        (&reply["code"], &reply["status"]),
        (&json!("unavailable"), &json!("not_run"))
    );
    assert_eq!(reply[contacts::JARVIS_OWNS_CONTACTS_KEY], true);
    assert!(spy.calls().is_empty());
}

fn no_key() -> DraftRunnerOptions {
    DraftRunnerOptions {
        keys: DraftRunnerKeySource::NoKey,
        ..Default::default()
    }
}

// MARK: files and credentials

#[test]
fn a_pdf_the_page_holds_is_checked_before_it_is_opened() {
    let f = Fixture::without_mirror();
    let opened = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&opened);
    let open: OpenResume = Arc::new(move |url| {
        seen.lock().unwrap().push(std::fs::read(url).unwrap());
        seen.lock().unwrap().len() < 2
    });
    let ask = |name: Value, pdf: Value| {
        let request = json!({ "op": "resumeOpenData", "name": name, "pdf": pdf });
        Value::Object(handle(
            &request,
            &f.store,
            Source::Safari,
            &NativeProtocolOptions::default(),
            Some(&open),
        ))
    };
    let pdf = b"%PDF-1.4\n%%EOF\n".to_vec();
    let mut huge = pdf.clone();
    huge.resize(ResumeStore::MAX_BYTES + 1, b' ');
    let good = base64_encode(&pdf);
    for (name, data, code) in [
        (json!("x.txt"), json!(good), "bad_request"),
        (json!(7), json!(good), "bad_request"),
        (json!("x.pdf"), json!(null), "bad_request"),
        (json!("x.pdf"), json!(""), "bad_request"),
        (json!("x.pdf"), json!("not base64!"), "bad_request"),
        (
            json!("x.pdf"),
            json!(base64_encode(b"plain text")),
            "bad_request",
        ),
        (json!("x.pdf"), json!(base64_encode(&huge)), "too_large"),
        (
            json!("x.pdf"),
            json!("A".repeat(MAX_RESUME_BASE64 + 1)),
            "too_large",
        ),
    ] {
        assert_eq!(ask(name, data)["code"], code);
    }
    assert!(opened.lock().unwrap().is_empty());
    assert_eq!(
        ask(json!("Built.pdf"), json!(good)),
        json!({ "ok": true, "name": "Built.pdf", "bytes": pdf.len() })
    );
    let failed = ask(json!("Built.pdf"), json!(good));
    assert_eq!(
        failed,
        json!({ "error": format!("{VIEWER} did not open the resume"), "code": "io" })
    );
    assert_eq!(*opened.lock().unwrap(), [pdf.clone(), pdf]);
}

#[test]
fn credentials_round_trip_and_reach_no_file() {
    let f = Fixture::new();
    let held = Arc::new(credential_store::InMemoryCredentialStore::new());
    let options = NativeProtocolOptions {
        credentials: Some(held),
        ..Default::default()
    };
    let ask = |op: &str, more: Value| {
        let mut request = more;
        request["op"] = op.into();
        f.ask_with(request, &options)
    };
    let at = json!({ "origin": "https://jobs.example.test" });
    assert_eq!(ask("credGet", at.clone()), json!({ "found": false }));
    let secret = "synthetic-password";
    let put = ask(
        "credPut",
        json!({ "origin": at["origin"], "username": "ada", "password": secret }),
    );
    assert_eq!((&put["ok"], &put["origin"]), (&json!(true), &at["origin"]));
    assert!(put.get("password").is_none());
    let got = ask("credGet", at.clone());
    assert_eq!(
        (&got["username"], &got["password"]),
        (&json!("ada"), &json!(secret))
    );
    let listed = ask("credListOrigins", json!({}));
    assert_eq!(
        (&listed["origins"], &listed["items"][0]["username"]),
        (&json!([at["origin"]]), &json!("ada"))
    );
    assert!(!listed.to_string().contains(secret));
    assert_eq!(
        ask("credDelete", at.clone()),
        json!({ "ok": true, "removed": true })
    );
    assert_eq!(
        ask("credDelete", at),
        json!({ "ok": true, "removed": false })
    );
    for origin in [
        json!(null),
        json!("https://a.test/path"),
        json!("file:///etc"),
    ] {
        assert!(
            ask("credGet", json!({ "origin": origin }))["code"].is_string(),
            "{origin}"
        );
    }
    let written: BTreeSet<String> = std::fs::read_dir(&f.store.directory)
        .unwrap()
        .filter_map(|e| std::fs::read(e.unwrap().path()).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect();
    assert!(!written.iter().any(|text| text.contains(secret)));
}

#[test]
fn a_diagnostic_capture_is_staged_and_handed_over_whole() {
    struct Backend(Mutex<Vec<Value>>);
    impl DiagnosticBundleBackend for Backend {
        fn export_diagnostic_bundle(&self, payload: &[u8]) -> Result<Vec<u8>, BankError> {
            self.0
                .lock()
                .unwrap()
                .push(serde_json::from_slice(payload).unwrap());
            Ok(br#"{"path":"/x"}"#.to_vec())
        }
    }
    let f = Fixture::new();
    let backend = Arc::new(Backend(Mutex::default()));
    let options = NativeProtocolOptions {
        diagnostic_bundle: Some(backend.clone()),
        ..Default::default()
    };
    let chunk = |i: i64, text: &str| {
        let r = json!({ "op": "diagnosticBundleChunk", "uploadId": "u1", "chunkIndex": i, "chunkCount": 2, "chunk": text });
        f.ask_with(r, &options)
    };
    let finish = json!({ "op": "diagnosticBundleFinish", "uploadId": "u1", "chunkCount": 2 });
    assert_eq!(chunk(0, r#"{"a":"#)["ok"], true);
    assert_eq!(
        f.ask_with(finish.clone(), &options)["code"],
        "bad_request",
        "a chunk is missing"
    );
    assert_eq!(chunk(5, "x")["code"], "bad_request");
    assert_eq!(
        (&chunk(0, r#"{"a":"#)["ok"], &chunk(1, "1}")["ok"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(f.ask_with(finish, &options), json!({ "path": "/x" }));
    assert_eq!(*backend.0.lock().unwrap(), [json!({ "a": 1 })]);
    let bad = json!({ "op": "diagnosticBundleChunk", "uploadId": "../x", "chunkIndex": 0, "chunkCount": 1, "chunk": "" });
    assert_eq!(f.ask_with(bad, &options)["code"], "bad_request");
}
