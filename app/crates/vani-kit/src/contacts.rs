//! Port of `macos/Sources/VaniApplyKit/Contacts.swift`. `DraftRunner::contacts` is in `drafting`.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use unicode_segmentation::UnicodeSegmentation;

use crate::agent::XPCAgentClient;
use crate::bank::{Answer, Bank, FieldKind, Sensitivity};
use crate::bank_store::{PathProbeLeaf, is_absent, leaf};
use crate::demo_mode::{DemoMode, DemoRoot};
use crate::draft_settings::read_up_to;
use crate::drafting::{DraftRunner, is_executable_file, json_object};

/// Where `jarvis serve` lives. The Chrome host reads `jarvis.json` beside the
/// bank. There is no network listener: vani talks to the Unix socket of a running
/// one, or to the binary on stdin. `binary` and `root` may be empty beside a `socket`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarvisLocation {
    pub socket: String,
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
    /// How the socket, the binary, the root and the bank are named in an environment.
    const VARIABLES: [&'static str; 4] = [
        "VANI_JARVIS_SOCKET",
        "VANI_JARVIS_BINARY",
        "VANI_JARVIS_ROOT",
        "VANI_JARVIS_BANK",
    ];

    /// A Jarvis with no socket. Set `socket` for one that listens.
    pub fn new(
        binary: impl Into<String>,
        root: impl Into<String>,
        bank: impl Into<String>,
    ) -> Self {
        Self {
            socket: String::new(),
            binary: binary.into(),
            root: root.into(),
            bank: bank.into(),
        }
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
        if demo.is_some() {
            return JarvisLocationState::Absent;
        }
        let state = |location: JarvisLocation| match location.validation_error() {
            Some(reason) => JarvisLocationState::Broken(reason),
            None => JarvisLocationState::Configured(location),
        };
        let set = |name: &str| environment.get(name).cloned().unwrap_or_default();
        let named = Self::VARIABLES.map(set);
        if named.iter().any(|value| !value.is_empty()) {
            let [socket, binary, root, bank] = named;
            return state(Self {
                socket,
                binary,
                root,
                bank,
            });
        }
        let name = Self::FILE_NAME;
        let broken = |why: &str| JarvisLocationState::Broken(format!("{name} {why}"));
        let too_large = || broken(&format!("is larger than {} bytes", Self::MAX_FILE_BYTES));
        let file = directory.join(name);
        let data = match leaf(&file) {
            PathProbeLeaf::Absent => None,
            PathProbeLeaf::DanglingLink => return broken("is a link to a missing file"),
            PathProbeLeaf::NotRegular | PathProbeLeaf::Unavailable => {
                return broken("cannot be read");
            }
            PathProbeLeaf::Regular(bytes) if bytes > Self::MAX_FILE_BYTES as i64 => {
                return too_large();
            }
            PathProbeLeaf::Regular(_) => match read_up_to(&file, Self::MAX_FILE_BYTES) {
                Ok(Some(data)) => Some(data),
                Ok(None) => return too_large(),
                Err(e) if e.kind() == ErrorKind::NotFound && is_absent(&file) => None,
                Err(_) => return broken("cannot be read"),
            },
        };
        if let Some(data) = data {
            let Some(object) = json_object(&data) else {
                return broken("is not a valid JSON object");
            };
            let text = |key: &str| object.get(key).and_then(Value::as_str);
            if object.get("socket").is_some_and(|s| !s.is_string()) {
                return broken("has an invalid socket field");
            }
            let socket = text("socket").unwrap_or_default();
            // Only a socket stands in for them, and only when they are left out.
            let part = |key: &str| {
                let left_out = !socket.is_empty() && !object.contains_key(key);
                text(key).or(left_out.then_some(""))
            };
            let (Some(binary), Some(root)) = (part("binary"), part("root")) else {
                return broken("is missing binary or root");
            };
            if object.get("bank").is_some_and(|b| !b.is_string()) {
                return broken("has an invalid bank field");
            }
            let mut location = Self::new(binary, root, text("bank").unwrap_or_default());
            location.socket = socket.to_owned();
            return state(location);
        }
        if exists(directory) {
            return JarvisLocationState::Broken(format!(
                "contacts were copied to Jarvis ({NAME} is present) but {name} is missing"
            ));
        }
        JarvisLocationState::Absent
    }

    /// Whether the socket is there is not checked: a jarvis that is not running now may be
    /// later, and vani refuses when it cannot reach it.
    pub(crate) fn validation_error(&self) -> Option<String> {
        if !self.socket.is_empty() {
            if !Path::new(&self.socket).is_absolute() {
                return Some("jarvis socket path must be absolute".to_owned());
            }
            if self.binary.is_empty() && self.root.is_empty() && self.bank.is_empty() {
                return None;
            }
        }
        let (binary, root, bank) = (
            Path::new(&self.binary),
            Path::new(&self.root),
            Path::new(&self.bank),
        );
        let why = if self.binary.is_empty() || self.root.is_empty() {
            "jarvis binary and root must be set"
        } else if !binary.is_absolute()
            || !root.is_absolute()
            || !(self.bank.is_empty() || bank.is_absolute())
        {
            "jarvis paths must be absolute"
        } else if !is_executable_file(binary) {
            "jarvis executable is missing or not executable"
        } else if !root.is_dir() {
            "jarvis root directory is missing"
        } else if !self.bank.is_empty() && bank.is_dir() {
            "jarvis bank path must not be a directory"
        } else {
            return None;
        };
        Some(why.to_owned())
    }

    /// What a vani that is to use this Jarvis is given.
    pub(crate) fn environment(&self) -> BTreeMap<String, String> {
        let values = [&self.socket, &self.binary, &self.root, &self.bank];
        Self::VARIABLES
            .into_iter()
            .zip(values)
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| (name.to_owned(), value.clone()))
            .collect()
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
    if exists(directory) {
        return;
    }
    let path = directory.join(NAME);
    // Only a link to nothing can be here, and it would stand in for the marker without being one.
    let _ = std::fs::remove_file(&path);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let _ = options.open(path);
}

// MARK: the answer bank's contacts

impl Bank {
    /// Answer-bank keys the contact catalog used to live under.
    pub const CONTACT_ANSWER_KEYS: [&'static str; 9] = [
        "first name",
        "last name",
        "email",
        "phone",
        "city",
        "country",
        "linkedin",
        "github",
        "website",
    ];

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
        copy.answers
            .retain(|key, _| !Self::CONTACT_ANSWER_KEYS.contains(&key.as_str()));
        copy
    }

    /// Whether a Jarvis `get` reply says the contact was never stored, which is a complete answer for an export.
    /// Every other reply without text (not run, unavailable, unsupported, an error, no object at all) is not.
    pub fn contact_never_stored(reply: &Map<String, Value>) -> bool {
        reply.get("status").and_then(Value::as_str) == Some("missing")
            || reply
                .get("error")
                .and_then(Value::as_str)
                .is_some_and(|m| m.contains("not stored"))
    }

    /// Returns a copy of this bank with migrated Jarvis contact values merged in under their answer-bank keys.
    /// `now` is `bank::iso_now` of the current time.
    pub fn merging_contacts(&self, contacts: &BTreeMap<String, String>, now: &str) -> Bank {
        let mut copy = self.clone();
        for (key, value) in contacts.iter().filter(|(_, value)| !value.is_empty()) {
            let answer = Answer {
                key: key.clone(),
                labels: vec![key.clone()],
                kind: FieldKind::Text,
                value: vec![value.clone()],
                sensitivity: Sensitivity::Standard,
                signatures: Vec::new(),
                uses: 1,
                fills: 0,
                updated_at: now.to_owned(),
                review: false,
                posting_key: None,
            };
            copy.answers.insert(key.clone(), answer);
        }
        copy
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
        Self {
            reason: reason.into(),
        }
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
    if request.get("op").and_then(Value::as_str) == Some("choose") {
        CHOOSE_XPC_SECONDS
    } else {
        SHORT_XPC_SECONDS
    }
}

/// Whether `text` is at most `max` characters, without counting past them.
fn at_most(text: &str, max: usize) -> bool {
    text.len() <= max || text.graphemes(true).nth(max).is_none()
}

pub(crate) fn bad_request_reply() -> Map<String, Value> {
    [
        ("error", "the request is not a contacts request"),
        ("code", "E_BAD_REQUEST"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.into()))
    .collect()
}

pub(crate) fn not_run_reply(code: &str, error: String) -> Map<String, Value> {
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
    not_run_reply(
        "unavailable",
        format!("Jarvis is configured but unusable ({reason})"),
    )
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
    match JarvisLocation::load(store_dir, environment, DemoMode::root()) {
        JarvisLocationState::Absent => None,
        JarvisLocationState::Configured(jarvis) => {
            Some(Arc::new(ContactsClient::new(runner, jarvis)))
        }
        JarvisLocationState::Broken(reason) => Some(Arc::new(RefusingContactsClient::new(reason))),
    }
}

/// Validates an untrusted XPC `contacts` payload and returns a clean JSON object
/// containing only the allowed fields for the operation, or `None` if invalid.
pub fn validated_request(data: &[u8]) -> Option<Map<String, Value>> {
    if data.is_empty() || data.len() > MAX_REQUEST_BYTES {
        return None;
    }
    let object = json_object(data)?;
    let text = |from: &Value, key: &str| from.get(key).and_then(Value::as_str).map(str::to_owned);
    let key = |from: &Value| text(from, "key").filter(|k| !k.is_empty() && k.len() <= 256);
    let value = |from: &Value| text(from, "text").filter(|t| !t.is_empty() && at_most(t, 10_000));
    let object = Value::Object(object);
    let op = text(&object, "op")?;
    let clean = match op.as_str() {
        "list" => json!({ "op": op }),
        "get" => json!({ "op": op, "key": key(&object)? }),
        "put" => json!({ "op": op, "key": key(&object)?, "text": value(&object)? }),
        "choose" => {
            let label = text(&object, "label").filter(|l| !l.is_empty() && at_most(l, 1000))?;
            let kind = text(&object, "kind").filter(|k| at_most(k, 64))?;
            json!({ "op": op, "label": label, "kind": kind })
        }
        "import" => {
            let raw = object
                .get("items")?
                .as_array()
                .filter(|items| items.len() <= 64)?;
            let items: Option<Vec<Value>> = raw
                .iter()
                .map(|item| Some(json!({ "key": key(item)?, "text": value(item)? })))
                .collect();
            json!({ "op": op, "items": items? })
        }
        _ => return None,
    };
    match clean {
        Value::Object(clean) => Some(clean),
        _ => None,
    }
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
    let request = validated_request(request).ok_or("not a contacts request")?;
    let reply = match JarvisLocation::load(store_dir, environment, DemoMode::root()) {
        JarvisLocationState::Absent => unsupported_reply(),
        JarvisLocationState::Configured(jarvis) => {
            ContactsClient::new(runner(), jarvis).run(&request)
        }
        JarvisLocationState::Broken(reason) => RefusingContactsClient::new(reason).run(&request),
    };
    serde_json::to_vec(&reply).map_err(|_| "the reply could not be encoded".to_owned())
}

/// Safari's route: the agent runs `vani contacts`. An agent that is not running, or predates
/// this call, answers `status: "not_run"` with its error code.
impl ContactsRunning for XPCAgentClient {
    fn run(&self, request: &Map<String, Value>) -> Map<String, Value> {
        let Ok(data) = serde_json::to_vec(request) else {
            return bad_request_reply();
        };
        let answer = self.call(xpc_timeout(request), |agent, answer| {
            agent.contacts(
                &data,
                Box::new(move |reply, error| answer.set((reply, error))),
            );
        });
        match answer {
            None => {
                let unreachable = Self::unreachable();
                let text = |key: &str| {
                    unreachable
                        .get(key)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                };
                not_run_reply(text("code"), text("error").to_owned())
            }
            Some((Some(reply), _)) => json_object(&reply).unwrap_or_else(|| {
                not_run_reply("unavailable", "the Vani Apply agent did not answer".into())
            }),
            Some((None, error)) => not_run_reply(
                "unavailable",
                error.unwrap_or_else(|| "the agent sent no result".into()),
            ),
        }
    }
}

#[cfg(test)]
mod tests;
