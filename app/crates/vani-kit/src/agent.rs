//! Ports `Agent.swift`: the background agent that runs long `vani` jobs for the browsers, its job table,
//! and the client a browser's host asks it through.
//!
//! The Vani Apply agent is a login item that runs long `vani` jobs for both browsers. Safari's sandboxed
//! appex cannot start `vani`, and a browser message must not stay open for minutes, so a browser starts a
//! job (`jobStart`) and polls for it (`jobResult`) over XPC. The Mach service name is prefixed by the App
//! Group id, which is what lets the sandboxed appex look it up. The agent accepts connections only from
//! code signed by this team, so another process cannot spend the owner's model budget through it. On Linux
//! the same calls travel over a Unix socket whose peer's uid is checked.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::drafting::DraftRunner;
use crate::jobs::JobsClient;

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
    let _ = (bundle, relative);
    todo!()
}

/// Reads at most `max_bytes + 1` bytes. The final path component is not followed
/// (`O_NOFOLLOW`), and the descriptor's path has to stay inside `bundle`. A file
/// larger than `max_bytes` is `Oversized` and is not read past that.
pub(crate) fn read(file: &Path, bundle: &Path, max_bytes: usize) -> BundleMemberMemberBytes {
    let _ = (file, bundle, max_bytes);
    todo!()
}

/// Whether `file` is a regular file the current user can execute, still inside `bundle`.
pub(crate) fn executable(file: &Path, bundle: &Path) -> BundleMemberMemberRun {
    let _ = (file, bundle);
    todo!()
}

/// True when `file` is strictly inside `root`, by path components, so `App.app` does
/// not contain `App.app.evil`. `/private/var` and `/var` (and tmp, etc) compare equal.
pub(crate) fn contains(file: &Path, root: &Path) -> bool {
    let _ = (file, root);
    todo!()
}

// MARK: BoundedText

/// The cap of `sentence`, in characters.
pub const CAP: usize = 300;

/// One line of UI text taken from an error. Newlines become a space, other control
/// characters are dropped, and the length is capped, so a message cannot carry a file
/// or a log into the window.
pub fn sentence(raw: &str) -> String {
    let _ = raw;
    todo!()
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

pub fn mach_service() -> String {
    format!("{}.agent", crate::app_group::identifier())
}

/// Every piece of Vani Apply is signed by this team (the build's `VaniTeamID`, never the environment).
pub fn team_id() -> String {
    crate::app_group::team_id().to_string()
}

pub fn client_requirement() -> String {
    format!("anchor apple generic and certificate leaf[subject.OU] = \"{}\"", team_id())
}

// MARK: AgentXPC

/// How the agent answers one call: a payload and an error, either absent.
pub type AgentDataReply = Box<dyn FnOnce(Option<Vec<u8>>, Option<String>) + Send>;

/// The agent's interface. Requests and replies are JSON bytes, so the agent stays
/// a thin job table over `vani` and every shape check has one owner.
///
/// A reply may come after the call returned, and never comes when the connection fails: the caller
/// bounds its wait (`XPCAgentClient::call`).
pub trait AgentXPC: Send + Sync {
    /// Start a job. Replies with a job id, or an error message.
    fn start(&self, kind: &str, request: &[u8], reply: Box<dyn FnOnce(Option<String>, Option<String>) + Send>);
    /// Ask for a job. Replies (result JSON, pending, error): pending is true
    /// while it runs; a finished job's result is handed out once.
    fn result(&self, job: &str, reply: Box<dyn FnOnce(Option<Vec<u8>>, bool, Option<String>) + Send>);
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
    let _ = (service_name, service);
    todo!()
}

// MARK: AgentIdentity

// Which copy of Vani Apply the agent belongs to. The launchd job is one per user
// (PLIST_NAME), so any copy of the app that registers it, such as a
// screenshot rig's copy with a fixture `vani`, takes it over from the app the owner
// uses, and an agent that merely answers says nothing about whose `vani` it runs.

/// The `.app` that holds `helpers` (its Contents/Helpers folder), symlinks resolved;
/// the folder itself when it is not inside a bundle (a plain build product).
pub fn bundle_path(helpers: &Path) -> String {
    let _ = helpers;
    todo!()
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
pub fn reregister(repair: bool, agent_bundle: Option<&str>, own_bundle: &Path) -> Option<AgentIdentityReregister> {
    let _ = (repair, agent_bundle, own_bundle);
    todo!()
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
    pub const ALL_CASES: [JobKind; 5] =
        [JobKind::Draft, JobKind::Suggest, JobKind::Resume, JobKind::ResumeJob, JobKind::Autofill];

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
            JobKind::ResumeJob => DraftRunner::RESUME_BUILD_TIMEOUT + DraftRunner::RESUME_USE_TIMEOUT,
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
        let _ = (input, default_autofill_provider);
        todo!()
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
    started: OffsetDateTime,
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

    pub fn new(ttl: Duration, now: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>, runner: AgentJobsRunner) -> AgentJobs {
        AgentJobs { jobs: Arc::new(Mutex::new(HashMap::new())), runner, ttl, now }
    }

    /// True while a job runs or a result waits to be fetched.
    pub fn has_work(&self) -> bool {
        todo!()
    }

    /// The new job's id, or why it was refused ("busy" while another runs).
    pub fn start(&self, kind: &str, request: &[u8]) -> Result<String, String> {
        let _ = (kind, request);
        todo!()
    }

    /// Whether a job has finished, without handing out its result.
    pub(crate) fn is_finished(&self, job: &str) -> bool {
        let _ = job;
        todo!()
    }

    pub fn result(&self, job: &str) -> AgentJobsResult {
        let _ = job;
        todo!()
    }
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
    pub const INGEST_CALL_TIMEOUT: Duration = Duration::from_secs(JobsClient::INGEST_TIMEOUT.as_secs() + 5);

    pub fn new(service_name: impl Into<String>) -> XPCAgentClient {
        XPCAgentClient { service_name: service_name.into() }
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
            "The Vani Apply agent isn't running. Open Vani Apply and turn it on in Settings."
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
        let _ = (timeout, body);
        todo!()
    }

    /// True when the agent answers at all (any reply, even "no such job"):
    /// launchd could start it and it accepted this process's signature.
    pub fn reachable(&self) -> bool {
        todo!()
    }

    /// The app bundle the agent runs from, or `None` when it does not answer. An agent
    /// built before `identity` existed fails the call, and reads as not answering.
    pub fn identity(&self) -> Option<String> {
        todo!()
    }
}

impl AgentClient for XPCAgentClient {
    fn start(&self, kind: &str, request: &[u8]) -> Map<String, Value> {
        let _ = (kind, request);
        todo!()
    }

    fn result(&self, job: &str) -> Map<String, Value> {
        let _ = job;
        todo!()
    }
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
        ReplyBox { slot: Arc::clone(&self.slot) }
    }
}

impl<T> ReplyBox<T> {
    pub(crate) fn new() -> ReplyBox<T> {
        ReplyBox { slot: Arc::new((Mutex::new(ReplySlot { value: None, closed: false }), Condvar::new())) }
    }

    pub(crate) fn set(&self, value: T) {
        let _ = value;
        todo!()
    }

    /// Ends the wait with no value: the connection failed.
    pub(crate) fn close(&self) {
        todo!()
    }

    /// The value set within `timeout`; `None` when none was, or the box was closed first.
    pub(crate) fn wait(&self, timeout: Duration) -> Option<T> {
        let _ = timeout;
        todo!()
    }
}
