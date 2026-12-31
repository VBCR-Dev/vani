//! Port of `macos/Sources/VaniApplyKit/VaniProcess.swift`.
//!
//! Runs Vani's Go CLI as a child process: a minimal environment (never this
//! process's), optional stdin, a ceiling on time and on bytes kept from stdout.
//! The one place the app and the Chrome host start `vani`; `vani draft` and
//! `vani jobs` both go through it.
//!
//! Swift's `VaniProcess` and `VaniExit` namespaces are both free functions here.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use time::OffsetDateTime;

use crate::app_group::{self, home_directory, make_private_directory};
use crate::bank_validator::{BankError, prefix_characters};
use crate::demo_mode::{DemoMode, DemoRoot};
use crate::distribution_channel::DistributionChannel;
use crate::pipeline::PipelineStatus;
use crate::wire::{WireError, whole_numbers};

/// The folder holding this process's executable (the app's Contents/Helpers
/// for the host and the agent), where the bundled `vani` lives. It never
/// trusts argv[0]: launchd starts an SMAppService agent with argv[0] set to
/// the plist's relative BundleProgram, which would resolve against "/".
///
/// `argv0` is only a fallback for an `executable` (`std::env::current_exe`) that is not known.
pub fn helpers_directory(argv0: &str, executable: Option<&Path>) -> PathBuf {
    let program = match executable {
        Some(e) if e.is_absolute() => e.to_owned(),
        _ => std::path::absolute(argv0).unwrap_or_else(|_| PathBuf::from(argv0)),
    };
    // Not on Windows, where resolving a path rewrites it in a form (`\\?\`) many programs refuse.
    let program = if cfg!(windows) {
        program
    } else {
        program.canonicalize().unwrap_or(program)
    };
    program.parent().map_or_else(PathBuf::new, Path::to_owned)
}

/// The `vani` this app runs when the settings name none: the one beside it, or this program itself when `vani` is
/// the app's host. None when there is neither.
pub fn own_vani() -> Option<PathBuf> {
    let this = std::env::current_exe().ok();
    let argv0 = std::env::args().next().unwrap_or_default();
    let name = if cfg!(windows) { "vani.exe" } else { "vani" };
    let beside = helpers_directory(&argv0, this.as_deref()).join(name);
    if crate::bridge::installed().is_some() {
        return this;
    }
    beside.is_file().then_some(beside)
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
    if let Some(demo) = DemoMode::root() {
        return shown(demo.config());
    }
    shown(match channel {
        DistributionChannel::Direct => direct_paths(&path_variable, &home_directory()).0,
        DistributionChannel::MacAppStore => {
            app_group::vani_directory(&app_group::identifier()).join("config.json")
        }
    })
}

fn shown(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

fn path_variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The config file and state folder `config.Paths` in the Go CLI picks on this system with neither
/// `VANI_CONFIG` nor `VANI_STATE_DIR` set.
fn direct_paths(var: &dyn Fn(&str) -> Option<PathBuf>, home: &Path) -> (PathBuf, PathBuf) {
    if cfg!(target_os = "macos") {
        let base = home.join("Library/Application Support/Vani");
        (base.join("config.json"), base.join("state"))
    } else if cfg!(windows) {
        let base = var("APPDATA")
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join("Vani");
        (base.join("config.json"), base.join("state"))
    } else {
        // The XDG spec says a relative value is invalid and must be ignored.
        let xdg = |name, fallback| {
            var(name)
                .filter(|d| d.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
                .join("vani")
        };
        (
            xdg("XDG_CONFIG_HOME", ".config").join("config.json"),
            xdg("XDG_STATE_HOME", ".local/state"),
        )
    }
}

/// Vani's default state folder for the given distribution channel; a demo's own in a demo:
/// - `Direct`: what `config.Paths` in the Go CLI resolves to on this system
///   (`~/Library/Application Support/Vani/state`, `$XDG_STATE_HOME/vani`, `%AppData%\Vani\state`)
/// - `MacAppStore`: `<App Group container>/vani/state` (shared across app and agents)
pub fn default_state_dir_for(channel: DistributionChannel) -> String {
    if let Some(demo) = DemoMode::root() {
        return shown(demo.state());
    }
    shown(match channel {
        DistributionChannel::Direct => direct_paths(&path_variable, &home_directory()).1,
        DistributionChannel::MacAppStore => {
            app_group::vani_directory(&app_group::identifier()).join("state")
        }
    })
}

/// The PATH every `vani` child gets on macOS and Linux.
#[cfg(unix)]
const CHILD_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin";

/// What a `vani` child cannot work without on its own system, by name: where the session's secret store
/// answers and where the user keeps config and state on Linux, and where Windows keeps itself, its
/// programs and the user's data.
const PASSED_ON: &[&str] = if cfg!(target_os = "macos") {
    &[]
} else if cfg!(windows) {
    &[
        "SystemRoot",
        "SystemDrive",
        "windir",
        "ComSpec",
        "PATHEXT",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "TEMP",
        "TMP",
    ]
} else {
    &[
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
    ]
};

/// The base environment: PATH, the home folder, the user's name and the folder for temporary files.
fn base_environment() -> BTreeMap<String, String> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(|v| v.to_string_lossy().into_owned())
    };
    let mut env = BTreeMap::new();
    #[cfg(unix)]
    {
        env.insert("PATH".to_owned(), CHILD_PATH.to_owned());
        env.insert("HOME".to_owned(), shown(home_directory()));
        #[cfg(target_os = "macos")]
        let (user, temp) = (
            Some(objc2_foundation::NSUserName().to_string()),
            objc2_foundation::NSTemporaryDirectory().to_string(),
        );
        #[cfg(not(target_os = "macos"))]
        let (user, temp) = (
            var("USER").or_else(|| var("LOGNAME")),
            shown(std::env::temp_dir()),
        );
        env.extend(user.map(|user| ("USER".to_owned(), user)));
        env.insert(
            "TMPDIR".to_owned(),
            format!("{}/", temp.trim_end_matches('/')),
        );
    }
    #[cfg(windows)]
    {
        let root = var("SystemRoot").unwrap_or_else(|| r"C:\Windows".to_owned());
        env.insert(
            "PATH".to_owned(),
            format!(r"{root}\System32;{root};{root}\System32\WindowsPowerShell\v1.0"),
        );
        env.extend(var("USERNAME").map(|user| ("USERNAME".to_owned(), user)));
    }
    for name in PASSED_ON {
        env.extend(var(name).map(|value| ((*name).to_owned(), value)));
    }
    env
}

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
    let mut env = base_environment();
    let pin_app_group_defaults = match channel {
        Some(channel) => channel == DistributionChannel::MacAppStore,
        None => DistributionChannel::is_sandboxed(&process_environment()),
    };
    for (name, given, default) in [
        (
            "VANI_CONFIG",
            config_path,
            default_config_path_for as fn(DistributionChannel) -> String,
        ),
        ("VANI_STATE_DIR", state_dir, default_state_dir_for),
    ] {
        if let Some(path) = given.filter(|p| !p.is_empty()) {
            env.insert(name.to_owned(), path.to_owned());
        } else if pin_app_group_defaults {
            env.insert(name.to_owned(), default(DistributionChannel::MacAppStore));
        }
    }
    if let Some(demo) = demo {
        // The user's own folders and secret store are not a demo's to open.
        env.retain(|name, _| !name.starts_with("XDG_") && name != "DBUS_SESSION_BUS_ADDRESS");
        for (name, value) in [
            ("HOME", shown(demo.home())),
            ("TMPDIR", shown(demo.temp()) + "/"),
            ("VANI_CONFIG", shown(demo.config())),
            ("VANI_STATE_DIR", shown(demo.state())),
            ("VANI_NO_KEYCHAIN", "1".to_owned()),
        ] {
            env.insert(name.to_owned(), value);
        }
    }
    env
}

/// This process's own environment, for the few seams that read it (never given to a child). A value that
/// is not UTF-8 is kept with its bad bytes replaced, so a variable that is set never reads as unset
/// (`std::env::vars` panics on one).
pub fn process_environment() -> BTreeMap<String, String> {
    std::env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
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

/// Callback invoked with each chunk of stdout read from a child process.
pub type StdoutCallback = Arc<dyn Fn(&[u8]) + Send + Sync>;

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
    on_stdout: Option<StdoutCallback>,
) -> VaniProcessOutcome {
    if !is_executable(binary) {
        return not_started(missing(binary));
    }
    let cancelled = VaniProcessOutcome {
        cancelled: true,
        ..Default::default()
    };
    if cancellation.is_some_and(CancelFlag::is_set) {
        return cancelled;
    }
    let deadline = Deadline::after(timeout);
    let mut command = command(binary, arguments, environment);
    command
        .stdin(input.map_or_else(Stdio::null, |_| Stdio::piped()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match start(&mut command) {
        Ok(child) => child,
        Err(e) => return not_started(could_not_start(&e)),
    };
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let child = ChildProcess::new(child);

    // stdin, stdout and stderr each move on their own thread: any one of
    // them done in sequence before another lets a child that fills one pipe
    // while the parent waits on a different one stall until the timeout.
    let stops = Arc::new(PumpStops::default());
    let (ended, ends) = mpsc::channel();
    let mut spawned = Ok(());
    if let (Some(stdin), Some(input)) = (stdin, input) {
        let (input, stops, ended) = (input.to_vec(), Arc::clone(&stops), ended.clone());
        spawned = spawned.and(spawn(move || {
            feed(&input, stdin, &stops);
            let _ = ended.send(End::Fed);
        }));
    }
    if let Some(stdout) = stdout {
        let (stops, ended) = (Arc::clone(&stops), ended.clone());
        // One byte past the ceiling is read, so a reply of exactly the ceiling is told from a longer one.
        let limit = max_output_bytes.saturating_add(1);
        spawned = spawned.and(spawn(move || {
            let mut out = Vec::new();
            pump(stdout, &stops, |bytes| {
                if let Some(on_stdout) = &on_stdout {
                    on_stdout(bytes);
                }
                let room = limit.saturating_sub(out.len()).min(bytes.len());
                out.extend_from_slice(&bytes[..room]);
            });
            let _ = ended.send(End::Out(out));
        }));
    }
    if let Some(stderr) = stderr {
        let (stops, ended) = (Arc::clone(&stops), ended.clone());
        spawned = spawned.and(spawn(move || {
            let _ = ended.send(End::Err(drain_ends(stderr, &stops)));
        }));
    }
    drop(ended);
    let mut pipes = Pipes {
        ends,
        out: Vec::new(),
        err: Vec::new(),
    };
    if let Err(e) = spawned {
        stop(&child);
        stops.cancel.set();
        return not_started(could_not_start(&e));
    }

    let mut pipes_ended = false;
    loop {
        if cancellation.is_some_and(CancelFlag::is_set) {
            stop(&child);
            // The readers have been draining all along. Only a grandchild that never stops
            // writing can keep one going past the second wait; its output is then not used.
            let mut drained = pipes_ended || pipes.wait(Deadline::after(DRAIN_GRACE));
            if !drained {
                stops.child_gone.set();
                drained = pipes.wait(Deadline::after(TERMINATION_GRACE));
            }
            stops.cancel.set();
            if !drained {
                return cancelled;
            }
            let truncated = pipes.out.len() > max_output_bytes;
            pipes.out.truncate(max_output_bytes);
            return VaniProcessOutcome {
                stdout: pipes.out,
                truncated,
                ..cancelled
            };
        }
        if deadline.passed() {
            stop(&child);
            stops.cancel.set();
            pipes.wait(Deadline::after(TERMINATION_GRACE));
            return VaniProcessOutcome {
                timed_out: true,
                ..Default::default()
            };
        }
        // Only a caller that passed a flag waits in short slices, so its cancel is noticed promptly;
        // every other caller keeps the single wait on the deadline.
        let slice = match cancellation {
            Some(_) => deadline.or_after(CANCEL_POLL_INTERVAL),
            None => deadline,
        };
        if !pipes_ended {
            pipes_ended = pipes.wait(slice);
        } else if let Some(status) = child.wait_status(slice) {
            let truncated = pipes.out.len() > max_output_bytes;
            pipes.out.truncate(max_output_bytes);
            return VaniProcessOutcome {
                status: Some(status),
                stdout: pipes.out,
                truncated,
                stderr: pipes.err,
                ..Default::default()
            };
        }
    }
}

fn not_started(why: String) -> VaniProcessOutcome {
    VaniProcessOutcome {
        launch_error: Some(why),
        ..Default::default()
    }
}

fn missing(binary: &Path) -> String {
    format!("the vani binary is missing at {}", binary.display())
}

fn could_not_start(e: &io::Error) -> String {
    format!("could not start vani: {}", os_error_text(e))
}

/// What the system says about `e`, without Rust's "(os error N)".
pub(crate) fn os_error_text(e: &io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_owned(),
        None => text,
    }
}

/// Opens `path` for this user alone (0600 when it is created), and never through a link there.
pub(crate) fn open_private(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        // The flag opens a link itself, which is then refused.
        let file = options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if file.metadata()?.file_type().is_symlink() {
            return Err(io::Error::other("it is a link"));
        }
        Ok(file)
    }
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::CString::new(path.as_os_str().as_bytes())
            // SAFETY: the pointer is to a NUL-terminated string that outlives the call.
            .is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::X_OK) } == 0)
    }
    #[cfg(windows)]
    {
        path.is_file()
    }
}

/// `program` with exactly `environment`, leading a process group of its own, so that stopping it stops
/// what it started too, and a signal meant for this process's group does not reach it.
pub(crate) fn command(
    program: &Path,
    arguments: &[impl AsRef<str>],
    environment: &BTreeMap<String, String>,
) -> Command {
    let mut command = Command::new(program);
    command
        .args(arguments.iter().map(|a| OsStr::new(a.as_ref())))
        .env_clear()
        .envs(environment);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut command,
        // vani is a console program; without this its window flashes over the app.
        windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
    );
    command
}

/// Spawns `command`. On the Mac the standard library's spawn hands a file the system cannot run to /bin/sh, as a
/// script; elsewhere that is an error. So a damaged vani is refused here before it is started.
pub(crate) fn start(command: &mut Command) -> io::Result<std::process::Child> {
    #[cfg(target_os = "macos")]
    {
        let mut head = Vec::new();
        let read = std::fs::File::open(command.get_program())
            .and_then(|file| io::Read::read_to_end(&mut io::Read::take(file, 4), &mut head));
        // One that cannot be read may still run, and the system says why when it does not.
        if read.is_ok() && !is_runnable_on_a_mac(&head) {
            return Err(io::Error::from_raw_os_error(libc::ENOEXEC));
        }
    }
    command.spawn()
}

/// Whether a file that begins with `head` (4 bytes, when it has as many) is a script that names its interpreter or a
/// Mach-O program, for one architecture or several, in either byte order.
#[cfg(any(target_os = "macos", test))]
fn is_runnable_on_a_mac(head: &[u8]) -> bool {
    const MACH_O: [u32; 4] = [0xfeed_face, 0xfeed_facf, 0xcafe_babe, 0xcafe_babf];
    head.starts_with(b"#!")
        || <[u8; 4]>::try_from(head).is_ok_and(|magic| {
            MACH_O.contains(&u32::from_be_bytes(magic))
                || MACH_O.contains(&u32::from_le_bytes(magic))
        })
}

/// A moment to give up at; one too far off to count is never.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Deadline(Option<Instant>);

impl Deadline {
    pub(crate) fn after(timeout: Duration) -> Self {
        Self(Instant::now().checked_add(timeout))
    }

    /// This deadline, or `timeout` from now when that is sooner.
    pub(crate) fn or_after(self, timeout: Duration) -> Self {
        let sooner = Self::after(timeout);
        match (self.0, sooner.0) {
            (Some(a), Some(b)) => Self(Some(a.min(b))),
            (a, b) => Self(a.or(b)),
        }
    }

    /// The time left; `Duration::MAX` for never.
    pub(crate) fn left(self) -> Duration {
        self.0.map_or(Duration::MAX, |at| {
            at.saturating_duration_since(Instant::now())
        })
    }

    pub(crate) fn passed(self) -> bool {
        self.left().is_zero()
    }
}

/// SIGTERM, then SIGKILL after the grace period, then a last short wait for the exit to be reaped.
fn stop(child: &ChildProcess) {
    child.terminate();
    if !child.wait_exit(TERMINATION_GRACE) {
        child.force_kill();
        child.wait_exit(TERMINATION_GRACE);
    }
}

/// One short-lived thread per pipe. Not a shared pool: a call can sit here for as long as
/// its timeout, and parked pool threads are what starves everything else.
fn spawn(body: impl FnOnce() + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new()
        .name("vani-pipe".into())
        .stack_size(256 * 1024)
        .spawn(body)
        .map(drop)
}

/// What tells the pipe threads to end.
#[derive(Default)]
struct PumpStops {
    cancel: CancelFlag,
    /// The child is gone: what it wrote is already in the pipes, so the readers stop at the first
    /// empty read instead of waiting for an end of file a grandchild can hold back.
    child_gone: CancelFlag,
}

/// What a pipe thread hands over as it ends.
enum End {
    Fed,
    Out(Vec<u8>),
    Err(Vec<u8>),
}

struct Pipes {
    ends: mpsc::Receiver<End>,
    out: Vec<u8>,
    err: Vec<u8>,
}

impl Pipes {
    /// Whether every pipe thread has ended by `until`.
    fn wait(&mut self, until: Deadline) -> bool {
        loop {
            match self.ends.recv_timeout(until.left()) {
                Ok(End::Fed) => {}
                Ok(End::Out(out)) => self.out = out,
                Ok(End::Err(err)) => self.err = err,
                Err(RecvTimeoutError::Disconnected) => return true,
                Err(RecvTimeoutError::Timeout) => return false,
            }
        }
    }
}

/// A pipe to a child, waited on without blocking for good.
trait Pipe {
    /// Whether the pipe can be read (or, for stdin, written) or has ended, within `timeout`.
    /// Always true on Windows, whose pipes cannot be waited on: a blocked read there ends when the
    /// child's job is ended, which takes every process holding the other end with it.
    fn ready(&self, timeout: Duration) -> io::Result<bool>;
}

macro_rules! pipe {
    ($t:ty, $events:ident) => {
        impl Pipe for $t {
            #[cfg(unix)]
            fn ready(&self, timeout: Duration) -> io::Result<bool> {
                wait_ready(
                    std::os::fd::AsRawFd::as_raw_fd(self),
                    libc::$events,
                    timeout,
                )
            }
            #[cfg(windows)]
            fn ready(&self, _timeout: Duration) -> io::Result<bool> {
                Ok(true)
            }
        }
    };
}
pipe!(std::process::ChildStdin, POLLOUT);
pipe!(std::process::ChildStdout, POLLIN);
pipe!(std::process::ChildStderr, POLLIN);

/// poll(2) on one descriptor: false when `timeout` ran out or a signal cut it short.
#[cfg(unix)]
pub(crate) fn wait_ready(fd: i32, events: i16, timeout: Duration) -> io::Result<bool> {
    let mut p = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    let timeout = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: `p` is one valid pollfd for the whole call.
    match unsafe { libc::poll(&mut p, 1, timeout) } {
        n if n > 0 => Ok(true),
        0 => Ok(false),
        _ => match io::Error::last_os_error() {
            e if e.kind() == io::ErrorKind::Interrupted => Ok(false),
            e => Err(e),
        },
    }
}

/// Reads `pipe` chunk by chunk to end of file or until `cancel` is set, giving each chunk to `sink`.
/// It waits in `ready`, so it notices `cancel` within `POLL_INTERVAL` even when a grandchild keeps
/// the pipe open and silent. Once `child_gone` is set it also ends when the pipe is empty.
fn pump(mut pipe: impl Pipe + Read, stops: &PumpStops, mut sink: impl FnMut(&[u8])) {
    let mut chunk = vec![0; 64 * 1024];
    while !stops.cancel.is_set() {
        // Read before the wait, so an empty pipe is judged after the child ended.
        let last = stops.child_gone.is_set();
        match pipe.ready(if last { Duration::ZERO } else { POLL_INTERVAL }) {
            Ok(true) => {}
            Ok(false) if last => return,
            Ok(false) => continue,
            Err(_) => return,
        }
        match pipe.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => sink(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// Reads all of stderr, keeping the first `STDERR_HEAD` and the last `STDERR_TAIL` bytes, with
/// `STDERR_CUT_MARKER` between them when anything was dropped. Memory stays under
/// head + 2 * tail + one chunk.
fn drain_ends(pipe: impl Pipe + Read, stops: &PumpStops) -> Vec<u8> {
    let (mut kept, mut last, mut cut) = (Vec::new(), Vec::new(), false);
    let mut keep_tail = |last: &mut Vec<u8>, over: usize| {
        if last.len() > over {
            last.drain(..last.len() - STDERR_TAIL);
            cut = true;
        }
    };
    pump(pipe, stops, |bytes| {
        let (head, rest) = bytes.split_at(bytes.len().min(STDERR_HEAD - kept.len()));
        kept.extend_from_slice(head);
        last.extend_from_slice(rest);
        keep_tail(&mut last, 2 * STDERR_TAIL);
    });
    keep_tail(&mut last, STDERR_TAIL);
    if cut {
        kept.extend_from_slice(STDERR_CUT_MARKER);
    }
    kept.append(&mut last);
    kept
}

/// Writes all of `data` to the child's stdin and closes it, giving up on any error (EPIPE: the child
/// is gone) or when told to stop.
fn feed(mut data: &[u8], mut stdin: std::process::ChildStdin, stops: &PumpStops) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: plain flag calls on a descriptor `stdin` owns.
        unsafe {
            let flags = libc::fcntl(stdin.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(stdin.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    while !data.is_empty() && !stops.cancel.is_set() && !stops.child_gone.is_set() {
        match stdin.write(data) {
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if stdin.ready(POLL_INTERVAL).is_err() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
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
    let env = environment(config_path, state_dir, None, DemoMode::root());
    let name = command_name(args);
    let out = run(
        binary,
        args,
        &env,
        input,
        timeout,
        max_output_bytes,
        cancellation,
        None,
    );
    if out.cancelled {
        return Err(VaniCallCancelled { command: name }.into());
    }
    finished(&out, &name, timeout, max_output_bytes)?;
    if out.status != Some(0) {
        return Err(failure(&out, &name, too_old).into());
    }
    Ok(decode_reply(&out.stdout, &name, || {
        failure(&out, &name, too_old)
    })?)
}

/// The command's name in a message: its leading words, before any flag.
fn command_name(args: &[impl AsRef<str>]) -> String {
    let words: Vec<&str> = args
        .iter()
        .map(AsRef::as_ref)
        .take_while(|a| !a.starts_with('-'))
        .take(2)
        .collect();
    format!("vani {}", words.join(" "))
}

/// Refuses what no reply can come from: the command did not start, did not finish in time, or wrote
/// more than the ceiling.
fn finished(
    out: &VaniProcessOutcome,
    name: &str,
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<(), BankError> {
    if let Some(why) = &out.launch_error {
        return Err(BankError::new(why.clone(), None));
    }
    if out.timed_out {
        return Err(did_not_finish(name, timeout));
    }
    if out.truncated {
        return Err(too_large(max_output_bytes));
    }
    Ok(())
}

/// The error for a command that was given up on at its deadline.
pub(crate) fn did_not_finish(name: &str, timeout: Duration) -> BankError {
    BankError::new(
        format!("{name} did not finish within {} s", timeout.as_secs()),
        None,
    )
}

/// vani's `{"error": ...}` as it wrote it.
fn reported(stdout: &[u8]) -> Option<BankError> {
    serde_json::from_slice::<Failure>(stdout)
        .ok()
        .map(|f| BankError::new(f.error, f.code))
}

/// vani's `{"error": ...}` as it wrote it, or an account of the missing reply.
fn failure(out: &VaniProcessOutcome, name: &str, too_old: &str) -> BankError {
    reported(&out.stdout).unwrap_or_else(|| {
        BankError::new(no_reply(name, out, "without a reply", Some(too_old)), None)
    })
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
    read_reply(reply, name, supported_version::<T>(), unreadable)
}

/// `decode_reply`, for a type whose replies are written under version `supported`, if they carry one.
fn read_reply<T: DeserializeOwned>(
    reply: &[u8],
    name: &str,
    supported: Option<i64>,
    unreadable: impl Fn() -> BankError,
) -> Result<T, BankError> {
    let raw: Value = serde_json::from_slice(reply).map_err(|_| unreadable())?;
    let raw = whole_numbers(&raw);
    // A reply of another contract version is named as that before anything else is read from it:
    // its shape is not this app's to judge.
    if let (Some(supported), Some(version)) =
        (supported, raw.get("version").filter(|v| !v.is_null()))
    {
        // A version this app cannot hold (1.5, a string, 10^23) is a version problem, named without the value.
        let Some(seen) = version.as_i64() else {
            return Err(BankError::new(
                format!(
                    "{name} sent a reply this app cannot read: version is not an integer this app can hold. Rebuild the app."
                ),
                None,
            ));
        };
        if seen != supported {
            return Err(BankError::new(
                format!(
                    "{name} reports reply version {seen}; this app reads version {supported}. Rebuild the app."
                ),
                None,
            ));
        }
    }
    serde_path_to_error::deserialize(raw.as_ref()).map_err(|e| {
        if let Some(reported) = reported(reply) {
            return reported;
        }
        match describe(&place(e.path()), e.inner()) {
            Some(place) => BankError::new(
                format!("{name} sent a reply this app cannot read: {place}"),
                None,
            ),
            None => unreadable(),
        }
    })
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
    let message = error.to_string();
    // The kind is read from serde's message, which may quote the value: none of it is passed on.
    if let Some(rest) = message.strip_prefix("missing field `") {
        let key = rest.split('`').next().unwrap_or_default();
        return Some(WireError::under(path, &format!("{key} is missing")).to_string());
    }
    if message.starts_with("invalid type: null") {
        return Some(WireError::under(path, "the reply is missing a value").to_string());
    }
    if message.starts_with("invalid type: ") {
        return Some(WireError::under(path, "the reply has the wrong type").to_string());
    }
    // A type read through `crate::wire` places its own errors; anything else is a value of the right
    // type that says what it may not.
    WireError::says_place(&message).then(|| WireError::under(path, &message).to_string())
}

/// Where the decoder stood, as `items[1].n`; empty at the root.
pub(crate) fn place(path: &serde_path_to_error::Path) -> String {
    use serde_path_to_error::Segment;
    path.iter().fold(String::new(), |mut out, segment| {
        match segment {
            Segment::Seq { index } => out.push_str(&format!("[{index}]")),
            Segment::Map { key } | Segment::Enum { variant: key } => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(key);
            }
            Segment::Unknown => {}
        }
        out
    })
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
    let mut env = environment(config_path, state_dir, None, DemoMode::root());
    env.extend(
        extra_environment
            .iter()
            .map(|(k, v)| (k.clone(), v.clone())),
    );
    let name = command_name(args);
    let out = run(
        binary,
        args,
        &env,
        input,
        timeout,
        max_output_bytes,
        None,
        None,
    );
    finished(&out, &name, timeout, max_output_bytes)?;
    let is_object = |json| serde_json::from_slice::<serde_json::Map<String, Value>>(json).is_ok();
    if out.status == Some(0) && is_object(&out.stdout) {
        return Ok(out.stdout);
    }
    Err(failure(&out, &name, too_old))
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
    let text = String::from_utf8_lossy(stderr);
    match status {
        Some(CRASH) => VaniExitReading::Crashed {
            line: crash_line(&text).unwrap_or_else(|| "no reason given".to_owned()),
        },
        Some(USAGE) => match go_panic_line(&text) {
            Some(line) => VaniExitReading::Crashed { line },
            None => VaniExitReading::TooOld,
        },
        _ => VaniExitReading::Other,
    }
}

/// What Swift's `isNewline` splits a text at.
fn is_newline(c: char) -> bool {
    matches!(c, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn lines(text: &str) -> impl DoubleEndedIterator<Item = &str> {
    text.split(is_newline)
        .map(str::trim)
        .filter(|l| !l.is_empty())
}

fn bounded(s: &str) -> String {
    let clean = s.replace(char::is_control, " ");
    let kept = prefix_characters(&clean, MAX_CRASH_LINE);
    if kept.len() < clean.len() {
        format!("{kept}...")
    } else {
        clean
    }
}

fn crash_line(text: &str) -> Option<String> {
    lines(text)
        .rev()
        .find_map(|l| l.strip_prefix("vani: crashed: "))
        .or_else(|| lines(text).next_back())
        .map(bounded)
}

/// The Go runtime's report: a line holding "panic: " or "fatal error: " (at its start, or after
/// text an unterminated write left on the line) followed by the "goroutine N [" stack header the
/// runtime always prints after it. The marker line nearest before the last header is the report
/// (a nested panic prints one line per panic). A marker with no header after it is ordinary
/// text, not a crash. None when stderr holds no report.
fn go_panic_line(text: &str) -> Option<String> {
    lines(text)
        .rev()
        .skip_while(|l| !is_goroutine_header(l))
        .skip(1)
        .find_map(
            |line| match (line.find("panic: "), line.find("fatal error: ")) {
                (Some(p), Some(f)) if f < p => Some(&line[f..]),
                (Some(p), _) => Some(&line[p + "panic: ".len()..]),
                (None, Some(f)) => Some(&line[f..]),
                (None, None) => None,
            },
        )
        .map(bounded)
}

/// "goroutine 12 [running]:" and its variants ("[chan receive, 3 minutes]:").
fn is_goroutine_header(line: &str) -> bool {
    line.strip_prefix("goroutine ").is_some_and(|rest| {
        let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        after.len() < rest.len() && after.starts_with(" [")
    })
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
    if !is_executable(program) {
        return Err(BankError::new(missing(program), None).into());
    }
    let cannot = |what: &str, path: &Path, e: &io::Error| {
        BankError::new(
            format!("cannot {what} {}: {}", path.display(), os_error_text(e)),
            None,
        )
    };
    if let Some(dir) = log.parent() {
        make_private_directory(dir).map_err(|e| cannot("make the run log folder", dir, &e))?;
    }
    let mut options = OpenOptions::new();
    if append {
        options.append(true).create(true);
    } else {
        options.write(true).create(true).truncate(true);
    }
    let open = |e: io::Error| cannot("open the run log", log, &e);
    let out = open_private(&mut options, log).map_err(open)?;
    let err = out.try_clone().map_err(open)?;
    let mut command = command(program, arguments, environment);
    command.stdin(Stdio::null()).stdout(out).stderr(err);
    let child = start(&mut command).map_err(|e| BankError::new(could_not_start(&e), None))?;
    let process = Arc::new(ChildProcess::new(child));
    let waited = Arc::clone(&process);
    let job = LaunchedJob::new(process, log.to_owned(), OffsetDateTime::now_utc());
    let waiter = std::thread::Builder::new()
        .name("vani-job".into())
        .stack_size(256 * 1024)
        .spawn(move || on_exit(waited.wait()));
    if let Err(e) = waiter {
        // Nothing would report its end, so the caller must not believe it is running.
        job.stop();
        return Err(BankError::new(could_not_start(&e), None).into());
    }
    Ok(job)
}

/// The last line `vani` wrote about itself in a job's log ("vani: …", the
/// CLI's own error and warning prefix), bounded to one line; None when the
/// log is unreadable or has none. Only the log's last 16 KB are read.
pub fn last_vani_line(log: &Path, max_characters: usize) -> Option<String> {
    const KEPT: u64 = 16_384;
    let mut file = File::open(log).ok()?;
    let size = file.seek(SeekFrom::End(0)).ok()?;
    file.seek(SeekFrom::Start(size.saturating_sub(KEPT))).ok()?;
    let mut data = Vec::new();
    file.take(KEPT).read_to_end(&mut data).ok()?;
    let text = String::from_utf8_lossy(&data);
    text.split(is_newline)
        .rev()
        .find_map(|l| l.strip_prefix("vani: "))
        .map(|l| PipelineStatus::bounded(l, max_characters))
}

/// A child of this process (Foundation's `Process` once it runs), shared by the thread that waits
/// for it and the ones that may stop it. The child is reaped under `child`'s lock, so a pid is
/// signalled only while it is still this process's: a reused pid is never hit.
#[derive(Debug)]
pub(crate) struct ChildProcess {
    pid: i32,
    child: Mutex<Child>,
    #[cfg(windows)]
    job: Option<job::Job>,
}

impl ChildProcess {
    pub(crate) fn new(child: Child) -> Self {
        // A pid fits an i32 on every Unix; on Windows it is only shown.
        Self {
            pid: child.id() as i32,
            #[cfg(windows)]
            job: job::Job::holding(&child),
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
        Self::status_of(&mut self.lock())
    }

    fn lock(&self) -> MutexGuard<'_, Child> {
        self.child.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn status_of(child: &mut Child) -> Option<i32> {
        match child.try_wait() {
            Ok(status) => status.map(|status| {
                #[cfg(unix)]
                let signal = std::os::unix::process::ExitStatusExt::signal(&status);
                #[cfg(windows)]
                let signal = None;
                status.code().or(signal).unwrap_or(-1)
            }),
            // Someone else reaped it, so it has ended and its status is lost.
            Err(_) => Some(-1),
        }
    }

    /// SIGTERM; on Windows, which has none, the child is ended. Nothing once it has exited.
    ///
    /// Everything it started gets the signal too, as with Foundation's `terminate`.
    pub(crate) fn terminate(&self) {
        let mut child = self.lock();
        if Self::status_of(&mut child).is_some() {
            return;
        }
        #[cfg(unix)]
        // SAFETY: a signal to the group this unreaped child leads (`command`).
        unsafe {
            libc::kill(-self.pid, libc::SIGTERM);
        }
        #[cfg(windows)]
        if !self.job.as_ref().is_some_and(job::Job::end) {
            let _ = child.kill();
        }
    }

    /// SIGKILL. Nothing once it has exited.
    pub(crate) fn force_kill(&self) {
        let mut child = self.lock();
        if Self::status_of(&mut child).is_none() {
            let _ = child.kill();
        }
    }

    /// Whether it exits within `timeout`.
    pub(crate) fn wait_exit(&self, timeout: Duration) -> bool {
        self.wait_status(Deadline::after(timeout)).is_some()
    }

    /// Its exit status, once it exits by `until`.
    fn wait_status(&self, until: Deadline) -> Option<i32> {
        // An exit follows the end of the pipes within moments, so the first looks are close together.
        let mut pause = Duration::from_micros(100);
        loop {
            if let Some(status) = self.exit_status() {
                return Some(status);
            }
            let left = until.left();
            if left.is_zero() {
                return None;
            }
            std::thread::sleep(pause.min(left));
            pause = (pause * 2).min(Duration::from_millis(20));
        }
    }

    /// Its exit status, however long it runs.
    pub(crate) fn wait(&self) -> i32 {
        loop {
            self.sleep_until_exit();
            if let Some(status) = self.wait_status(Deadline::after(Duration::from_millis(250))) {
                return status;
            }
        }
    }

    /// Blocks until the child has ended, without reaping it (that is done under the lock), or returns
    /// early when the system cannot wait that way.
    fn sleep_until_exit(&self) {
        #[cfg(unix)]
        // SAFETY: `info` is a valid siginfo_t to write to; WNOWAIT leaves the child to be reaped.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                self.pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            );
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
            let handle = self.lock().as_raw_handle();
            // SAFETY: the handle stays open as long as `self.child` does, which outlives this call.
            unsafe { WaitForSingleObject(handle, INFINITE) };
        }
    }
}

/// A Windows job object, which holds a child and all it starts, so they can be ended together.
#[cfg(windows)]
mod job {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;

    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, TerminateJobObject};

    // Declared here because windows-sys offers it only with its Win32_Security feature.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
    }

    #[derive(Debug)]
    pub(super) struct Job(OwnedHandle);

    impl Job {
        /// None when the system refuses one: the child is then ended alone. Closing the job leaves its
        /// processes running, so a launched job outlives this app.
        pub(super) fn holding(child: &Child) -> Option<Self> {
            // SAFETY: null attributes and name are allowed, and a handle that is not null is ours to own.
            let job = unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                (!handle.is_null()).then(|| Self(OwnedHandle::from_raw_handle(handle)))?
            };
            // SAFETY: both handles are open for the call.
            let held =
                unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), child.as_raw_handle()) };
            (held != 0).then_some(job)
        }

        pub(super) fn end(&self) -> bool {
            // SAFETY: the handle is open for the call.
            unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) != 0 }
        }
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

#[cfg(test)]
pub(crate) mod tests;
