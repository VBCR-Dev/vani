//! Ports `NativeLanes.swift`: a serial lane for each kind of browser request.

// Which requests may wait for which. The Safari appex receives its messages one at a time, so a
// handler that answers each one before taking the next makes a bank read wait behind any op that
// goes to the agent (a `vani jobs find` can hold the hop for its whole 5 s). NativeLanes gives each
// kind of work a serial lane of its own:
//
//   store    the bank, the resume/cover files and everything else that answered inline before: opening
//            Preview (resumeOpen, resumeOpenData, coverOpen), draft (rare, asked for by the owner, and in
//            Safari answered at once), unknown or malformed requests. Run inside submit,
//            on one serial queue, so they keep the order they arrived in (put, patch, get, an open
//            beside a delete) and are answered before submit returns, on submit's thread, exactly as
//            when the handler ran them inline.
//   lookup   jobFind and jobMark. One lane, one at a time: each runs `vani jobs` (about 1.5 GB) in the
//            agent, and this lane is what keeps page scans from starting several at once.
//   jobs     jobStart and jobResult: a hop to the agent's job table, which answers at once.
//   similar  Fill's meaning check, `vani answers similar` in the agent (up to 9 s).
//   ingest   jobsIngest, `vani jobs ingest` (up to 35 s). Its own lane: behind it a jobMark would
//            outlive the extension's 10 s, and in front of it nothing it waits for is shared.
//   contacts `vani contacts` short ops (get/put/list/import, up to 8 s host / 13 s XPC).
//            Its own async lane with a 15 s wait limit so short lookups never sit behind 45 s choose calls.
//   contactsChoose `vani contacts` choose ops (up to 45 s host / 50 s XPC).
//            Its own async lane so slow `choose` calls never block `Store` or short `Contacts` ops.
//
// Every lane except store runs on its own serial queue; its reply is handed to `reply_queue` when one
// is given (the appex's main queue, where Safari's requests have always been completed), else sent
// from the lane's queue. Each lane holds a
// bounded number of requests (running plus waiting); one more is answered at once with code "busy"
// and never runs. A request that waited in its lane past the extension's own deadline for it is
// answered "busy" instead of run: its caller has gone, and running it would still start a `vani`.
// Every request gets exactly one reply.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::mpsc::{self, SendError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::native_protocol::NativeProtocolHandleOutcome;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NativeLanesLane {
    Store,
    Lookup,
    Jobs,
    Similar,
    Ingest,
    Contacts,
    ContactsChoose,
}

impl NativeLanesLane {
    pub const ALL_CASES: [Self; 7] = [
        Self::Store,
        Self::Lookup,
        Self::Jobs,
        Self::Similar,
        Self::Ingest,
        Self::Contacts,
        Self::ContactsChoose,
    ];

    /// The name a busy or stale reply uses.
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Lookup => "lookup",
            Self::Jobs => "jobs",
            Self::Similar => "similar",
            Self::Ingest => "ingest",
            Self::Contacts => "contacts",
            Self::ContactsChoose => "contactsChoose",
        }
    }
}

type Work = Box<dyn FnOnce() + Send>;

/// Where a reply from a lane other than store is delivered (the UI's main queue, say). It must run each
/// piece of work later and in order, never inside the call: no lane ever waits on it.
pub type ReplyQueue = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// Synchronous handler for one native-messaging request.
pub type RequestHandler = Arc<dyn Fn(&Value) -> Map<String, Value> + Send + Sync>;

/// Asynchronous Preview launcher used when `prepare` returns `DeferredOpen`. Calls its completion with
/// `true` if Preview opened the file, or `false` on error. The completion is `FnOnce`, so a deferred
/// reply is delivered at most once.
pub type AsyncOpen = Arc<dyn Fn(&Path, Box<dyn FnOnce(bool) + Send>) + Send + Sync>;

/// One lane: what runs its work, and how much it holds.
struct Queue {
    runs: Runs,
    limit: usize,
    max_wait: Option<Duration>,
    /// Running plus waiting.
    held: Mutex<usize>,
}

enum Runs {
    /// On the submitting thread, one at a time and in the order they came (store).
    Inline(Turns),
    /// On a thread that runs what it is sent in order, and ends when the lanes are dropped.
    Thread(Sender<Work>),
}

impl Queue {
    fn new(lane: NativeLanesLane, limit: usize, max_wait: Option<Duration>) -> Self {
        let runs = if lane == NativeLanesLane::Store {
            Runs::Inline(Turns::default())
        } else {
            let (work, waiting) = mpsc::channel::<Work>();
            std::thread::spawn(move || waiting.into_iter().for_each(|work| work()));
            Runs::Thread(work)
        };
        Self {
            runs,
            limit: limit.max(1),
            max_wait,
            held: Mutex::new(0),
        }
    }

    fn admit(&self) -> bool {
        let mut held = locked(&self.held);
        let admitted = *held < self.limit;
        *held += usize::from(admitted);
        admitted
    }

    fn leave(&self) {
        *locked(&self.held) -= 1;
    }
}

/// A lock taken in the order it was asked for, which `Mutex` does not promise.
#[derive(Default)]
struct Turns {
    /// The next number to give out, and the one whose turn it is.
    numbers: Mutex<(u64, u64)>,
    moved: Condvar,
}

impl Turns {
    /// `body` must not panic: the next turn would never come.
    fn take<T>(&self, body: impl FnOnce() -> T) -> T {
        let mut numbers = locked(&self.numbers);
        let mine = numbers.0;
        numbers.0 += 1;
        let numbers = self.moved.wait_while(numbers, |n| n.1 != mine);
        drop(numbers.unwrap_or_else(PoisonError::into_inner));
        let out = body();
        locked(&self.numbers).1 += 1;
        self.moved.notify_all();
        out
    }
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

type Reply = Box<dyn FnOnce(Map<String, Value>) + Send>;

/// Sends a reply on `queue` when there is one, else here.
fn deliver(queue: Option<&ReplyQueue>, reply: Reply, answer: Map<String, Value>) {
    match queue {
        Some(queue) => queue(Box::new(move || reply(answer))),
        None => reply(answer),
    }
}

/// See the notes at the top of this file.
pub struct NativeLanes {
    queues: HashMap<NativeLanesLane, Arc<Queue>>,
    prepare: Arc<dyn Fn(&Value) -> NativeProtocolHandleOutcome + Send + Sync>,
    async_open: Option<AsyncOpen>,
    reply_queue: Option<ReplyQueue>,
}

impl NativeLanes {
    /// The lane of a request. Anything that is not an object with a known op (malformed, unknown, an op
    /// this side does not have) is answered from the request alone, so it goes to the store lane.
    pub fn lane(request: &Value) -> NativeLanesLane {
        let Some(op) = request.get("op").and_then(Value::as_str) else {
            return NativeLanesLane::Store;
        };
        match op {
            "jobFind" | "jobMark" => NativeLanesLane::Lookup,
            "jobStart" | "jobResult" => NativeLanesLane::Jobs,
            "similar" => NativeLanesLane::Similar,
            "jobsIngest" | "diagnosticBundleChunk" | "diagnosticBundleFinish" => {
                NativeLanesLane::Ingest
            }
            "contacts" => match request
                .get("request")
                .and_then(|r| r.get("op"))
                .and_then(Value::as_str)
            {
                Some("choose") => NativeLanesLane::ContactsChoose,
                _ => NativeLanesLane::Contacts,
            },
            _ => NativeLanesLane::Store,
        }
    }

    /// Requests a lane holds, running plus waiting. A request past these is refused at once; one that
    /// waited past maxWaits is refused when its turn comes, so a cap only has to cover a burst.
    ///   lookup         4: a page and its frames each ask once (content.ts asks one at a time per frame), and
    ///                  a find is about 1 s; under load a hop takes up to 5 s and the 10 s wait refuses the rest.
    ///   jobs           16: the hop is milliseconds once the agent is up (10 s cold); a "busy" poll is asked
    ///                  again with backoff (suggestjob.ts TRANSIENT_POLL), and this lane refuses only a runaway.
    ///   similar        2: 10 s against up to 9 s, but 1 to 4 s is usual; a refusal reads as "did not run".
    ///   ingest         2: a crawl sends one batch at a time and waits for it.
    ///   contacts       16: a Fill asks several known keys; refuses only a runaway.
    ///   contactsChoose 16: a Fill asks up to 8 choose calls; refuses only a runaway.
    ///   store          64: the extension's own bound on calls pending on one port (nativeport.ts maxQueued).
    pub fn default_limits() -> HashMap<NativeLanesLane, usize> {
        HashMap::from([
            (NativeLanesLane::Store, 64),
            (NativeLanesLane::Lookup, 4),
            (NativeLanesLane::Jobs, 16),
            (NativeLanesLane::Similar, 2),
            (NativeLanesLane::Ingest, 2),
            (NativeLanesLane::Contacts, 16),
            (NativeLanesLane::ContactsChoose, 16),
        ])
    }

    /// How long a request may wait in its lane before it starts: bounded by the extension's deadline
    /// for each op (background.ts NATIVE_OP_BUDGET_MS: lookup 10 s, jobs 4 s queue wait + 10 s XPC < 15 s,
    /// similar 10 s, ingest 40 s, contacts short 15 s, contacts choose 45 s). The store lane runs inline
    /// and never waits in a queue of its own.
    pub fn default_max_waits() -> HashMap<NativeLanesLane, Duration> {
        HashMap::from([
            (NativeLanesLane::Lookup, Duration::from_secs(10)),
            (NativeLanesLane::Jobs, Duration::from_secs(4)),
            (NativeLanesLane::Similar, Duration::from_secs(10)),
            (NativeLanesLane::Ingest, Duration::from_secs(40)),
            (NativeLanesLane::Contacts, Duration::from_secs(15)),
            (NativeLanesLane::ContactsChoose, Duration::from_secs(45)),
        ])
    }

    /// `handle` answers one request synchronously (e.g. `native_protocol::handle`). It is called for a
    /// store request on the store queue and for any other on its lane's queue, never for a refused one.
    /// `limits` and `max_waits` replace the defaults lane by lane. `reply_queue` is where a reply from a lane
    /// other than store is delivered, always with async: no lane queue ever waits on it, so a caller that
    /// waits on the store lane from that queue cannot deadlock with it.
    pub fn from_handle(
        limits: HashMap<NativeLanesLane, usize>,
        max_waits: HashMap<NativeLanesLane, Duration>,
        reply_queue: Option<ReplyQueue>,
        handle: RequestHandler,
    ) -> Self {
        Self::from_prepare(
            limits,
            max_waits,
            reply_queue,
            None,
            Arc::new(move |request| NativeProtocolHandleOutcome::Reply(handle(request))),
        )
    }

    /// `prepare` answers one request with `NativeProtocolHandleOutcome`. When `DeferredOpen` is
    /// returned on `Store`, the store lane releases immediately after the file lookup and temp copy
    /// finish, and `open_resume` runs asynchronously with its single reply delivered on `reply_queue`.
    pub fn from_prepare(
        limits: HashMap<NativeLanesLane, usize>,
        max_waits: HashMap<NativeLanesLane, Duration>,
        reply_queue: Option<ReplyQueue>,
        open_resume: Option<AsyncOpen>,
        prepare: Arc<dyn Fn(&Value) -> NativeProtocolHandleOutcome + Send + Sync>,
    ) -> Self {
        let mut all_limits = Self::default_limits();
        all_limits.extend(limits);
        let mut all_waits = Self::default_max_waits();
        all_waits.extend(max_waits);
        let queues = all_limits
            .into_iter()
            .map(|(lane, limit)| {
                (
                    lane,
                    Arc::new(Queue::new(lane, limit, all_waits.get(&lane).copied())),
                )
            })
            .collect();
        Self {
            queues,
            prepare,
            async_open: open_resume,
            reply_queue,
        }
    }

    /// The reply to a request its lane had no room for.
    pub fn busy(lane: NativeLanesLane, limit: usize) -> Map<String, Value> {
        busy_reply(format!(
            "Vani Apply is busy: {limit} earlier {} request(s) are still being answered; try again",
            lane.raw_value()
        ))
    }

    /// The reply to a request that waited in its lane past the extension's deadline for it.
    pub fn stale(lane: NativeLanesLane, waited: Duration) -> Map<String, Value> {
        busy_reply(format!(
            "Vani Apply was busy: this {} request waited {} s and did not run; try again",
            lane.raw_value(),
            waited.as_secs_f64().round()
        ))
    }

    /// Answer `request` through `reply`, exactly once. A store request and a refused one are answered on the
    /// caller's thread before this returns; any other is answered later on `reply_queue` (or its lane's queue).
    pub fn submit(&self, request: Value, reply: impl FnOnce(Map<String, Value>) + Send + 'static) {
        let lane = Self::lane(&request);
        let Some(q) = self.queues.get(&lane) else {
            return reply(Map::from_iter([(
                "error".to_owned(),
                "no lane for this request".into(),
            )]));
        };
        if !q.admit() {
            return reply(Self::busy(lane, q.limit));
        }
        match &q.runs {
            Runs::Inline(turns) => {
                let outcome = turns.take(|| answer(&self.prepare, &request));
                q.leave();
                finish(
                    outcome,
                    self.async_open.as_ref(),
                    None,
                    self.reply_queue.as_ref(),
                    Box::new(reply),
                );
            }
            Runs::Thread(work) => {
                let admitted = Instant::now();
                let held = Arc::clone(q);
                let prepare = Arc::clone(&self.prepare);
                let (open, queue) = (self.async_open.clone(), self.reply_queue.clone());
                let run: Work = Box::new(move || {
                    let waited = admitted.elapsed();
                    let outcome = if held.max_wait.is_some_and(|most| waited > most) {
                        NativeProtocolHandleOutcome::Reply(Self::stale(lane, waited))
                    } else {
                        answer(&prepare, &request)
                    };
                    held.leave();
                    finish(
                        outcome,
                        open.as_ref(),
                        queue.as_ref(),
                        queue.as_ref(),
                        Box::new(reply),
                    );
                });
                // A lane whose thread is gone (a reply panicked on it) still answers, here.
                if let Err(SendError(run)) = work.send(run) {
                    run();
                }
            }
        }
    }
}

/// `prepare`'s outcome. A request whose handler panics is refused like any other, so it still gets its one
/// reply, and the lane goes on to the next.
fn answer(
    prepare: &Arc<dyn Fn(&Value) -> NativeProtocolHandleOutcome + Send + Sync>,
    request: &Value,
) -> NativeProtocolHandleOutcome {
    catch_unwind(AssertUnwindSafe(|| prepare(request))).unwrap_or_else(|_| {
        let error = Value::from("Vani Apply could not answer this request");
        NativeProtocolHandleOutcome::Reply(Map::from_iter([("error".to_owned(), error)]))
    })
}

/// Sends an outcome's one reply: on `queue`, or on `opened_queue` when the file was opened first.
fn finish(
    outcome: NativeProtocolHandleOutcome,
    open: Option<&AsyncOpen>,
    queue: Option<&ReplyQueue>,
    opened_queue: Option<&ReplyQueue>,
    reply: Reply,
) {
    match (outcome, open) {
        (NativeProtocolHandleOutcome::Reply(answer), _) => deliver(queue, reply, answer),
        (NativeProtocolHandleOutcome::DeferredOpen(prepared), None) => {
            deliver(queue, reply, prepared.failure_reply());
        }
        (NativeProtocolHandleOutcome::DeferredOpen(prepared), Some(open)) => {
            let queue = opened_queue.cloned();
            let url = prepared.url.clone();
            let done = move |opened| deliver(queue.as_ref(), reply, prepared.reply(opened));
            open(&url, Box::new(done));
        }
    }
}

fn busy_reply(error: String) -> Map<String, Value> {
    Map::from_iter([
        ("error".to_owned(), Value::from(error)),
        ("code".to_owned(), Value::from("busy")),
    ])
}

#[cfg(test)]
mod tests;
