//! The browser extension's two Jobs ops, `jobFind` and `jobMark` (native_protocol).
//! "Which tracked job is this page?" is a read that may run on every submit;
//! "mark it Applied" is a write that only follows the user's click. They are
//! separate ops so that the extension cannot mark a job as a side effect of
//! finding one, and `jobMark` can set nothing but Applied.
//!
//! A page URL is untrusted text from the browser. It is checked here before
//! any process starts, then handed to `vani jobs find --url URL` as one
//! argument (no shell is involved), and vani parses it again. It is never
//! fetched.
//!
//! Swift's caseless `JobLinks` is `MAX_URL_BYTES`, `MAX_KEY_BYTES`, `checked_url` and `checked_key` here.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::bail;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use crate::agent::XPCAgentClient;
use crate::bank_validator::BankError;
use crate::draft_settings::DraftSettings;
use crate::job_ingest;
use crate::job_row::JobRow;
use crate::jobs::{Job, JobMark, JobsCallOptions, JobsClient, Lenient, strings};
use crate::jobs_serve::JobsServeClient;
use crate::wire::whole_numbers;

/// The note `vani jobs find` attaches when other postings at the page's company were
/// applied to lately (internal/jobview.RepeatApplyNote). A note only: the extension
/// shows it beside the page and never blocks anything on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatApply {
    pub count: i64,
    pub window_days: i64,
    pub latest_key: String,
    pub latest_title: String,
    pub latest_at: String,
    /// The display sentence, worded by vani.
    pub text: String,
}

impl RepeatApply {
    /// The note as a JSON object, for the native host to hand the extension unchanged.
    pub fn json_object(&self) -> Option<Map<String, Value>> {
        match serde_json::to_value(self) {
            Ok(Value::Object(object)) => Some(object),
            _ => None,
        }
    }
}

/// The note `vani jobs list|show --json` attaches when a posting is likely an earlier role at the same
/// company relisted under a new key (internal/jobview.RepostNote). A note only; nothing is dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepostNote {
    pub of_key: String,
    pub title: String,
    pub first_seen: String,
    /// The display sentence, worded by vani.
    pub text: String,
}

/// `vani jobs find --json` (cmd/vani/jobsfind.go).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobMatch {
    /// The page as compared: scheme, host and path.
    pub url: String,
    pub matches: i64,
    /// More than one posting claims the page, so none is offered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ambiguous: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<JobMatchRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub torn: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ledger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub records: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobMatchRef {
    pub key: String,
    pub company: String,
    pub title: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<bool>,
    #[serde(rename = "mark", skip_serializing_if = "Option::is_none")]
    pub(crate) mark_wire: Option<Lenient<JobMark>>,
    /// `url` or `apply_url`: which stored link the page matched.
    pub matched_on: String,
    /// Vani's versioned row (JobRow); `None` from a vani older than the contract.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<JobRow>,
    /// Other postings at this company were applied to lately; `None` from a vani that does not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_apply: Option<RepeatApply>,
    #[serde(rename = "apply_form_note", skip_serializing_if = "Option::is_none")]
    pub(crate) apply_form_note_wire: Option<Lenient<String>>,
}

impl JobMatchRef {
    /// A match with only the fields every vani sends; set the others for one that has them.
    pub fn new(
        key: impl Into<String>,
        company: impl Into<String>,
        title: impl Into<String>,
        status: impl Into<String>,
        matched_on: impl Into<String>,
    ) -> JobMatchRef {
        JobMatchRef {
            key: key.into(),
            company: company.into(),
            title: title.into(),
            status: status.into(),
            closed: None,
            mark_wire: None,
            matched_on: matched_on.into(),
            row: None,
            repeat_apply: None,
            apply_form_note_wire: None,
        }
    }

    /// Lenient (`Lenient`): a mark this app does not know reads as `None` and never fails the find.
    pub fn mark(&self) -> Option<JobMark> {
        self.mark_wire.as_ref().and_then(|w| w.value)
    }

    pub fn set_mark(&mut self, value: Option<JobMark>) {
        self.mark_wire = value.map(|v| Lenient::new(Some(v)));
    }

    /// One line about the posting's application form, sent only when it has a flagged question
    /// (`apply_form_note`, worded by vani). A note only. `None` from a vani that does not say, and
    /// lenient: a value that is not a string reads as `None` and never fails the find.
    pub fn apply_form_note(&self) -> Option<String> {
        self.apply_form_note_wire
            .as_ref()
            .and_then(|w| w.value.clone())
    }

    pub fn set_apply_form_note(&mut self, value: Option<String>) {
        self.apply_form_note_wire = value.map(|v| Lenient::new(Some(v)));
    }
}

/// Equal by what the accessors read: an unknown, an empty and an absent mark are all no mark.
impl PartialEq for JobMatchRef {
    fn eq(&self, r: &JobMatchRef) -> bool {
        self.key == r.key
            && self.company == r.company
            && self.title == r.title
            && self.status == r.status
            && self.closed == r.closed
            && self.mark() == r.mark()
            && self.matched_on == r.matched_on
            && self.row == r.row
            && self.repeat_apply == r.repeat_apply
            && self.apply_form_note() == r.apply_form_note()
    }
}

impl JobMatch {
    /// What a browser is told: the job to ask about, or that there is none. The
    /// ledger path and record count stay on this side.
    pub fn as_json_object(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("found".to_owned(), self.job.is_some().into());
        out.insert("url".to_owned(), self.url.clone().into());
        out.insert("matches".to_owned(), self.matches.into());
        if self.ambiguous == Some(true) {
            out.insert("ambiguous".to_owned(), true.into());
        }
        if let Some(job) = &self.job {
            let mut j = Map::new();
            for (key, value) in [
                ("key", &job.key),
                ("company", &job.company),
                ("title", &job.title),
                ("status", &job.status),
                ("matchedOn", &job.matched_on),
            ] {
                j.insert(key.to_owned(), value.clone().into());
            }
            if job.closed == Some(true) {
                j.insert("closed".to_owned(), true.into());
            }
            if let Some(mark) = job.mark() {
                j.insert("mark".to_owned(), mark.raw_value().into());
            }
            if let Some(row) = job.row.as_ref().and_then(JobRow::json_object) {
                j.insert("row".to_owned(), row.into());
            }
            if let Some(note) = job.repeat_apply.as_ref().and_then(RepeatApply::json_object) {
                j.insert("repeatApply".to_owned(), note.into());
            }
            if let Some(note) = job.apply_form_note().filter(|n| !n.is_empty()) {
                j.insert("applyFormNote".to_owned(), note.into());
            }
            out.insert("job".to_owned(), j.into());
        }
        out
    }
}

/// What native_protocol needs from the Jobs side; JobsClient in production.
pub trait JobsBackend: Send + Sync {
    fn find(&self, url: &str) -> anyhow::Result<JobMatch>;
    fn mark_applied(&self, key: &str) -> anyhow::Result<()>;
    /// `vani jobs ingest --json`: queue scraped jobs (job_ingest). `payload` is the checked
    /// request JSON; the reply is vani's JSON, unchanged.
    fn ingest(&self, payload: &[u8]) -> anyhow::Result<Vec<u8>>;
}

/// A backend that answers every call with one error: what stands in when the settings that say
/// where `vani jobs` keeps its state could not be read.
pub(crate) struct RefusingJobsBackend {
    pub(crate) error: BankError,
}

impl JobsBackend for RefusingJobsBackend {
    fn find(&self, _url: &str) -> anyhow::Result<JobMatch> {
        Err(self.error.clone().into())
    }

    fn mark_applied(&self, _key: &str) -> anyhow::Result<()> {
        Err(self.error.clone().into())
    }

    fn ingest(&self, _payload: &[u8]) -> anyhow::Result<Vec<u8>> {
        Err(self.error.clone().into())
    }
}

impl JobsClient {
    /// The least time left in which a find still runs the command when serve will not answer it:
    /// the one-shot `vani jobs find` takes 2-3 s, so with less it would only be cut off, having
    /// loaded the ledger beside serve for nothing.
    pub const FIND_COMMAND_RESERVE: Duration = Duration::from_secs(2);
}

impl JobsBackend for JobsClient {
    /// `vani jobs find --json --url URL`. With a resident serve, the whole find, serve's start
    /// included, shares this client's one timeout: it waits for a serve that is starting rather than
    /// start the command beside it (`JobsServeClient::find`), and runs the command in the time left
    /// only when serve will not answer and at least `FIND_COMMAND_RESERVE` is left; otherwise it fails
    /// as the command's own timeout does. The command is never given serve's `--fresh`: it reads the
    /// ledger every time.
    fn find(&self, url: &str) -> anyhow::Result<JobMatch> {
        let args = strings(&["jobs", "find", "--json", "--url", url]);
        let Some(serve) = &self.serve else {
            return self.call(&args, JobsCallOptions::default());
        };
        let name = "vani jobs find";
        let started = Instant::now();
        if let Some(answer) = serve.find(&strings(&["--url", url]), self.timeout, None)? {
            return Self::decode(answer, name, Self::MAX_OUTPUT_BYTES);
        }
        let left = self.timeout.saturating_sub(started.elapsed());
        if left < Self::FIND_COMMAND_RESERVE {
            bail!(BankError::new(
                format!("{name} did not finish within {} s", self.timeout.as_secs()),
                None
            ));
        }
        self.command(
            &args,
            JobsCallOptions {
                timeout: Some(left),
                ..JobsCallOptions::default()
            },
        )
    }

    fn mark_applied(&self, key: &str) -> anyhow::Result<()> {
        let job = self.mark(key, Some(JobMark::Applied))?;
        if job.mark() != Some(JobMark::Applied) {
            bail!(BankError::new("vani did not record the mark", None));
        }
        Ok(())
    }

    fn ingest(&self, payload: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ingest_within(payload, JobsClient::INGEST_TIMEOUT)
    }
}

/// What the agent does for the Jobs calls it is sent: the same checks as
/// native_protocol (the agent trusts no caller's input), then `vani jobs`. Safari's
/// sandboxed extension cannot start `vani`, so it reaches the Jobs tab's marks this way.
/// Each error is the text the caller is sent.
#[derive(Clone)]
pub struct AgentJobsOps {
    pub(crate) jobs: Arc<dyn JobsBackend>,
}

impl AgentJobsOps {
    pub fn new(jobs: Arc<dyn JobsBackend>) -> AgentJobsOps {
        AgentJobsOps { jobs }
    }

    /// The match as JSON (`JobMatch`).
    pub fn find(&self, url: &str) -> Result<Vec<u8>, String> {
        let url = checked_url_str(url).ok_or("not an http(s) page URL")?;
        let found = self.jobs.find(url).map_err(|e| e.to_string())?;
        serde_json::to_vec(&found).map_err(|e| e.to_string())
    }

    pub fn mark_applied(&self, key: &str) -> Result<(), String> {
        let key = checked_key_str(key).ok_or("not a posting key")?;
        self.jobs.mark_applied(key).map_err(|e| e.to_string())
    }

    /// Re-checks the request, since the agent trusts no caller, and hands vani the rebuilt one.
    pub fn ingest(&self, payload: &[u8]) -> Result<Vec<u8>, String> {
        if payload.len() > job_ingest::MAX_PAYLOAD_BYTES {
            return Err("not a jobsIngest request".to_owned());
        }
        let Ok(Value::Object(request)) = serde_json::from_slice(payload) else {
            return Err("not a jobsIngest request".to_owned());
        };
        let checked = job_ingest::payload(&request).map_err(|e| e.to_string())?;
        self.jobs.ingest(&checked).map_err(|e| e.to_string())
    }
}

/// The vani agent's Jobs backends, built per call from the settings saved in `store_dir` (a change in
/// the app applies to the next call). `find` goes to the agent's resident `vani jobs serve` for those
/// settings (`JobsClient`'s `find`): it answers in well under a second where the command takes 2-3 s and
/// over a gigabyte per page. A settings change that names another config or state folder stops the
/// old serve (`JobsServeClient::shared`). `mark_applied` and `ingest` run the command; an ingest's
/// client carries the serve only so that it can tell serve the ledger was written. The serve is
/// `find_only`: one from a vani without find is stopped at its hello and not started again.
pub struct AgentJobsBackends {
    pub store_dir: PathBuf,
    pub vani_binary: PathBuf,
    /// True once `warm` has been called.
    warmed: AtomicBool,
    /// A find's whole budget, serve's start included; under the client's agent call timeout so a hung
    /// vani is an error, not silence.
    pub find_timeout: Duration,
}

impl AgentJobsBackends {
    /// The default `find_timeout`: a second under `XPCAgentClient::CALL_TIMEOUT`.
    pub const FIND_TIMEOUT: Duration =
        XPCAgentClient::CALL_TIMEOUT.saturating_sub(Duration::from_secs(1));

    pub fn new(
        store_dir: impl Into<PathBuf>,
        vani_binary: impl Into<PathBuf>,
        find_timeout: Duration,
    ) -> AgentJobsBackends {
        AgentJobsBackends {
            store_dir: store_dir.into(),
            vani_binary: vani_binary.into(),
            warmed: AtomicBool::new(false),
            find_timeout,
        }
    }

    fn ops(&self, timeout: Duration, resident: bool) -> AgentJobsOps {
        AgentJobsOps::new(DraftSettings::jobs_backend(
            &self.store_dir,
            &self.vani_binary,
            timeout,
            resident,
            resident,
        ))
    }

    pub fn find(&self) -> AgentJobsOps {
        self.ops(self.find_timeout, true)
    }

    pub fn mark_applied(&self) -> AgentJobsOps {
        self.ops(self.find_timeout, false)
    }

    /// Queueing scraped jobs may drain the inbox into the ledger, so it gets its own ceiling
    /// (`JobsClient::INGEST_TIMEOUT`).
    pub fn ingest(&self) -> AgentJobsOps {
        self.ops(JobsClient::INGEST_TIMEOUT, true)
    }

    /// Begins starting serve for the saved settings on a thread of its own, so a find meets a serve
    /// that is already loading; returns at once. Only the first call of this value starts anything
    /// (later ones return): the agent calls it on every browser request, and a serve that died is
    /// started again only by a find, within its starts. Unreadable settings start nothing, and neither
    /// does a warm-up whose settings a change has overtaken: it never replaces the serve a request
    /// started for newer settings (`JobsServeClient::warm_shared`).
    pub fn warm(&self) {
        if self.warmed.swap(true, Ordering::Relaxed) {
            return;
        }
        let (store_dir, vani_binary) = (self.store_dir.clone(), self.vani_binary.clone());
        std::thread::spawn(move || {
            let Ok(settings) = DraftSettings::load(&store_dir) else {
                return;
            };
            let (config, state) = settings.jobs_paths();
            JobsServeClient::warm_shared(&vani_binary, config.as_deref(), state.as_deref(), true);
        });
    }

    /// Stops the agent's serve and waits for it to exit (`JobsServeClient::stop_shared`, exiting): the
    /// agent calls it before it exits, so no serve outlives it, and none starts after it. `grace` is
    /// `vani_process::TERMINATION_GRACE` outside tests.
    pub fn stop_serve(grace: Duration) -> bool {
        JobsServeClient::stop_shared(grace, true)
    }
}

fn agent_unreachable() -> anyhow::Error {
    let reply = XPCAgentClient::unreachable();
    let why = reply.get("error").and_then(Value::as_str);
    BankError::new(why.unwrap_or("the agent sent no result"), None).into()
}

/// A payload the agent sent, or why there is none.
fn answered(reply: Option<(Option<Vec<u8>>, Option<String>)>) -> anyhow::Result<Vec<u8>> {
    let (data, error) = reply.ok_or_else(agent_unreachable)?;
    data.ok_or_else(|| {
        let why = error.unwrap_or_else(|| "the agent sent no result".to_owned());
        BankError::new(why, None).into()
    })
}

/// The agent's route: the Jobs ops go to the agent, which runs `vani jobs`. Unlike drafts and
/// suggestions these are not jobs: they answer in one call and are never queued behind one.
impl JobsBackend for XPCAgentClient {
    fn find(&self, url: &str) -> anyhow::Result<JobMatch> {
        let found = answered(self.call(XPCAgentClient::CALL_TIMEOUT, |agent, done| {
            agent.find(url, Box::new(move |data, error| done.set((data, error))));
        }))?;
        serde_json::from_slice::<Value>(&found)
            .and_then(|v| JobMatch::deserialize(whole_numbers(&v).as_ref()))
            .map_err(|_| BankError::new("the agent's reply was not understood", None).into())
    }

    fn mark_applied(&self, key: &str) -> anyhow::Result<()> {
        let error = self
            .call(XPCAgentClient::CALL_TIMEOUT, |agent, done| {
                agent.mark_applied(key, Box::new(move |error| done.set(error)));
            })
            .ok_or_else(agent_unreachable)?;
        error.map_or(Ok(()), |e| Err(BankError::new(e, None).into()))
    }

    /// vani may drain the inbox into the ledger, so this waits longer than the other calls
    /// (`XPCAgentClient::INGEST_CALL_TIMEOUT`).
    fn ingest(&self, payload: &[u8]) -> anyhow::Result<Vec<u8>> {
        answered(
            self.call(XPCAgentClient::INGEST_CALL_TIMEOUT, |agent, done| {
                agent.ingest(
                    payload,
                    Box::new(move |data, error| done.set((data, error))),
                );
            }),
        )
    }
}

/// vani refuses a longer URL; so does the extension, so a page URL never gets this far.
pub const MAX_URL_BYTES: usize = 2048;
/// marks.MaxKeyBytes.
pub const MAX_KEY_BYTES: usize = 512;

/// Not whitespace, a control or an invisible format character (Foundation's `controlCharacters` is both).
fn printable(c: char) -> bool {
    !c.is_whitespace() && !c.is_control() && c.general_category() != GeneralCategory::Format
}

/// `checked_url_str` of a request's field: `None` too when it is absent or not a string.
pub fn checked_url(raw: Option<&Value>) -> Option<&str> {
    raw.and_then(Value::as_str).and_then(checked_url_str)
}

/// An http(s) URL with a host and no whitespace, control or markup
/// characters, or `None`. A page URL that fails is refused before `vani` starts,
/// which also keeps vani's exit 2 (a usage error) from reading as "this vani is old".
pub fn checked_url_str(raw: &str) -> Option<&str> {
    if raw.len() > MAX_URL_BYTES {
        return None;
    }
    Job::http_url(Some(raw))?;
    raw.chars()
        .all(|c| printable(c) && !['<', '>', '\\'].contains(&c))
        .then_some(raw)
}

/// `checked_key_str` of a request's field: `None` too when it is absent or not a string.
pub fn checked_key(raw: Option<&Value>) -> Option<&str> {
    raw.and_then(Value::as_str).and_then(checked_key_str)
}

/// A posting key as vani writes them (`ats:board:id`): bounded, printable,
/// with an ats prefix, and never starting with "-" so it cannot read as a flag.
pub fn checked_key_str(raw: &str) -> Option<&str> {
    (!raw.is_empty()
        && raw.len() <= MAX_KEY_BYTES
        && !raw.starts_with('-')
        && raw.contains(':')
        && raw.chars().all(printable))
    .then_some(raw)
}

#[cfg(test)]
pub(crate) mod tests;
