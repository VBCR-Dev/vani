//! Port of `macos/Sources/VaniApplyKit/JobsServe.swift`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::bank_validator::BankError;
use crate::vani_process::{CancelFlag, ChildProcess};

/// `vani jobs serve`, kept running for the Jobs tab and, in the vani agent, for the browser's page
/// lookups: one process per vani binary, config and state folder, answering
/// `jobs list|stats|gaps|show|export|find|mark|note` over NDJSON on its stdin and stdout
/// (`cmd/vani/jobsserve.go`). Its result for a request is byte for byte the reply
/// `vani jobs <op> --json` prints, so a reply decodes exactly as the command's does.
///
/// It only ever makes the tab faster. It starts in the background on the first request, which,
/// like every request until serve has said hello, runs the command as before. Whenever serve
/// cannot answer a request (it is starting, it died, it speaks another protocol, it was busy, or
/// it refused the request as malformed), `ask` returns None and the caller runs the command itself.
/// A request the command itself failed is returned as the command's own error, one serve replaced
/// with a newer request as `VaniCallCancelled`, and one serve gave up on at its deadline as the
/// command's timeout, so falling back never doubles a slow wait.
///
/// `export`, `mark` and `note` write. A write is asked of serve only when serve's hello offers it,
/// and once it has been sent it never falls back to the command: a serve that dies with it open, or
/// fails inside, may have committed the write, so `ask` fails instead of letting the command run it
/// again.
///
/// `find` (the browser's "is this page a posting Vani tracks?") is the vani agent's, and goes
/// through `find`, not `ask`: a find that arrives while serve is starting waits for
/// its hello instead of starting a second vani beside it (each holds a gigabyte or more), and runs
/// the command only when serve will not answer it. A find serve refuses (E_BAD_REQUEST) is answered
/// as that failure: the command would refuse the same arguments. After the ledger was written outside serve
/// (`ledger_written`), the next find serve answers is asked with `--fresh`, so serve reads the
/// ledger before matching instead of answering from the view it keeps.
pub struct JobsServeClient {
    pub(crate) binary: PathBuf,
    pub(crate) environment: BTreeMap<String, String>,
    /// Whether this client is only ever asked `find` (the vani agent's): a serve whose hello does
    /// not offer find is then of no use, and is stopped at its hello and not started again.
    pub(crate) find_only: bool,
    state: Mutex<JobsServeState>,
    /// This client, for its reader and greeter threads, which must not keep it alive.
    me: Weak<JobsServeClient>,
}

/// What serve answered for a request: the command's reply bytes, or the command's failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobsServeClientAnswer {
    Reply(Vec<u8>),
    Failed { message: String },
}

#[derive(Default)]
struct JobsServeState {
    /// The process, from its spawn until it dies or is stopped.
    running: Option<Arc<Running>>,
    /// Whether `running` has said hello; requests go to it only then.
    ready: bool,
    /// The ops `running`'s hello offered.
    served: HashSet<String>,
    pending: HashMap<String, Arc<Waiter>>,
    next_id: u64,
    starts: usize,
    died_at: Option<Instant>,
    disabled: Option<String>,
    answered: usize,
    /// Ledger writes made outside serve (`ledger_written`), and how many of them a find serve answered
    /// with `--fresh` has covered; while the first is ahead, finds are asked fresh.
    ledger_writes: u64,
    fresh_through: u64,
}

/// One running `vani jobs serve`.
struct Running {
    process: ChildProcess,
    generation: usize,
    /// Keeps each request line whole on serve's stdin, and keeps the close from landing in the
    /// middle of a write. Never taken while the client's `state` is held.
    input: Mutex<RunningInput>,
    /// Signalled when a write ends, for the next write or a close that waits for it with a bound.
    input_free: Condvar,
}

struct RunningInput {
    /// The write end of serve's stdin; dropping it is how serve is asked to exit. None once it is
    /// closed, or while the write under way holds it.
    stdin: Option<ChildStdin>,
    writing: bool,
    /// A close asked for during a write takes effect when the write ends.
    closed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteOutcome {
    Written,
    Failed,
    TimedOut,
}

/// One request waiting for its line.
#[derive(Default)]
struct Waiter {
    answer: Mutex<WaiterAnswer>,
    done: Condvar,
}

#[derive(Default)]
enum WaiterAnswer {
    #[default]
    Waiting,
    Line(Vec<u8>),
    /// Serve died or was stopped.
    Dropped,
}

// One client per binary and paths.

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Identity {
    binary: PathBuf,
    config_path: Option<String>,
    state_dir: Option<String>,
    find_only: bool,
}

struct SharedServe {
    current: Option<(Identity, Arc<JobsServeClient>)>,
    /// Set when the process has stopped its serve to exit (`stop_shared` with `exiting`): from then on
    /// `shared` hands out clients that never start serve, so none outlives the process.
    exiting: bool,
}

static SHARED: Mutex<SharedServe> = Mutex::new(SharedServe {
    current: None,
    exiting: false,
});

impl JobsServeClient {
    /// The ops a serve must offer to be asked anything.
    pub(crate) const REQUIRED_OPS: [&'static str; 4] = ["list", "stats", "gaps", "show"];
    /// The ops serve may answer; anything else always runs the command. One past `REQUIRED_OPS`
    /// is asked only of a serve whose hello offers it, so an older vani still answers the rest.
    pub const OPS: [&'static str; 8] = [
        "list", "stats", "gaps", "show", "export", "find", "mark", "note",
    ];
    /// The find flag that has serve read the ledger before it matches. Hello names ops but no flags;
    /// the flag ships in the same vani as serve's find op, so a serve that offers find knows it. A
    /// serve that refused it would answer E_BAD_REQUEST, which is that find's answer (an error).
    /// The command is never given it: it reads the ledger every time.
    pub(crate) const FRESH_FLAG: &'static str = "--fresh";
    /// How long a find waits before asking a busy serve once more; a second E_BUSY runs the command.
    pub(crate) const BUSY_RETRY_DELAY: Duration = Duration::from_millis(250);
    /// How often a find waiting for serve's hello looks again.
    pub(crate) const HELLO_POLL: Duration = Duration::from_millis(25);
    /// The longest request line sent (`serve_max_line` in jobsserve.go); a longer request runs the
    /// command, so serve never refuses a line it cannot route back.
    pub(crate) const MAX_REQUEST_BYTES: usize = 4 << 20;
    /// The wire's major version (`jobsServeProtocol`).
    pub const PROTOCOL_VERSION: i64 = 1;
    /// How long serve may take to say hello (it opens the ledger checkpoint and the facts store
    /// first) before this start is given up.
    pub(crate) const HELLO_TIMEOUT: Duration = Duration::from_secs(60);
    /// How long after serve died a request waits before starting it again.
    pub(crate) const RESTART_BACKOFF: Duration = Duration::from_secs(2);
    /// Starts allowed per client: the first and one restart. Past them every request runs the
    /// command, and `unavailable` says why.
    pub(crate) const MAX_STARTS: usize = 2;
    /// How long a stop waits for a request line being written before it stops waiting on the writer:
    /// a write to a serve that reads lasts far less; one that lasts this long is blocked on a serve
    /// that has stopped reading.
    pub(crate) const CLOSE_WAIT: Duration = Duration::from_millis(250);
    /// The longest response line read (a 5,000-job list is about 5 MB; JobsClient caps replies at 16 MB).
    pub(crate) const MAX_LINE_BYTES: usize = 32 << 20;

    pub fn new(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        find_only: bool,
    ) -> Arc<Self> {
        Self::make(binary, config_path, state_dir, find_only, None)
    }

    /// A client that never starts serve: every request runs the command, and `unavailable` says why.
    pub(crate) fn new_disabled(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        find_only: bool,
        disabled: &str,
    ) -> Arc<Self> {
        Self::make(
            binary,
            config_path,
            state_dir,
            find_only,
            Some(disabled.to_owned()),
        )
    }

    fn make(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        find_only: bool,
        disabled: Option<String>,
    ) -> Arc<Self> {
        let environment = crate::vani_process::environment(
            config_path,
            state_dir,
            None,
            crate::demo_mode::DemoMode::root(),
        );
        Arc::new_cyclic(|me| Self {
            binary: binary.to_owned(),
            environment,
            find_only,
            state: Mutex::new(JobsServeState {
                disabled,
                ..JobsServeState::default()
            }),
            me: me.clone(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, JobsServeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The process's one serve for this binary, config and state folder. Asking for another set stops
    /// the old one: its marks and state are not the ones now asked about. `find_only` as for `new`.
    pub fn shared(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        find_only: bool,
    ) -> Arc<Self> {
        let _ = (binary, config_path, state_dir, find_only, &SHARED);
        todo!()
    }

    /// Why serve is no longer asked (it stopped twice, or speaks another protocol); None while it is.
    pub fn unavailable(&self) -> Option<String> {
        self.lock().disabled.clone()
    }

    /// Whether a request now goes to serve.
    pub fn is_ready(&self) -> bool {
        self.lock().ready
    }

    /// How many requests serve has answered (with a reply or the command's failure).
    pub fn answered(&self) -> usize {
        self.lock().answered
    }

    /// The running serve's pid, for tests that end it.
    pub(crate) fn pid(&self) -> Option<i32> {
        self.lock().running.as_ref().map(|r| r.process.pid())
    }

    /// Stops serve: its stdin is closed, so it exits once it has answered what it holds, and is
    /// terminated if it has not after the grace period. Waiting requests run the command.
    pub fn stop(&self) {
        todo!()
    }

    /// Stops serve as `stop` does and waits for it to exit: `grace` (`vani_process::TERMINATION_GRACE`)
    /// to act on its closed stdin, then SIGTERM and `grace` again, so at most `CLOSE_WAIT` and twice
    /// `grace`. For a process about to exit, which must not leave a serve holding its memory with no one
    /// to ask it anything. True when no serve of this client is left running; false when one outlived
    /// both, which is reported, not killed.
    ///
    /// There is no SIGKILL step. `vani jobs serve` exits on a closed stdin and does not catch SIGTERM
    /// (only commands that call signalContext do, and serve does not), so TERM ends it.
    pub fn stop_and_wait(&self, grace: Duration) -> bool {
        let _ = grace;
        todo!()
    }

    /// Stops the shared serve, if there is one, and waits for it to exit (`stop_and_wait`). With
    /// `exiting`, the vani agent's call before it exits, no serve is started again in this process:
    /// `shared` hands out clients that run the command (a find in that window runs it or fails).
    pub fn stop_shared(grace: Duration, exiting: bool) -> bool {
        let _ = (grace, exiting);
        todo!()
    }

    /// Begins starting the shared serve for these paths (`start`) when it is the current one or none is,
    /// and does nothing when the current serve is another's: a warm-up holding settings read before a
    /// change must not stop the serve a request has since started for the new ones. Nothing once exiting.
    pub fn warm_shared(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        find_only: bool,
    ) {
        let _ = (binary, config_path, state_dir, find_only);
        todo!()
    }

    /// Undoes `stop_shared` with `exiting`. Tests only: an exiting process never asks again.
    pub(crate) fn clear_exiting() {
        SHARED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .exiting = false;
    }

    /// Begins starting serve in the background when none is running, so the first request meets a
    /// serve already loading. Never waits for it; does nothing once serve is disabled, while it is
    /// backing off after a death, or once its starts are used up.
    pub fn start(&self) {
        todo!()
    }

    /// The ledger was written outside serve (an ingest ran the command), so the view serve keeps
    /// may predate it: the next find serve answers is asked with `--fresh`.
    pub fn ledger_written(&self) {
        self.lock().ledger_writes += 1;
    }

    /// Asks serve for `vani jobs <op> --json <args>`, with `input` as the command's stdin. None means
    /// serve cannot answer now and the caller runs the command. Fails with `VaniCallCancelled` when
    /// `cancellation` is set or serve replaced the request with a newer one, and with the command's
    /// timeout when serve gave up on it. With `writes`, a request serve took and did not settle
    /// (it died with it open, failed inside, or this wait ran out) is an error rather than None.
    pub fn ask(
        &self,
        op: &str,
        args: &[String],
        input: Option<&str>,
        writes: bool,
        timeout: Duration,
        cancellation: Option<&CancelFlag>,
    ) -> anyhow::Result<Option<JobsServeClientAnswer>> {
        let _ = (op, args, input, writes, timeout, cancellation, &self.me);
        todo!()
    }

    /// Asks serve for `vani jobs find --json <args>` within `timeout`, for a caller that must not
    /// start a second vani beside a serve that is still starting (the agent: a find may arrive while
    /// the serve it began at launch loads). Unlike `ask`, it starts serve when none is running and
    /// waits for its hello. None means serve will not answer this find and the caller runs the command
    /// in the time left: serve is disabled, backing off after a death, could not start, died or was
    /// stopped before its hello or with the request open, does not offer find, was busy twice, or
    /// refused the request. Fails with the command's timeout when the time runs out while serve starts,
    /// computes, or does not read the request (a serve that stopped reading is then ended as hung),
    /// with `VaniCallCancelled` when `cancellation` is set, and as `ask` for serve's answers.
    pub fn find(
        &self,
        args: &[String],
        timeout: Duration,
        cancellation: Option<&CancelFlag>,
    ) -> anyhow::Result<Option<JobsServeClientAnswer>> {
        let _ = (args, timeout, cancellation);
        todo!()
    }

    /// Whether `line` is serve's E_BUSY refusal of request `id`.
    pub(crate) fn is_busy(line: &[u8], id: &str) -> bool {
        serde_json::from_slice::<ServeResponse>(line)
            .is_ok_and(|r| r.id == id && !r.ok && r.error.is_some_and(|e| e.code == "E_BUSY"))
    }

    /// The error for a write serve took and did not settle: it may have committed its change.
    pub(crate) fn unsettled(name: &str, why: &str) -> BankError {
        let what = if name == "vani jobs export" {
            "It may have written its file and recorded those roles as exported; check before exporting again."
        } else {
            "The change may have been written; reload to check."
        };
        BankError::new(format!("{name} did not settle ({why}). {what}"), None)
    }

    /// Reads one response line for request `id`. Internal so tests can feed it lines. With `writes`,
    /// only a refusal serve makes before running the command (busy, bad request, too large) is None;
    /// any other line that is not the command's reply or failure is `unsettled`.
    ///
    /// With `refusal_is_answer` (a find), E_BAD_REQUEST is the answer, a failure carrying serve's
    /// message: the command parses the same arguments with the same code and would refuse them too,
    /// seconds and a gigabyte later.
    pub(crate) fn answer(
        line: &[u8],
        id: &str,
        name: &str,
        timeout: Duration,
        writes: bool,
        refusal_is_answer: bool,
    ) -> anyhow::Result<Option<JobsServeClientAnswer>> {
        let _ = (line, id, name, timeout, writes, refusal_is_answer);
        todo!()
    }

    /// The result bytes of a success line as serve writes it, `{"id":"<id>","ok":true,"result":<R>}`,
    /// without parsing <R>: a list is megabytes, and the command's own bytes are what is decoded.
    pub(crate) fn ok_result<'a>(line: &'a [u8], id: &str) -> Option<&'a [u8]> {
        let _ = (line, id);
        todo!()
    }

    /// The id a response line starts with (`{"id":"<id>",`), without parsing the line.
    pub(crate) fn line_id(line: &[u8]) -> Option<String> {
        let _ = line;
        todo!()
    }

    /// A request line, its newline included.
    pub(crate) fn request_line(id: &str, op: &str, params: &Map<String, Value>) -> Vec<u8> {
        let mut line = serde_json::json!({ "id": id, "op": op, "params": params })
            .to_string()
            .into_bytes();
        line.push(b'\n');
        line
    }

    /// Writes all of `data` to serve's blocking stdin; false on any error (EPIPE: serve is gone).
    pub(crate) fn write_all(data: &[u8], to: &mut dyn Write) -> bool {
        to.write_all(data).and_then(|()| to.flush()).is_ok()
    }
}

impl Drop for JobsServeClient {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ServeResponse {
    pub(crate) id: String,
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) error: Option<ServeError>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ServeError {
    pub(crate) code: String,
    pub(crate) message: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct HelloResponse {
    pub(crate) id: String,
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) result: Option<Hello>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Hello {
    pub(crate) protocol: i64,
    pub(crate) ops: Vec<String>,
}
