//! Ports `SimilarResident.swift`: the `vani answers serve` the agent keeps for `similar`.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::similar_labels::{self, SimilarOpRequest};
use crate::vani_process;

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
        binary: PathBuf,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        grace: Duration,
    ) -> Self {
        let demo = crate::demo_mode::root();
        let environment = vani_process::environment(config_path, state_dir, None, demo);
        Self::with_environment(binary, environment.into_iter().collect(), grace)
    }

    fn with_environment(
        binary: PathBuf,
        environment: HashMap<String, String>,
        grace: Duration,
    ) -> Self {
        Self {
            binary,
            environment,
            grace,
            state: Mutex::default(),
            #[cfg(test)]
            before_start: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        locked(&self.state)
    }

    /// How many processes this client has started.
    pub fn starts(&self) -> usize {
        self.state().starts_count
    }

    #[cfg(test)]
    /// The running process's pid, for tests.
    pub(crate) fn pid(&self) -> Option<u32> {
        self.state()
            .running
            .as_ref()
            .map(|r| locked(&r.process).id())
    }

    /// Asks the process one request, starting it if none is running (or the one running is from a replaced binary),
    /// and returns by `hard_limit` whatever happens. Blocks; call it off the main thread.
    pub fn ask(
        &self,
        request: &SimilarOpRequest,
        vani_seconds: i64,
        hard_limit: Instant,
    ) -> SimilarResidentOutcome {
        self.answer_to(request, vani_seconds, hard_limit)
            .map_or_else(SimilarResidentOutcome::Failed, |(reply, warm)| {
                SimilarResidentOutcome::Answered(reply, warm)
            })
    }

    fn answer_to(
        &self,
        request: &SimilarOpRequest,
        vani_seconds: i64,
        hard_limit: Instant,
    ) -> Result<(Map<String, Value>, bool), String> {
        let identity = SimilarResidentBinaryIdentity::new(&self.binary);
        let (running, generation, _in_flight) = {
            let mut state = self.state();
            if state.retired {
                return Err("the resident process was retired (turned off or replaced); this request is one-shot".to_owned());
            }
            if state.busy {
                return Err("the resident process is answering another request".to_owned());
            }
            state.busy = true;
            state.starting = identity;
            // Read with running: a stop() after this point, however soon, is seen by the start below; and a sweep from
            // here on sees this request's file in `starting`, so it can stop a start from a replaced binary.
            (state.running.clone(), state.generation, InFlight(self))
        };
        let Some(identity) = identity else {
            self.stop();
            return Err("the vani binary could not be read".to_owned());
        };
        let r = match running {
            Some(r) if r.identity == identity && r.alive() => r,
            stale => {
                if let Some(stale) = stale {
                    self.detach_and_end(&stale, true);
                }
                #[cfg(test)]
                if let Some(hook) = locked(&self.before_start).clone() {
                    hook();
                }
                self.start(identity, generation, vani_seconds, hard_limit)?
            }
        };
        let id = {
            let mut state = self.state();
            state.next_id += 1;
            format!("s{}", state.next_id)
        };
        let mut line = format!(r#"{{"id":"{id}","op":"similar","params":"#).into_bytes();
        line.extend(similar_labels::data(request));
        line.extend(b"}\n");
        if !Self::write(line, &r, hard_limit) {
            self.detach_and_end(&r, true);
            return Err("the resident process did not take the request (broken pipe or no room by the hard limit)".to_owned());
        }
        let (why, close_first) = match r.lines.next(hard_limit, &id) {
            SimilarResidentLinesNext::Line(line) => return self.answer(&line, &id, &r),
            SimilarResidentLinesNext::Eof => (
                "the resident process ended before it answered".to_owned(),
                true,
            ),
            SimilarResidentLinesNext::TooLong => (
                format!(
                    "the resident process sent a line longer than {} bytes",
                    Self::MAX_LINE_BYTES
                ),
                true,
            ),
            SimilarResidentLinesNext::TimedOut => (
                "the resident process did not answer by the hard limit; it was stopped".to_owned(),
                false,
            ),
        };
        self.detach_and_end(&r, close_first);
        Err(why)
    }

    /// Stops the process, if one runs, and waits for it to exit: stdin closed, then SIGTERM, then SIGKILL, `grace` apart.
    /// A start in progress ends its process instead of publishing it.
    pub fn stop(&self) {
        let r = {
            let mut state = self.state();
            state.generation += 1;
            state.running.take()
        };
        if let Some(r) = r {
            Self::end(&r, self.grace, true);
        }
    }

    /// Takes this resident out of use for good: `ask` fails from now on and starts nothing. The caller stops it.
    fn retire(&self) {
        let mut state = self.state();
        state.retired = true;
        state.generation += 1;
    }

    /// Stops the process when it was started from a file the binary's path no longer names, and a start in progress
    /// from such a file.
    pub(crate) fn stop_if_replaced(&self) {
        let now = SimilarResidentBinaryIdentity::new(&self.binary);
        let replaced = {
            let mut state = self.state();
            if state.starting.is_some() && state.starting != now {
                state.generation += 1;
            }
            let replaced = state.running.take_if(|r| now != Some(r.identity));
            if replaced.is_some() {
                state.generation += 1;
            }
            replaced
        };
        if let Some(r) = replaced {
            Self::end(&r, self.grace, true);
        }
    }

    /// The agent's one resident for this binary, config and state folder; asking for another stops the old one (its
    /// model and vector cache are not the ones now asked about). `None` once the process is exiting: the request is then
    /// one-shot, so no resident outlives the agent.
    pub fn shared(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
    ) -> Option<Arc<SimilarResident>> {
        Self::shared_with(binary, config_path, state_dir, Self::new)
    }

    fn shared_with(
        binary: &Path,
        config_path: Option<&str>,
        state_dir: Option<&str>,
        make: impl FnOnce(PathBuf, Option<&str>, Option<&str>, Duration) -> Self,
    ) -> Option<Arc<SimilarResident>> {
        let key = Key {
            binary: binary.to_owned(),
            config_path: config_path.map(str::to_owned),
            state_dir: state_dir.map(str::to_owned),
        };
        let mut shared = locked(&SHARED);
        if shared.exiting {
            return None;
        }
        if let Some((_, r)) = shared.current.as_ref().filter(|(have, _)| *have == key) {
            return Some(Arc::clone(r));
        }
        if let Some((_, old)) = shared.current.take() {
            old.retire();
            std::thread::spawn(move || old.stop());
        }
        let r = Arc::new(make(
            key.binary.clone(),
            config_path,
            state_dir,
            vani_process::TERMINATION_GRACE,
        ));
        shared.current = Some((key, Arc::clone(&r)));
        Some(r)
    }

    /// Stops the shared resident. With `wait` (the default) it returns once the process has exited; without, the stop
    /// runs on a thread of its own and the call returns at once (the off switch, on a request's path). With `exiting`
    /// (the agent's call before it exits) none starts again in this process.
    pub fn stop_shared(exiting: bool, wait: bool) {
        let r = {
            let mut shared = locked(&SHARED);
            shared.exiting |= exiting;
            let r = shared.current.take().map(|(_, r)| r);
            // Retired before the registry lets go of it, so no ask() can slip in between.
            if let Some(r) = &r {
                r.retire();
            }
            r
        };
        #[cfg(test)]
        if let Some(hook) = locked(&AFTER_UNREGISTER).clone() {
            hook();
        }
        match r {
            Some(r) if wait => r.stop(),
            Some(r) => {
                std::thread::spawn(move || r.stop());
            }
            None => {}
        }
    }

    /// The agent's periodic check: stops the shared resident if its binary was replaced.
    pub fn sweep_shared() {
        let r = locked(&SHARED).current.as_ref().map(|(_, r)| Arc::clone(r));
        if let Some(r) = r {
            r.stop_if_replaced();
        }
    }

    /// Undoes `stop_shared(true, _)`. Tests only.
    #[cfg(test)]
    pub(crate) fn clear_exiting() {
        let mut shared = locked(&SHARED);
        shared.exiting = false;
        let dropped = shared.current.take();
        drop(shared);
        drop(dropped);
    }

    // MARK: the process

    /// Spawns `vani answers serve --timeout <vani_seconds>s` and waits for its hello by `hard_limit`. A hello of another
    /// protocol, or one without `similar`, stops it.
    fn start(
        &self,
        identity: SimilarResidentBinaryIdentity,
        generation: u64,
        vani_seconds: i64,
        hard_limit: Instant,
    ) -> Result<Arc<SimilarResidentRunning>, String> {
        let mut command = Command::new(&self.binary);
        command
            .args(["answers", "serve", "--timeout", &format!("{vani_seconds}s")])
            .env_clear()
            .envs(&self.environment)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut process = vani_process::start(&mut command)
            .map_err(|e| format!("the resident process did not start: {e}"))?;
        self.state().starts_count += 1;
        let (stdin, stdout) = (process.stdin.take(), process.stdout.take());
        let r = Arc::new(SimilarResidentRunning {
            process: Mutex::new(process),
            stdin: Mutex::new(stdin),
            identity,
            lines: Arc::default(),
        });
        let lines = Arc::clone(&r.lines);
        std::thread::spawn(move || match stdout {
            Some(mut stdout) => Self::read(&mut stdout, &lines),
            None => lines.finish(SimilarResidentLinesNext::Eof),
        });
        // Off this thread, as a request that times out is: a process that ignores SIGTERM would otherwise hold the
        // caller two graces past its hard limit.
        let fail = |why: &str| {
            self.detach_and_end(&r, false);
            Err(why.to_owned())
        };
        if !Self::write(
            b"{\"id\":\"hello\",\"op\":\"hello\"}\n".to_vec(),
            &r,
            hard_limit,
        ) {
            return fail("the resident process did not take its hello");
        }
        match r.lines.next(hard_limit, "hello") {
            SimilarResidentLinesNext::Line(line) => {
                if let Some(why) = Self::hello_problem(&line) {
                    return fail(&why);
                }
            }
            SimilarResidentLinesNext::Eof => {
                return fail("the resident process ended before its hello");
            }
            SimilarResidentLinesNext::TooLong => {
                return fail("the resident process's hello was not a line it sends");
            }
            SimilarResidentLinesNext::TimedOut => {
                return fail("the resident process did not say hello by the hard limit");
            }
        }
        {
            let mut state = self.state();
            if state.generation == generation {
                state.running = Some(Arc::clone(&r));
                return Ok(Arc::clone(&r));
            }
        }
        // stop() or stop_if_replaced() ran while it started: it must not outlive them.
        self.detach_and_end(&r, true);
        Err("the resident process was stopped while it started".to_owned())
    }

    /// Why a hello line is not one this client speaks with, or `None`.
    pub(crate) fn hello_problem(line: &[u8]) -> Option<String> {
        let hello: Value = serde_json::from_slice(line).unwrap_or_default();
        let Some(result) = hello
            .get("result")
            .filter(|r| r.is_object() && hello["ok"] == true)
        else {
            return Some("the resident process's hello was not understood".to_owned());
        };
        let protocol = &result["protocol"];
        if protocol.as_i64() != Some(Self::PROTOCOL_VERSION) {
            return Some(format!(
                "the resident process speaks protocol {protocol}; this app speaks {}",
                Self::PROTOCOL_VERSION
            ));
        }
        let ops = result["ops"].as_array();
        if !ops.is_some_and(|ops| ops.iter().any(|op| op == "similar")) {
            return Some("the resident process does not offer similar".to_owned());
        }
        None
    }

    /// The outcome of one response line. A line that is not a response stops the process; an error response leaves it
    /// running unless it said it ends (E_RESTART).
    fn answer(
        &self,
        line: &[u8],
        id: &str,
        r: &Arc<SimilarResidentRunning>,
    ) -> Result<(Map<String, Value>, bool), String> {
        let mut response: Value = serde_json::from_slice(line).unwrap_or_default();
        let ok = response.get("ok").and_then(Value::as_bool);
        let Some(ok) = ok.filter(|_| response["id"] == id) else {
            self.detach_and_end(r, true);
            return Err("the resident process sent a line that is not a response".to_owned());
        };
        if ok {
            let warm = response["warm"].as_bool();
            if let (Value::Object(result), Some(warm)) = (response["result"].take(), warm) {
                return Ok((result, warm));
            }
            self.detach_and_end(r, true);
            return Err("the resident process sent a response without a reply".to_owned());
        }
        let code = response["error"]["code"].as_str().unwrap_or("unknown");
        if code == "E_RESTART" {
            self.detach_and_end(r, true);
        }
        let code: String = code.chars().take(32).collect();
        Err(format!("the resident process refused the request ({code})"))
    }

    /// Takes `r` out of use and ends it on a thread of its own, so the caller's reply is not held back.
    fn detach_and_end(&self, r: &Arc<SimilarResidentRunning>, close_first: bool) {
        self.state().running.take_if(|have| Arc::ptr_eq(have, r));
        let (r, grace) = (Arc::clone(r), self.grace);
        std::thread::spawn(move || Self::end(&r, grace, close_first));
    }

    /// Ends `r`: (with `close_first`) its stdin closed and `grace` to exit, then SIGTERM and `grace`, then SIGKILL and
    /// `grace` to be reaped. A pid is signalled only while `try_wait` says this child still owns it (it is reaped only
    /// under the `process` lock).
    pub(crate) fn end(r: &SimilarResidentRunning, grace: Duration, close_first: bool) {
        let closed = r.close_input(Duration::from_millis(250));
        if close_first && closed && r.wait_exit(grace) {
            return;
        }
        r.terminate();
        if !r.wait_exit(grace) {
            // An error is a child already gone.
            let _ = locked(&r.process).kill();
            r.wait_exit(grace);
        }
        if !closed {
            r.close_input(grace);
        }
    }

    /// Writes `line` on a thread of its own and waits for it by `deadline`: a process that stops reading cannot hold
    /// the caller past its hard limit (it is ended, which fails the write).
    fn write(line: Vec<u8>, to: &Arc<SimilarResidentRunning>, deadline: Instant) -> bool {
        let (done, written) = mpsc::channel();
        let r = Arc::clone(to);
        std::thread::spawn(move || done.send(r.write(&line)));
        written
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(false)
    }

    /// Reads lines until the process's stdout ends or sends a line longer than `MAX_LINE_BYTES`: a complete line is
    /// measured before it is handed on, and so is the unfinished one left in the buffer.
    pub(crate) fn read(output: &mut impl Read, lines: &SimilarResidentLines) {
        let mut buffer: Vec<u8> = Vec::new();
        let mut chunk = vec![0; 64 * 1024];
        loop {
            let n = match output.read(&mut chunk) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            // Only what was just read can hold a newline.
            let mut from = buffer.len();
            buffer.extend_from_slice(&chunk[..n]);
            while let Some(at) = buffer[from..].iter().position(|b| *b == b'\n') {
                let rest = buffer.split_off(from + at + 1);
                let mut line = std::mem::replace(&mut buffer, rest);
                line.pop();
                if line.len() > Self::MAX_LINE_BYTES {
                    return lines.finish(SimilarResidentLinesNext::TooLong);
                }
                lines.push(line);
                from = 0;
            }
            if buffer.len() > Self::MAX_LINE_BYTES {
                return lines.finish(SimilarResidentLinesNext::TooLong);
            }
        }
        lines.finish(SimilarResidentLinesNext::Eof);
    }
}

/// Clears what `ask` set for the request in progress, however it returns.
struct InFlight<'a>(&'a SimilarResident);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.busy = false;
        state.starting = None;
    }
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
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
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    binary: PathBuf,
    config_path: Option<String>,
    state_dir: Option<String>,
}

struct Registry {
    current: Option<(Key, Arc<SimilarResident>)>,
    exiting: bool,
}

/// Lock order: this, then a resident's `state`; nothing takes this while it holds a `state`.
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
    #[cfg(unix)]
    pub(crate) fn new(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.size(),
            mtime_seconds: meta.mtime(),
            mtime_nanoseconds: meta.mtime_nsec(),
        })
    }

    #[cfg(windows)]
    pub(crate) fn new(path: &Path) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let file = std::fs::File::open(path).ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open for the length of the call and `info` is a valid place to write to.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return None;
        }
        let wide = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
        // 100 ns ticks since 1601: only compared, so they are kept as they are.
        let written = wide(
            info.ftLastWriteTime.dwHighDateTime,
            info.ftLastWriteTime.dwLowDateTime,
        );
        Some(Self {
            device: info.dwVolumeSerialNumber.into(),
            inode: wide(info.nFileIndexHigh, info.nFileIndexLow),
            size: wide(info.nFileSizeHigh, info.nFileSizeLow),
            mtime_seconds: (written / 10_000_000) as i64,
            mtime_nanoseconds: (written % 10_000_000 * 100) as i64,
        })
    }
}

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
        self.is_running() && !self.lines.ended()
    }

    /// An exit status that cannot be read is a child already reaped.
    fn is_running(&self) -> bool {
        matches!(locked(&self.process).try_wait(), Ok(None))
    }

    /// Whether the process has exited, and been reaped, within `grace`.
    fn wait_exit(&self, grace: Duration) -> bool {
        poll(grace, || (!self.is_running()).then_some(())).is_some()
    }

    /// SIGTERM where there is one.
    fn terminate(&self) {
        let mut process = locked(&self.process);
        if !matches!(process.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(unix)]
        // SAFETY: the child has not been reaped, and cannot be while its lock is held, so the pid is still its own.
        unsafe {
            libc::kill(process.id() as libc::pid_t, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        let _ = process.kill();
    }

    /// Writes all of `data` unless stdin was closed; false on a failed write (the process is gone).
    pub(crate) fn write(&self, data: &[u8]) -> bool {
        locked(&self.stdin)
            .as_mut()
            .is_some_and(|stdin| stdin.write_all(data).is_ok())
    }

    /// Closes stdin once no write is under way within `wait`; false when one held it that long.
    pub(crate) fn close_input(&self, wait: Duration) -> bool {
        poll(wait, || match self.stdin.try_lock() {
            Ok(stdin) => Some(stdin),
            Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        })
        .map(|mut stdin| *stdin = None)
        .is_some()
    }
}

/// Asks `ready` until it answers or `wait` has passed.
fn poll<T>(wait: Duration, mut ready: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + wait;
    loop {
        let answer = ready();
        let left = deadline.saturating_duration_since(Instant::now());
        if answer.is_some() || left.is_zero() {
            return answer;
        }
        std::thread::sleep(left.min(Duration::from_millis(10)));
    }
}

/// The response lines a process wrote, for the one request waiting on them.
#[derive(Default)]
pub(crate) struct SimilarResidentLines {
    state: Mutex<LinesState>,
    ready: Condvar,
}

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
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn ended(&self) -> bool {
        locked(&self.state).end.is_some()
    }

    pub(crate) fn push(&self, line: Vec<u8>) {
        locked(&self.state).queue.push_back(line);
        self.ready.notify_all();
    }

    /// The first end given is the one kept.
    pub(crate) fn finish(&self, how: SimilarResidentLinesNext) {
        locked(&self.state).end.get_or_insert(how);
        self.ready.notify_all();
    }

    /// The next line whose id is `id`, or a line with no id at all (not a response: the caller stops the process), or
    /// why there is none by `deadline`. An earlier request's late line is dropped.
    pub(crate) fn next(&self, deadline: Instant, id: &str) -> SimilarResidentLinesNext {
        let mut state = locked(&self.state);
        loop {
            while let Some(line) = state.queue.pop_front() {
                if line_id(&line).is_none_or(|have| have == id) {
                    return SimilarResidentLinesNext::Line(line);
                }
            }
            if let Some(end) = &state.end {
                return end.clone();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return SimilarResidentLinesNext::TimedOut;
            }
            state = self
                .ready
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

fn line_id(line: &[u8]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Id {
        id: String,
    }
    serde_json::from_slice::<Id>(line).ok().map(|l| l.id)
}

#[cfg(test)]
mod tests;
