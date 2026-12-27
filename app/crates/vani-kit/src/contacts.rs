//! Port of `macos/Sources/VaniApplyKit/Contacts.swift`. `DraftRunner::contacts` is in `drafting`.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};

use crate::agent::XPCAgentClient;
use crate::bank::Bank;
use crate::demo_mode::DemoRoot;
use crate::drafting::DraftRunner;

/// Where `jarvis serve` lives. The Chrome host reads `jarvis.json` beside the
/// bank. There is no network listener: vani talks to the binary on stdin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarvisLocation {
    pub binary: String,
    pub root: String,
    pub bank: String,
}

/// Tri-state result of loading Jarvis configuration from the environment and store directory.
/// A broken configuration must never collapse into `Absent` so model-backed callers fail closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JarvisLocationState {
    /// Jarvis is not configured here (`VANI_JARVIS_*` unset, no `jarvis.json`, no `contacts-copied` marker).
    Absent,
    /// Jarvis is configured and passed validation.
    Configured(JarvisLocation),
    /// Jarvis was configured (env vars, `jarvis.json`, or `contacts-copied` marker) but is unusable.
    /// The reason never includes raw contact values or file contents.
    Broken(String),
}

impl JarvisLocationState {
    pub fn location(&self) -> Option<&JarvisLocation> {
        match self {
            Self::Configured(loc) => Some(loc),
            Self::Absent | Self::Broken(_) => None,
        }
    }

    /// Whether Jarvis owns contacts here (either configured or configured-and-broken).
    pub fn owns_contacts(&self) -> bool {
        match self {
            Self::Absent => false,
            Self::Configured(_) | Self::Broken(_) => true,
        }
    }
}

impl JarvisLocation {
    pub const FILE_NAME: &'static str = "jarvis.json";
    pub(crate) const MAX_FILE_BYTES: usize = 8192;

    pub fn new(binary: impl Into<String>, root: impl Into<String>, bank: impl Into<String>) -> Self {
        Self { binary: binary.into(), root: root.into(), bank: bank.into() }
    }

    /// Loads Jarvis configuration from `VANI_JARVIS_*` environment variables, `jarvis.json` in
    /// `directory`, and the contacts marker. Any configured source that fails validation returns
    /// `Broken` so model launches fail closed instead of dropping PII containment.
    ///
    /// Callers pass `vani_process::process_environment()` and `DemoMode::root()`, the defaults.
    pub fn load(
        directory: &Path,
        environment: &BTreeMap<String, String>,
        demo: Option<&DemoRoot>,
    ) -> JarvisLocationState {
        let _ = (directory, environment, demo);
        todo!()
    }

    pub(crate) fn validation_error(&self) -> Option<String> {
        todo!()
    }

    pub(crate) fn checked(&self) -> Option<&JarvisLocation> {
        self.validation_error().is_none().then_some(self)
    }
}

/// The reply field of a contacts op that did not run: whether Jarvis holds the contacts here.
pub const JARVIS_OWNS_CONTACTS_KEY: &str = "jarvis_owns_contacts";

// MARK: ContactsMarker
//
// Written after a contact import stored every value, so a later export of the
// answer bank leaves those values out.

pub const NAME: &str = "contacts-copied";

pub fn exists(directory: &Path) -> bool {
    directory.join(NAME).exists()
}

pub fn write(directory: &Path) {
    let _ = directory;
    todo!()
}

// MARK: the answer bank's contacts

impl Bank {
    /// Answer-bank keys the contact catalog used to live under.
    pub const CONTACT_ANSWER_KEYS: [&'static str; 9] =
        ["first name", "last name", "email", "phone", "city", "country", "linkedin", "github", "website"];

    /// Maps answer-bank contact keys to their Jarvis catalog keys.
    pub const JARVIS_KEY_BY_ANSWER_KEY: [(&'static str, &'static str); 9] = [
        ("first name", "given_name"),
        ("last name", "family_name"),
        ("email", "email"),
        ("phone", "phone"),
        ("city", "city"),
        ("country", "country"),
        ("linkedin", "linkedin"),
        ("github", "github"),
        ("website", "website"),
    ];

    pub fn omitting_contact_answers(&self) -> Bank {
        let mut copy = self.clone();
        copy.answers.retain(|key, _| !Self::CONTACT_ANSWER_KEYS.contains(&key.as_str()));
        copy
    }

    /// Whether a Jarvis `get` reply says the contact was never stored, which is a complete answer for an export.
    /// Every other reply without text (not run, unavailable, unsupported, an error, no object at all) is not.
    pub fn contact_never_stored(reply: &Map<String, Value>) -> bool {
        reply.get("status").and_then(Value::as_str) == Some("missing")
            || reply.get("error").and_then(Value::as_str).is_some_and(|m| m.contains("not stored"))
    }

    /// Returns a copy of this bank with migrated Jarvis contact values merged in under their answer-bank keys.
    /// `now` is `bank::iso_now` of the current time.
    pub fn merging_contacts(&self, contacts: &BTreeMap<String, String>, now: &str) -> Bank {
        let _ = (contacts, now);
        todo!()
    }
}

// MARK: running a contacts request

/// The host op `contacts`. `request` is the JSON `vani contacts` reads.
pub trait ContactsRunning: Send + Sync {
    fn run(&self, request: &Map<String, Value>) -> Map<String, Value>;
}

#[derive(Clone)]
pub struct ContactsClient {
    pub runner: DraftRunner,
    pub jarvis: JarvisLocation,
}

impl ContactsClient {
    pub fn new(runner: DraftRunner, jarvis: JarvisLocation) -> Self {
        Self { runner, jarvis }
    }
}

impl ContactsRunning for ContactsClient {
    fn run(&self, request: &Map<String, Value>) -> Map<String, Value> {
        self.runner.contacts(request, &self.jarvis, None)
    }
}

#[derive(Debug, Clone)]
pub struct RefusingContactsClient {
    pub reason: String,
}

impl RefusingContactsClient {
    pub fn new(reason: impl Into<String>) -> Self {
        Self { reason: reason.into() }
    }
}

impl ContactsRunning for RefusingContactsClient {
    fn run(&self, _request: &Map<String, Value>) -> Map<String, Value> {
        let mut reply = unavailable_reply(&self.reason);
        reply.insert(JARVIS_OWNS_CONTACTS_KEY.into(), Value::Bool(true));
        reply
    }
}

// MARK: ContactsOp
//
// Validation, timeouts, and agent-side dispatch for the `contacts` XPC op.
// Contact values are never logged.

/// Ceiling on an XPC contacts request (covers an import of catalog items).
pub const MAX_REQUEST_BYTES: usize = 128 * 1024;
pub const ALLOWED_OPS: [&str; 5] = ["get", "put", "list", "choose", "import"];

/// Subprocess budgets in `DraftRunner::contacts`.
pub const SHORT_TIMEOUT: Duration = Duration::from_secs(8);
pub const CHOOSE_TIMEOUT: Duration = Duration::from_secs(45);

/// XPC hop timeouts: cover `DraftRunner::contacts` plus the XPC hop.
pub const SHORT_XPC_SECONDS: Duration = Duration::from_secs(SHORT_TIMEOUT.as_secs() + 5);
pub const CHOOSE_XPC_SECONDS: Duration = Duration::from_secs(CHOOSE_TIMEOUT.as_secs() + 5);

pub fn xpc_timeout(request: &Map<String, Value>) -> Duration {
    if request.get("op").and_then(Value::as_str) == Some("choose") { CHOOSE_XPC_SECONDS } else { SHORT_XPC_SECONDS }
}

fn not_run_reply(code: &str, error: String) -> Map<String, Value> {
    [
        ("status", "not_run".to_owned()),
        ("note", "the check did not run".to_owned()),
        ("code", code.to_owned()),
        ("error", error),
        ("failure_scope", "host".to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), Value::String(v)))
    .collect()
}

pub fn unsupported_reply() -> Map<String, Value> {
    not_run_reply("unsupported", "contacts are not available here".into())
}

pub fn unavailable_reply(reason: &str) -> Map<String, Value> {
    not_run_reply("unavailable", format!("Jarvis is configured but unusable ({reason})"))
}

/// Direct `ContactsRunning` backend for `store_dir`:
/// - `Absent` returns `None` so the caller reports `code: "unsupported"`.
/// - `Configured` runs `ContactsClient`.
/// - `Broken` refuses with `code: "unavailable"` and `jarvis_owns_contacts: true`.
pub fn client(
    store_dir: &Path,
    runner: DraftRunner,
    environment: &BTreeMap<String, String>,
) -> Option<Arc<dyn ContactsRunning>> {
    let _ = (store_dir, runner, environment);
    todo!()
}

/// Validates an untrusted XPC `contacts` payload and returns a clean JSON object
/// containing only the allowed fields for the operation, or `None` if invalid.
pub fn validated_request(data: &[u8]) -> Option<Map<String, Value>> {
    let _ = data;
    todo!()
}

/// The agent's answer to one XPC `contacts` call: validates the payload, loads Jarvis
/// from `store_dir`, and runs `ContactsClient` when configured. Unconfigured Jarvis
/// answers `code: "unsupported"` so the caller can cache the negative reply; a broken
/// Jarvis answers `code: "unavailable"` with `jarvis_owns_contacts: true` so the caller
/// does not treat it as absent. The error is what the caller is told when there is no reply.
pub fn agent_reply(
    request: &[u8],
    store_dir: &Path,
    environment: &BTreeMap<String, String>,
    runner: impl FnOnce() -> DraftRunner,
) -> Result<Vec<u8>, String> {
    let _ = (request, store_dir, environment, runner);
    todo!()
}

/// Safari's route: the agent runs `vani contacts`. An agent that is not running, or predates
/// this call, answers `status: "not_run"` with its error code.
impl ContactsRunning for XPCAgentClient {
    fn run(&self, request: &Map<String, Value>) -> Map<String, Value> {
        let _ = request;
        todo!()
    }
}
