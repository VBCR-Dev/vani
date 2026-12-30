//! Ports `Agent.swift`: the background agent that runs long `vani` jobs for the browsers, its job table,
//! and the client a browser's host asks it through.
//!
//! The Vani Apply agent is a login item that runs long `vani` jobs for both browsers. Safari's sandboxed
//! appex cannot start `vani`, and a browser message must not stay open for minutes, so a browser starts a
//! job (`jobStart`) and polls for it (`jobResult`) over XPC. The Mach service name is prefixed by the App
//! Group id, which is what lets the sandboxed appex look it up. The agent accepts connections only from
//! code signed by this team, so another process cannot spend the owner's model budget through it. On Linux
//! the same calls travel over a Unix socket whose peer's uid is checked.

#[cfg(all(unix, not(target_os = "macos")))]
mod socket;
#[cfg(target_os = "macos")]
mod xpc;

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use time::OffsetDateTime;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

#[cfg(all(unix, not(target_os = "macos")))]
use crate::demo_mode::DemoMode;
use crate::drafting::DraftRunner;
use crate::jobs::JobsClient;
#[cfg(all(unix, not(target_os = "macos")))]
use crate::vani_process;

// MARK: BundleMember

/// A file named by a bundle-relative path, after resolving links. Used to tell a
/// missing login-item plist from one that is outside the bundle or not a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleMemberPlace {
    File(PathBuf),
    Absent,
    Outside,
    NotFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BundleMemberMemberBytes {
    Data(Vec<u8>),
    Oversized,
    Outside,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BundleMemberMemberRun {
    Yes,
    Outside,
    No,
}

/// `relative` is slash-separated (`Contents/Library/LaunchAgents/name.plist`).
/// An empty part, `.`, or `..` is `Absent`: the path is not a member of the bundle.
/// A symlink is followed, including a dangling one. Canonicalizing leaves a dangling link
/// where it stands (or fails), which would report a link to the outside as missing.
pub fn place(bundle: &Path, relative: &str) -> BundleMemberPlace {
    let root = resolved(bundle);
    let member =
        |part: &str| !part.is_empty() && part != "." && part != ".." && !part.contains('\0');
    if !relative.split('/').all(member) {
        return BundleMemberPlace::Absent;
    }
    let mut current = root.clone();
    for part in relative.split('/') {
        current.push(part);
        match resolve_links(&mut current, &root) {
            Walk::Outside => return BundleMemberPlace::Outside,
            Walk::Loop => return BundleMemberPlace::NotFile,
            Walk::Ok => {}
        }
    }
    if !contains(&current, &root) {
        return BundleMemberPlace::Outside;
    }
    match std::fs::metadata(&current) {
        Err(_) => BundleMemberPlace::Absent,
        Ok(found) if !found.is_file() => BundleMemberPlace::NotFile,
        Ok(_) => BundleMemberPlace::File(current),
    }
}

/// Reads at most `max_bytes + 1` bytes. The final path component is not followed
/// (`O_NOFOLLOW`), and the descriptor's path has to stay inside `bundle`. A file
/// larger than `max_bytes` is `Oversized` and is not read past that.
pub(crate) fn read(file: &Path, bundle: &Path, max_bytes: usize) -> BundleMemberMemberBytes {
    let file = match open_member(file, bundle) {
        Opened::File(file) => file,
        Opened::Outside => return BundleMemberMemberBytes::Outside,
        Opened::Unreadable => return BundleMemberMemberBytes::Unreadable,
    };
    let max = max_bytes as u64;
    match file.metadata() {
        Ok(found) if found.len() > max => return BundleMemberMemberBytes::Oversized,
        Ok(_) => {}
        Err(_) => return BundleMemberMemberBytes::Unreadable,
    }
    let mut data = Vec::new();
    // `read_to_end` starts an interrupted read again.
    match file.take(max.saturating_add(1)).read_to_end(&mut data) {
        Err(_) => BundleMemberMemberBytes::Unreadable,
        Ok(count) if count > max_bytes => BundleMemberMemberBytes::Oversized,
        Ok(_) => BundleMemberMemberBytes::Data(data),
    }
}

/// Whether `file` is a regular file the current user can execute, still inside `bundle`.
pub(crate) fn executable(file: &Path, bundle: &Path) -> BundleMemberMemberRun {
    match open_member(file, bundle) {
        Opened::Outside => BundleMemberMemberRun::Outside,
        Opened::Unreadable => BundleMemberMemberRun::No,
        Opened::File(file) => match descriptor_path(&file) {
            Some(path) if runnable(&path) => BundleMemberMemberRun::Yes,
            _ => BundleMemberMemberRun::No,
        },
    }
}

/// True when `file` is strictly inside `root`, by path components, so `App.app` does
/// not contain `App.app.evil`. `/private/var` and `/var` (and tmp, etc) compare equal.
pub(crate) fn contains(file: &Path, root: &Path) -> bool {
    let (file, root) = (comparable(file), comparable(root));
    file.len() > root.len() && file.starts_with(&root)
}

fn comparable(path: &Path) -> Vec<std::ffi::OsString> {
    let mut parts: Vec<_> = standardized(path).iter().map(ToOwned::to_owned).collect();
    if parts.len() >= 3
        && parts[1] == "private"
        && ["var", "tmp", "etc"].iter().any(|dir| parts[2] == *dir)
    {
        parts.remove(1);
    }
    parts
}

/// `path` with `.` and `..` taken out by name alone, so it need not exist.
fn standardized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// `path` with its links resolved as far as it exists, and what does not exist left as named.
fn resolved(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut at = path;
    loop {
        if let Ok(real) = at.canonicalize() {
            return standardized(
                &missing
                    .iter()
                    .rev()
                    .fold(real, |path, part| path.join(part)),
            );
        }
        let (Some(parent), Some(name)) = (at.parent(), at.components().next_back()) else {
            return standardized(path);
        };
        missing.push(name.as_os_str());
        at = parent;
    }
}

enum Walk {
    Ok,
    Outside,
    Loop,
}

/// Replaces `current` with the file a symlink names, including a dangling one.
/// A destination outside `root` is `Outside` whether or not it exists. A cycle is `Loop`.
fn resolve_links(current: &mut PathBuf, root: &Path) -> Walk {
    for _ in 0..8 {
        if !current.is_symlink() {
            return Walk::Ok;
        }
        let Ok(destination) = std::fs::read_link(&*current) else {
            return Walk::Loop;
        };
        if destination.as_os_str().is_empty() {
            return Walk::Loop;
        }
        // An absolute destination replaces the folder it is joined to.
        *current = standardized(&current.parent().unwrap_or(Path::new("/")).join(destination));
        if !contains(current, root) {
            return Walk::Outside;
        }
    }
    if current.is_symlink() {
        Walk::Loop
    } else {
        Walk::Ok
    }
}

enum Opened {
    File(File),
    Outside,
    Unreadable,
}

fn open_member(file: &Path, bundle: &Path) -> Opened {
    let open = || {
        let root = open_plain(&resolved(bundle), true).ok()?;
        let member = open_plain(file, false).ok()?;
        if !member.metadata().ok()?.is_file() {
            return None;
        }
        let inside = contains(&descriptor_path(&member)?, &descriptor_path(&root)?);
        Some((member, inside))
    };
    match open() {
        None => Opened::Unreadable,
        Some((_, false)) => Opened::Outside,
        Some((member, true)) => Opened::File(member),
    }
}

/// Opens for reading, a folder or a file whose last component is not a link. It does not wait on a
/// pipe that nobody writes to.
#[cfg(unix)]
fn open_plain(path: &Path, folder: bool) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let kind = if folder {
        libc::O_DIRECTORY
    } else {
        libc::O_NOFOLLOW | libc::O_NONBLOCK
    };
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(kind | libc::O_CLOEXEC)
        .open(path)
}

#[cfg(unix)]
fn runnable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::X_OK) } == 0)
}

/// Where the open file is now, whatever name it was opened by.
#[cfg(target_os = "macos")]
fn descriptor_path(file: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStringExt;
    let mut path = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes at most PATH_MAX bytes, NUL included, into `path`.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } != 0 {
        return None;
    }
    path.truncate(path.iter().position(|b| *b == 0).unwrap_or(path.len()));
    (!path.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from_vec(path)))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn descriptor_path(file: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
}

/// There is no app bundle on Windows, so no file is ever inside one.
#[cfg(not(unix))]
fn open_plain(_path: &Path, _folder: bool) -> std::io::Result<File> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(not(unix))]
fn runnable(_path: &Path) -> bool {
    false
}

#[cfg(not(unix))]
fn descriptor_path(_file: &File) -> Option<PathBuf> {
    None
}

// MARK: BoundedText

/// Swift's `CharacterSet.newlines`.
pub(crate) fn is_newline(c: char) -> bool {
    matches!(c, '\u{A}'..='\u{D}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Swift's `CharacterSet.controlCharacters`: the control and format categories.
pub(crate) fn is_control(c: char) -> bool {
    matches!(
        c.general_category(),
        GeneralCategory::Control | GeneralCategory::Format
    )
}

/// The cap of `sentence`, in characters.
pub const CAP: usize = 300;

/// One line of UI text taken from an error. Newlines become a space, other control
/// characters are dropped, and the length is capped, so a message cannot carry a file
/// or a log into the window.
pub fn sentence(raw: &str) -> String {
    let mut text = String::new();
    let mut broke = false;
    for c in raw.chars() {
        if is_newline(c) {
            if !broke {
                text.push(' ');
                broke = true;
            }
        } else if c == '\t' || !is_control(c) {
            text.push(c);
            broke = false;
        }
    }
    let text = text.trim();
    if text.is_empty() {
        return "The system refused.".to_owned();
    }
    match text.grapheme_indices(true).nth(CAP) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

// MARK: AgentCopy

/// What Settings says when ServiceManagement reports `.notFound` for the browser
/// login agent. That status is also a never-registered agent, and a failed register
/// must not be dropped on the floor.
pub fn not_found_line(error: Option<&str>, plist_inside: bool) -> String {
    if let Some(error) = error.filter(|e| !e.is_empty()) {
        return format!("Could not register the login agent: {}", sentence(error));
    }
    if plist_inside {
        return "Not registered yet. Vani Apply registers it when it opens.".to_string();
    }
    "Not found in this copy of the app; rebuild it with scripts/bundle.sh.".to_string()
}

// MARK: AgentConstants

pub const PLIST_NAME: &str = "dev.vbcr.vani.apply.agent.plist";
/// The agent's program, beside the app's `vani`.
pub const HELPER_NAME: &str = "vani-apply-agent";

pub fn mach_service() -> String {
    format!("{}.agent", crate::app_group::identifier())
}

/// Every piece of Vani Apply is signed by this team (the build's `VaniTeamID`, never the environment).
pub fn team_id() -> String {
    crate::app_group::team_id().to_string()
}

pub fn client_requirement() -> String {
    format!(
        "anchor apple generic and certificate leaf[subject.OU] = \"{}\"",
        team_id()
    )
}

// MARK: AgentXPC

/// How the agent answers one call: a payload and an error, either absent.
pub type AgentDataReply = Box<dyn FnOnce(Option<Vec<u8>>, Option<String>) + Send>;

/// How the agent answers a job-result poll: result JSON, whether still pending, and an error.
pub type AgentResultReply = Box<dyn FnOnce(Option<Vec<u8>>, bool, Option<String>) + Send>;

/// The agent's interface. Requests and replies are JSON bytes, so the agent stays
/// a thin job table over `vani` and every shape check has one owner.
///
/// A reply may come after the call returned, and never comes when the connection fails: the caller
/// bounds its wait (`XPCAgentClient::call`).
pub trait AgentXPC: Send + Sync {
    /// Start a job. Replies with a job id, or an error message.
    fn start(
        &self,
        kind: &str,
        request: &[u8],
        reply: Box<dyn FnOnce(Option<String>, Option<String>) + Send>,
    );
    /// Ask for a job. Replies (result JSON, pending, error): pending is true
    /// while it runs; a finished job's result is handed out once.
    fn result(&self, job: &str, reply: AgentResultReply);
    /// `vani jobs find --url`: which tracked posting a page is. Not a job: it answers
    /// at once and is never held up by a running draft. Replies (JobMatch JSON, error).
    fn find(&self, url: &str, reply: AgentDataReply);
    /// Mark a posting Applied (the only mark a browser may set). Replies an error, or `None`.
    fn mark_applied(&self, key: &str, reply: Box<dyn FnOnce(Option<String>) + Send>);
    /// `vani jobs ingest --json`: queue scraped jobs. Takes the request JSON, replies (vani's JSON, error).
    fn ingest(&self, payload: &[u8], reply: AgentDataReply);
    /// `vani answers similar` on one request (SimilarOp, the JSON SimilarOp's `data` writes): Safari's sandboxed appex
    /// cannot start vani. Not a job: it spends nothing and answers at once, bounded by SimilarOp's process seconds.
    /// Replies (the op's reply JSON, error).
    fn similar(&self, request: &[u8], reply: AgentDataReply);
    /// `vani contacts` on one request (the JSON `vani contacts` reads): Safari's sandboxed appex cannot start vani or
    /// Jarvis. Replies (the op's reply JSON, error). Contact values are never logged.
    fn contacts(&self, request: &[u8], reply: AgentDataReply);
    /// `vani support bundle --diagnostic-stdin --json`: Safari's sandboxed appex cannot start vani.
    /// Replies (vani's JSON reply, error).
    fn export_diagnostic_bundle(&self, payload: &[u8], reply: AgentDataReply);
    /// The app bundle this agent runs from (`bundle_path`), whose `vani` it starts.
    fn identity(&self, reply: Box<dyn FnOnce(String) + Send>);
}

/// Listens for agent calls on this system's transport and hands them to `service`: the Mach service
/// `service_name` on macOS, accepting only code that meets `client_requirement()`; a Unix socket in
/// `$XDG_RUNTIME_DIR` on Linux, accepting only this user. An error where the system has neither.
/// Returns once listening; connections are served on threads of their own.
pub fn listen(service_name: &str, service: Arc<dyn AgentXPC>) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    return xpc::listen(service_name, service);
    #[cfg(all(unix, not(target_os = "macos")))]
    return socket::listen(&socket::path(service_name)?, service);
    #[cfg(not(unix))]
    {
        let _ = (service_name, service);
        anyhow::bail!("the agent does not run on this system")
    }
}

// MARK: AgentIdentity

// Which copy of Vani Apply the agent belongs to. The launchd job is one per user
// (PLIST_NAME), so any copy of the app that registers it, such as a
// screenshot rig's copy with a fixture `vani`, takes it over from the app the owner
// uses, and an agent that merely answers says nothing about whose `vani` it runs.

/// The `.app` that holds `helpers` (its Contents/Helpers folder), symlinks resolved;
/// the folder itself when it is not inside a bundle (a plain build product).
pub fn bundle_path(helpers: &Path) -> String {
    let dir = resolved(helpers);
    let app = dir
        .parent()
        .filter(|contents| dir.ends_with("Helpers") && contents.ends_with("Contents"))
        .and_then(Path::parent)
        .filter(|app| app.extension().is_some_and(|e| e == "app"));
    app.unwrap_or(&dir).to_string_lossy().into_owned()
}

/// Why an enabled registration must be replaced by this app's own, or `None` to keep it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentIdentityReregister {
    /// Settings > Register again.
    Repair,
    /// The agent does not answer (or predates `identity`): launchd's copy of the job is stale.
    Unreachable,
    /// The agent answers from another copy of the app, at this path.
    Foreign(String),
}

/// `agent_bundle` is the agent's `identity` reply, `None` when it did not answer.
pub fn reregister(
    repair: bool,
    agent_bundle: Option<&str>,
    own_bundle: &Path,
) -> Option<AgentIdentityReregister> {
    if repair {
        return Some(AgentIdentityReregister::Repair);
    }
    let Some(theirs) = agent_bundle else {
        return Some(AgentIdentityReregister::Unreachable);
    };
    if !theirs.is_empty() && resolved(own_bundle) == resolved(Path::new(theirs)) {
        return None;
    }
    Some(AgentIdentityReregister::Foreign(
        theirs.graphemes(true).take(512).collect(),
    ))
}

// MARK: JobKind

/// The kinds of job the agent runs. All but `ResumeJob` are one `vani <kind>` with JSON on stdin.
///
/// `Resume` builds a PDF for one job with rkb in the owner's template
/// (`vani resume`): the model picks the bullets for the job, rkb lays them out.
/// It is stateless: nothing is kept, for a page Vani does not track.
/// `ResumeJob` is the same build for a tracked posting, by key, kept as the next
/// version of its resume (`vani jobs resume build`, then `use`; see `resume_job`).
/// `Autofill` reviews a filled form against the answer bank with the provider the
/// request names (Claude Code, Antigravity or Manvi; `vani autofill`) and returns
/// validated proposals for the page to preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobKind {
    Draft,
    Suggest,
    Resume,
    ResumeJob,
    Autofill,
}

impl JobKind {
    pub const ALL_CASES: [JobKind; 5] = [
        JobKind::Draft,
        JobKind::Suggest,
        JobKind::Resume,
        JobKind::ResumeJob,
        JobKind::Autofill,
    ];

    pub fn raw_value(self) -> &'static str {
        match self {
            JobKind::Draft => "draft",
            JobKind::Suggest => "suggest",
            JobKind::Resume => "resume",
            JobKind::ResumeJob => "resumeJob",
            JobKind::Autofill => "autofill",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<JobKind> {
        Self::ALL_CASES.into_iter().find(|k| k.raw_value() == raw)
    }

    /// Ceiling on one job. A suggest triages (45 s) and writes up to three
    /// drafts (90 s each); a draft is `DraftRunner::TIMEOUT`; a resume is one model
    /// turn and an rkb build, with one retry, bounded by vani at 360 s
    /// (rkbresume.DefaultDeadline) — about a minute when nothing is retried.
    /// A resume job is that build and then a `use` (their own bounds, summed).
    pub fn timeout(self) -> Duration {
        match self {
            JobKind::Draft => DraftRunner::TIMEOUT,
            JobKind::Suggest => Duration::from_secs(330),
            // vani bounds the CLI at autofill.timeout_seconds (150 s by default) and
            // the whole run 30 s past it.
            JobKind::Autofill => Duration::from_secs(200),
            JobKind::Resume => Duration::from_secs(375),
            JobKind::ResumeJob => {
                DraftRunner::RESUME_BUILD_TIMEOUT + DraftRunner::RESUME_USE_TIMEOUT
            }
        }
    }

    /// Requests larger than this are refused before `vani` starts.
    pub fn max_request_bytes(self) -> usize {
        match self {
            JobKind::Draft => 64 * 1024,
            JobKind::Suggest => 256 * 1024,
            JobKind::Autofill => 768 * 1024, // autofill.MaxRequestBytes: the page and the bank
            JobKind::Resume => 128 * 1024,
            JobKind::ResumeJob => 4 * 1024, // a posting key and nothing else
        }
    }

    /// The most `vani <kind>` may write. A resume reply carries the PDF in base64
    /// (the resume store's cap is about 700 KB encoded), and still has to fit Chrome's
    /// 1 MiB native-messaging reply once wrapped by jobResult.
    pub fn max_reply_bytes(self) -> usize {
        match self {
            JobKind::Draft | JobKind::Suggest | JobKind::Autofill => DraftRunner::MAX_OUTPUT_BYTES,
            JobKind::Resume | JobKind::ResumeJob => 900 * 1024,
        }
    }

    /// A kind that builds a resume, so the activity log counts it as one.
    pub fn builds_resume(self) -> bool {
        matches!(self, JobKind::Resume | JobKind::ResumeJob)
    }

    /// Whether the job spends model budget. Every kind does: a resume asks the
    /// model which bullets fit the job (without a key it builds the owner's base
    /// resume, untailored).
    pub fn uses_model(self) -> bool {
        true
    }

    /// Whether this request reaches Vani's own model. An autofill request whose effective
    /// provider (its `"provider"` field, or `default_autofill_provider` when absent or empty)
    /// is `"manvi"` needs Vani's model keys and account launcher; CLI providers
    /// (`"claude-code"`, `"antigravity"`) run on their own login. Unreadable non-JSON input
    /// returns `true` conservatively, as every other job kind does.
    pub fn uses_model_for(self, input: &[u8], default_autofill_provider: &str) -> bool {
        if self != JobKind::Autofill {
            return self.uses_model();
        }
        let Ok(Value::Object(request)) = serde_json::from_slice(input) else {
            return true;
        };
        let named = request
            .get("provider")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty());
        named.unwrap_or(default_autofill_provider) == "manvi"
    }
}

/// `uses_model_for`'s default provider.
pub const DEFAULT_AUTOFILL_PROVIDER: &str = "claude-code";

// MARK: AgentJobs

pub type AgentJobsRunner = Arc<dyn Fn(JobKind, &[u8]) -> Vec<u8> + Send + Sync>;

#[derive(Debug, Clone)]
struct AgentJobsEntry {
    result: Option<Vec<u8>>,
    finished: Option<OffsetDateTime>,
}

/// What `AgentJobs::result` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentJobsResult {
    /// The finished job's result, handed out this once.
    Data(Vec<u8>),
    /// It is still running.
    Pending,
    Error(String),
}

/// The agent's job table: at most one job runs at a time (each spends real
/// money), finished results wait `ttl` to be fetched, and the table is bounded.
pub struct AgentJobs {
    /// Shared with the thread a running job finishes on.
    jobs: Arc<Mutex<HashMap<String, AgentJobsEntry>>>,
    runner: AgentJobsRunner,
    ttl: Duration,
    now: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
}

impl AgentJobs {
    pub const MAX_JOBS: usize = 16;
    /// The `ttl` the agent uses.
    pub const TTL: Duration = Duration::from_secs(600);

    /// The agent's own table: `TTL` and the system's clock.
    pub fn live(runner: AgentJobsRunner) -> AgentJobs {
        AgentJobs::new(Self::TTL, Arc::new(OffsetDateTime::now_utc), runner)
    }

    pub fn new(
        ttl: Duration,
        now: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
        runner: AgentJobsRunner,
    ) -> AgentJobs {
        AgentJobs {
            jobs: Arc::new(Mutex::new(HashMap::new())),
            runner,
            ttl,
            now,
        }
    }

    /// The table, without the results nobody fetched in time.
    fn unexpired(&self) -> MutexGuard<'_, HashMap<String, AgentJobsEntry>> {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let now = (self.now)();
        jobs.retain(|_, entry| {
            entry
                .finished
                .is_none_or(|finished| now - finished < self.ttl)
        });
        jobs
    }

    /// True while a job runs or a result waits to be fetched.
    pub fn has_work(&self) -> bool {
        !self.unexpired().is_empty()
    }

    /// The new job's id, or why it was refused ("busy" while another runs).
    pub fn start(&self, kind: &str, request: &[u8]) -> Result<String, String> {
        let Some(kind) = JobKind::from_raw_value(kind) else {
            return Err(format!(
                "unknown job kind {}",
                kind.graphemes(true).take(40).collect::<String>()
            ));
        };
        let name = kind.raw_value();
        if request.is_empty() || request.len() > kind.max_request_bytes() {
            return Err(format!(
                "{name} request must be 1..{} bytes",
                kind.max_request_bytes()
            ));
        }
        if !matches!(serde_json::from_slice(request), Ok(Value::Object(_))) {
            return Err(format!("{name} request is not a JSON object"));
        }
        let id = {
            let mut jobs = self.unexpired();
            if jobs.values().any(|entry| entry.finished.is_none()) {
                return Err("busy".to_owned());
            }
            if jobs.len() >= Self::MAX_JOBS {
                return Err("too many unfetched results".to_owned());
            }
            let id = job_id();
            jobs.insert(
                id.clone(),
                AgentJobsEntry {
                    result: None,
                    finished: None,
                },
            );
            id
        };
        // A runner that panics leaves no entry, so the job reads as lost and the next one is not "busy" for ever.
        let running = RunningJob {
            jobs: Arc::clone(&self.jobs),
            id: id.clone(),
            finished: None,
        };
        let (runner, now, request) = (
            Arc::clone(&self.runner),
            Arc::clone(&self.now),
            request.to_vec(),
        );
        std::thread::Builder::new()
            .name("vani-agent-job".to_owned())
            .spawn(move || {
                let mut running = running;
                let out = runner(kind, &request);
                running.finished = Some((out, now()));
            })
            .map_err(|e| format!("the job could not be started: {e}"))?;
        Ok(id)
    }

    #[cfg(test)]
    /// Whether a job has finished, without handing out its result.
    pub(crate) fn is_finished(&self, job: &str) -> bool {
        let jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.get(job).is_some_and(|entry| entry.finished.is_some())
    }

    pub fn result(&self, job: &str) -> AgentJobsResult {
        let mut jobs = self.unexpired();
        match jobs.get_mut(job) {
            None => AgentJobsResult::Error(format!(
                "no such job (it finished more than {} s ago, or the agent restarted)",
                self.ttl.as_secs()
            )),
            Some(entry) => match entry.result.take() {
                None => AgentJobsResult::Pending,
                Some(data) => {
                    jobs.remove(job);
                    AgentJobsResult::Data(data)
                }
            },
        }
    }
}

/// A started job. Dropped when its thread ends: its result goes into the table, or its entry comes out.
struct RunningJob {
    jobs: Arc<Mutex<HashMap<String, AgentJobsEntry>>>,
    id: String,
    finished: Option<(Vec<u8>, OffsetDateTime)>,
}

impl Drop for RunningJob {
    fn drop(&mut self) {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        match self.finished.take() {
            None => {
                jobs.remove(&self.id);
            }
            Some((out, at)) => {
                if let Some(entry) = jobs.get_mut(&self.id) {
                    *entry = AgentJobsEntry {
                        result: Some(out),
                        finished: Some(at),
                    };
                }
            }
        }
    }
}

/// A random UUID, as `UUID().uuidString` writes one. The bits are std's: each `RandomState` hashes with
/// keys the system's random source seeded.
fn job_id() -> String {
    use std::hash::{BuildHasher, RandomState};
    let half = || u128::from(RandomState::new().hash_one(0u8));
    let bits = half() << 64 | half();
    let bits = bits & !(0xf << 76) & !(0x3 << 62) | 0x4 << 76 | 0x2 << 62;
    let hex = format!("{bits:032X}");
    [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ]
    .join("-")
}

// MARK: The client

/// What the native protocol needs from the agent; `XPCAgentClient` in production.
pub trait AgentClient: Send + Sync {
    fn start(&self, kind: &str, request: &[u8]) -> Map<String, Value>;
    fn result(&self, job: &str) -> Map<String, Value>;
}

/// Which hop a call is waiting on. `Short` is identity, reachability, and every other call
/// that does not name its own budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XPCAgentClientHopBudget {
    Short,
    Job,
    Ingest,
}

/// Talks to the agent's Mach service (its socket on Linux). Each call is bounded; an agent that is
/// not registered, not approved or not answering reads as code "agent".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XPCAgentClient {
    pub(crate) service_name: String,
}

impl Default for XPCAgentClient {
    fn default() -> Self {
        XPCAgentClient::new(mach_service())
    }
}

#[cfg(test)]
thread_local! {
    /// Tests replace the wait so a budget can be recorded without sleeping: it is given the timeout and says
    /// whether a reply came. Per thread, because `call` waits on its caller's thread and tests run side by side.
    #[allow(clippy::type_complexity)]
    pub(crate) static REPLY_WAIT_HOOK: std::cell::RefCell<Option<Box<dyn FnMut(Duration) -> bool>>> =
        const { std::cell::RefCell::new(None) };
}

impl XPCAgentClient {
    pub const CALL_TIMEOUT: Duration = Duration::from_secs(5);
    /// `start` and `result` only. A cold launchd hop can answer after `CALL_TIMEOUT` and still
    /// inside the extension's 15s job budget (leaving 4s Safari lane wait plus headroom). The model does not run on this hop.
    pub const JOB_CALL_TIMEOUT: Duration = Duration::from_secs(10);
    /// Room for `vani jobs ingest` (`JobsClient::INGEST_TIMEOUT`) plus the hop.
    pub const INGEST_CALL_TIMEOUT: Duration =
        Duration::from_secs(JobsClient::INGEST_TIMEOUT.as_secs() + 5);

    pub fn new(service_name: impl Into<String>) -> XPCAgentClient {
        XPCAgentClient {
            service_name: service_name.into(),
        }
    }

    pub fn timeout(budget: XPCAgentClientHopBudget) -> Duration {
        match budget {
            XPCAgentClientHopBudget::Short => Self::CALL_TIMEOUT,
            XPCAgentClientHopBudget::Job => Self::JOB_CALL_TIMEOUT,
            XPCAgentClientHopBudget::Ingest => Self::INGEST_CALL_TIMEOUT,
        }
    }

    /// The reply for an agent that did not answer.
    pub(crate) fn unreachable() -> Map<String, Value> {
        let error = if cfg!(target_os = "macos") {
            "The Vani Apply agent isn't running. Open Vani Apply and allow it in System Settings > General > Login Items."
        } else {
            "The Vani Apply agent isn't answering. Try again; if that does not help, reinstall Vani Apply."
        };
        let mut reply = Map::new();
        reply.insert("error".to_string(), Value::from(error));
        reply.insert("code".to_string(), Value::from("agent"));
        reply
    }

    /// One call: connects, hands `body` the agent and the box its reply goes in, and waits up to `timeout`
    /// for the first value set. `None` when the agent could not be reached or did not answer in time; a
    /// caller answers that with `unreachable()`.
    pub(crate) fn call<T: Send + 'static>(
        &self,
        timeout: Duration,
        body: impl FnOnce(&dyn AgentXPC, ReplyBox<T>),
    ) -> Option<T> {
        let reply = ReplyBox::<T>::new();
        // A test supplies the clock and records `timeout`. It must not reach for an agent or sleep.
        #[cfg(test)]
        if let Some(answered) =
            REPLY_WAIT_HOOK.with_borrow_mut(|hook| hook.as_mut().map(|wait| wait(timeout)))
        {
            return if answered {
                reply.wait(Duration::ZERO)
            } else {
                None
            };
        }
        #[cfg(target_os = "macos")]
        return xpc::call(&self.service_name, timeout, reply, body);
        #[cfg(all(unix, not(target_os = "macos")))]
        return socket::call(
            &socket::path(&self.service_name).ok()?,
            timeout,
            reply,
            body,
        );
        #[cfg(not(unix))]
        {
            let _ = (reply, body);
            None
        }
    }

    /// True when the agent answers at all (any reply, even "no such job"):
    /// launchd could start it and it accepted this process's signature.
    pub fn reachable(&self) -> bool {
        self.call(Self::CALL_TIMEOUT, |agent, reply| {
            agent.result("reachability-probe", Box::new(move |_, _, _| reply.set(())));
        })
        .is_some()
    }

    /// The app bundle the agent runs from, or `None` when it does not answer. An agent
    /// built before `identity` existed fails the call, and reads as not answering.
    pub fn identity(&self) -> Option<String> {
        self.call(Self::CALL_TIMEOUT, |agent, reply: ReplyBox<String>| {
            agent.identity(Box::new(move |path| reply.set(path)));
        })
        .filter(|path| path.starts_with('/') && path.len() <= 4096)
    }
}

impl AgentClient for XPCAgentClient {
    fn start(&self, kind: &str, request: &[u8]) -> Map<String, Value> {
        self.call(
            Self::timeout(XPCAgentClientHopBudget::Job),
            |agent, reply| {
                agent.start(
                    kind,
                    request,
                    Box::new(move |id, error| reply.set(start_reply(id, error))),
                );
            },
        )
        .unwrap_or_else(Self::unreachable)
    }

    fn result(&self, job: &str) -> Map<String, Value> {
        self.call(
            Self::timeout(XPCAgentClientHopBudget::Job),
            |agent, reply| {
                agent.result(
                    job,
                    Box::new(move |data, pending, error| {
                        reply.set(result_reply(data, pending, error))
                    }),
                );
            },
        )
        .unwrap_or_else(Self::unreachable)
    }
}

/// The agent as a browser's host reaches it. On a Mac launchd starts it. On Linux the host does: the extension sends each
/// request to a host of its own, so a job needs a process that outlives them, and the agent ends itself when idle.
pub struct OnDemandAgent {
    client: XPCAgentClient,
    /// The agent's program.
    helper: PathBuf,
}

impl OnDemandAgent {
    /// Room for a cold start that leaves the call its own `JOB_CALL_TIMEOUT` within the extension's 15 s.
    #[cfg(all(unix, not(target_os = "macos")))]
    const START_WAIT: Duration = Duration::from_secs(3);

    /// `helpers` is the folder the agent's program is in.
    pub fn new(helpers: &Path) -> OnDemandAgent {
        OnDemandAgent {
            client: XPCAgentClient::default(),
            helper: helpers.join(HELPER_NAME),
        }
    }

    /// Starts the agent where nothing listens. One that listens and does not answer is not joined by a second.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn ensure_running(&self) {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        let Ok(path) = socket::path(&self.client.service_name) else {
            return;
        };
        if socket::is_listening(&path) {
            return;
        }
        let mut environment = vani_process::environment(None, None, None, DemoMode::root());
        // What this app's own programs read, beside what a child needs.
        let passed = |name: &str| {
            name == "VANI_APPLY_STORE_DIR"
                || name == "VANI_NO_KEYCHAIN"
                || name.starts_with("VANI_JARVIS_")
        };
        environment.extend(
            vani_process::process_environment()
                .into_iter()
                .filter(|(name, _)| passed(name)),
        );
        let mut agent = Command::new(&self.helper);
        agent.env_clear().envs(environment).current_dir("/");
        // None of the host's pipes, whose end the browser waits for, and not its process group.
        agent
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let Ok(mut agent) = agent.spawn() else { return };
        // One that ends at once lost to another host's, which is about to listen.
        let until = Instant::now() + Self::START_WAIT;
        while !socket::is_listening(&path) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::spawn(move || agent.wait());
    }

    #[cfg(not(all(unix, not(target_os = "macos"))))]
    fn ensure_running(&self) {
        let _ = &self.helper;
    }
}

impl AgentClient for OnDemandAgent {
    fn start(&self, kind: &str, request: &[u8]) -> Map<String, Value> {
        self.ensure_running();
        self.client.start(kind, request)
    }

    /// Starts nothing: a job whose agent is gone is gone with it.
    fn result(&self, job: &str) -> Map<String, Value> {
        self.client.result(job)
    }
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Map<String, Value> {
    fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn start_reply(id: Option<String>, error: Option<String>) -> Map<String, Value> {
    if let Some(id) = id {
        return object([("job", id.into())]);
    }
    let code = if error.as_deref() == Some("busy") {
        "busy"
    } else {
        "bad_request"
    };
    let error = error.unwrap_or_else(|| "the agent refused the job".to_owned());
    object([("error", error.into()), ("code", code.into())])
}

fn result_reply(data: Option<Vec<u8>>, pending: bool, error: Option<String>) -> Map<String, Value> {
    if pending {
        return object([("pending", true.into())]);
    }
    if let Some(reply @ Value::Object(_)) = data.and_then(|data| serde_json::from_slice(&data).ok())
    {
        return object([("done", true.into()), ("reply", reply)]);
    }
    let error = error.unwrap_or_else(|| "the agent sent no result".to_owned());
    object([("error", error.into()), ("code", "agent".into())])
}

/// One reply crossing threads; the first value set wins, and setting it wakes the waiting call.
/// Swift's `Box` and the semaphore beside it, in one.
pub(crate) struct ReplyBox<T> {
    slot: Arc<(Mutex<ReplySlot<T>>, Condvar)>,
}

struct ReplySlot<T> {
    value: Option<T>,
    /// The connection failed, so no value will come.
    closed: bool,
}

impl<T> Clone for ReplyBox<T> {
    fn clone(&self) -> Self {
        ReplyBox {
            slot: Arc::clone(&self.slot),
        }
    }
}

impl<T> ReplyBox<T> {
    pub(crate) fn new() -> ReplyBox<T> {
        ReplyBox {
            slot: Arc::new((
                Mutex::new(ReplySlot {
                    value: None,
                    closed: false,
                }),
                Condvar::new(),
            )),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ReplySlot<T>> {
        self.slot.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn set(&self, value: T) {
        let mut slot = self.lock();
        if slot.value.is_none() && !slot.closed {
            slot.value = Some(value);
        }
        drop(slot);
        self.slot.1.notify_all();
    }

    /// Ends the wait with no value: the connection failed.
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.slot.1.notify_all();
    }

    /// The value set within `timeout`; `None` when none was, or the box was closed first.
    pub(crate) fn wait(&self, timeout: Duration) -> Option<T> {
        let deadline = Instant::now() + timeout;
        let mut slot = self.lock();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if slot.value.is_some() || slot.closed || left.is_zero() {
                return slot.value.take();
            }
            slot = self
                .slot
                .1
                .wait_timeout(slot, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
