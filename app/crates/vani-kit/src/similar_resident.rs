//! Ports `SimilarResident.swift`: the `vani answers serve` the agent keeps for `similar`.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::similar_labels::{self, SimilarOpRequest};

/// Called by the shared registry's `stop_shared` once it has let go of the registry lock, before it stops
/// the resident. Tests only.
#[cfg(test)]
pub(crate) static AFTER_UNREGISTER: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

/// `vani answers serve` (cmd/vani/answersserve.go), kept by the vani agent so Safari's meaning checks do not each start
/// vani and load the embedding model: one process per vani binary, config and state folder, asked one `similar` request
/// at a time over NDJSON, whose result is byte for byte the reply `vani answers similar` prints.
///
/// Only the agent keeps one (`DraftSettings::similar` with `resident`). The Chrome host is a process per native
/// message (nativeport.ts sends `similar` with sendNativeMessage), so a process it started would die with it; it stays
/// one-shot. Nothing starts it but a `similar` request: the app's launch-time `identity` call never does.
///
/// Each request has the one-shot's bounds: vani's own deadline (`serve --timeout`, `VANI_SECONDS`) and a hard
/// limit (`PROCESS_SECONDS` from the request's start). A process that has not answered by the hard limit is
/// terminated, waited for and killed, and the next request starts a fresh one. A request that finds another in flight
/// is not queued behind it. Every failure (busy, a start or hello that fails, a hello of another protocol or without
/// `similar`, a broken pipe, a line that is not a response, an error response, no answer by the hard limit) is
/// `Failed`, and the caller runs the one-shot once in what is left of the same budget (`SimilarLabels::similar`), with
/// the timing's via `fallback`.
///
/// The process exits by itself after 120 s with no request (`answersServeIdle`) and when its stdin closes, which
/// happens when this process ends however it ends; the agent also stops it before it exits (`stop_shared`).
/// A replaced vani binary (another inode, size or modification time) is never asked: the process from the old file is
/// stopped at the next request or the agent's next idle check (`sweep_shared`). Its memory (about 1.1 GB while the
/// model is loaded) comes back only by the process exiting.
#[allow(dead_code)]
pub struct SimilarResident {
    pub(crate) binary: PathBuf,
    pub(crate) environment: HashMap<String, String>,
    /// How long a stopped process gets to act on a closed stdin, then on SIGTERM, before SIGKILL.
    pub(crate) grace: Duration,
    state: Mutex<State>,
    /// Called by `ask` after it has taken the request and before it starts a process. Tests only.
    #[cfg(test)]
    pub(crate) before_start: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

#[allow(dead_code)]
#[derive(Default)]
struct State {
    running: Option<Arc<SimilarResidentRunning>>,
    /// Bumped by `stop` and `stop_if_replaced`: a start that began before a bump ends its process instead of publishing it.
    generation: u64,
    /// The file the request in progress would start from, set by `ask` under the lock where it reads the generation
    /// (and cleared when it returns), so `stop_if_replaced` can tell a pending start from a replaced binary.
    starting: Option<SimilarResidentBinaryIdentity>,
    busy: bool,
    /// Set when the shared registry drops this resident (`stop_shared`, or `shared` for other paths): `ask` then fails
    /// without starting anything, so a caller still holding it cannot bring a process back. A plain `stop` does not
    /// retire: the next request starts a fresh process.
    retired: bool,
    next_id: u64,
    starts_count: usize,
}

pub enum SimilarResidentOutcome {
    /// The process answered: the one-shot's reply object, and whether the model was already loaded.
    Answered(Map<String, Value>, bool),
    /// It did not; the text says why. The caller falls back to the one-shot.
    Failed(String),
}

impl SimilarResident {
    /// The app's defaults domain (App-Info.plist's bundle id), read by the agent, and the key that turns the resident
    /// process off: `defaults write dev.vbcr.vani.apply similarResident -bool false` makes every request one-shot.
    pub const DEFAULTS_DOMAIN: &'static str = "dev.vbcr.vani.apply";
    pub const DEFAULTS_KEY: &'static str = "similarResident";
    /// The wire's major version (`answersServeProtocol`).
    pub const PROTOCOL_VERSION: i64 = 1;
    /// The longest response line read: a reply is at most `similar_labels::MAX_OUTPUT_BYTES`, and its envelope is short.
    pub(crate) const MAX_LINE_BYTES: usize = similar_labels::MAX_OUTPUT_BYTES + (64 << 10);

    /// Whether the resident process is on (the default), given the app's stored `DEFAULTS_KEY` value:
    /// only an explicit false turns it off.
    pub fn is_enabled(stored: Option<&Value>) -> bool {
        stored.and_then(Value::as_bool).unwrap_or(true)
    }

    pub fn new(
        _binary: PathBuf,
        _config_path: Option<&str>,
        _state_dir: Option<&str>,
        _grace: Duration,
    ) -> Self {
        todo!()
    }

    /// How many processes this client has started.
    pub fn starts(&self) -> usize {
        todo!()
    }

    /// The running process's pid, for tests.
    pub(crate) fn pid(&self) -> Option<u32> {
        todo!()
    }

    /// Asks the process one request, starting it if none is running (or the one running is from a replaced binary),
    /// and returns by `hard_limit` whatever happens. Blocks; call it off the main thread.
    pub fn ask(
        &self,
        _request: &SimilarOpRequest,
        _vani_seconds: i64,
        _hard_limit: Instant,
    ) -> SimilarResidentOutcome {
        todo!()
    }

    /// Stops the process, if one runs, and waits for it to exit: stdin closed, then SIGTERM, then SIGKILL, `grace` apart.
    /// A start in progress ends its process instead of publishing it.
    pub fn stop(&self) {
        todo!()
    }

    /// Stops the process when it was started from a file the binary's path no longer names, and a start in progress
    /// from such a file.
    pub(crate) fn stop_if_replaced(&self) {
        todo!()
    }

    /// The agent's one resident for this binary, config and state folder; asking for another stops the old one (its
    /// model and vector cache are not the ones now asked about). `None` once the process is exiting: the request is then
    /// one-shot, so no resident outlives the agent.
    pub fn shared(
        _binary: &Path,
        _config_path: Option<&str>,
        _state_dir: Option<&str>,
    ) -> Option<Arc<SimilarResident>> {
        todo!()
    }

    /// Stops the shared resident. With `wait` (the default) it returns once the process has exited; without, the stop
    /// runs on a thread of its own and the call returns at once (the off switch, on a request's path). With `exiting`
    /// (the agent's call before it exits) none starts again in this process.
    pub fn stop_shared(_exiting: bool, _wait: bool) {
        todo!()
    }

    /// The agent's periodic check: stops the shared resident if its binary was replaced.
    pub fn sweep_shared() {
        todo!()
    }

    /// Undoes `stop_shared(true, _)`. Tests only.
    #[cfg(test)]
    pub(crate) fn clear_exiting() {
        todo!()
    }

    /// Why a hello line is not one this client speaks with, or `None`.
    pub(crate) fn hello_problem(_line: &[u8]) -> Option<String> {
        todo!()
    }

    /// Ends `r`: (with `close_first`) its stdin closed and `grace` to exit, then SIGTERM and `grace`, then SIGKILL and
    /// `grace` to be reaped. A pid is signalled only while `try_wait` says this child still owns it (it is reaped only
    /// under the `process` lock).
    pub(crate) fn end(_r: &SimilarResidentRunning, _grace: Duration, _close_first: bool) {
        todo!()
    }

    /// Reads lines until the process's stdout ends or sends a line longer than `MAX_LINE_BYTES`: a complete line is
    /// measured before it is handed on, and so is the unfinished one left in the buffer.
    pub(crate) fn read(_output: &mut impl Read, _lines: &SimilarResidentLines) {
        todo!()
    }
}

impl Drop for SimilarResident {
    fn drop(&mut self) {
        let state = self
            .state
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(r) = state.running.take() {
            Self::end(&r, self.grace, true);
        }
    }
}

/// One resident per binary and paths.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    binary: PathBuf,
    config_path: Option<String>,
    state_dir: Option<String>,
}

#[allow(dead_code)]
struct Registry {
    current: Option<(Key, Arc<SimilarResident>)>,
    exiting: bool,
}

/// Lock order: this, then a resident's `state`; nothing takes this while it holds a `state`.
#[allow(dead_code)]
static SHARED: Mutex<Registry> = Mutex::new(Registry {
    current: None,
    exiting: false,
});

/// What identifies the file a process was started from.
///
/// On Windows `device` is the volume's serial number and `inode` the file index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SimilarResidentBinaryIdentity {
    pub(crate) device: u64,
    pub(crate) inode: u64,
    pub(crate) size: u64,
    pub(crate) mtime_seconds: i64,
    pub(crate) mtime_nanoseconds: i64,
}

impl SimilarResidentBinaryIdentity {
    /// Follows a link, as `stat` does; `None` when the file cannot be read.
    pub(crate) fn new(_path: &Path) -> Option<Self> {
        todo!()
    }
}

#[allow(dead_code)]
pub(crate) struct SimilarResidentRunning {
    /// Waited for only under this lock, so a pid is signalled only while this child still owns it.
    pub(crate) process: Mutex<Child>,
    /// `None` once closed. A write holds the lock for as long as it takes, so `close_input` may not get it.
    pub(crate) stdin: Mutex<Option<ChildStdin>>,
    pub(crate) identity: SimilarResidentBinaryIdentity,
    pub(crate) lines: Arc<SimilarResidentLines>,
}

impl SimilarResidentRunning {
    pub(crate) fn alive(&self) -> bool {
        todo!()
    }

    /// Writes all of `data` unless stdin was closed; false on a failed write (the process is gone).
    pub(crate) fn write(&self, _data: &[u8]) -> bool {
        todo!()
    }

    /// Closes stdin once no write is under way within `wait`; false when one held it that long.
    pub(crate) fn close_input(&self, _wait: Duration) -> bool {
        todo!()
    }
}

/// The response lines a process wrote, for the one request waiting on them.
#[allow(dead_code)]
#[derive(Default)]
pub(crate) struct SimilarResidentLines {
    state: Mutex<LinesState>,
    ready: Condvar,
}

#[allow(dead_code)]
#[derive(Default)]
struct LinesState {
    queue: VecDeque<Vec<u8>>,
    end: Option<SimilarResidentLinesNext>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SimilarResidentLinesNext {
    Line(Vec<u8>),
    Eof,
    TooLong,
    TimedOut,
}

impl SimilarResidentLines {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn ended(&self) -> bool {
        todo!()
    }

    pub(crate) fn push(&self, _line: Vec<u8>) {
        todo!()
    }

    /// The first end given is the one kept.
    pub(crate) fn finish(&self, _how: SimilarResidentLinesNext) {
        todo!()
    }

    /// The next line whose id is `id`, or a line with no id at all (not a response: the caller stops the process), or
    /// why there is none by `deadline`. An earlier request's late line is dropped.
    pub(crate) fn next(&self, _deadline: Instant, _id: &str) -> SimilarResidentLinesNext {
        todo!()
    }
}
