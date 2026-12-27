//! Port of `macos/Sources/VaniApplyKit/VaniProcess.swift`.
//!
//! Runs Vani's Go CLI as a child process: a minimal environment (never this
//! process's), optional stdin, a ceiling on time and on bytes kept from stdout.
//! The one place the app and the Chrome host start `vani`; `vani draft` and
//! `vani jobs` both go through it.
//!
//! Swift's `VaniProcess` and `VaniExit` namespaces are both free functions here.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use time::OffsetDateTime;

use crate::bank_validator::BankError;
use crate::demo_mode::DemoRoot;
use crate::distribution_channel::DistributionChannel;

/// The folder holding this process's executable (the app's Contents/Helpers
/// for the host and the agent), where the bundled `vani` lives. It never
/// trusts argv[0]: launchd starts an SMAppService agent with argv[0] set to
/// the plist's relative BundleProgram, which would resolve against "/".
///
/// `argv0` is only a fallback for an `executable` (`std::env::current_exe`) that is not known.
pub fn helpers_directory(argv0: &str, executable: Option<&Path>) -> PathBuf {
    let _ = (argv0, executable);
    todo!()
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaniProcessOutcome {
    /// The exit status, or None when the process could not start or timed out. The signal's number
    /// when one ended it.
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub timed_out: bool,
    /// Why the process could not start, when it could not.
    pub launch_error: Option<String>,
    /// stdout reached the byte ceiling, so it may be cut short.
    pub truncated: bool,
    /// stderr, bounded: all of it up to `STDERR_HEAD + STDERR_TAIL` bytes, else the first
    /// `STDERR_HEAD` bytes, `STDERR_CUT_MARKER`, and the last `STDERR_TAIL` bytes (a crash report
    /// is written last, after any amount of logging). Never put in a reply as is: a caller
    /// picks out only lines it knows carry no secret.
    pub stderr: Vec<u8>,
    /// The caller's `CancelFlag` was set: the child was stopped (SIGTERM, then SIGKILL) and
    /// reaped. `stdout` is whatever the child wrote before it ended (a vani that handles the
    /// SIGTERM writes its reply on the way out), bounded as always, also when a grandchild still
    /// holds the pipe. It may be cut short (a killed child), so a caller uses it only as a whole
    /// reply. Not a failure of the child.
    pub cancelled: bool,
}

/// Vani's own default config file for the current distribution channel.
pub fn default_config_path() -> String {
    default_config_path_for(DistributionChannel::current())
}

/// Vani's own default state folder for the current distribution channel.
pub fn default_state_dir() -> String {
    default_state_dir_for(DistributionChannel::current())
}

/// Vani's default config file for the given distribution channel; a demo's own in a demo:
/// - `Direct`: what `config.Paths` in the Go CLI resolves to on this system
///   (`~/Library/Application Support/Vani/config.json`, `$XDG_CONFIG_HOME/vani/config.json`,
///   `%AppData%\Vani\config.json`)
/// - `MacAppStore`: `<App Group container>/vani/config.json` (shared across app and agents)
pub fn default_config_path_for(channel: DistributionChannel) -> String {
    let _ = channel;
    todo!()
}

/// Vani's default state folder for the given distribution channel; a demo's own in a demo:
/// - `Direct`: what `config.Paths` in the Go CLI resolves to on this system
///   (`~/Library/Application Support/Vani/state`, `$XDG_STATE_HOME/vani`, `%AppData%\Vani\state`)
/// - `MacAppStore`: `<App Group container>/vani/state` (shared across app and agents)
pub fn default_state_dir_for(channel: DistributionChannel) -> String {
    let _ = channel;
    todo!()
}

/// The PATH every `vani` child gets on macOS and Linux.
#[cfg(unix)]
const CHILD_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin";

/// The environment every `vani` child gets: a fixed PATH, the user's home,
/// and Vani's config and state locations when set (empty means Vani's default).
/// When running inside App Sandbox (or when `channel` is `MacAppStore`), empty
/// paths are pinned to the shared App Group container so the embedded `vani`
/// binary shares config and state with the app and login agents.
/// The Homebrew prefixes (Apple silicon, then Intel) come after the system
/// folders, so a tool installed there never shadows a system one.
/// In a demo the home, config and state are the demo root's whatever the caller asked for.
///
/// `demo` is `DemoMode::root()` except in a test. What a child cannot work without on its own system
/// (the session bus address on Linux, `SystemRoot` and `APPDATA` on Windows) is added by name, never
/// by copying this process's environment.
pub fn environment(
    config_path: Option<&str>,
    state_dir: Option<&str>,
    channel: Option<DistributionChannel>,
    demo: Option<&DemoRoot>,
) -> BTreeMap<String, String> {
    let _ = (config_path, state_dir, channel, demo);
    todo!()
}

/// This process's own environment, for the few seams that read it (never given to a child). A value that
/// is not UTF-8 is kept with its bad bytes replaced, so a variable that is set never reads as unset
/// (`std::env::vars` panics on one).
pub fn process_environment() -> BTreeMap<String, String> {
    std::env::vars_os()
        .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
        .collect()
}

/// How much of the start of stderr is kept.
pub const STDERR_HEAD: usize = 32 * 1024;
/// How much of the end of stderr is kept.
pub const STDERR_TAIL: usize = 32 * 1024;
/// Between the kept ends when the middle of stderr was dropped; its own lines, so line-based
/// reading never joins a marker to log text.
pub const STDERR_CUT_MARKER: &[u8] = b"\n[... stderr cut ...]\n";

/// How long a child gets to act on SIGTERM before SIGKILL, and again to be reaped after it.
pub const TERMINATION_GRACE: Duration = Duration::from_secs(1);
/// How often a reader or writer thread looks at its cancel flag while it waits on a pipe.
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// How often `run` looks at the caller's `CancelFlag` and its deadline while it waits.
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);
/// How long a stopped child's pipes get to reach end of file. Only a grandchild holding a pipe
/// open can make it run out; the readers then take what is already in the pipes and end.
const DRAIN_GRACE: Duration = Duration::from_millis(200);

/// Runs `binary` and returns when it has exited and both of its pipes have ended, or at
/// `timeout` seconds. A child still running then gets SIGTERM, and SIGKILL after
/// `TERMINATION_GRACE` if it ignores that, and the call reports `timed_out` however the child
/// behaved (closed its pipes and sat, ignored TERM, left a grandchild holding the pipes). The
/// I/O threads always end with the call: they poll their pipes and stop when told to.
///
/// `cancellation` lets another thread end the call early: once it is set the child gets the
/// same SIGTERM, then SIGKILL, and is reaped before the call returns `cancelled`, with the stdout the
/// child managed to write (see `VaniProcessOutcome::cancelled`). A flag set
/// before the call starts nothing. It is looked at every `CANCEL_POLL_INTERVAL`.
///
/// `on_stdout`, when set, is given every chunk of stdout as it is read, on the reader thread and
/// in order, past `max_output_bytes` too (that ceiling bounds only what `VaniProcessOutcome::stdout` keeps), so
/// a caller can follow a long command's progress; it must return quickly.
#[allow(clippy::too_many_arguments)]
pub fn run(
    binary: &Path,
    arguments: &[impl AsRef<str>],
    environment: &BTreeMap<String, String>,
    input: Option<&[u8]>,
    timeout: Duration,
    max_output_bytes: usize,
    cancellation: Option<&CancelFlag>,
    on_stdout: Option<Arc<dyn Fn(&[u8]) + Send + Sync>>,
) -> VaniProcessOutcome {
    let _ = (
        binary,
        arguments,
        environment,
        input,
        timeout,
        max_output_bytes,
        cancellation,
        on_stdout,
    );
    todo!()
}

/// `{"error": ..., "code": ...}`, vani's own failure reply.
#[derive(Debug, Deserialize)]
struct Failure {
    error: String,
    #[serde(default)]
    code: Option<String>,
}

/// The contract version `T`'s replies are written under, for the replies that carry one
/// (`PipelineStatus`, `FailureReport`); None for every other type.
fn supported_version<T: 'static>() -> Option<i64> {
    use std::any::TypeId;
    let t = TypeId::of::<T>();
    if t == TypeId::of::<crate::pipeline::PipelineStatus>() {
        Some(crate::pipeline::PipelineStatus::SUPPORTED_VERSION)
    } else if t == TypeId::of::<crate::pipeline::FailureReport>() {
        Some(crate::pipeline::FailureReport::SUPPORTED_VERSION)
    } else {
        None
    }
}

/// Runs a `vani` command that writes one JSON reply on stdout: the value on
/// exit 0, or `{"error": ...}` on failure, which is returned as is (a `BankError`). stderr is
/// never shown. `too_old` explains an exit 2 (a usage error: this vani
/// predates the command). Setting `cancellation` stops the child (SIGTERM, then SIGKILL)
/// and returns `VaniCallCancelled`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn call<T: DeserializeOwned + 'static>(
    binary: &Path,
    args: &[impl AsRef<str>],
    config_path: Option<&str>,
    state_dir: Option<&str>,
    input: Option<&[u8]>,
    timeout: Duration,
    max_output_bytes: usize,
    too_old: &str,
    cancellation: Option<&CancelFlag>,
) -> anyhow::Result<T> {
    let _ = (
        binary,
        args,
        config_path,
        state_dir,
        input,
        timeout,
        max_output_bytes,
        too_old,
        cancellation,
    );
    todo!()
}

/// A command's reply, read as `call` reads a command's stdout: a reply of another contract
/// version (VersionedReply) is refused as that, `{"error": ...}` is returned as is, and a reply
/// of the wrong shape names where it went wrong. `unreadable` is the error for bytes that are
/// no reply at all. `JobsServeClient`'s replies are read here too, so a reply means the same
/// whichever way it came.
pub(crate) fn decode_reply<T: DeserializeOwned + 'static>(
    reply: &[u8],
    name: &str,
    unreadable: impl Fn() -> BankError,
) -> Result<T, BankError> {
    let _ = (reply, name, unreadable, supported_version::<T>());
    todo!()
}

/// The error for a reply past `max_output_bytes`, however it came.
pub(crate) fn too_large(max_output_bytes: usize) -> BankError {
    let cap = if max_output_bytes >= 1 << 20 {
        format!("{} MB", max_output_bytes >> 20)
    } else {
        format!("{} KB", max_output_bytes >> 10)
    };
    BankError::new(format!("vani's reply was larger than {cap}"), None)
}

/// Where a reply of the wrong shape went wrong, as a path of keys and positions and the kind
/// of mismatch, never the value found there (it may be a secret). None for text that is not
/// JSON at all, which has no path to give. `path` is where the decoder stood, as `items[1].n`,
/// empty at the root. A type read through `crate::wire` already says its place in its message, in these
/// words; one that says "refused: " or "is not an RFC 3339 time" is Swift's `dataCorrupted`: None.
pub(crate) fn describe(path: &str, error: &serde_json::Error) -> Option<String> {
    let _ = (path, error);
    todo!()
}

/// Like `call`, but the reply is handed back as the bytes vani wrote, unchanged:
/// on exit 0 they must be one JSON object. For a caller that relays the reply as is.
/// `extra_environment` is laid over the child's (`environment`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn call_raw(
    binary: &Path,
    args: &[impl AsRef<str>],
    config_path: Option<&str>,
    state_dir: Option<&str>,
    input: Option<&[u8]>,
    timeout: Duration,
    max_output_bytes: usize,
    too_old: &str,
    extra_environment: &BTreeMap<String, String>,
) -> Result<Vec<u8>, BankError> {
    let _ = (
        binary,
        args,
        config_path,
        state_dir,
        input,
        timeout,
        max_output_bytes,
        too_old,
        extra_environment,
    );
    todo!()
}

// Swift's `VaniExit`: the one reading of a vani that exited without a reply this app can use. Exit 2 is vani's
// usage code, and a Go panic that nothing recovers also exits 2, so 2 alone cannot mean "this vani is
// too old". vani recovers a panic itself and exits `CRASH` (exitCrash in main.go) with its last
// stderr line "vani: crashed: <text>"; an older vani lets the panic exit 2 and Go's own report
// ("panic: ...", "fatal error: ...") is what stderr holds. A coded `{"error","code"}` reply is
// read before this is reached, so a usage refusal that names its cause (a relative VANI_CONFIG,
// code relative_path) never gets here.

/// exitUsage in main.go.
pub const USAGE: i32 = 2;
/// exitCrash in main.go (sysexits EX_SOFTWARE).
pub const CRASH: i32 = 70;
/// Most of a crash line shown.
pub(crate) const MAX_CRASH_LINE: usize = 200;
/// The failure code of a crash: the `code` of vani's own `{"error","code":"crash"}` envelope.
pub const CRASH_CODE: &str = "crash";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaniExitReading {
    /// vani crashed; the line says how, bounded and without control characters.
    Crashed {
        line: String,
    },
    /// exit 2 with nothing to say it was anything but a usage error: an older vani.
    TooOld,
    Other,
}

pub fn read(status: Option<i32>, stderr: &[u8]) -> VaniExitReading {
    let _ = (status, stderr);
    todo!()
}

/// "<command> exited N <what>", with the reading appended: how vani crashed, or `too_old` for exit 2.
pub(crate) fn no_reply(
    command: &str,
    out: &VaniProcessOutcome,
    what: &str,
    too_old: Option<&str>,
) -> String {
    let status = out.status.unwrap_or(-1);
    match (read(out.status, &out.stderr), too_old) {
        (VaniExitReading::Crashed { line }, _) => format!("{command} crashed: {line}"),
        (VaniExitReading::TooOld, Some(too_old)) => {
            format!("{command} exited {status} {what} ({too_old})")
        }
        _ => format!("{command} exited {status} {what}"),
    }
}

/// The failure code for an exit with no reply: `CRASH_CODE` for a crash, else "no_reply".
pub(crate) fn code(out: &VaniProcessOutcome) -> &'static str {
    match read(out.status, &out.stderr) {
        VaniExitReading::Crashed { .. } => CRASH_CODE,
        _ => "no_reply",
    }
}

/// Start a long `vani` job with no timeout: stdin is the null device, and stdout
/// and stderr go to `log` (created 0600 and truncated; a symlink is refused),
/// never to a pipe, so the job runs on and keeps its output if this app
/// quits. `append` keeps what an earlier child wrote (the schedule agent's daemon, relaunched).
/// `on_exit` gets the exit status when the job ends while this process still runs.
pub fn launch(
    program: &Path,
    arguments: &[impl AsRef<str>],
    environment: &BTreeMap<String, String>,
    log: &Path,
    append: bool,
    on_exit: Arc<dyn Fn(i32) + Send + Sync>,
) -> anyhow::Result<LaunchedJob> {
    let _ = (program, arguments, environment, log, append, on_exit);
    todo!()
}

/// The last line `vani` wrote about itself in a job's log ("vani: …", the
/// CLI's own error and warning prefix), bounded to one line; None when the
/// log is unreadable or has none. Only the log's last 16 KB are read.
pub fn last_vani_line(log: &Path, max_characters: usize) -> Option<String> {
    let _ = (log, max_characters);
    todo!()
}

/// A child of this process (Foundation's `Process` once it runs), shared by the thread that waits
/// for it and the ones that may stop it. The child is reaped under `child`'s lock, so a pid is
/// signalled only while it is still this process's: a reused pid is never hit.
#[derive(Debug)]
pub(crate) struct ChildProcess {
    pid: i32,
    child: Mutex<Child>,
}

impl ChildProcess {
    pub(crate) fn new(child: Child) -> Self {
        // A pid fits an i32 on every Unix; on Windows it is only shown.
        Self {
            pid: child.id() as i32,
            child: Mutex::new(child),
        }
    }

    pub(crate) fn pid(&self) -> i32 {
        self.pid
    }

    pub(crate) fn is_running(&self) -> bool {
        self.exit_status().is_none()
    }

    /// The exit status, or the number of the signal that ended it; None while it runs.
    pub(crate) fn exit_status(&self) -> Option<i32> {
        todo!()
    }

    /// SIGTERM; on Windows, which has none, the child is ended. Nothing once it has exited.
    pub(crate) fn terminate(&self) {
        todo!()
    }

    /// SIGKILL. Nothing once it has exited.
    pub(crate) fn force_kill(&self) {
        todo!()
    }

    /// Whether it exits within `timeout`.
    pub(crate) fn wait_exit(&self, timeout: Duration) -> bool {
        let _ = timeout;
        todo!()
    }
}

/// A `vani` job started by `launch`. Dropping it leaves the job running.
#[derive(Debug, Clone)]
pub struct LaunchedJob {
    process: Arc<ChildProcess>,
    pub log: PathBuf,
    pub pid: i32,
    pub started_at: OffsetDateTime,
}

impl LaunchedJob {
    pub(crate) fn new(
        process: Arc<ChildProcess>,
        log: PathBuf,
        started_at: OffsetDateTime,
    ) -> Self {
        Self {
            pid: process.pid(),
            process,
            log,
            started_at,
        }
    }

    pub fn is_running(&self) -> bool {
        self.process.is_running()
    }

    /// The exit status once the job has ended; None while it runs.
    pub fn exit_status(&self) -> Option<i32> {
        self.process.exit_status()
    }

    /// SIGTERM: vani cancels the run and records it as cancelled.
    pub fn stop(&self) {
        self.process.terminate();
    }

    /// SIGKILL, for a job that ignored `stop()`.
    pub fn force_stop(&self) {
        self.process.force_kill();
    }
}

/// A `call` whose `CancelFlag` was set: the child was stopped and reaped, and there
/// is no reply. The caller asked for this, so it is not vani failing; a caller that superseded
/// the call drops it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaniCallCancelled {
    pub command: String,
}

impl fmt::Display for VaniCallCancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} was cancelled", self.command)
    }
}

impl std::error::Error for VaniCallCancelled {}

/// Set once to tell a thread to stop: `run`'s own pipe threads, and (passed as `cancellation`)
/// the call itself.
#[derive(Debug, Default)]
pub struct CancelFlag {
    value: AtomicBool,
}

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_set(&self) -> bool {
        self.value.load(Ordering::Acquire)
    }

    pub fn set(&self) {
        self.value.store(true, Ordering::Release);
    }
}
