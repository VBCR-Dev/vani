// NativeLanesTests. What a lane does with a request does not depend on what answers it, so most tests here
// answer with `Handler` instead of the store and an agent; the ones about the store's own state run the
// protocol. testAnUnreachableAgentHoldsNoBankOp is a held jobFind with the agent's own timeout, which is
// covered by the first test. A stray second completion of an open, which Swift had to ignore, cannot be
// written: the completion is `FnOnce`.

use std::collections::BTreeSet;
use std::thread::ThreadId;

use serde_json::json;

use super::NativeLanesLane as Lane;
use super::*;
use crate::agent::XPCAgentClient;
use crate::bank_store::Source;
use crate::native_protocol::tests::{answer_json, bank_json, store_in};
use crate::native_protocol::{self, NativeProtocolOptions, NativeProtocolPreparedOpen};

const SECS5: Duration = Duration::from_secs(5);

#[track_caller]
fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + SECS5;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Answers `{"op":...}` and counts what ran. A held op waits for `release`, at most 5 s, so code that runs
/// requests one after another fails here instead of hanging.
#[derive(Default)]
struct Handler {
    calls: Mutex<Calls>,
    released: Condvar,
}

#[derive(Default)]
struct Calls {
    held: Vec<&'static str>,
    started: Vec<String>,
    finished: usize,
    now: usize,
    peak: usize,
}

impl Handler {
    fn holding(held: &[&'static str]) -> Arc<Self> {
        let h = Self::default();
        locked(&h.calls).held = held.to_vec();
        Arc::new(h)
    }

    fn release(&self) {
        locked(&self.calls).held.clear();
        self.released.notify_all();
    }

    fn started(&self, op: &str) -> usize {
        locked(&self.calls)
            .started
            .iter()
            .filter(|o| *o == op)
            .count()
    }

    fn answer(&self, request: &Value) -> Map<String, Value> {
        let op = request["op"].as_str().unwrap_or("none").to_owned();
        let mut calls = locked(&self.calls);
        calls.started.push(op.clone());
        calls.now += 1;
        calls.peak = calls.peak.max(calls.now);
        let (calls, _) = self
            .released
            .wait_timeout_while(calls, SECS5, |c| c.held.contains(&op.as_str()))
            .unwrap();
        drop(calls);
        std::thread::sleep(Duration::from_millis(1));
        let mut calls = locked(&self.calls);
        calls.now -= 1;
        calls.finished += 1;
        if op == "panic" {
            drop(calls);
            panic!("the handler failed");
        }
        Map::from_iter([("op".to_owned(), op.into())])
    }

    fn lanes(
        self: &Arc<Self>,
        limits: &[(Lane, usize)],
        waits: &[(Lane, Duration)],
    ) -> NativeLanes {
        let h = Arc::clone(self);
        let handle = Arc::new(move |r: &Value| h.answer(r));
        let (limits, waits) = (
            limits.iter().copied().collect(),
            waits.iter().copied().collect(),
        );
        NativeLanes::from_handle(limits, waits, None, handle)
    }
}

type ReplyRecord = (usize, Map<String, Value>, ThreadId);

/// Every reply, by the caller's request number, and the thread it came on.
#[derive(Clone, Default)]
struct Replies(Arc<Mutex<Vec<ReplyRecord>>>);

impl Replies {
    fn to(&self, id: usize) -> impl FnOnce(Map<String, Value>) + Send + 'static {
        let all = self.clone();
        move |r| locked(&all.0).push((id, r, std::thread::current().id()))
    }

    fn count(&self, id: usize) -> usize {
        locked(&self.0).iter().filter(|r| r.0 == id).count()
    }

    #[track_caller]
    fn get(&self, id: usize) -> Value {
        let all = locked(&self.0);
        Value::Object(
            all.iter()
                .find(|r| r.0 == id)
                .unwrap_or_else(|| panic!("no reply {id}"))
                .1
                .clone(),
        )
    }

    fn thread(&self, id: usize) -> ThreadId {
        locked(&self.0).iter().find(|r| r.0 == id).unwrap().2
    }

    fn total(&self) -> usize {
        locked(&self.0).len()
    }
}

fn op(name: &str) -> Value {
    json!({ "op": name })
}

fn choose() -> Value {
    json!({ "op": "contacts", "request": { "op": "choose", "label": "Hobby", "kind": "text" } })
}

/// A reply queue on a thread of its own.
fn reply_queue() -> (ReplyQueue, ThreadId) {
    let (send, work) = mpsc::channel::<Work>();
    let thread = std::thread::spawn(move || work.into_iter().for_each(|w| w()));
    let id = thread.thread().id();
    let send = Mutex::new(send);
    (Arc::new(move |w| locked(&send).send(w).unwrap()), id)
}

#[test]
fn a_held_op_delays_only_its_own_lane() {
    let others = |held: Lane| -> Vec<Value> {
        let all = [
            (Lane::Lookup, op("jobFind")),
            (Lane::Jobs, op("jobStart")),
            (Lane::Jobs, op("jobResult")),
            (Lane::Similar, op("similar")),
            (Lane::Ingest, op("jobsIngest")),
            (Lane::Contacts, op("contacts")),
        ];
        all.into_iter()
            .filter(|(lane, _)| *lane != held)
            .map(|(_, r)| r)
            .collect()
    };
    for (held, lane) in [
        ("jobFind", Lane::Lookup),
        ("jobsIngest", Lane::Ingest),
        ("similar", Lane::Similar),
        ("contacts", Lane::Contacts),
        ("jobStart", Lane::Jobs),
    ] {
        let h = Handler::holding(&[held]);
        let l = h.lanes(&[], &[]);
        let replies = Replies::default();
        // One thread, in this order, as Safari delivers them.
        l.submit(op(held), replies.to(0));
        l.submit(op("get"), replies.to(1));
        l.submit(op("ping"), replies.to(2));
        assert_eq!(
            replies.total(),
            2,
            "a store op is answered before submit returns"
        );
        assert_eq!(replies.thread(1), std::thread::current().id());
        let others = others(lane);
        for (i, r) in others.iter().enumerate() {
            l.submit(r.clone(), replies.to(10 + i));
        }
        eventually("the other lanes answered", || {
            replies.total() == 2 + others.len()
        });
        assert_eq!(replies.count(0), 0, "{held} was still held");
        h.release();
        eventually("the held op answered", || replies.count(0) == 1);
        assert_eq!(replies.get(0)["op"], held);
    }
}

#[test]
fn a_short_contacts_op_does_not_wait_behind_choose() {
    let (entered, held) = (Arc::new(Mutex::new(false)), Arc::new(Condvar::new()));
    let (go, gate) = (Arc::clone(&entered), Arc::clone(&held));
    let l = NativeLanes::from_handle(
        HashMap::new(),
        HashMap::new(),
        None,
        Arc::new(move |r: &Value| {
            if NativeLanes::lane(r) == Lane::ContactsChoose {
                drop(
                    gate.wait_timeout_while(locked(&go), SECS5, |go| !*go)
                        .unwrap(),
                );
            }
            Map::new()
        }),
    );
    let replies = Replies::default();
    l.submit(choose(), replies.to(0));
    l.submit(
        json!({ "op": "contacts", "request": { "op": "get", "key": "email" } }),
        replies.to(1),
    );
    eventually("the short op answered while choose was held", || {
        replies.count(1) == 1
    });
    assert_eq!(replies.count(0), 0);
    *locked(&entered) = true;
    held.notify_all();
    eventually("choose answered", || replies.count(0) == 1);
}

#[test]
fn late_replies_go_to_the_reply_queue_and_store_replies_stay_on_the_callers_thread() {
    let h = Handler::holding(&["jobFind"]);
    let (queue, main) = reply_queue();
    let waits = HashMap::from([(Lane::Lookup, Duration::from_millis(200))]);
    let handler = Arc::clone(&h);
    let l = NativeLanes::from_handle(
        HashMap::new(),
        waits,
        Some(queue),
        Arc::new(move |r: &Value| handler.answer(r)),
    );
    let replies = Replies::default();
    l.submit(op("jobFind"), replies.to(0));
    l.submit(op("jobMark"), replies.to(1));
    l.submit(op("get"), replies.to(2));
    assert_eq!(replies.thread(2), std::thread::current().id());
    std::thread::sleep(Duration::from_millis(400));
    h.release();
    eventually("both lookups answered", || replies.total() == 3);
    assert_eq!((replies.thread(0), replies.thread(1)), (main, main));
    assert_eq!(replies.get(1)["code"], "busy");
}

/// As the appex: requests are submitted on the reply queue, and a store reply is completed inline there.
#[test]
fn a_store_op_submitted_from_the_reply_queue_does_not_wait_on_it() {
    let h = Handler::holding(&[]);
    let (queue, main) = reply_queue();
    let handler = Arc::clone(&h);
    let handle = Arc::new(move |r: &Value| handler.answer(r));
    let l = Arc::new(NativeLanes::from_handle(
        HashMap::new(),
        HashMap::new(),
        Some(Arc::clone(&queue)),
        handle,
    ));
    let replies = Replies::default();
    let inside = replies.clone();
    queue(Box::new(move || {
        l.submit(op("jobFind"), inside.to(0));
        l.submit(op("get"), inside.to(1));
        assert_eq!(
            inside.count(1),
            1,
            "inline, while the reply queue is busy with this very block"
        );
        assert_eq!(inside.count(0), 0);
    }));
    eventually("both answered", || replies.total() == 2);
    assert_eq!((replies.thread(0), replies.thread(1)), (main, main));
}

#[test]
fn a_lane_runs_one_at_a_time_in_order() {
    let h = Handler::holding(&["jobFind"]);
    let l = h.lanes(&[(Lane::Lookup, 100)], &[]);
    let replies = Replies::default();
    for i in 0..24 {
        l.submit(
            op(if i % 2 == 0 { "jobFind" } else { "jobMark" }),
            replies.to(i),
        );
    }
    h.release();
    eventually("every lookup answered", || replies.total() == 24);
    let order: Vec<usize> = locked(&replies.0).iter().map(|r| r.0).collect();
    assert_eq!(order, (0..24).collect::<Vec<_>>());
    assert_eq!(locked(&h.calls).peak, 1, "two lookups ran at once");
}

#[test]
fn concurrent_store_ops_run_one_at_a_time_and_in_the_order_they_came() {
    let h = Handler::holding(&["ping"]);
    let l = h.lanes(&[], &[]);
    let replies = Replies::default();
    std::thread::scope(|s| {
        for i in 0..20 {
            let (l, replies) = (&l, &replies);
            s.spawn(move || {
                l.submit(op(if i == 0 { "ping" } else { "get" }), replies.to(i));
                assert_eq!(replies.count(i), 1, "answered before its submit returns");
            });
            // Each is in the queue before the next comes.
            let held = &l.queues[&Lane::Store].held;
            eventually("the op was admitted", || *locked(held) == i + 1);
            std::thread::sleep(Duration::from_millis(5));
        }
        h.release();
    });
    let order: Vec<usize> = locked(&replies.0).iter().map(|r| r.0).collect();
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..20).collect::<Vec<_>>());
    assert_eq!(locked(&h.calls).peak, 1);
}

#[test]
fn turns_are_taken_in_the_order_they_were_asked_for() {
    let turns = Turns::default();
    let order = Mutex::new(vec![]);
    std::thread::scope(|s| {
        turns.take(|| {
            for i in 0..8u64 {
                let (turns, order) = (&turns, &order);
                s.spawn(move || turns.take(|| locked(order).push(i)));
                eventually("it is waiting", || locked(&turns.numbers).0 == i + 2);
            }
        });
    });
    assert_eq!(*locked(&order), (0..8).collect::<Vec<_>>());
}

// MARK: bounded lanes

#[test]
fn a_request_past_the_cap_is_answered_busy_and_never_runs() {
    for (held, lane) in [
        ("jobFind", Lane::Lookup),
        ("contacts", Lane::Contacts),
        ("similar", Lane::Similar),
    ] {
        let h = Handler::holding(&[held]);
        let l = h.lanes(&[(lane, 2)], &[]);
        let replies = Replies::default();
        for i in 0..3 {
            l.submit(op(held), replies.to(i));
        }
        assert_eq!(
            replies.total(),
            1,
            "the third is refused before submit returns"
        );
        assert_eq!(
            replies.get(2),
            json!({ "error": format!("Vani Apply is busy: 2 earlier {} request(s) are still being answered; try again", lane.raw_value()), "code": "busy" })
        );
        h.release();
        eventually("the first two answered", || replies.total() == 3);
        assert_eq!(h.started(held), 2, "the refused one never ran");
        // Room again once the lane drains.
        l.submit(op(held), replies.to(3));
        eventually("the lane took another", || replies.count(3) == 1);
        assert_eq!(replies.get(3)["op"], held);
    }
}

#[test]
fn a_store_op_past_the_cap_is_answered_busy() {
    let h = Handler::holding(&["ping"]);
    let l = h.lanes(&[(Lane::Store, 0)], &[]);
    let replies = Replies::default();
    std::thread::scope(|s| {
        s.spawn(|| l.submit(op("ping"), replies.to(0)));
        eventually("the ping is running", || h.started("ping") == 1);
        l.submit(op("get"), replies.to(1));
        assert_eq!(replies.get(1)["code"], "busy");
        h.release();
    });
    assert_eq!(replies.get(0)["op"], "ping", "a cap of 0 still holds one");
    l.submit(op("get"), replies.to(2));
    assert_eq!(replies.get(2)["op"], "get");
}

#[test]
fn a_request_that_waited_past_its_deadline_is_answered_busy_and_never_runs() {
    let h = Handler::holding(&["jobFind"]);
    let l = h.lanes(&[], &[(Lane::Lookup, Duration::from_millis(200))]);
    let replies = Replies::default();
    l.submit(op("jobFind"), replies.to(0));
    l.submit(op("jobMark"), replies.to(1));
    std::thread::sleep(Duration::from_millis(400));
    h.release();
    eventually("both answered", || replies.total() == 2);
    // The wait is the real one, in whole seconds: 0 here, or more on a machine that was slow to run this thread.
    let refused = replies.get(1);
    let waited = refused["error"]
        .as_str()
        .and_then(|e| {
            e.strip_prefix("Vani Apply was busy: this lookup request waited ")?
                .strip_suffix(" s and did not run; try again")
        })
        .and_then(|s| s.parse::<u64>().ok());
    assert!(waited.is_some(), "{refused}");
    assert_eq!(refused["code"], "busy");
    assert_eq!(
        h.started("jobMark"),
        0,
        "a mark whose caller had given up was not recorded"
    );
    // A request that did not wait that long still runs.
    l.submit(op("jobMark"), replies.to(2));
    eventually("the next mark ran", || replies.count(2) == 1);
    assert_eq!(replies.get(2)["op"], "jobMark");
}

// MARK: exactly one reply

#[test]
fn every_request_is_answered_exactly_once() {
    let h = Handler::holding(&[]);
    let l = h.lanes(&[], &[]);
    let odd = [
        json!(42),
        json!(null),
        json!({}),
        json!({ "op": 7 }),
        op(""),
        op("nope"),
        op("jobFind"),
        op("similar"),
        op("jobResult"),
        op("contacts"),
        choose(),
        op("get"),
        op("jobMark"),
        op("jobStart"),
        op("jobsIngest"),
    ];
    let replies = Replies::default();
    std::thread::scope(|s| {
        for t in 0..8 {
            let (l, odd, replies) = (&l, &odd, &replies);
            s.spawn(move || {
                for i in (t..400).step_by(8) {
                    l.submit(odd[i % odd.len()].clone(), replies.to(i));
                }
            });
        }
    });
    eventually("every reply", || replies.total() == 400);
    // A second reply would arrive after the first; give a straggler time to show itself.
    std::thread::sleep(Duration::from_millis(50));
    let ids: BTreeSet<usize> = locked(&replies.0).iter().map(|r| r.0).collect();
    assert_eq!((replies.total(), ids.len()), (400, 400));
    let busy = locked(&replies.0)
        .iter()
        .filter(|r| r.1.contains_key("code"))
        .count();
    assert_eq!(
        locked(&h.calls).finished,
        400 - busy,
        "a refused request ran"
    );
}

#[test]
fn a_handler_that_panics_still_answers_and_the_lane_goes_on() {
    let h = Handler::holding(&[]);
    let l = h.lanes(&[(Lane::Store, 1)], &[]);
    let replies = Replies::default();
    l.submit(op("panic"), replies.to(0));
    assert!(replies.get(0)["error"].is_string());
    l.submit(op("get"), replies.to(1));
    assert_eq!(replies.get(1)["op"], "get");

    let l = NativeLanes::from_handle(
        HashMap::new(),
        HashMap::new(),
        None,
        Arc::new(|r: &Value| {
            assert_ne!(r["op"], "jobFind");
            Map::new()
        }),
    );
    l.submit(op("jobFind"), replies.to(2));
    l.submit(op("jobMark"), replies.to(3));
    eventually("both answered", || replies.total() == 4);
    assert!(replies.get(2)["error"].is_string());
    assert_eq!(replies.get(3), json!({}));
}

// MARK: the lane table

#[test]
fn each_op_has_the_lane_it_waits_in() {
    let store = [
        "ping",
        "get",
        "getChunk",
        "put",
        "patch",
        "log",
        "fillReport",
        "resumePut",
        "resumeGet",
        "resumeInfo",
        "resumeDelete",
        "resumeRecent",
        "resumeUseRecent",
        "coverGet",
        "coverInfo",
        "resumeOpen",
        "resumeOpenData",
        "coverOpen",
        "draft",
        "unknownOp",
        "",
    ];
    let table: [(Lane, &[&str]); 6] = [
        (Lane::Store, &store),
        (Lane::Lookup, &["jobFind", "jobMark"]),
        (Lane::Jobs, &["jobStart", "jobResult"]),
        (Lane::Similar, &["similar"]),
        (
            Lane::Ingest,
            &[
                "jobsIngest",
                "diagnosticBundleChunk",
                "diagnosticBundleFinish",
            ],
        ),
        (Lane::Contacts, &["contacts"]),
    ];
    for (lane, ops) in table {
        for name in ops {
            assert_eq!(NativeLanes::lane(&op(name)), lane, "{name}");
        }
    }
    for sub in ["get", "list", "put", "import"] {
        let r = json!({ "op": "contacts", "request": { "op": sub } });
        assert_eq!(NativeLanes::lane(&r), Lane::Contacts, "{sub}");
    }
    assert_eq!(NativeLanes::lane(&choose()), Lane::ContactsChoose);
    for odd in [
        json!(42),
        json!(null),
        json!({}),
        json!({ "op": 7 }),
        json!(["jobFind"]),
    ] {
        assert_eq!(NativeLanes::lane(&odd), Lane::Store, "{odd}");
    }
    for lane in Lane::ALL_CASES {
        assert!(
            NativeLanes::default_limits().contains_key(&lane),
            "{lane:?}"
        );
        assert_eq!(
            NativeLanes::default_max_waits().contains_key(&lane),
            lane != Lane::Store
        );
    }
}

#[test]
fn jobs_lane_wait_cap_plus_xpc_timeout_stays_below_extension_budget() {
    let wait = NativeLanes::default_max_waits()[&Lane::Jobs];
    assert!(wait + XPCAgentClient::JOB_CALL_TIMEOUT < Duration::from_secs(15));
}

// MARK: opens

fn open_lanes(queue: ReplyQueue, open: Option<AsyncOpen>) -> NativeLanes {
    let prepare = |r: &Value| match r["op"].as_str() {
        Some("resumeOpen" | "jobFind") => {
            NativeProtocolHandleOutcome::DeferredOpen(NativeProtocolPreparedOpen::new(
                "/tmp/x.pdf".into(),
                "x.pdf".into(),
                7,
                "it did not open".into(),
            ))
        }
        _ => NativeProtocolHandleOutcome::Reply(Map::new()),
    };
    NativeLanes::from_prepare(
        HashMap::new(),
        HashMap::new(),
        Some(queue),
        open,
        Arc::new(prepare),
    )
}

#[test]
fn a_slow_open_blocks_no_store_op_and_is_answered_on_the_reply_queue() {
    type Pending = Vec<Box<dyn FnOnce(bool) + Send>>;
    let pending = Arc::new(Mutex::new(Pending::new()));
    let opens = Arc::clone(&pending);
    let (queue, main) = reply_queue();
    let l = open_lanes(
        queue,
        Some(Arc::new(move |url, done| {
            assert_eq!(url, Path::new("/tmp/x.pdf"));
            locked(&opens).push(done);
        })),
    );
    let replies = Replies::default();
    for i in [0, 1] {
        l.submit(op("resumeOpen"), replies.to(i));
    }
    l.submit(op("get"), replies.to(2));
    assert_eq!(replies.total(), 1, "get was not blocked by the slow open");
    for (done, opened) in locked(&pending).drain(..).zip([true, false]) {
        done(opened);
    }
    eventually("both opens answered", || replies.total() == 3);
    assert_eq!(
        replies.get(0),
        json!({ "ok": true, "name": "x.pdf", "bytes": 7 })
    );
    assert_eq!(
        replies.get(1),
        json!({ "error": "it did not open", "code": "io" })
    );
    assert_eq!((replies.thread(0), replies.thread(1)), (main, main));
}

#[test]
fn an_open_nobody_can_do_fails_once() {
    let (queue, main) = reply_queue();
    let l = open_lanes(queue, None);
    let replies = Replies::default();
    l.submit(op("resumeOpen"), replies.to(0));
    assert_eq!(
        replies.get(0)["code"],
        "io",
        "on the caller's thread, as every store reply"
    );
    l.submit(op("jobFind"), replies.to(1));
    eventually("the other lane's too", || replies.count(1) == 1);
    assert_eq!(replies.thread(1), main);
}

// MARK: with the store

#[test]
fn store_ops_keep_their_order_around_held_ops() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    let h = Handler::holding(&["jobFind"]);
    let handler = Arc::clone(&h);
    let l = NativeLanes::from_handle(
        HashMap::new(),
        HashMap::new(),
        None,
        Arc::new(move |r: &Value| {
            if NativeLanes::lane(r) == Lane::Store {
                native_protocol::handle(
                    r,
                    &store,
                    Source::Safari,
                    &NativeProtocolOptions::default(),
                    None,
                )
            } else {
                handler.answer(r)
            }
        }),
    );
    let replies = Replies::default();
    l.submit(
        json!({ "op": "put", "baseRev": 0, "bank": bank_json(&["aa"]) }),
        replies.to(0),
    );
    l.submit(op("jobFind"), replies.to(100));
    l.submit(
        json!({ "op": "patch", "baseRev": 1, "upsert": [answer_json("bb")] }),
        replies.to(1),
    );
    l.submit(op("get"), replies.to(2));
    l.submit(
        json!({ "op": "put", "baseRev": 1, "bank": bank_json(&["cc"]) }),
        replies.to(3),
    );
    assert_eq!(replies.get(0)["rev"], 1, "{}", replies.get(0));
    assert_eq!(replies.get(1)["rev"], 2, "{}", replies.get(1));
    let got = replies.get(2);
    let keys: Vec<_> = got["bank"]["answers"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(
        (&got["rev"], keys),
        (&json!(2), vec!["aa".to_owned(), "bb".to_owned()])
    );
    assert_eq!(
        replies.get(3)["conflict"],
        true,
        "a put on a stale rev after the patch conflicts"
    );
    h.release();
    eventually("the find answered", || replies.count(100) == 1);
}

/// As in the appex: a fresh BankStore (and SQLite mirror connection) for every request, on whichever lane
/// thread runs it.
#[test]
fn a_store_per_request_stays_consistent_across_lanes() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_owned();
    let l = NativeLanes::from_handle(
        HashMap::new(),
        HashMap::new(),
        None,
        Arc::new(move |r: &Value| {
            let options = NativeProtocolOptions::default();
            native_protocol::handle(r, &store_in(&folder), Source::Safari, &options, None)
        }),
    );
    let replies = Replies::default();
    std::thread::scope(|s| {
        for i in 0..60 {
            let (l, replies) = (&l, &replies);
            let patch = json!({ "op": "patch", "upsert": [answer_json(&format!("k{i}"))] });
            let r = if i % 2 == 0 { patch } else { op("get") };
            s.spawn(move || l.submit(r, replies.to(i)));
        }
    });
    for i in 0..60 {
        assert!(
            replies.get(i)["rev"].is_i64(),
            "request {i}: {}",
            replies.get(i)
        );
    }
    let revs: BTreeSet<i64> = (0..60)
        .step_by(2)
        .filter_map(|i| replies.get(i)["rev"].as_i64())
        .collect();
    assert_eq!(revs, (1..=30).collect(), "each patch saw the one before it");
    let snapshot = store_in(dir.path()).read().unwrap();
    assert_eq!((snapshot.rev, snapshot.bank.answers.len()), (30, 30));
}

/// put, open, delete, open: each sees the one before it, the open is asked for on the submitting thread, and
/// the copy written before the delete still holds the bytes that were put.
#[test]
fn opens_stay_in_order_with_the_resume_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    let opened = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&opened);
    let open: AsyncOpen = Arc::new(move |url, done| {
        locked(&seen).push((url.to_owned(), std::thread::current().id()));
        done(true);
    });
    let l = NativeLanes::from_prepare(
        HashMap::new(),
        HashMap::new(),
        None,
        Some(open),
        Arc::new(move |r: &Value| {
            native_protocol::prepare(
                r,
                &store,
                Source::Safari,
                &NativeProtocolOptions::default(),
                true,
            )
        }),
    );
    let replies = Replies::default();
    let pdf = b"%PDF-1.4\n%first\n%%EOF\n";
    let data = crate::draft_settings::base64_encode(pdf);
    let job = "https://boards.greenhouse.io/acme/jobs/1";
    for (i, r) in [
        json!({ "op": "resumePut", "key": job, "name": "Resume.pdf", "pdf": data }),
        json!({ "op": "resumeOpen", "key": job }),
        json!({ "op": "resumeDelete", "key": job }),
        json!({ "op": "resumeOpen", "key": job }),
        json!({ "op": "draft", "request": { "question": "Why us?" } }),
    ]
    .into_iter()
    .enumerate()
    {
        l.submit(r, replies.to(i));
    }
    assert_eq!(
        replies.total(),
        5,
        "each was answered before its submit returned"
    );
    assert_eq!(replies.get(0)["ok"], true, "{}", replies.get(0));
    assert_eq!(
        replies.get(1),
        json!({ "ok": true, "name": "Resume.pdf", "bytes": pdf.len() })
    );
    assert_eq!(replies.get(2)["removed"], true);
    assert_eq!(replies.get(3)["found"], false);
    assert_eq!(replies.get(4)["code"], "unsupported");
    let opened = locked(&opened);
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].1, std::thread::current().id());
    assert_eq!(std::fs::read(&opened[0].0).unwrap(), pdf);
}
