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

mod unit;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use time::{OffsetDateTime, UtcOffset};
use unicode_segmentation::UnicodeSegmentation;

use crate::agent::{
    self, BundleMemberMemberBytes, BundleMemberMemberRun, BundleMemberPlace, is_newline,
};
use crate::contacts::{self, JarvisLocation, JarvisLocationState};
use crate::demo_mode::DemoMode;
use crate::draft_settings::DraftSettings;
use crate::drafting::{
    DraftRunnerKeyOutcome, DraftRunnerKeySource, DraftRunnerLaunch, DraftRunnerPrepared, KeyLookup,
    KeychainItemMetadata, has_adzuna_board,
};
use crate::model_switch::{ModelChoices, ModelSwitchClient};
use crate::vani_process::{self, LaunchedJob};

pub use unit::ScheduleUnit;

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
pub const CONFIG_RESTART_NOTE: &str =
    "daemon asked to restart so a schedule or devprism change applies";
/// Each settings read and key-existence check on the once-a-minute watch.
/// Two of them, then `STOP_GRACE` and a 2s reap, stay inside the signal
/// handler's wait (`STOP_GRACE` + 10) and launchd's ExitTimeOut (60).
pub const WATCH_BOUND: Duration = Duration::from_secs(2);
/// Logged when the bank's store cannot be resolved. A fixed sentence:
/// no path and no account.
pub const STORE_FAILURE_LINE: &str =
    "the apply store is unavailable and no writable store directory could be resolved";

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
        RelaunchPolicy::new(
            Duration::from_secs(10),
            Duration::from_secs(300),
            Duration::from_secs(300),
        )
    }
}

impl RelaunchPolicy {
    pub fn new(base: Duration, cap: Duration, stable_after: Duration) -> RelaunchPolicy {
        RelaunchPolicy {
            base,
            cap,
            stable_after,
            short_runs: 0,
        }
    }

    pub fn short_runs(&self) -> u32 {
        self.short_runs
    }

    /// The wait before the next start, given how long the daemon that just ended (or failed to
    /// start: 0) had been up.
    pub fn exited(&mut self, lifetime: Duration) -> Duration {
        if lifetime >= self.stable_after {
            self.short_runs = 0;
        }
        let wait = self
            .base
            .saturating_mul(1 << self.short_runs.min(30))
            .min(self.cap);
        self.short_runs = self.short_runs.saturating_add(1);
        wait
    }
}

// MARK: ScheduleAgent

/// What one start of the daemon needs. Not `Debug`: the launch's environment holds keys.
pub enum ScheduleAttempt {
    /// Start `launch`, its output appended to `log`. `fingerprint` names the settings it was
    /// built from, to tell when they change.
    Start {
        launch: DraftRunnerLaunch,
        log: PathBuf,
        fingerprint: String,
    },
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
    inspect_with(bundle, plist_contents)
}

/// What the agent plist holds at its top.
#[cfg_attr(
    not(any(test, target_os = "macos")),
    allow(dead_code, reason = "only a Mac reads a plist")
)]
pub(crate) enum PlistContents {
    NotAPropertyList,
    NotADictionary,
    /// Every key, with its value when that is a string.
    Dictionary(BTreeMap<String, Option<String>>),
}

/// The bundle and its login items exist only on macOS, where a plist can be read.
#[cfg(target_os = "macos")]
fn plist_contents(data: &[u8]) -> PlistContents {
    match plist::Value::from_reader(std::io::Cursor::new(data)) {
        Err(_) => PlistContents::NotAPropertyList,
        Ok(plist::Value::Dictionary(fields)) => PlistContents::Dictionary(
            fields
                .into_iter()
                .map(|(key, value)| (key, value.into_string()))
                .collect(),
        ),
        Ok(_) => PlistContents::NotADictionary,
    }
}

#[cfg(not(target_os = "macos"))]
fn plist_contents(_data: &[u8]) -> PlistContents {
    PlistContents::NotAPropertyList
}

/// `inspect` with the plist reader injected.
pub(crate) fn inspect_with(
    bundle: &Path,
    read_plist: impl Fn(&[u8]) -> PlistContents,
) -> ScheduleAgentBundleCopy {
    let refused = |sentence: &str| ScheduleAgentBundleCopy::Unusable(sentence.to_owned());
    let plist = match agent::place(
        bundle,
        &format!("Contents/Library/LaunchAgents/{PLIST_NAME}"),
    ) {
        BundleMemberPlace::Absent => return ScheduleAgentBundleCopy::Absent,
        BundleMemberPlace::Outside => {
            return refused("The schedule agent plist is outside this copy of the app.");
        }
        BundleMemberPlace::NotFile => return refused("The schedule agent plist is not a file."),
        BundleMemberPlace::File(path) => path,
    };
    let data = match agent::read(&plist, bundle, PLIST_BYTE_CAP) {
        BundleMemberMemberBytes::Data(data) => data,
        BundleMemberMemberBytes::Oversized => {
            return refused("The schedule agent plist is larger than 64 KiB.");
        }
        BundleMemberMemberBytes::Outside => {
            return refused("The schedule agent plist is outside this copy of the app.");
        }
        BundleMemberMemberBytes::Unreadable => {
            return refused("The schedule agent plist could not be read.");
        }
    };
    if data.is_empty() {
        return refused("The schedule agent plist is empty.");
    }
    let fields = match read_plist(&data) {
        PlistContents::NotAPropertyList => {
            return refused("The schedule agent plist is not a property list.");
        }
        PlistContents::NotADictionary => {
            return refused("The schedule agent plist is not a dictionary.");
        }
        PlistContents::Dictionary(fields) => fields,
    };
    if let Some(key) = FORBIDDEN_PLIST_KEYS
        .into_iter()
        .find(|key| fields.contains_key(*key))
    {
        return refused(&format!(
            "The schedule agent plist contains {key}, so it was not registered."
        ));
    }
    let text = |key: &str| fields.get(key).and_then(Option::as_deref);
    if text("Label") != Some(LABEL) {
        return refused("The schedule agent plist is not the schedule agent.");
    }
    let helper = format!("Contents/Helpers/{HELPER_NAME}");
    if text("BundleProgram") != Some(&helper) {
        return refused("The schedule agent plist does not name its helper.");
    }
    match agent::place(bundle, &helper) {
        BundleMemberPlace::Absent => {
            refused("The schedule agent helper is not in this copy of the app.")
        }
        BundleMemberPlace::Outside => {
            refused("The schedule agent helper is outside this copy of the app.")
        }
        BundleMemberPlace::NotFile => refused("The schedule agent helper is not a file."),
        BundleMemberPlace::File(helper) => match agent::executable(&helper, bundle) {
            BundleMemberMemberRun::Yes => ScheduleAgentBundleCopy::Ready,
            BundleMemberMemberRun::Outside => {
                refused("The schedule agent helper is outside this copy of the app.")
            }
            BundleMemberMemberRun::No => refused("The schedule agent helper cannot be run."),
        },
    }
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
    let or = |saved: &str, default: fn() -> String| {
        if saved.is_empty() {
            default()
        } else {
            saved.to_owned()
        }
    };
    ScheduleAgentPaths {
        config_path: or(&settings.vani_config, vani_process::default_config_path),
        state_dir: or(&settings.vani_state_dir, vani_process::default_state_dir),
    }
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

fn saved_settings(settings_dir: &Path) -> Result<DraftSettings, String> {
    let settings = DraftSettings::load(settings_dir).map_err(|e| e.to_string())?;
    settings.validated().map_err(|e| e.to_string())
}

fn jarvis(settings_dir: &Path) -> JarvisLocationState {
    JarvisLocation::load(
        settings_dir,
        &vani_process::process_environment(),
        DemoMode::root(),
    )
}

/// `None` when `vani config models` does not answer.
fn models(vani_binary: &Path, paths: &ScheduleAgentPaths) -> Option<ModelChoices> {
    let config = Some(paths.config_path.clone());
    let state = Some(paths.state_dir.clone());
    ModelSwitchClient::new(vani_binary, config, state, ModelSwitchClient::TIMEOUT)
        .load()
        .ok()
}

fn jarvis_fingerprint(jarvis: &JarvisLocationState, contacts_copied: bool) -> String {
    let marker = if contacts_copied { "1" } else { "0" };
    match jarvis {
        JarvisLocationState::Absent => format!("absent\t{marker}"),
        JarvisLocationState::Configured(at) => format!(
            "configured\t{marker}\t{}\t{}\t{}\t{}",
            at.binary, at.root, at.bank, at.socket
        ),
        JarvisLocationState::Broken(reason) => format!("broken\t{marker}\t{reason}"),
    }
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
    let models = vani_binary.and_then(|vani| models(vani, paths));
    let route = models
        .as_ref()
        .map_or_else(ModelSwitchClient::fallback_decision_key_route, |m| {
            m.decision_key_route()
        });
    let llm = models.as_ref().map_or("", |m| m.llm.provider.as_str());
    // A workflow moved to another provider needs that provider's key in the daemon too.
    let mut workflow_keys: Vec<String> = models
        .iter()
        .flat_map(|m| &m.key_routes)
        .map(|r| format!("{} {}", r.service, r.env_var))
        .collect();
    workflow_keys.sort();
    // Adding the first Adzuna board must restart the daemon too: it is started holding the
    // Adzuna variables only when the watchlist had such a board then.
    let adzuna = if has_adzuna_board(Some(&paths.config_path)) {
        "adzuna"
    } else {
        ""
    };
    [
        paths.config_path.as_str(),
        &paths.state_dir,
        &settings.anthropic_account,
        &format!("{} {}", route.service, route.env_var),
        llm,
        &workflow_keys.join(","),
        adzuna,
        &jarvis_fingerprint(jarvis, contacts_copied),
    ]
    .join("\n")
}

/// The fingerprint of the settings saved now; `None` when they cannot be read, so an edit in
/// progress never stops a daemon that is running.
pub fn current_fingerprint(settings_dir: &Path, vani_binary: Option<&Path>) -> Option<String> {
    let settings = saved_settings(settings_dir).ok()?;
    let paths = resolve(&settings);
    let copied = contacts::exists(settings_dir);
    Some(fingerprint(
        &settings,
        &paths,
        vani_binary,
        &jarvis(settings_dir),
        copied,
    ))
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
    let settings = match saved_settings(settings_dir) {
        Ok(settings) => settings,
        Err(why) => return ScheduleAttempt::CannotStart { why, log: None },
    };
    let paths = resolve(&settings);
    let pinned = DraftSettings {
        vani_config: paths.config_path.clone(),
        vani_state_dir: paths.state_dir.clone(),
        ..settings.clone()
    };
    let jarvis = jarvis(settings_dir);
    let contacts_copied = contacts::exists(settings_dir);
    let runner = pinned.runner(
        vani_binary,
        keys,
        keychain_timeout,
        decision_key,
        jarvis.clone(),
    );
    let log = log_url(&paths.state_dir);
    match runner.prepare(&["daemon".to_owned()], true, true) {
        DraftRunnerPrepared::Refused(reply) => ScheduleAttempt::CannotStart {
            why: reply
                .error
                .unwrap_or_else(|| "vani could not be started".to_owned()),
            log: Some(log),
        },
        DraftRunnerPrepared::Launch(launch) => ScheduleAttempt::Start {
            launch,
            log,
            fingerprint: fingerprint(
                &settings,
                &paths,
                Some(vani_binary),
                &jarvis,
                contacts_copied,
            ),
        },
    }
}

/// The Keychain item the configured decision provider's key is kept in, for the settings
/// saved in `settings_dir`: OpenRouter's when they cannot be read, as a launch would then
/// be refused anyway.
pub fn decision_key_service(settings_dir: &Path, vani_binary: Option<&Path>) -> String {
    let configured = || {
        let settings = saved_settings(settings_dir).ok()?;
        Some(models(vani_binary?, &resolve(&settings))?.decision_key_route())
    };
    configured()
        .unwrap_or_else(ModelSwitchClient::fallback_decision_key_route)
        .service
}

/// What the log says about the key: a fixed phrase, never a value.
pub fn describe(key: &DraftRunnerKeyOutcome) -> String {
    match key {
        DraftRunnerKeyOutcome::Present => "decision key read from the Keychain".to_owned(),
        DraftRunnerKeyOutcome::NotRequested => "decision key not requested".to_owned(),
        DraftRunnerKeyOutcome::NotFound => "no decision key in the Keychain (the item for the configured decision provider); the daemon runs with the model disabled".to_owned(),
        DraftRunnerKeyOutcome::Failed(why) => {
            format!("decision key not read ({why}); the daemon runs with the model disabled")
        }
    }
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
        let one = message
            .split(is_newline)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let bounded = match one.grapheme_indices(true).nth(Self::MAX_LINE_CHARACTERS) {
            Some((end, _)) => format!("{}…", &one[..end]),
            None => one,
        };
        let at = at.to_offset(UtcOffset::UTC);
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z vani-schedule-agent: {bounded}\n",
            at.year(),
            u8::from(at.month()),
            at.day(),
            at.hour(),
            at.minute(),
            at.second()
        )
    }

    /// Appends one line to `path` (created 0600; a symlink is refused). A log that cannot be
    /// written is reported on stderr, which launchd discards: the agent still runs.
    pub fn write(&self, message: &str, path: &Path) {
        let line = Self::line(message, OffsetDateTime::now_utc());
        if let Err(error) = append(path, line.as_bytes()) {
            let _ = writeln!(
                std::io::stderr(),
                "vani-schedule-agent: cannot write {}: {error}",
                path.display()
            );
        }
    }

    /// Moves a log larger than `max_bytes` aside. A long-lived daemon's own output is some KB a
    /// day; this keeps a crash loop from filling the disk.
    pub fn rotate_if_large(path: &Path, max_bytes: u64) {
        let large = path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() > max_bytes);
        if large {
            let mut aside = path.as_os_str().to_owned();
            aside.push(".1");
            let _ = std::fs::rename(path, aside);
        }
    }
}

/// Appends to `path` (created 0600 in a 0700 folder), refusing a symlink there.
fn append(path: &Path, line: &[u8]) -> std::io::Result<()> {
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    let mut file = std::fs::OpenOptions::new();
    file.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        folder.mode(0o700);
        file.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(not(unix))]
    if path.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        return Err(std::io::Error::other("it is a symbolic link"));
    }
    if let Some(parent) = path.parent() {
        folder.create(parent)?;
    }
    file.open(path)?.write_all(line)
}

// MARK: termination

/// Sends one `()` for each SIGTERM or SIGINT, which from now on do not end this process. Once per process: a later
/// call takes over from the first. Children are not affected: a caught signal is the default again in them.
/// Elsewhere than on macOS and Linux nothing is sent, and the system ends the process as it does any other.
pub fn on_termination(terminated: mpsc::Sender<()>) -> std::io::Result<()> {
    #[cfg(not(unix))]
    std::mem::forget(terminated); // a dropped sender would read as a stop
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::fd::IntoRawFd;
        use std::os::unix::net::UnixStream;
        use std::sync::atomic::{AtomicI32, Ordering};

        static WAKE: AtomicI32 = AtomicI32::new(-1);

        // Only what a signal handler may do: one write to a socket that never blocks.
        extern "C" fn wake(_: libc::c_int) {
            let byte = 0u8;
            // SAFETY: `write` is async-signal-safe and `byte` outlives the call; a descriptor of -1 is only an error.
            unsafe {
                libc::write(
                    WAKE.load(Ordering::Relaxed),
                    std::ptr::from_ref(&byte).cast(),
                    1,
                )
            };
        }

        let (mut reader, writer) = UnixStream::pair()?;
        writer.set_nonblocking(true)?;
        // Never closed: the handler may write to it until the process ends.
        WAKE.store(writer.into_raw_fd(), Ordering::Relaxed);
        std::thread::spawn(move || {
            let mut byte = [0u8];
            while reader.read_exact(&mut byte).is_ok() && terminated.send(()).is_ok() {}
        });
        for signal in [libc::SIGTERM, libc::SIGINT] {
            // SAFETY: an all-zero `sigaction` is an empty mask with no flags; the handler is a plain C function.
            let set = unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = wake as extern "C" fn(libc::c_int) as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART;
                libc::sigaction(signal, &action, std::ptr::null_mut())
            };
            if set != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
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
                        if e {
                            KeychainItemMetadata::Present {
                                modification_date: None,
                            }
                        } else {
                            KeychainItemMetadata::Missing
                        }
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
        self.state().starts
    }

    pub fn is_stopped(&self) -> bool {
        self.state().stopped
    }

    /// Ends the daemon and makes `run()` return. Returns at once. The running child is SIGTERMed
    /// here, not when the watch thread next notices, so a stuck settings or Keychain check cannot
    /// keep the daemon up. `run()` returns once the child is gone (within `stop_grace` plus a moment).
    /// Safe to call twice.
    pub fn stop(&self) {
        let job = {
            let mut state = self.state();
            state.stopped = true;
            state.child.clone()
        };
        self.state.1.notify_all();
        if let Some(job) = job {
            job.stop();
        }
    }

    /// SIGKILL the running child. The signal handler calls this when `run()` has not returned
    /// before its wait ends. Safe to call twice, and when no child is running.
    pub fn force_stop_child(&self) {
        let job = self.state().child.clone();
        if let Some(job) = job {
            job.force_stop();
        }
    }

    /// Blocks, starting the daemon and starting it again, until `stop()`.
    pub fn run(&self) {
        while !self.is_stopped() {
            let wait = match (self.attempt)() {
                ScheduleAttempt::CannotStart { why, log } => self.not_started(&why, log.as_deref()),
                ScheduleAttempt::Start {
                    launch,
                    log,
                    fingerprint,
                } => {
                    if self.is_stopped() {
                        return; // a stop that came during a Keychain wait starts nothing
                    }
                    self.supervise(&launch, &log, &fingerprint)
                }
            };
            self.pause(wait);
        }
    }

    #[cfg(test)]
    /// Why the running daemon should be replaced, or `None`. Each check is bounded.
    /// A check that does not return is not a change: a hang must not restart the
    /// daemon and must not hold up `stop()`. A `None` fingerprint (settings unreadable)
    /// or `None` key metadata is a value, not a timeout.
    pub(crate) fn restart_reason(
        &self,
        key: &DraftRunnerKeyOutcome,
        started_from: &str,
        started_key: Option<&KeychainItemMetadata>,
    ) -> Option<&'static str> {
        self.evaluate_watch(key, started_from, started_key).reason
    }

    fn state(&self) -> MutexGuard<'_, SupervisorState> {
        self.state.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits until `done` or `deadline`; whether it was `done`.
    fn wait_until(&self, deadline: Instant, done: impl Fn(&SupervisorState) -> bool) -> bool {
        let mut state = self.state();
        while !done(&state) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .state
                .1
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    /// The wait before the next start, for a daemon that had been up `lifetime`.
    fn next_wait(&self, lifetime: Duration) -> Duration {
        self.policy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .exited(lifetime)
    }

    /// Logs a start that could not be made; returns how long to wait before the next.
    fn not_started(&self, why: &str, log: Option<&Path>) -> Duration {
        self.note(&format!("cannot start the daemon: {why}"), log);
        let wait = self.next_wait(Duration::ZERO);
        self.note(&format!("trying again in {} s", wait.as_secs()), log);
        wait
    }

    /// One daemon, start to end; returns how long to wait before the next.
    fn supervise(&self, launch: &DraftRunnerLaunch, log: &Path, fingerprint: &str) -> Duration {
        let mut started_key = bound(&self.key_metadata, self.watch_bound).flatten();
        if self.is_stopped() {
            return Duration::ZERO;
        }
        ScheduleLog::rotate_if_large(log, ScheduleLog::MAX_BYTES);
        self.note(
            &format!("starting vani daemon ({})", describe(&launch.decision_key)),
            Some(log),
        );
        {
            let mut state = self.state();
            state.child_exited = false;
            state.child_status = 0;
        }
        let started = (self.clock)();
        let shared = Arc::clone(&self.state);
        let on_exit = Arc::new(move |status: i32| {
            let mut state = shared.0.lock().unwrap_or_else(|e| e.into_inner());
            state.child_exited = true;
            state.child_status = status;
            shared.1.notify_all();
        });
        let launched = vani_process::launch(
            &launch.program,
            &launch.arguments,
            &launch.environment,
            log,
            true,
            on_exit,
        );
        let job = match launched {
            Ok(job) => Arc::new(job),
            Err(error) => return self.not_started(&error.to_string(), Some(log)),
        };
        // Visible to stop() before the watch loop, which drops the lock while it reads
        // settings and the Keychain.
        {
            let mut state = self.state();
            state.child = Some(Arc::clone(&job));
            state.starts += 1;
        }
        let mut reason = None;
        while reason.is_none() {
            if self.wait_until(Instant::now() + self.watch_interval, |s| {
                s.child_exited || s.stopped
            }) {
                break;
            }
            let watch =
                self.evaluate_watch(&launch.decision_key, fingerprint, started_key.as_ref());
            if watch.reason.is_none() && started_key.is_none() {
                started_key = watch.observed_key;
            }
            reason = watch.reason;
        }
        if !self.state().child_exited {
            // Signal before any log write: a stuck log must not leave the child running.
            self.end(&job);
            let why = match reason {
                Some(reason) if !self.is_stopped() => format!("restarting the daemon: {reason}"),
                _ => "stopping the daemon".to_owned(),
            };
            self.note(&why, Some(log));
        }
        let status = {
            let mut state = self.state();
            state.child = None;
            state.child_status
        };
        let lived = Duration::try_from((self.clock)() - started).unwrap_or_default();
        let ended = format!("daemon ended (status {status}) after {} s", lived.as_secs());
        if self.is_stopped() {
            self.note(&format!("{ended}; the agent is stopping"), Some(log));
            return Duration::ZERO;
        }
        // Exit 75 is the daemon asking to be replaced so a schedule or DevPrism
        // change applies. One restart, immediately, once it has actually been up.
        // An instant 75 is the crash-loop backoff, or a bug would spin.
        if status == CONFIG_RESTART_STATUS && lived >= CONFIG_RESTART_MIN_LIFE {
            self.note(CONFIG_RESTART_NOTE, Some(log));
            return Duration::ZERO;
        }
        let wait = self.next_wait(lived);
        self.note(
            &format!("{ended}; starting it again in {} s", wait.as_secs()),
            Some(log),
        );
        wait
    }

    fn evaluate_watch(
        &self,
        key: &DraftRunnerKeyOutcome,
        started_from: &str,
        started_key: Option<&KeychainItemMetadata>,
    ) -> Watch {
        use KeychainItemMetadata::{Missing, Present};
        let nothing = Watch {
            reason: None,
            observed_key: None,
        };
        match bound(&self.current_fingerprint, self.watch_bound) {
            None => return nothing,
            Some(Some(now)) if now != started_from => {
                return Watch {
                    reason: Some("the app's Vani settings changed"),
                    observed_key: None,
                };
            }
            Some(_) => {}
        }
        if self.is_stopped() {
            return nothing;
        }
        let Some(now) = bound(&self.key_metadata, self.watch_bound).flatten() else {
            return nothing;
        };
        let reason = match now {
            Present { .. } if *key == DraftRunnerKeyOutcome::NotFound => {
                Some("the decision key is now in the Keychain")
            }
            Present { .. } if started_key.is_some_and(|started| *started != now) => {
                Some("the decision key changed in the Keychain")
            }
            Missing
                if *key == DraftRunnerKeyOutcome::Present
                    || matches!(started_key, Some(Present { .. })) =>
            {
                Some("the decision key was removed from the Keychain")
            }
            _ => None,
        };
        Watch {
            reason,
            observed_key: Some(now),
        }
    }

    /// SIGTERM, then SIGKILL after `stop_grace`, then a moment to be reaped.
    fn end(&self, job: &LaunchedJob) {
        job.stop();
        if !self.wait_until(Instant::now() + self.stop_grace, |s| s.child_exited) {
            job.force_stop();
            self.wait_until(Instant::now() + Duration::from_secs(2), |s| s.child_exited);
        }
    }

    /// Waits `wait`, or until `stop()`.
    fn pause(&self, wait: Duration) {
        self.wait_until(Instant::now() + wait, |s| s.stopped);
    }

    fn note(&self, message: &str, log: Option<&Path>) {
        self.log.write(message, log.unwrap_or(&self.fallback_log));
    }
}

/// One look at the settings and the key while a daemon runs.
struct Watch {
    /// Why the daemon should be replaced.
    reason: Option<&'static str>,
    observed_key: Option<KeychainItemMetadata>,
}

/// Runs `work` and waits up to `limit`: what it returned, or `None` when it did not return in time. That is
/// not a change, and is not the `None` a missing settings file already returns. The work is abandoned, not
/// cancelled, if it outlives the wait: the same pattern as `DraftRunner::bounded`.
fn bound<T: Send + 'static>(work: &Arc<dyn Fn() -> T + Send + Sync>, limit: Duration) -> Option<T> {
    let (done, result) = mpsc::channel();
    let work = Arc::clone(work);
    std::thread::Builder::new()
        .name("vani-schedule-watch".to_owned())
        .spawn(move || {
            let _ = done.send(work());
        })
        .ok()?;
    result.recv_timeout(limit).ok()
}

#[cfg(test)]
pub(crate) mod tests;
