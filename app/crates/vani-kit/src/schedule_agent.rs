//! Ports `ScheduleAgent.swift`.
//!
//! The schedule agent keeps Vani's daily schedule: a second login item (beside the
//! on-demand vani-apply-agent) that runs `vani daemon`, the one thing that fires
//! `schedule.daily_at`, as its child. The Go daemon already schedules, announces itself
//! in runs/daemon.json and takes manual runs through `vani run-request`; this only
//! starts it, with the environment a manual run gets (ManualRunLauncher), and keeps it
//! up.
//!
//! The decision model's key is read from the login Keychain by the same code path as a
//! manual run (`DraftRunner::prepare` with the decision key, bounded by `KEYCHAIN_TIMEOUT`) and
//! is passed only in the child's environment: never in the launchd plist, never in a
//! file, never in the agent's log. A missing, refused or unanswered read does not stop
//! the daemon (listing, scoring and the digest need no model); the daemon starts
//! without the key and says so in daemon.json, which status and the Pipeline tab show.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use time::OffsetDateTime;

use crate::contacts::JarvisLocationState;
use crate::draft_settings::DraftSettings;
use crate::drafting::{DraftRunnerKeyOutcome, DraftRunnerKeySource, DraftRunnerLaunch, KeyLookup, KeychainItemMetadata};
use crate::vani_process::LaunchedJob;

// MARK: ScheduleAgentConstants

/// The plist the app registers (SMAppService.agent(plistName:)); in
/// Contents/Library/LaunchAgents, and what macos/Support/LaunchAgents holds.
pub const PLIST_NAME: &str = "dev.vbcr.vani.schedule.agent.plist";
pub const LABEL: &str = "dev.vbcr.vani.schedule.agent";
/// The helper in Contents/Helpers that the plist's BundleProgram names.
pub const HELPER_NAME: &str = "vani-schedule-agent";
/// How long a daemon gets to end a run on SIGTERM before SIGKILL. The plist's
/// ExitTimeOut is longer, so launchd never kills the helper first.
pub const STOP_GRACE: Duration = Duration::from_secs(45);
/// The Keychain read's bound. A first read can wait on an "allow access" prompt nobody
/// answers; the daemon then starts without the key rather than not at all.
pub const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(30);
/// `vani daemon` exits with this status (sysexits EX_TEMPFAIL) when a
/// process-lifetime field changed: the schedule, or devprism.binary /
/// devprism.tools_hash. cmd/vani's exitConfigRestart is the same number.
/// A life under `CONFIG_RESTART_MIN_LIFE` is a crash loop and uses the normal
/// backoff instead of starting again at once.
pub const CONFIG_RESTART_STATUS: i32 = 75;
pub const CONFIG_RESTART_MIN_LIFE: Duration = Duration::from_secs(1);
/// What the helper logs when it starts the daemon again for that exit.
/// A fixed phrase: no config body and no key.
pub const CONFIG_RESTART_NOTE: &str = "daemon asked to restart so a schedule or devprism change applies";
/// Each settings read and key-existence check on the once-a-minute watch.
/// Two of them, then `STOP_GRACE` and a 2s reap, stay inside the signal
/// handler's wait (`STOP_GRACE` + 10) and launchd's ExitTimeOut (60).
pub const WATCH_BOUND: Duration = Duration::from_secs(2);
/// Logged when the bank's store cannot be resolved. A fixed sentence:
/// no path and no account.
pub const STORE_FAILURE_LINE: &str = "the apply store is unavailable and no writable store directory could be resolved";

// MARK: RelaunchPolicy

/// How long to wait before starting the daemon again after it ends. It never gives up
/// (the schedule must be kept), and never spins: the wait doubles from `base` to `cap`
/// while the daemon keeps ending soon after it starts, and starts over once one has lived
/// `stable_after`. A second daemon refused by the ledger lock exits at once and is waited out
/// the same way, so it takes over within `cap` of the first one ending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchPolicy {
    pub base: Duration,
    pub cap: Duration,
    pub stable_after: Duration,
    short_runs: u32,
}

impl Default for RelaunchPolicy {
    fn default() -> Self {
        RelaunchPolicy::new(Duration::from_secs(10), Duration::from_secs(300), Duration::from_secs(300))
    }
}

impl RelaunchPolicy {
    pub fn new(base: Duration, cap: Duration, stable_after: Duration) -> RelaunchPolicy {
        RelaunchPolicy { base, cap, stable_after, short_runs: 0 }
    }

    pub fn short_runs(&self) -> u32 {
        self.short_runs
    }

    /// The wait before the next start, given how long the daemon that just ended (or failed to
    /// start: 0) had been up.
    pub fn exited(&mut self, lifetime: Duration) -> Duration {
        let _ = lifetime;
        todo!()
    }
}

// MARK: ScheduleAgent

/// What one start of the daemon needs. Not `Debug`: the launch's environment holds keys.
pub enum ScheduleAttempt {
    /// Start `launch`, its output appended to `log`. `fingerprint` names the settings it was
    /// built from, to tell when they change.
    Start { launch: DraftRunnerLaunch, log: PathBuf, fingerprint: String },
    /// It cannot start, and why (a sentence for the log). `log` is where to write it, when known.
    CannotStart { why: String, log: Option<PathBuf> },
}

/// Whether this bundle can register the schedule agent. `Absent` is no plist.
/// `Unusable` is a file that must not be registered; the string is a fixed sentence
/// and never the file's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleAgentBundleCopy {
    Ready,
    Absent,
    Unusable(String),
}

/// Above this, the plist is refused unread past the cap. The shipped file is about 1 KiB.
pub const PLIST_BYTE_CAP: usize = 64 * 1024;

/// Keys the plist must not hold: no listener, no environment, nothing but the helper to run.
#[allow(dead_code)]
const FORBIDDEN_PLIST_KEYS: [&str; 10] = [
    "EnvironmentVariables",
    "MachServices",
    "Program",
    "ProgramArguments",
    "Sockets",
    "StandardErrorPath",
    "StandardOutPath",
    "UserName",
    "WatchPaths",
    "inetdCompatibility",
];

/// What ServiceManagement would be asked to register. A link is followed, and the
/// resolved path has to stay inside `bundle`. The plist has to be this agent (the
/// label and the helper path), with no listener and no environment, and the helper
/// has to be an executable file in the bundle.
pub fn inspect(bundle: &Path) -> ScheduleAgentBundleCopy {
    let _ = bundle;
    todo!()
}

/// The config and state folder the app resolved: its saved settings, else Vani's own
/// defaults. Both are pinned in the daemon's environment, so the daemon never resolves
/// them from a launchd environment of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleAgentPaths {
    pub config_path: String,
    pub state_dir: String,
}

pub fn resolve(settings: &DraftSettings) -> ScheduleAgentPaths {
    let _ = settings;
    todo!()
}

/// `<state dir>/logs/vani.err.log`: where `vani launchd plist` sends a daemon's output, so
/// the log the Pipeline tab names is the same either way.
pub fn log_url(state_dir: &str) -> PathBuf {
    Path::new(state_dir).join("logs").join("vani.err.log")
}

/// Writes the fixed store-failure line before the helper exits 1. launchd
/// discards the helper's stderr, so this is the line that says why it is
/// exiting. The error is not interpolated: it can carry a path.
pub fn report_store_failure(path: &Path, log: &ScheduleLog) {
    log.write(STORE_FAILURE_LINE, path);
}

/// Also the keys the config's providers need (the decision key's item and variable, the
/// active llm provider, and whether the watchlist has an Adzuna board) and the canonical Jarvis
/// state: a daemon holds the keys and `VANI_JARVIS_*` variables it was started with, with
/// VANI_NO_KEYCHAIN set, so switching a provider or changing `jarvis.json` / `contacts-copied`
/// must restart it.
pub(crate) fn fingerprint(
    settings: &DraftSettings,
    paths: &ScheduleAgentPaths,
    vani_binary: Option<&Path>,
    jarvis: &JarvisLocationState,
    contacts_copied: bool,
) -> String {
    let _ = (settings, paths, vani_binary, jarvis, contacts_copied);
    todo!()
}

/// The fingerprint of the settings saved now; `None` when they cannot be read, so an edit in
/// progress never stops a daemon that is running.
pub fn current_fingerprint(settings_dir: &Path, vani_binary: Option<&Path>) -> Option<String> {
    let _ = (settings_dir, vani_binary);
    todo!()
}

/// The start of the daemon for the settings saved in `settings_dir`: `vani daemon` with the
/// environment a manual run gets, the decision key included when the Keychain gives one.
/// It may wait on a Keychain prompt, up to `keychain_timeout`.
///
/// The agent passes `DraftRunnerKeySource::AnthropicAccount(anthropic_account locate())`,
/// `KEYCHAIN_TIMEOUT` and no `decision_key`.
pub fn attempt(
    settings_dir: &Path,
    vani_binary: &Path,
    keys: DraftRunnerKeySource,
    keychain_timeout: Duration,
    decision_key: Option<KeyLookup>,
) -> ScheduleAttempt {
    let _ = (settings_dir, vani_binary, keys, keychain_timeout, decision_key);
    todo!()
}

/// The Keychain item the configured decision provider's key is kept in, for the settings
/// saved in `settings_dir`: OpenRouter's when they cannot be read, as a launch would then
/// be refused anyway.
pub fn decision_key_service(settings_dir: &Path, vani_binary: Option<&Path>) -> String {
    let _ = (settings_dir, vani_binary);
    todo!()
}

/// What the log says about the key: a fixed phrase, never a value.
pub fn describe(key: &DraftRunnerKeyOutcome) -> String {
    let _ = key;
    todo!()
}

// MARK: ScheduleLog

/// Lines in the daemon's log from the helper itself: timestamped, one line, bounded, and
/// built from fixed phrases and exit statuses, so no key can be in one.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScheduleLog;

impl ScheduleLog {
    pub const MAX_LINE_CHARACTERS: usize = 400;
    /// A log past this is moved to `<name>.1` (replacing the last) before a start.
    pub const MAX_BYTES: u64 = 4 << 20;

    pub fn new() -> ScheduleLog {
        ScheduleLog
    }

    pub fn line(message: &str, at: OffsetDateTime) -> String {
        let _ = (message, at);
        todo!()
    }

    /// Appends one line to `path` (created 0600; a symlink is refused). A log that cannot be
    /// written is reported on stderr, which launchd discards: the agent still runs.
    pub fn write(&self, message: &str, path: &Path) {
        let _ = (message, path);
        todo!()
    }

    /// Moves a log larger than `max_bytes` aside. A long-lived daemon's own output is some KB a
    /// day; this keeps a crash loop from filling the disk.
    pub fn rotate_if_large(path: &Path, max_bytes: u64) {
        let _ = (path, max_bytes);
        todo!()
    }
}

// MARK: ScheduleSupervisor

/// The arguments of `ScheduleSupervisor::new` that have defaults.
#[derive(Clone)]
pub struct ScheduleSupervisorOptions {
    /// The saved settings' fingerprint, `None` when unreadable; a daemon
    /// started from other settings is restarted.
    pub current_fingerprint: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// Existence-only check, used when `key_metadata` is `None`.
    pub key_exists: Option<Arc<dyn Fn() -> Option<bool> + Send + Sync>>,
    /// Attributes-only Keychain metadata (existence and modification timestamp, never
    /// reading secret data); a daemon is restarted when the tracked key is added, rotated, or removed.
    pub key_metadata: Option<Arc<dyn Fn() -> Option<KeychainItemMetadata> + Send + Sync>>,
    pub policy: RelaunchPolicy,
    pub log: ScheduleLog,
    pub watch_interval: Duration,
    pub stop_grace: Duration,
    pub watch_bound: Duration,
    pub clock: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
}

impl Default for ScheduleSupervisorOptions {
    fn default() -> Self {
        ScheduleSupervisorOptions {
            current_fingerprint: Arc::new(|| None),
            key_exists: None,
            key_metadata: None,
            policy: RelaunchPolicy::default(),
            log: ScheduleLog,
            watch_interval: Duration::from_secs(60),
            stop_grace: STOP_GRACE,
            watch_bound: WATCH_BOUND,
            clock: Arc::new(OffsetDateTime::now_utc),
        }
    }
}

#[derive(Default)]
struct SupervisorState {
    stopped: bool,
    child_exited: bool,
    child_status: i32,
    /// The daemon `supervise` is watching, if one has a pid. `stop` signals it
    /// without waiting for the watch thread to leave a Keychain or file read.
    child: Option<Arc<LaunchedJob>>,
    starts: usize,
}

/// Runs the daemon as a child and starts it again when it ends, until `stop()`.
///
/// One thread runs `run()`; `stop()` is safe from any other (a signal handler's thread). A stop
/// SIGTERMs the running daemon at once, even while a watch check is in flight, then waits up to
/// `stop_grace` and SIGKILLs it.
#[allow(dead_code)]
pub struct ScheduleSupervisor {
    attempt: Arc<dyn Fn() -> ScheduleAttempt + Send + Sync>,
    current_fingerprint: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    key_metadata: Arc<dyn Fn() -> Option<KeychainItemMetadata> + Send + Sync>,
    log: ScheduleLog,
    fallback_log: PathBuf,
    watch_interval: Duration,
    stop_grace: Duration,
    watch_bound: Duration,
    clock: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
    policy: Mutex<RelaunchPolicy>,
    /// Shared with the closure a daemon's exit is reported to.
    state: Arc<(Mutex<SupervisorState>, Condvar)>,
}

impl ScheduleSupervisor {
    /// - `attempt`: builds the next start; called before each one, so a key added since is read.
    /// - `fallback_log`: where to write when the attempt names no log.
    pub fn new(
        attempt: Arc<dyn Fn() -> ScheduleAttempt + Send + Sync>,
        fallback_log: PathBuf,
        options: ScheduleSupervisorOptions,
    ) -> ScheduleSupervisor {
        let key_metadata: Arc<dyn Fn() -> Option<KeychainItemMetadata> + Send + Sync> =
            match (options.key_metadata, options.key_exists) {
                (Some(metadata), _) => metadata,
                (None, Some(exists)) => Arc::new(move || {
                    exists().map(|e| {
                        if e { KeychainItemMetadata::Present { modification_date: None } } else { KeychainItemMetadata::Missing }
                    })
                }),
                (None, None) => Arc::new(|| None),
            };
        ScheduleSupervisor {
            attempt,
            current_fingerprint: options.current_fingerprint,
            key_metadata,
            log: options.log,
            fallback_log,
            watch_interval: options.watch_interval,
            stop_grace: options.stop_grace,
            watch_bound: options.watch_bound,
            clock: options.clock,
            policy: Mutex::new(options.policy),
            state: Arc::new((Mutex::new(SupervisorState::default()), Condvar::new())),
        }
    }

    /// How many times the daemon has been started (tests and the log).
    pub fn starts(&self) -> usize {
        self.state.0.lock().unwrap_or_else(|e| e.into_inner()).starts
    }

    pub fn is_stopped(&self) -> bool {
        self.state.0.lock().unwrap_or_else(|e| e.into_inner()).stopped
    }

    /// Ends the daemon and makes `run()` return. Returns at once. The running child is SIGTERMed
    /// here, not when the watch thread next notices, so a stuck settings or Keychain check cannot
    /// keep the daemon up. `run()` returns once the child is gone (within `stop_grace` plus a moment).
    /// Safe to call twice.
    pub fn stop(&self) {
        todo!()
    }

    /// SIGKILL the running child. The signal handler calls this when `run()` has not returned
    /// before its wait ends. Safe to call twice, and when no child is running.
    pub fn force_stop_child(&self) {
        todo!()
    }

    /// Blocks, starting the daemon and starting it again, until `stop()`.
    pub fn run(&self) {
        todo!()
    }

    /// Why the running daemon should be replaced, or `None`. Each check is bounded.
    /// A check that does not return is not a change: a hang must not restart the
    /// daemon and must not hold up `stop()`. A `None` fingerprint (settings unreadable)
    /// or `None` key metadata is a value, not a timeout.
    pub(crate) fn restart_reason(
        &self,
        key: &DraftRunnerKeyOutcome,
        started_from: &str,
        started_key: Option<&KeychainItemMetadata>,
    ) -> Option<String> {
        let _ = (key, started_from, started_key);
        todo!()
    }
}
