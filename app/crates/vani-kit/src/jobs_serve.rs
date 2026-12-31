//! Port of `macos/Sources/VaniApplyKit/JobsServe.swift`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::bank_validator::BankError;
use crate::bridge::{SendError, ServeKey, ServeLauncher, ServeTransport};
use crate::vani_process::{
    CancelFlag, ChildProcess, Deadline, TERMINATION_GRACE, VaniCallCancelled, command,
    did_not_finish, start,
};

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
    launcher: ServeLauncher,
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
    transport: Arc<dyn ServeTransport>,
    generation: usize,
    /// Set while a request line is being sent, which keeps each line whole on serve's stdin.
    /// Never waited for while the client's `state` is held.
    sending: Mutex<bool>,
    /// Signalled when a line has been sent, for the next, which waits for it with a bound.
    sent: Condvar,
    /// Set when serve has no more lines to give: it has exited, or its transport was closed.
    ended: Mutex<bool>,
    ended_changed: Condvar,
}

impl Running {
    fn new(transport: Arc<dyn ServeTransport>, generation: usize) -> Self {
        Self {
            transport,
            generation,
            sending: Mutex::new(false),
            sent: Condvar::new(),
            ended: Mutex::new(false),
            ended_changed: Condvar::new(),
        }
    }

    /// Sends one whole line by `deadline`: `Failed` when serve is gone, `TimedOut` when another line
    /// was being sent until `deadline` or this one was still under way then. A line takes that long
    /// only while serve does not read its stdin, so one still under way at `deadline` calls `stalled`.
    fn write(&self, line: &[u8], deadline: Deadline, stalled: impl FnOnce()) -> WriteOutcome {
        let (mut sending, _) = self
            .sent
            .wait_timeout_while(lock(&self.sending), deadline.left(), |sending| *sending)
            .unwrap_or_else(PoisonError::into_inner);
        if *sending {
            return WriteOutcome::TimedOut;
        }
        *sending = true;
        drop(sending);
        let outcome = self.transport.send_line(line, deadline.left());
        *lock(&self.sending) = false;
        self.sent.notify_one();
        match outcome {
            Ok(()) => WriteOutcome::Written,
            Err(SendError::Closed) => WriteOutcome::Failed,
            Err(SendError::TimedOut) => {
                stalled();
                WriteOutcome::TimedOut
            }
        }
    }

    fn end(&self) {
        *lock(&self.ended) = true;
        self.ended_changed.notify_all();
    }

    fn wait_end(&self, within: Duration) -> bool {
        *self
            .ended_changed
            .wait_timeout_while(lock(&self.ended), within, |ended| !*ended)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteOutcome {
    Written,
    Failed,
    TimedOut,
}

/// What became of a request handed to serve.
enum SendOutcome {
    Sent(String, Arc<Waiter>),
    /// Serve is not to be asked now: disabled, backing off after a death, not ready, not offering
    /// the op, or the request is longer than serve reads.
    NotAsked,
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

impl Waiter {
    fn settle(&self, answer: WaiterAnswer) {
        *lock(&self.answer) = answer;
        self.done.notify_all();
    }

    /// What it was settled with, `Waiting` when nothing was within `timeout`.
    fn wait(&self, timeout: Duration) -> WaiterAnswer {
        let (mut answer, _) = self
            .done
            .wait_timeout_while(lock(&self.answer), timeout, |a| {
                matches!(a, WaiterAnswer::Waiting)
            })
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut answer)
    }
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
        Self::new_with_launcher(binary, config_path, state_dir, find_only, child_launcher())
    }

    /// A client whose serve `launcher` starts, for one that is no child process (the bridge's).
    pub fn new_with_launcher(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        find_only: bool,
        launcher: ServeLauncher,
    ) -> Arc<Self> {
        Self::make(binary, config_path, state_dir, find_only, launcher, None)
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
            child_launcher(),
            Some(disabled.to_owned()),
        )
    }

    fn make(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        find_only: bool,
        launcher: ServeLauncher,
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
            launcher,
            state: Mutex::new(JobsServeState {
                disabled,
                ..JobsServeState::default()
            }),
            me: me.clone(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, JobsServeState> {
        lock(&self.state)
    }

    /// The process's one serve for this binary, config and state folder. Asking for another set stops
    /// the old one: its marks and state are not the ones now asked about. `find_only` as for `new`.
    pub fn shared(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        find_only: bool,
    ) -> Arc<Self> {
        let id = Identity::new(binary, config_path, state_dir, find_only);
        let mut shared = lock(&SHARED);
        if shared.exiting {
            return Self::new_disabled(
                binary,
                config_path,
                state_dir,
                find_only,
                "this process is exiting; each Jobs request runs its command",
            );
        }
        match &shared.current {
            Some((have, client)) if *have == id => return Arc::clone(client),
            // A caller (or a warm-up) may still hold the replaced client: it must not start a serve that
            // nothing would track or stop. Its requests run the command from now on.
            Some((_, client)) => {
                client.retire(
                    "replaced by a serve for other settings; each Jobs request runs its command",
                );
                client.stop();
            }
            None => {}
        }
        let client = Self::new_with_launcher(
            binary,
            config_path,
            state_dir,
            find_only,
            host_launcher(binary),
        );
        shared.current = Some((id, Arc::clone(&client)));
        client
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

    /// Stops serve: its stdin is closed, so it exits once it has answered what it holds, and is
    /// terminated if it has not after the grace period. Waiting requests run the command.
    pub fn stop(&self) {
        if let Some(running) = self.detach() {
            running.transport.close();
        }
    }

    /// Takes the running serve out of use and releases every waiting request; returns it, still to
    /// be closed.
    fn detach(&self) -> Option<Arc<Running>> {
        let mut state = self.lock();
        state.ready = false;
        for waiter in std::mem::take(&mut state.pending).into_values() {
            waiter.settle(WaiterAnswer::Dropped);
        }
        state.running.take()
    }

    /// Disables this client for good (`unavailable` says `why`): it starts no serve again.
    fn retire(&self, why: &str) {
        self.lock().disabled.get_or_insert_with(|| why.to_owned());
    }

    /// Stops serve as `stop` does and waits for it to exit, at most `CLOSE_WAIT` and twice `grace`:
    /// with `vani_process::TERMINATION_GRACE`, the time its transport gives it to act on its closed
    /// stdin and then on SIGTERM. For a process about to exit, which must not leave a serve holding its memory with no one
    /// to ask it anything. True when no serve of this client is left running; false when one outlived
    /// both, which is reported, not killed.
    ///
    /// There is no SIGKILL step. `vani jobs serve` exits on a closed stdin and does not catch SIGTERM
    /// (only commands that call signalContext do, and serve does not), so TERM ends it.
    pub fn stop_and_wait(&self, grace: Duration) -> bool {
        let Some(running) = self.detach() else {
            return true;
        };
        running.transport.close();
        running.wait_end(Self::CLOSE_WAIT.saturating_add(grace.saturating_mul(2)))
    }

    /// Stops the shared serve, if there is one, and waits for it to exit (`stop_and_wait`). With
    /// `exiting`, the vani agent's call before it exits, no serve is started again in this process:
    /// `shared` hands out clients that run the command (a find in that window runs it or fails).
    pub fn stop_shared(grace: Duration, exiting: bool) -> bool {
        let client = {
            let mut shared = lock(&SHARED);
            shared.exiting |= exiting;
            shared.current.take().map(|(_, client)| client)
        };
        let Some(client) = client else { return true };
        // A caller may already hold this client: once exiting, it must not start a serve after the
        // one stopped here, which nothing would then stop. Disabled first, so a start either lands
        // before the detach (and is stopped with it) or is refused.
        if exiting {
            client.retire("this process is exiting; each Jobs request runs its command");
        }
        client.stop_and_wait(grace)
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
        let id = Identity::new(binary, config_path, state_dir, find_only);
        let client = {
            let mut shared = lock(&SHARED);
            if shared.exiting {
                return;
            }
            match &shared.current {
                Some((have, client)) if *have == id => Arc::clone(client),
                Some(_) => return,
                None => {
                    let client = Self::new(binary, config_path, state_dir, find_only);
                    shared.current = Some((id, Arc::clone(&client)));
                    client
                }
            }
        };
        client.start();
    }

    /// Undoes `stop_shared` with `exiting`. Tests only: an exiting process never asks again.
    #[cfg(test)]
    pub(crate) fn clear_exiting() {
        lock(&SHARED).exiting = false;
    }

    /// Begins starting serve in the background when none is running, so the first request meets a
    /// serve already loading. Never waits for it; does nothing once serve is disabled, while it is
    /// backing off after a death, or once its starts are used up.
    pub fn start(&self) {
        self.start_locked(&mut self.lock());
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
        let name = format!("vani jobs {op}");
        // As `vani_process::run`: a call cancelled before it began starts nothing.
        cancel_check(cancellation, &name)?;
        if !Self::OPS.contains(&op) {
            return Ok(None);
        }
        let mut params = Map::from_iter([("args".to_owned(), json!(args))]);
        if let Some(input) = input {
            params.insert("input".to_owned(), input.into());
        }
        let call = Call {
            op,
            name: &name,
            writes,
            refusal_is_answer: false,
            timeout,
            deadline: Deadline::after(timeout),
            cancellation,
        };
        match self.exchange(&call, &params)? {
            Some((id, line)) => self.settle(&line, &id, &call),
            None => Ok(None),
        }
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
        let name = "vani jobs find";
        let call = Call {
            op: "find",
            name,
            writes: false,
            refusal_is_answer: true,
            timeout,
            deadline: Deadline::after(timeout),
            cancellation,
        };
        cancel_check(cancellation, name)?;
        if !self.await_hello(&call)? {
            return Ok(None);
        }
        let (offered, writes, fresh) = {
            let state = self.lock();
            (
                state.served.contains("find"),
                state.ledger_writes,
                state.ledger_writes > state.fresh_through,
            )
        };
        if !offered {
            return Ok(None);
        }
        let mut args = args.to_vec();
        if fresh {
            args.push(Self::FRESH_FLAG.to_owned());
        }
        let params = Map::from_iter([("args".to_owned(), json!(args))]);
        let mut exchanged = self.exchange(&call, &params)?;
        // Busy is serve's four requests running: once more after a pause, never in a loop.
        if let Some((id, line)) = &exchanged
            && Self::is_busy(line, id)
            && call.deadline.left() > Self::BUSY_RETRY_DELAY
        {
            std::thread::sleep(Self::BUSY_RETRY_DELAY);
            exchanged = self.exchange(&call, &params)?;
        }
        let Some((id, line)) = exchanged else {
            return Ok(None);
        };
        let answer = self.settle(&line, &id, &call)?;
        if fresh && matches!(answer, Some(JobsServeClientAnswer::Reply(_))) {
            // Serve read the ledger and matched: the writes counted when the find was sent are
            // covered. A failed find may have failed before it read anything, so it covers none.
            let mut state = self.lock();
            state.fresh_through = state.fresh_through.max(writes);
        }
        Ok(answer)
    }

    /// Waits until serve has said hello, starting it when none is running. False when serve will not
    /// answer now: disabled, backing off after a death, its start failed, or the serve this call waited
    /// for died, was stopped or gave up before its hello. Fails with the command's timeout when the
    /// deadline passes while serve is still starting.
    fn await_hello(&self, call: &Call) -> anyhow::Result<bool> {
        let generation = {
            let mut state = self.lock();
            self.start_locked(&mut state);
            match &state.running {
                Some(running) => running.generation,
                None => return Ok(false),
            }
        };
        loop {
            {
                let state = self.lock();
                let alive = state.disabled.is_none()
                    && state
                        .running
                        .as_ref()
                        .is_some_and(|r| r.generation == generation);
                if !alive {
                    return Ok(false);
                }
                if state.ready {
                    return Ok(true);
                }
            }
            cancel_check(call.cancellation, call.name)?;
            if call.deadline.passed() {
                return Err(call.timed_out());
            }
            std::thread::sleep(Self::HELLO_POLL);
        }
    }

    /// Sends a request to a serve that has said hello and waits for its line until the deadline. None
    /// when serve was not asked (`SendOutcome::NotAsked`) or, for a read, died with the request open.
    fn exchange(
        &self,
        call: &Call,
        params: &Map<String, Value>,
    ) -> anyhow::Result<Option<(String, Vec<u8>)>> {
        let (id, waiter) = match self.send(call, params) {
            SendOutcome::Sent(id, waiter) => (id, waiter),
            SendOutcome::NotAsked => return Ok(None),
            // The line was not written whole (serve was not reading), so serve never ran it.
            SendOutcome::TimedOut => return Err(call.timed_out()),
        };
        loop {
            match waiter.wait(Duration::from_millis(25)) {
                WaiterAnswer::Line(line) => return Ok(Some((id, line))),
                WaiterAnswer::Dropped if call.writes => {
                    let why = "vani jobs serve stopped before it answered";
                    return Err(Self::unsettled(call.name, why).into());
                }
                WaiterAnswer::Dropped => return Ok(None),
                WaiterAnswer::Waiting => {}
            }
            let cancelled = cancel_check(call.cancellation, call.name);
            if cancelled.is_err() || call.deadline.passed() {
                self.lock().pending.remove(&id);
                cancelled?;
                if call.writes {
                    let why = format!("it did not answer within {} s", call.timeout.as_secs());
                    return Err(Self::unsettled(call.name, &why).into());
                }
                return Err(call.timed_out());
            }
        }
    }

    /// Reads serve's line for request `id` (`answer`) and counts it when serve answered.
    fn settle(
        &self,
        line: &[u8],
        id: &str,
        call: &Call,
    ) -> anyhow::Result<Option<JobsServeClientAnswer>> {
        let answer = Self::answer(
            line,
            id,
            call.name,
            call.timeout,
            call.writes,
            call.refusal_is_answer,
        )?;
        if answer.is_some() {
            self.lock().answered += 1;
        }
        Ok(answer)
    }

    /// Writes the request to a serve that has said hello and registers its waiter. With no serve
    /// running, one is begun in the background.
    fn send(&self, call: &Call, params: &Map<String, Value>) -> SendOutcome {
        let (running, id, waiter, line) = {
            let mut state = self.lock();
            if state.disabled.is_some() {
                return SendOutcome::NotAsked;
            }
            let Some(running) = state.running.clone() else {
                self.start_locked(&mut state);
                return SendOutcome::NotAsked;
            };
            if !state.ready || !state.served.contains(call.op) {
                return SendOutcome::NotAsked;
            }
            state.next_id += 1;
            let id = state.next_id.to_string();
            let line = Self::request_line(&id, call.op, params);
            if line.len() >= Self::MAX_REQUEST_BYTES {
                return SendOutcome::NotAsked;
            }
            let waiter = Arc::new(Waiter::default());
            state.pending.insert(id.clone(), Arc::clone(&waiter));
            (running, id, waiter, line)
        };
        match self.write_request(&line, &id, &running, call.deadline) {
            WriteOutcome::Written => SendOutcome::Sent(id, waiter),
            WriteOutcome::Failed => SendOutcome::NotAsked,
            WriteOutcome::TimedOut => SendOutcome::TimedOut,
        }
    }

    /// Writes a request line to serve, whole, without holding `state`: serve reads stdin only while
    /// it can write stdout, and stdout is read by a thread that needs `state`. A failed write means
    /// serve is gone; the request runs the command. A write still under way at `deadline` means serve
    /// has stopped reading: it is taken as hung and ended as a death is (`died`, so a restart
    /// counts against `MAX_STARTS`). A serve that reads but answers late is not
    /// ended: its write is long done, and the wait for its line runs out as a timeout.
    fn write_request(
        &self,
        line: &[u8],
        id: &str,
        to: &Running,
        deadline: Deadline,
    ) -> WriteOutcome {
        let outcome = to.write(line, deadline, || self.died(to.generation));
        if outcome != WriteOutcome::Written {
            self.lock().pending.remove(id);
        }
        if outcome == WriteOutcome::Failed {
            self.died(to.generation);
        }
        outcome
    }

    /// Spawns serve and asks for its hello on a thread of its own; requests run the command until
    /// it answers. Nothing when one is running, or this client is disabled.
    fn start_locked(&self, state: &mut JobsServeState) {
        if state.running.is_some()
            || state.disabled.is_some()
            || state
                .died_at
                .is_some_and(|at| at.elapsed() < Self::RESTART_BACKOFF)
        {
            return;
        }
        if state.starts >= Self::MAX_STARTS {
            state.disabled = Some(
                "vani jobs serve stopped twice; each Jobs request runs its command instead"
                    .to_owned(),
            );
            return;
        }
        state.starts += 1;
        let key = ServeKey {
            binary: self.binary.clone(),
            environment: self.environment.clone().into_iter().collect(),
        };
        let Ok(transport) = (self.launcher)(&key) else {
            state.died_at = Some(Instant::now());
            return;
        };
        let running = Arc::new(Running::new(transport, state.starts));
        state.running = Some(Arc::clone(&running));
        state.ready = false;
        state.next_id += 1;
        let id = state.next_id.to_string();
        let waiter = Arc::new(Waiter::default());
        state.pending.insert(id.clone(), Arc::clone(&waiter));

        let (client, read) = (self.me.clone(), Arc::clone(&running));
        let reader = spawn("vani-serve-reader", move || Self::read(&client, &read));
        let (client, greeted) = (self.me.clone(), Arc::clone(&running));
        let greeter = reader.and_then(|()| {
            spawn("vani-serve-hello", move || {
                Self::greet(&client, &greeted, &id, &waiter);
            })
        });
        if greeter.is_err() {
            Self::died_locked(state, running.generation);
            // Not here: `state` is held, and a close may wait.
            let _ = spawn("vani-serve-close", move || running.transport.close());
        }
    }

    /// Asks for serve's hello, waits for it and marks serve ready, or stops it: a serve that does not
    /// say hello, or speaks another protocol, is not asked anything. It holds the client only while it
    /// uses it, so a client let go meanwhile is dropped, which releases `waiter`.
    fn greet(client: &Weak<Self>, running: &Running, id: &str, waiter: &Waiter) {
        let params = Map::from_iter([
            ("protocol".to_owned(), Self::PROTOCOL_VERSION.into()),
            ("host".to_owned(), "VaniApply".into()),
        ]);
        let line = Self::request_line(id, "hello", &params);
        let deadline = Deadline::after(Self::HELLO_TIMEOUT);
        let outcome = running.write(&line, deadline, || {});
        if outcome == WriteOutcome::Written {
            let answer = waiter.wait(Self::HELLO_TIMEOUT);
            if let Some(client) = client.upgrade() {
                client.greeted(running, id, answer);
            }
        } else if let Some(client) = client.upgrade() {
            client.lock().pending.remove(id);
            client.died(running.generation);
        }
    }

    fn greeted(&self, running: &Running, id: &str, answer: WaiterAnswer) {
        let hello = match answer {
            WaiterAnswer::Line(line) => serde_json::from_slice::<HelloResponse>(&line)
                .ok()
                .filter(|h| h.id == id && h.ok)
                .and_then(|h| h.result),
            _ => None,
        };
        let mut state = self.lock();
        state.pending.remove(id);
        if state
            .running
            .as_ref()
            .is_none_or(|r| r.generation != running.generation)
        {
            return; // stopped or died meanwhile
        }
        if let Some(hello) = hello {
            let offers = |op: &str| hello.ops.iter().any(|o| o == op);
            if hello.protocol != Self::PROTOCOL_VERSION
                || !Self::REQUIRED_OPS.iter().all(|op| offers(op))
            {
                state.disabled = Some(format!(
                    "vani jobs serve speaks protocol {}; this app speaks {}. Rebuild the app.",
                    hello.protocol,
                    Self::PROTOCOL_VERSION
                ));
            } else if self.find_only && !offers("find") {
                state.disabled = Some(
                    "vani jobs serve does not offer find; each find runs its command. Rebuild the app."
                        .to_owned(),
                );
            } else {
                state.served = hello.ops.into_iter().collect();
                state.ready = true;
                return;
            }
        }
        let gone = Self::died_locked(&mut state, running.generation);
        drop(state);
        if let Some(gone) = gone {
            gone.transport.close();
        }
    }

    /// Reads response lines until serve's stdout ends, handing each to its waiter.
    fn read(client: &Weak<Self>, running: &Running) {
        while let Some(line) = running.transport.next_line(Self::MAX_LINE_BYTES) {
            let Some(client) = client.upgrade() else {
                continue; // the client's drop closes the transport, which ends the lines
            };
            let waiter = Self::line_id(&line).and_then(|id| client.lock().pending.remove(&id));
            if let Some(waiter) = waiter {
                waiter.settle(WaiterAnswer::Line(line));
            }
        }
        running.end();
        if let Some(client) = client.upgrade() {
            client.died(running.generation);
        }
    }

    /// Serve `generation` died or was given up: every waiting request runs the command, and a
    /// later one may start serve again after the backoff.
    fn died(&self, generation: usize) {
        let gone = Self::died_locked(&mut self.lock(), generation);
        // Closed without `state`: a write under way may need serve's reader, which takes it, to finish.
        if let Some(gone) = gone {
            gone.transport.close();
        }
    }

    /// `died`, with `state` held: returns the serve, still to be closed.
    fn died_locked(state: &mut JobsServeState, generation: usize) -> Option<Arc<Running>> {
        let gone = state.running.take_if(|r| r.generation == generation)?;
        state.ready = false;
        state.died_at = Some(Instant::now());
        for waiter in std::mem::take(&mut state.pending).into_values() {
            waiter.settle(WaiterAnswer::Dropped);
        }
        Some(gone)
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
        // For a write, serve may have made the change; a read runs the command instead.
        let lost = |why: &str| {
            if writes {
                Err(Self::unsettled(name, why).into())
            } else {
                Ok(None)
            }
        };
        if let Some(result) = Self::ok_result(line, id) {
            return Ok(Some(JobsServeClientAnswer::Reply(result.to_vec())));
        }
        let response = serde_json::from_slice::<ServeResponse>(line).ok();
        let Some(response) = response.filter(|r| r.id == id) else {
            return lost("vani jobs serve sent a line this app cannot read");
        };
        if response.ok {
            // Not the layout ok_result reads: take the result through a parse. Its bytes may differ
            // from the command's, but its value does not.
            let result = serde_json::from_slice::<Map<String, Value>>(line)
                .ok()
                .and_then(|o| serde_json::to_vec(o.get("result")?).ok());
            return match result {
                Some(result) => Ok(Some(JobsServeClientAnswer::Reply(result))),
                None => lost("vani jobs serve sent a reply this app cannot read"),
            };
        }
        let Some(error) = response.error else {
            return lost("vani jobs serve failed");
        };
        match error.code.as_str() {
            "E_COMMAND" => Ok(Some(JobsServeClientAnswer::Failed {
                message: error.message,
            })),
            "E_SUPERSEDED" => Err(VaniCallCancelled {
                command: name.to_owned(),
            }
            .into()),
            // Serve's own deadline, which is not this wait's. Serve answers a write timed out only
            // while it has written nothing.
            "E_TIMEOUT" if writes => Err(BankError::new(
                format!(
                    "{name} did not finish in vani jobs serve ({}); nothing was written",
                    error.message
                ),
                None,
            )
            .into()),
            "E_TIMEOUT" => Err(did_not_finish(name, timeout).into()),
            "E_BAD_REQUEST" if refusal_is_answer => Ok(Some(JobsServeClientAnswer::Failed {
                message: error.message,
            })),
            // Refused before it ran: the command answers instead.
            "E_BUSY" | "E_BAD_REQUEST" | "E_TOO_LARGE" => Ok(None),
            // Internal, or a code this app does not know.
            _ => lost(&error.message),
        }
    }

    /// The result bytes of a success line as serve writes it, `{"id":"<id>","ok":true,"result":<R>}`,
    /// without parsing <R>: a list is megabytes, and the command's own bytes are what is decoded.
    pub(crate) fn ok_result<'a>(line: &'a [u8], id: &str) -> Option<&'a [u8]> {
        line.strip_prefix(format!(r#"{{"id":"{id}","ok":true,"result":"#).as_bytes())?
            .strip_suffix(b"}")
            .filter(|result| !result.is_empty())
    }

    /// The id a response line starts with (`{"id":"<id>",`), without parsing the line.
    pub(crate) fn line_id(line: &[u8]) -> Option<String> {
        let rest = line.strip_prefix(br#"{"id":""#)?;
        let end = rest.iter().take(33).position(|&b| b == b'"')?;
        String::from_utf8(rest[..end].to_vec()).ok()
    }

    /// A request line, without its newline.
    pub(crate) fn request_line(id: &str, op: &str, params: &Map<String, Value>) -> Vec<u8> {
        json!({ "id": id, "op": op, "params": params })
            .to_string()
            .into_bytes()
    }
}

/// One request, as its caller made it.
struct Call<'a> {
    op: &'a str,
    name: &'a str,
    writes: bool,
    refusal_is_answer: bool,
    /// The call's own, named in its timeout error; `deadline` is what bounds it.
    timeout: Duration,
    deadline: Deadline,
    cancellation: Option<&'a CancelFlag>,
}

impl Call<'_> {
    fn timed_out(&self) -> anyhow::Error {
        did_not_finish(self.name, self.timeout).into()
    }
}

fn cancel_check(cancellation: Option<&CancelFlag>, name: &str) -> Result<(), VaniCallCancelled> {
    if cancellation.is_some_and(CancelFlag::is_set) {
        return Err(VaniCallCancelled {
            command: name.to_owned(),
        });
    }
    Ok(())
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .stack_size(256 * 1024)
        .spawn(body)
        .map(drop)
}

impl Identity {
    fn new(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        find_only: bool,
    ) -> Self {
        Self {
            binary: binary.to_owned(),
            config_path: config_path.map(str::to_owned),
            state_dir: state_dir.map(str::to_owned),
            find_only,
        }
    }
}

/// Where this process's serve for `binary` runs: in this process when `vani` is its host and `binary` is this
/// very program, else in a child. A `vani` the owner points the app at must answer for itself, and a session
/// the bridge refuses (too many open, the app quitting) is a serve that did not start. Once the host has failed
/// (`Bridge::host_is_gone`) this program is started as a child instead, and the window goes on.
pub fn host_launcher(binary: &Path) -> ServeLauncher {
    launcher_for(
        binary,
        std::env::current_exe().ok().as_deref(),
        crate::bridge::installed(),
    )
}

fn launcher_for(
    binary: &Path,
    this_program: Option<&Path>,
    bridge: Option<Arc<crate::bridge::Bridge>>,
) -> ServeLauncher {
    let same = |a: &Path, b: &Path| matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b);
    match bridge {
        Some(bridge) if this_program.is_some_and(|p| same(p, binary)) => {
            let (inside, child) = (bridge.launcher(), child_launcher());
            Arc::new(move |key| match inside(key) {
                Err(_) if bridge.host_is_gone() => child(key),
                started => started,
            })
        }
        _ => child_launcher(),
    }
}

/// Starts `vani jobs serve` as a child of this process.
pub fn child_launcher() -> ServeLauncher {
    Arc::new(|key| Ok(ChildTransport::launch(key)?))
}

/// A `vani jobs serve` child: lines go to its stdin and come from its stdout.
pub(crate) struct ChildTransport {
    process: Arc<ChildProcess>,
    /// Lines for the thread that owns serve's stdin; dropping it is how serve is asked to exit, once
    /// the line being written is out. None once closed.
    lines: Mutex<Option<mpsc::Sender<Line>>>,
    /// Disconnected once that thread has closed serve's stdin.
    stdin_closed: Mutex<Option<mpsc::Receiver<()>>>,
    output: Mutex<BufReader<ChildStdout>>,
}

/// A line to write, and who to tell whether all of it was written.
struct Line {
    bytes: Vec<u8>,
    written: SyncSender<bool>,
}

impl ChildTransport {
    pub(crate) fn launch(key: &ServeKey) -> io::Result<Arc<Self>> {
        let environment = key.environment.clone().into_iter().collect();
        let mut command = command(&key.binary, &["jobs", "serve"], &environment);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = start(&mut command)?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let process = Arc::new(ChildProcess::new(child));
        let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
            process.terminate();
            return Err(io::Error::other("vani jobs serve has no pipes"));
        };
        let (lines, taken) = mpsc::channel();
        let (closing, stdin_closed) = mpsc::channel();
        let writer = spawn("vani-serve-writer", move || {
            Self::write_lines(stdin, &taken);
            drop(closing);
        });
        if let Err(e) = writer {
            process.terminate();
            process.wait_exit(TERMINATION_GRACE);
            return Err(e);
        }
        Ok(Arc::new(Self {
            process,
            lines: Mutex::new(Some(lines)),
            stdin_closed: Mutex::new(Some(stdin_closed)),
            output: Mutex::new(BufReader::with_capacity(256 * 1024, stdout)),
        }))
    }

    /// Writes each line whole to serve's blocking stdin until the lines end or a write fails (EPIPE:
    /// serve is gone), then closes it.
    fn write_lines(mut stdin: ChildStdin, lines: &mpsc::Receiver<Line>) {
        for mut line in lines {
            line.bytes.push(b'\n');
            let ok = stdin.write_all(&line.bytes).is_ok();
            // Its sender may have stopped waiting.
            let _ = line.written.try_send(ok);
            if !ok {
                return;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn pid(&self) -> i32 {
        self.process.pid()
    }
}

impl ServeTransport for ChildTransport {
    fn send_line(&self, line: &[u8], within: Duration) -> Result<(), SendError> {
        let (written, outcome) = mpsc::sync_channel(1);
        let line = Line {
            bytes: line.to_vec(),
            written,
        };
        lock(&self.lines)
            .as_ref()
            .and_then(|lines| lines.send(line).ok())
            .ok_or(SendError::Closed)?;
        match outcome.recv_timeout(within) {
            Ok(true) => Ok(()),
            Ok(false) | Err(RecvTimeoutError::Disconnected) => Err(SendError::Closed),
            Err(RecvTimeoutError::Timeout) => Err(SendError::TimedOut),
        }
    }

    fn next_line(&self, max: usize) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        let read = (&mut *lock(&self.output))
            .take((max as u64).saturating_add(1))
            .read_until(b'\n', &mut line);
        if read.is_ok() && line.pop_if(|b| *b == b'\n').is_some() {
            return Some(line);
        }
        // The end, or no line serve writes. Once this was closed, the end is reported only when serve
        // has exited, so whoever stopped it can wait for that.
        if line.len() > max {
            self.close();
        }
        if lock(&self.lines).is_none() {
            self.process.wait();
        }
        None
    }

    /// Returns at once: a thread of its own gives serve `CLOSE_WAIT` to take the line being written
    /// (one that lasts longer is blocked on a serve that has stopped reading, which would not see the
    /// close either) and `TERMINATION_GRACE` to exit, then sends SIGTERM.
    fn close(&self) {
        lock(&self.lines).take();
        let Some(stdin_closed) = lock(&self.stdin_closed).take() else {
            return;
        };
        let process = Arc::clone(&self.process);
        let closer = spawn("vani-serve-close", move || {
            let closed = stdin_closed.recv_timeout(JobsServeClient::CLOSE_WAIT)
                == Err(RecvTimeoutError::Disconnected);
            if !(closed && process.wait_exit(TERMINATION_GRACE)) {
                process.terminate();
                // Reaped here when nothing else waits for it.
                process.wait_exit(TERMINATION_GRACE);
            }
        });
        if closer.is_err() {
            self.process.terminate();
        }
    }
}

impl Drop for ChildTransport {
    fn drop(&mut self) {
        self.close();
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

#[cfg(test)]
mod tests;
