//! Port of `macos/Sources/VaniApplyKit/Drafting.swift`.
//!
//! Runs `vani draft` (Vani's Go CLI) for one answer draft. Vani resolves
//! provider keys from the environment only (Manvi's credential policy). When
//! Vani's config names the anthropic provider, `vani` is started through
//! `anthropic-account exec`, the one place on this Mac that picks the Console
//! organisation and puts its key (and workspace, if listed) into the child's
//! environment. This process never reads, holds or passes an Anthropic key.
//! The child gets a minimal environment, not this process's, so nothing else
//! inherited leaks into it either.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use unicode_segmentation::UnicodeSegmentation;

use crate::agent::{DEFAULT_AUTOFILL_PROVIDER, JobKind};
use crate::app_group::home_directory;
use crate::bank_validator::BankError;
use crate::contacts::{
    CHOOSE_TIMEOUT, JarvisLocation, JarvisLocationState, SHORT_TIMEOUT, bad_request_reply,
    not_run_reply,
};
use crate::demo_mode::DemoMode;
use crate::model_switch::{ModelChoices, ModelSwitchClient};
use crate::vani_process::{self, CancelFlag, VaniProcessOutcome};
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

mod key_store;

// MARK: the request and the reply

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct DraftRequest {
    pub question: String,
    pub job: DraftRequestJob,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_words: Option<i64>,
    /// A later wording of the same question. `None` and 0 are a first draft and are omitted on the wire.
    /// The extension's counter, never page text. Out of 0...8 is refused.
    #[serde(skip_serializing_if = "is_first_draft")]
    pub attempt: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct DraftRequestJob {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

wire_struct!(DraftRequest);

/// `job` and `max_words` may be absent; vani applies its own defaults.
impl WireStruct for DraftRequest {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let attempt: Option<i64> = c.optional("attempt")?;
        if attempt.is_some_and(|a| !(0..=8).contains(&a)) {
            return Err(WireError::refused("attempt is out of range"));
        }
        Ok(Self {
            question: c.required("question")?,
            job: c.optional("job")?.unwrap_or_default(),
            max_words: c.optional("max_words")?,
            attempt,
        })
    }
}

wire_struct!(DraftRequestJob);

impl WireStruct for DraftRequestJob {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            company: c.optional("company")?,
            title: c.optional("title")?,
            description: c.optional("description")?,
        })
    }
}

/// `attempt` is omitted when it is `None` or 0, so a first draft stays the old request.
fn is_first_draft(attempt: &Option<i64>) -> bool {
    attempt.is_none_or(|a| a <= 0)
}

impl DraftRequest {
    pub fn new(
        question: impl Into<String>,
        job: DraftRequestJob,
        max_words: Option<i64>,
        attempt: Option<i64>,
    ) -> Self {
        Self {
            question: question.into(),
            job,
            max_words,
            attempt,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct DraftReply {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_items: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// What an `ungrounded` refusal found unbacked: figure, years, credential or acronym (vani's draft.Kind*).
    /// `None` from a vani that does not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

wire_struct!(DraftReply);

impl WireStruct for DraftReply {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            draft: c.optional("draft")?,
            model: c.optional("model")?,
            evidence_items: c.optional("evidence_items")?,
            error: c.optional("error")?,
            code: c.optional("code")?,
            kind: c.optional("kind")?,
        })
    }
}

impl DraftReply {
    /// What to tell the person about a draft vani refused for something its records do not back, naming
    /// what that was; the general wording when `kind` is missing or one this app does not know. `None` for any
    /// other reply.
    pub fn ungrounded_text(&self) -> Option<String> {
        if self.code.as_deref() != Some("ungrounded") {
            return None;
        }
        let tail = "so Vani threw it away. Try again, or write this answer yourself.";
        let own = "your own records (knowledge base, target summary or notes)";
        Some(match self.kind.as_deref() {
            Some("figure") => format!(
                "The draft named a figure (a number or a count) that isn't in your knowledge base or the posting, {tail}"
            ),
            Some("years") => {
                format!(
                    "The draft named a number of years of experience that isn't in {own}, {tail}"
                )
            }
            Some("credential") => format!(
                "The draft named a credential (a degree, a certification or a licence) that isn't in {own}, {tail}"
            ),
            Some("acronym") => {
                format!(
                    "The draft named an acronym that isn't in your knowledge base or the posting, {tail}"
                )
            }
            _ => format!(
                "The draft said something your records don't back (a figure, years of experience, a credential or an acronym), {tail}"
            ),
        })
    }

    pub(crate) fn failure(code: impl Into<String>, message: impl Into<String>) -> DraftReply {
        DraftReply {
            error: Some(message.into()),
            code: Some(code.into()),
            ..Default::default()
        }
    }

    pub fn as_json_object(&self) -> Map<String, Value> {
        let mut out = Map::new();
        for (key, value) in [("draft", &self.draft), ("model", &self.model)] {
            if let Some(v) = value {
                out.insert(key.into(), v.as_str().into());
            }
        }
        if let Some(n) = self.evidence_items {
            out.insert("evidence_items".into(), n.into());
        }
        for (key, value) in [
            ("error", &self.error),
            ("code", &self.code),
            ("kind", &self.kind),
        ] {
            if let Some(v) = value {
                out.insert(key.into(), v.as_str().into());
            }
        }
        out
    }
}

// MARK: AnthropicAccount
//
// Manvi's `anthropic-account` launcher: where it is installed, which accounts
// it lists, and the argv that starts a command through it. It reads no secret
// here; only its `exec` does, inside the child it becomes.

/// Where the launcher is installed (`go install` / Homebrew), checked in order.
pub fn candidates() -> Vec<PathBuf> {
    if DemoMode::root().is_some() {
        return Vec::new();
    }
    let name = format!("anthropic-account{}", std::env::consts::EXE_SUFFIX);
    let mut out = vec![home_directory().join(".local").join("bin").join(&name)];
    if cfg!(target_os = "macos") {
        out.push(Path::new("/opt/homebrew/bin").join(name));
    } else if cfg!(unix) {
        out.push(Path::new("/usr/local/bin").join(name));
    }
    out
}

/// The first executable candidate, or `None` when the launcher is not installed.
pub fn locate(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| is_executable_file(p)).cloned()
}

/// The launcher's own account-name rule (anthropic-account's accountName),
/// plus no leading "-" so a saved name never reads as a flag, checked here
/// so a bad saved name never reaches its argv.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Whether `path` is a file this user may run.
pub(crate) fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// `anthropic-account exec [--account NAME] -- CMD ARGS…`. An empty account
/// leaves the pick to the launcher (its registry's first line by default).
pub fn exec_arguments(account: Option<&str>, command: &Path, arguments: &[String]) -> Vec<String> {
    let mut argv = vec!["exec".to_owned()];
    if let Some(account) = account.filter(|a| !a.is_empty()) {
        argv.extend(["--account".to_owned(), account.to_owned()]);
    }
    argv.extend(["--".to_owned(), command.to_string_lossy().into_owned()]);
    argv.extend_from_slice(arguments);
    argv
}

/// The launcher's refusal, from its stderr: only lines it wrote itself
/// ("anthropic-account: …"), which name accounts and files but never a key.
/// `None` when it wrote none, so the failure is the child's.
pub(crate) fn refusal(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(&stderr[..stderr.len().min(16 * 1024)]);
    let first = text.split('\n').find(|l| !l.is_empty())?;
    if !first.starts_with("anthropic-account: ") || first.starts_with("anthropic-account: warning:")
    {
        return None;
    }
    Some(
        text.graphemes(true)
            .take(1500)
            .collect::<String>()
            .trim()
            .to_owned(),
    )
}

/// The default of `list`'s `timeout`.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// The account names `anthropic-account list --json` reports, in registry
/// order (the first is the default). Returns the launcher's own refusal, such
/// as no ~/.anthropic-accounts yet.
pub fn list(launcher: &Path, timeout: Duration) -> Result<Vec<String>, BankError> {
    #[derive(Deserialize)]
    struct Row {
        name: String,
    }
    let out = vani_process::run(
        launcher,
        &["list", "--json"],
        &vani_process::environment(None, None, None, DemoMode::root()),
        None,
        timeout,
        64 * 1024,
        None,
        None,
    );
    if let Some(launch_error) = out.launch_error {
        return Err(BankError::new(launch_error, None));
    }
    if out.timed_out {
        let why = format!(
            "anthropic-account list did not finish within {} s",
            timeout.as_secs()
        );
        return Err(BankError::new(why, None));
    }
    if out.status != Some(0) {
        let why = refusal(&out.stderr).unwrap_or_else(|| {
            format!("anthropic-account list exited {}", out.status.unwrap_or(-1))
        });
        return Err(BankError::new(why, None));
    }
    let rows: Vec<Row> = serde_json::from_slice(&out.stdout).map_err(|_| {
        BankError::new(
            "anthropic-account list --json printed something that is not an account list",
            None,
        )
    })?;
    Ok(rows
        .into_iter()
        .map(|r| r.name)
        .filter(|n| is_valid_name(n))
        .collect())
}

// MARK: VaniConfig
//
// Minimal watchlist inspection for Adzuna board detection. Provider and key routing
// come from `vani config models` (`ModelSwitchClient::load`), never duplicated here.

pub(crate) const MAX_BYTES: usize = 1 << 20;

/// The config file as an object; `None` when it is missing, unreadable, larger than `MAX_BYTES` or
/// not one JSON object.
fn config_object(config_path: Option<&str>) -> Option<Map<String, Value>> {
    let path = match (DemoMode::root(), config_path.filter(|p| !p.is_empty())) {
        (Some(root), _) => root.config(),
        (None, Some(path)) => path.into(),
        (None, None) => vani_process::default_config_path().into(),
    };
    let mut data = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() > MAX_BYTES {
        return None;
    }
    json_object(&data)
}

/// `data` as one JSON object, or `None` for anything else.
pub(crate) fn json_object(data: &[u8]) -> Option<Map<String, Value>> {
    serde_json::from_slice(data).ok()
}

/// `autofill.provider`: "claude-code" (also for an absent or empty key or an unreadable
/// config, as vani reads it), "antigravity" or "manvi". Read here, not from
/// `vani config models`, because it decides whether a form review needs model keys at all.
pub fn autofill_provider(config_path: Option<&str>) -> String {
    config_object(config_path)
        .as_ref()
        .and_then(|c| c.get("autofill")?.get("provider")?.as_str())
        .filter(|p| !p.is_empty())
        .unwrap_or(DEFAULT_AUTOFILL_PROVIDER)
        .to_owned()
}

/// Whether the config's watchlist has an Adzuna board (`ats` "ad"), whose adapter needs the
/// owner's Adzuna app id and key (cmd/vani adzunaCredentials reads the same variables).
/// False when the file is missing, unreadable, oversized or not the shape vani writes.
pub fn has_adzuna_board(config_path: Option<&str>) -> bool {
    let Some(config) = config_object(config_path) else {
        return false;
    };
    let Some(boards) = config.get("watchlist").and_then(Value::as_array) else {
        return false;
    };
    // One board that is not the shape vani writes makes the whole list unreadable.
    let shaped = boards
        .iter()
        .all(|b| b.is_object() && b.get("ats").is_none_or(|a| a.is_string() || a.is_null()));
    shaped
        && boards
            .iter()
            .any(|b| b.get("ats").and_then(Value::as_str) == Some("ad"))
}

// MARK: keys

/// Where a model key lives in the login Keychain and the variable a vani the app starts
/// receives it in. Never the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelKeyRoute {
    pub service: String,
    pub env_var: String,
}

impl ModelKeyRoute {
    /// The Google AI Studio key: the gemini llm provider and the Gemini decision model.
    pub fn ai_studio() -> Self {
        Self {
            service: GEMINI_SERVICE.into(),
            env_var: "GEMINI_API_KEY".into(),
        }
    }
}

/// Where an injected key lookup comes from.
pub type KeyLookup = Arc<dyn Fn() -> Result<Option<String>, BankError> + Send + Sync>;

/// A key lookup by Keychain service.
pub type ServiceKeyLookup = Arc<dyn Fn(&str) -> Result<Option<String>, BankError> + Send + Sync>;

// MARK: Keychain
//
// The account of every item is the current user, as in Swift; the item's store is the system's
// (PORTING.md, "Platforms").

pub const ANTHROPIC_SERVICE: &str = "anthropic-api-key";
/// The decision model's key (OpenRouter), passed to `vani suggest` as OPENROUTER_API_KEY.
pub const OPEN_ROUTER_SERVICE: &str = "openrouter-api-key";
/// SubQ's key (subq-snap), passed as SUBQ_API_KEY when decide.provider is subq.
pub const SUBQ_SERVICE: &str = "subq-api-key";
/// The Google AI Studio key, passed as GEMINI_API_KEY to the gemini llm provider and the
/// Gemini decision model.
pub const GEMINI_SERVICE: &str = "gemini-api-key";
/// The owner's Adzuna app id and key as one item, "APP_ID:APP_KEY", passed to a run as
/// VANI_ADZUNA_APP_ID and VANI_ADZUNA_APP_KEY when the watchlist has an Adzuna board
/// (docs/SETUP.md). Not a model key, so not in `MODEL_KEY_SERVICES`: Settings does not edit it.
pub const ADZUNA_SERVICE: &str = "adzuna-api-key";
/// Known built-in default model-key items shown by Settings.
pub const MODEL_KEY_SERVICES: [&str; 3] = [OPEN_ROUTER_SERVICE, SUBQ_SERVICE, GEMINI_SERVICE];
/// Maximum byte length of a validated `{provider}-api-key` Keychain service name.
pub const MAX_MODEL_SERVICE_BYTES: usize = 64;
const MODEL_SERVICE_SUFFIX: &str = "-api-key";
/// A pasted key longer than this is not a key.
pub const MAX_MODEL_KEY_BYTES: usize = 4096;

/// What this system calls the place model keys are kept in.
pub const KEY_STORE: &str = if cfg!(target_os = "macos") {
    "Keychain"
} else if cfg!(windows) {
    "Credential Manager"
} else {
    "keyring"
};

/// `KEY_STORE` where the words say whose it is.
pub const LOGIN_KEY_STORE: &str = if cfg!(target_os = "macos") {
    "login Keychain"
} else {
    KEY_STORE
};

/// The login name every item is kept under (`NSUserName()`), as Go's `user.Current` gives it.
#[cfg(unix)]
fn user_name() -> String {
    let mut buffer = vec![0u8; 16 * 1024];
    let mut found = std::ptr::null_mut();
    // SAFETY: a zeroed `passwd` is a valid out-parameter, and `found` is read only when it was set,
    // while `entry` and `buffer`, which its strings point into, are alive.
    unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        let status = libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut found,
        );
        if status == 0 && !found.is_null() && !entry.pw_name.is_null() {
            return std::ffi::CStr::from_ptr(entry.pw_name)
                .to_string_lossy()
                .into_owned();
        }
    }
    std::env::var("USER").unwrap_or_default()
}

#[cfg(not(unix))]
fn user_name() -> String {
    std::env::var("USERNAME").unwrap_or_default()
}

/// Whether `service` is a valid provider-keyed Keychain service name matching
/// `^[a-z0-9-]+-api-key$` up to 64 bytes, rejecting empty segments, leading or
/// trailing hyphens in the provider slug, uppercase letters, whitespace, non-ASCII,
/// and path separators.
pub fn is_valid_model_service(service: &str) -> bool {
    if service.len() > MAX_MODEL_SERVICE_BYTES {
        return false;
    }
    let Some(slug) = service.strip_suffix(MODEL_SERVICE_SUFFIX) else {
        return false;
    };
    slug.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// A pasted key as it will be stored: trimmed, one line, printable ASCII, bounded. The
/// error never repeats the value.
pub fn validated_model_key(raw: &str) -> Result<String, BankError> {
    let key = raw.trim();
    if key.is_empty() {
        return Err(BankError::new("The key is empty", None));
    }
    if key.len() > MAX_MODEL_KEY_BYTES {
        return Err(BankError::new(
            format!("The key is longer than {MAX_MODEL_KEY_BYTES} bytes"),
            None,
        ));
    }
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(BankError::new(
            "The key holds a space, line break or character a key does not have; paste only the key",
            None,
        ));
    }
    Ok(key.to_owned())
}

/// Reports whether `service` is a built-in model-key service or a valid custom provider
/// Keychain service name (`<lowercase-slug>-api-key`, never `anthropic-api-key`).
pub fn is_allowed_model_key_service(service: &str) -> bool {
    if MODEL_KEY_SERVICES.contains(&service) {
        return true;
    }
    if service == ANTHROPIC_SERVICE || service.len() > 128 {
        return false;
    }
    let Some(slug) = service.strip_suffix(MODEL_SERVICE_SUFFIX) else {
        return false;
    };
    !slug.is_empty()
        && !slug.starts_with('-')
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// How the key store answered when it did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeychainFailure {
    /// There is no such item.
    NotFound,
    /// Refused or unreachable; the store's own status, never a value.
    Status(String),
}

impl std::fmt::Display for KeychainFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("there is no such item"),
            Self::Status(status) => f.write_str(status),
        }
    }
}

/// Saves a model key for (service, current user), replacing any earlier one. Only valid
/// `{provider}-api-key` services may be written. The value goes to the Keychain only: never
/// to a file, an argument or a log.
pub fn set_model_key(raw: &str, service: &str) -> Result<(), BankError> {
    if DemoMode::root().is_some() {
        // The same checks, and nothing kept.
        return set_model_key_with(raw, service, "", |_, _, _| Ok(()), |_, _, _| Ok(()));
    }
    set_model_key_with(
        raw,
        service,
        &user_name(),
        key_store::update,
        key_store::add,
    )
}

/// `set_model_key` with the store's update and add injected. Each is given the service, the
/// account and the key; `add` runs only when `update` says there is no such item.
pub(crate) fn set_model_key_with(
    raw: &str,
    service: &str,
    account: &str,
    update: impl FnOnce(&str, &str, &str) -> Result<(), KeychainFailure>,
    add: impl FnOnce(&str, &str, &str) -> Result<(), KeychainFailure>,
) -> Result<(), BankError> {
    if !is_valid_model_service(service) {
        return Err(BankError::new(
            format!("{service} is not a model-key item"),
            None,
        ));
    }
    let key = validated_model_key(raw)?;
    let result = match update(service, account, &key) {
        Err(KeychainFailure::NotFound) => add(service, account, &key),
        r => r,
    };
    result.map_err(|e| {
        BankError::new(
            format!("The {KEY_STORE} refused to save {service} ({e})"),
            None,
        )
    })
}

/// Removes the model key for (service, current user); removing an absent one is not an error.
pub fn remove_model_key(service: &str) -> Result<(), BankError> {
    if DemoMode::root().is_some() {
        return remove_model_key_with(service, "", |_, _| Ok(()));
    }
    remove_model_key_with(service, &user_name(), key_store::delete)
}

/// `remove_model_key` with the store's delete injected, given the service and the account.
pub(crate) fn remove_model_key_with(
    service: &str,
    account: &str,
    delete: impl FnOnce(&str, &str) -> Result<(), KeychainFailure>,
) -> Result<(), BankError> {
    if !is_valid_model_service(service) {
        return Err(BankError::new(
            format!("{service} is not a model-key item"),
            None,
        ));
    }
    match delete(service, account) {
        Ok(()) | Err(KeychainFailure::NotFound) => Ok(()),
        Err(e) => Err(BankError::new(
            format!("The {KEY_STORE} refused to remove {service} ({e})"),
            None,
        )),
    }
}

/// Attributes-only metadata for a Keychain item, read without its data so polling
/// never triggers a macOS Keychain access prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainItemMetadata {
    Missing,
    Present {
        modification_date: Option<OffsetDateTime>,
    },
}

/// Attributes-only metadata for (service, current user), without reading its secret value.
/// `None` when the Keychain cannot answer.
pub fn item_metadata(service: &str) -> Option<KeychainItemMetadata> {
    if DemoMode::root().is_some() {
        return Some(if MODEL_KEY_SERVICES.contains(&service) {
            KeychainItemMetadata::Present {
                modification_date: None,
            }
        } else {
            KeychainItemMetadata::Missing
        });
    }
    match key_store::modification_date(service, &user_name()) {
        Ok(modification_date) => Some(KeychainItemMetadata::Present { modification_date }),
        Err(KeychainFailure::NotFound) => Some(KeychainItemMetadata::Missing),
        Err(KeychainFailure::Status(_)) => None,
    }
}

/// Whether an item for (service, current user) exists, without reading its value: an
/// attributes-only query is never an access prompt. `None` when the Keychain cannot say.
pub fn item_exists(service: &str) -> Option<bool> {
    item_metadata(service).map(|m| matches!(m, KeychainItemMetadata::Present { .. }))
}

/// The generic password for (service, current user), or `None` when there is none.
pub fn generic_password(service: &str) -> Result<Option<String>, BankError> {
    if DemoMode::root().is_some() {
        return Ok((service != ADZUNA_SERVICE).then(|| DemoMode::PLACEHOLDER_KEY.to_owned()));
    }
    match key_store::read(service, &user_name()) {
        // An item that is not text is no key.
        Ok(data) => Ok(String::from_utf8(data).ok().map(|s| s.trim().to_owned())),
        Err(KeychainFailure::NotFound) => Ok(None),
        Err(e) => Err(BankError::new(
            format!("{KEY_STORE} refused access to {service} ({e})"),
            None,
        )),
    }
}

/// The lookup that reads `service` from the key store.
fn stored_key(service: &str) -> KeyLookup {
    let service = service.to_owned();
    Arc::new(move || generic_password(&service))
}

// MARK: DraftRunner

#[derive(Clone)]
pub struct DraftRunner {
    pub vani_binary: PathBuf,
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub keys: DraftRunnerKeySource,
    /// The account to pass as --account; `None` or empty lets the launcher pick.
    pub account: Option<String>,
    pub workspace: Option<String>,
    /// Jarvis contact store state, enforced and forwarded to model-backed invocations in `prepare`.
    pub jarvis: JarvisLocationState,
    pub(crate) key: KeyLookup,
    pub(crate) decision_key: Option<KeyLookup>,
    /// The Google AI Studio key, read when the config's llm.provider is gemini.
    pub(crate) ai_studio_key: KeyLookup,
    /// The Adzuna item ("APP_ID:APP_KEY"), read for a run when the watchlist has an Adzuna board.
    pub(crate) adzuna_key: KeyLookup,
    /// The key of a provider only a workflow uses, by its Keychain service.
    pub(crate) workflow_key: ServiceKeyLookup,
    pub(crate) timeout: Duration,
    pub(crate) keychain_timeout: Duration,
    /// When set, every launch (`prepare`, so draft, suggest, resume and run-once) is refused with
    /// this reply instead of starting vani: the settings that say which config and account to
    /// use could not be read, and defaults would run against the wrong ones.
    pub refusal: Option<DraftReply>,
}

/// How vani gets an Anthropic key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftRunnerKeySource {
    /// No key at all: vani starts directly (the host's --no-keychain).
    NoKey,
    /// Through this `anthropic-account` when the config names the anthropic
    /// provider; `None` when it is not installed, which fails such a run with
    /// code "account" instead of starting vani keyless.
    AnthropicAccount(Option<PathBuf>),
}

/// The defaulted arguments of `DraftRunner::new`.
#[derive(Clone)]
pub struct DraftRunnerOptions {
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub keys: DraftRunnerKeySource,
    pub account: Option<String>,
    pub workspace: Option<String>,
    pub timeout: Duration,
    pub keychain_timeout: Duration,
    pub key: KeyLookup,
    /// `None` reads the configured provider's item from `vani config models`, so switching
    /// decide.provider in Settings switches the key every launch carries.
    pub decision_key: Option<KeyLookup>,
    pub ai_studio_key: KeyLookup,
    pub adzuna_key: KeyLookup,
    pub workflow_key: ServiceKeyLookup,
    pub jarvis: JarvisLocationState,
    pub refusal: Option<DraftReply>,
}

impl Default for DraftRunnerOptions {
    fn default() -> Self {
        Self {
            config_path: None,
            state_dir: None,
            keys: DraftRunnerKeySource::NoKey,
            account: None,
            workspace: None,
            timeout: DraftRunner::TIMEOUT,
            keychain_timeout: DraftRunner::KEYCHAIN_TIMEOUT,
            key: Arc::new(|| Ok(None)),
            decision_key: None,
            ai_studio_key: Arc::new(|| generic_password(GEMINI_SERVICE)),
            adzuna_key: Arc::new(|| generic_password(ADZUNA_SERVICE)),
            workflow_key: Arc::new(|service: &str| generic_password(service)),
            jarvis: JarvisLocationState::Absent,
            refusal: None,
        }
    }
}

pub(crate) enum DraftRunnerInvocation {
    Output(VaniProcessOutcome),
    Failure(DraftReply),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DraftRunnerCommand {
    Run(PathBuf, Vec<String>),
    Refused(DraftReply),
}

/// How to start one `vani` job: the program, its argv and its environment,
/// keys included.
// No `Debug`: the environment holds keys.
#[derive(Clone)]
pub struct DraftRunnerLaunch {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub environment: BTreeMap<String, String>,
    /// What became of the decision model's key, so a launch that goes ahead
    /// without it can say so rather than start a model-less job unannounced.
    pub decision_key: DraftRunnerKeyOutcome,
}

/// The decision model's key (OPENROUTER_API_KEY) as a launch found it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DraftRunnerKeyOutcome {
    /// The job does not take the key (`with_decision_key` was false).
    #[default]
    NotRequested,
    /// The Keychain gave a key, now in the child's environment only.
    Present,
    /// The Keychain holds no such item (or an empty one).
    NotFound,
    /// The read was refused or outlived its bound; the reason names the
    /// service and status, never a value.
    Failed(String),
}

impl DraftRunnerKeyOutcome {
    pub fn is_present(&self) -> bool {
        *self == Self::Present
    }
}

#[derive(Clone)]
pub enum DraftRunnerPrepared {
    Launch(DraftRunnerLaunch),
    Refused(DraftReply),
}

/// Whether what a cancelled child wrote is handed back as its output.
pub(crate) type KeepCancelledOutput = Arc<dyn Fn(&VaniProcessOutcome) -> bool + Send + Sync>;

/// The defaulted arguments of `DraftRunner::invoke`.
#[derive(Clone)]
pub(crate) struct DraftRunnerInvokeOptions {
    pub(crate) input: Option<Vec<u8>>,
    /// `None` is the runner's own.
    pub(crate) timeout: Option<Duration>,
    pub(crate) with_decision_key: bool,
    pub(crate) uses_model: bool,
    pub(crate) max_output_bytes: usize,
    pub(crate) extra_environment: BTreeMap<String, String>,
    pub(crate) cancellation: Option<Arc<CancelFlag>>,
    pub(crate) keep_cancelled_output: Option<KeepCancelledOutput>,
    pub(crate) on_stdout: Option<vani_process::StdoutCallback>,
}

impl Default for DraftRunnerInvokeOptions {
    fn default() -> Self {
        Self {
            input: None,
            timeout: None,
            with_decision_key: false,
            uses_model: true,
            max_output_bytes: DraftRunner::MAX_OUTPUT_BYTES,
            extra_environment: BTreeMap::new(),
            cancellation: None,
            keep_cancelled_output: None,
            on_stdout: None,
        }
    }
}

impl DraftRunner {
    /// Ceiling on one draft, including loading the knowledge base.
    pub const TIMEOUT: Duration = Duration::from_secs(150);
    pub(crate) const MAX_OUTPUT_BYTES: usize = 256 * 1024;
    pub const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(60);

    /// The vani commands that read the watchlist's boards: only they are given the Adzuna
    /// credentials (`run-request` asks the daemon, which already holds them).
    pub(crate) const BOARD_READERS: [&'static str; 2] = ["daemon", "run-once"];

    /// The default of `run_data_command`'s `timeout`.
    pub const DATA_COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

    pub fn new(vani_binary: impl Into<PathBuf>, options: DraftRunnerOptions) -> Self {
        Self {
            vani_binary: vani_binary.into(),
            config_path: options.config_path,
            state_dir: options.state_dir,
            // A demo's vani is the shim, which spends no key, so it starts directly whatever provider the config names.
            keys: if DemoMode::root().is_none() {
                options.keys
            } else {
                DraftRunnerKeySource::NoKey
            },
            account: options.account,
            workspace: options.workspace,
            jarvis: options.jarvis,
            key: options.key,
            decision_key: options.decision_key,
            ai_studio_key: options.ai_studio_key,
            adzuna_key: options.adzuna_key,
            workflow_key: options.workflow_key,
            timeout: options.timeout,
            keychain_timeout: options.keychain_timeout,
            refusal: options.refusal,
        }
    }

    /// Validate a request given as a JSON value (from a browser) into a DraftRequest.
    pub fn request(raw: Option<&Value>) -> Result<DraftRequest, BankError> {
        let Some(Value::Object(dict)) = raw else {
            return Err(BankError::new("draft needs a request object", None));
        };
        if let Some(extra) = dict
            .keys()
            .find(|k| !["question", "job", "max_words", "attempt"].contains(&k.as_str()))
        {
            let name: String = extra.graphemes(true).take(40).collect();
            return Err(BankError::new(
                format!("draft request has an unknown field {name}"),
                None,
            ));
        }
        DraftRequest::deserialize(Value::Object(dict.clone()))
            .map_err(|_| BankError::new("draft request is malformed", None))
    }

    fn broken_jarvis_refusal(&self) -> Option<DraftReply> {
        let JarvisLocationState::Broken(reason) = &self.jarvis else {
            return None;
        };
        let why = format!(
            "Jarvis is configured but unusable ({reason}); refusing to run a model call without PII protection"
        );
        Some(DraftReply::failure("unavailable", why))
    }

    /// The reply for a vani that exited without one: the launcher's own refusal when it wrote one.
    fn no_reply(&self, command: &str, out: &VaniProcessOutcome) -> DraftReply {
        if self.keys != DraftRunnerKeySource::NoKey
            && let Some(refusal) = refusal(&out.stderr)
        {
            return DraftReply::failure("account", refusal);
        }
        DraftReply::failure(
            "provider",
            vani_process::no_reply(command, out, "without a reply", None),
        )
    }

    /// Queries `vani config models` once to discover active provider and key routing.
    /// `None` when `vani` is missing, times out, or returns an unreadable reply so
    /// the subsequent `vani` invocation can still run and surface its own config error.
    fn load_models(&self) -> Option<ModelChoices> {
        ModelSwitchClient::new(
            &self.vani_binary,
            self.config_path.clone(),
            self.state_dir.clone(),
            ModelSwitchClient::TIMEOUT,
        )
        .load()
        .ok()
    }

    /// Run one draft. Never fails: every failure is a reply with a code.
    pub fn run(&self, request: &DraftRequest) -> DraftReply {
        if let Some(refusal) = &self.refusal {
            return refusal.clone();
        }
        if let Some(broken) = self.broken_jarvis_refusal() {
            return broken;
        }
        if !is_executable_file(&self.vani_binary) {
            let why = format!(
                "the vani binary is missing at {}",
                self.vani_binary.display()
            );
            return DraftReply::failure("config", why);
        }
        let Ok(input) = serde_json::to_vec(request) else {
            return DraftReply::failure("bad_request", "could not encode the request");
        };
        let options = DraftRunnerInvokeOptions {
            input: Some(input),
            ..Default::default()
        };
        match self.invoke(&["draft".to_owned()], options) {
            DraftRunnerInvocation::Failure(f) => f,
            DraftRunnerInvocation::Output(out) => {
                match serde_json::from_slice::<DraftReply>(&out.stdout) {
                    Ok(reply) if reply.draft.is_some() || reply.error.is_some() => reply,
                    _ => self.no_reply("vani draft", &out),
                }
            }
        }
    }

    /// Run `vani <kind>` on a JSON request for the agent and return the reply
    /// as JSON bytes: vani's own object when it wrote one (it always has
    /// "error" on failure), else a {"error","code"} object. Never fails.
    pub fn run_job(&self, kind: JobKind, input: &[u8]) -> Vec<u8> {
        // The keyed resume is not one `vani <kind>`: it is a build and a use (resume_job).
        if kind == JobKind::ResumeJob {
            return self.run_resume_job(input);
        }
        let uses_model = if kind == JobKind::Autofill {
            kind.uses_model_for(input, &autofill_provider(self.config_path.as_deref()))
        } else {
            kind.uses_model()
        };
        let options = DraftRunnerInvokeOptions {
            input: Some(input.to_vec()),
            timeout: Some(if kind == JobKind::Draft {
                self.timeout
            } else {
                kind.timeout()
            }),
            with_decision_key: kind == JobKind::Suggest,
            uses_model,
            max_output_bytes: kind.max_reply_bytes(),
            ..Default::default()
        };
        let failure = match self.invoke(&[kind.raw_value().to_owned()], options) {
            DraftRunnerInvocation::Failure(f) => f,
            DraftRunnerInvocation::Output(out) => {
                if json_object(&out.stdout).is_some() {
                    return out.stdout;
                }
                self.no_reply(&format!("vani {}", kind.raw_value()), &out)
            }
        };
        serde_json::to_vec(&failure.as_json_object())
            .unwrap_or_else(|_| br#"{"error":"encoding failed","code":"provider"}"#.to_vec())
    }

    /// The program and argv that start `vani <arguments>`: through
    /// anthropic-account when Vani's config names the anthropic provider, else
    /// vani itself. Both paths are absolute, because the child's PATH is only
    /// the system folders.
    pub(crate) fn command(
        &self,
        arguments: &[String],
        uses_model: bool,
        models: Option<&ModelChoices>,
    ) -> DraftRunnerCommand {
        let direct = || DraftRunnerCommand::Run(self.vani_binary.clone(), arguments.to_vec());
        let DraftRunnerKeySource::AnthropicAccount(launcher) = &self.keys else {
            return direct();
        };
        let Some(models) = models.filter(|_| uses_model) else {
            return direct();
        };
        let account = self.account.as_deref();
        let account_ok = account.is_none_or(|a| a.is_empty() || is_valid_name(a));
        let through = |launcher: &Path| {
            DraftRunnerCommand::Run(
                launcher.to_owned(),
                exec_arguments(account, &self.vani_binary, arguments),
            )
        };
        let installed = launcher.as_deref().filter(|l| is_executable_file(l));
        if models.llm.provider != "anthropic" {
            // Claude on one workflow only still needs its key. Without the launcher that
            // workflow reports it, and the rest of the run goes ahead.
            let claude = models
                .workflows
                .iter()
                .any(|w| w.overridden && w.provider == "anthropic");
            return match installed {
                Some(launcher) if claude && account_ok => through(launcher),
                _ => direct(),
            };
        }
        let Some(installed) = installed else {
            let looked: Vec<String> = launcher
                .clone()
                .map_or_else(candidates, |l| vec![l])
                .iter()
                .map(|p| p.display().to_string())
                .collect();
            return DraftRunnerCommand::Refused(DraftReply::failure(
                "account",
                format!(
                    "anthropic-account is not installed (looked at {}); Vani's config names the anthropic provider, which needs it",
                    looked.join(", ")
                ),
            ));
        };
        if !account_ok {
            return DraftRunnerCommand::Refused(DraftReply::failure(
                "account",
                "the saved Anthropic account name is not valid; choose one in Settings",
            ));
        }
        through(installed)
    }

    /// The launch for `vani <arguments>` with the minimal environment and, for a
    /// job that calls a model, its keys (`add_keys`), or the reply that refuses
    /// it. It may wait on a Keychain prompt, up to `keychain_timeout`, so call it
    /// off the main thread.
    pub fn prepare(
        &self,
        arguments: &[String],
        with_decision_key: bool,
        uses_model: bool,
    ) -> DraftRunnerPrepared {
        if let Some(refusal) = &self.refusal {
            return DraftRunnerPrepared::Refused(refusal.clone());
        }
        // Autofill with external CLI providers (claude-code, antigravity) passes uses_model: false
        // to skip Vani's own API keys, but still sends prompts to an external model and requires
        // Jarvis PII containment.
        let needs_jarvis_guard = uses_model
            || arguments
                .first()
                .is_some_and(|a| a == JobKind::Autofill.raw_value());
        if needs_jarvis_guard && let Some(broken) = self.broken_jarvis_refusal() {
            return DraftRunnerPrepared::Refused(broken);
        }
        let needs_models =
            uses_model && (self.keys != DraftRunnerKeySource::NoKey || with_decision_key);
        let models = if needs_models {
            self.load_models()
        } else {
            None
        };
        let (program, argv) = match self.command(arguments, uses_model, models.as_ref()) {
            DraftRunnerCommand::Refused(f) => return DraftRunnerPrepared::Refused(f),
            DraftRunnerCommand::Run(program, argv) => (program, argv),
        };
        let mut environment = vani_process::environment(
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            None,
            DemoMode::root(),
        );
        if needs_jarvis_guard && let JarvisLocationState::Configured(jarvis) = &self.jarvis {
            environment.extend(jarvis.environment());
        }
        // A job that calls no model gets no model key, workspace or decision key.
        let mut decision_key = DraftRunnerKeyOutcome::NotRequested;
        if uses_model {
            match self.add_keys(&mut environment, with_decision_key, models.as_ref()) {
                Ok(outcome) => decision_key = outcome,
                Err(failure) => return DraftRunnerPrepared::Refused(*failure),
            }
        }
        self.add_adzuna_key(&mut environment, arguments);
        DraftRunnerPrepared::Launch(DraftRunnerLaunch {
            program,
            arguments: argv,
            environment,
            decision_key,
        })
    }

    /// A Keychain read can block on a macOS "allow access" prompt that nobody
    /// answers; the agent has one job slot, so the wait is capped. A read that
    /// outlives the cap is abandoned (its thread ends when the prompt does).
    pub(crate) fn bounded(
        lookup: KeyLookup,
        seconds: Duration,
    ) -> Result<Option<String>, BankError> {
        let (done, answer) = mpsc::channel();
        std::thread::Builder::new()
            .name("vani-key-read".into())
            // The receiver may be gone: a late answer is dropped with the thread.
            .spawn(move || drop(done.send(lookup())))
            .map_err(|_| {
                BankError::new(
                    format!("the {KEY_STORE} could not be asked: no thread to spare"),
                    None,
                )
            })?;
        match answer.recv_timeout(seconds) {
            Ok(r) => r,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(BankError::new(
                format!(
                    "the {KEY_STORE} prompt was not answered within {} s; allow Vani Apply to read the key, then try again",
                    seconds.as_secs()
                ),
                None,
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(BankError::new(
                format!("the {KEY_STORE} read ended without an answer"),
                None,
            )),
        }
    }

    /// `vani <arguments>` through `prepare`, so the keys, launcher and refusal are the ones every
    /// other job gets. `extra_environment` is added to the launch's, after the keys; `cancellation`
    /// ends the child early (the reply is then the failure code "cancelled"), unless `keep_cancelled_output`
    /// is set and says yes to what the child wrote on its way out: that is handed back as the output, so
    /// a caller that reads the cost of a call the owner stopped after the model was paid sees it.
    /// The predicate decides what a readable stopped reply is for that caller (`single_cancelled_object`
    /// for one JSON object); it must refuse truncated output. A caller that sets it must treat a
    /// stopped reply as a stop. Nothing is read from
    /// the Keychain for a call with `uses_model` false. No key is added here: on the anthropic path
    /// anthropic-account adds it after this environment, in the process it replaces itself with.
    pub(crate) fn invoke(
        &self,
        arguments: &[String],
        options: DraftRunnerInvokeOptions,
    ) -> DraftRunnerInvocation {
        let mut launch =
            match self.prepare(arguments, options.with_decision_key, options.uses_model) {
                DraftRunnerPrepared::Refused(f) => return DraftRunnerInvocation::Failure(f),
                DraftRunnerPrepared::Launch(l) => l,
            };
        let name: Vec<&str> = arguments
            .iter()
            .map(String::as_str)
            .take_while(|a| !a.starts_with('-'))
            .take(2)
            .collect();
        let name = name.join(" ");
        let timeout = options.timeout.unwrap_or(self.timeout);
        launch.environment.extend(options.extra_environment);
        let out = vani_process::run(
            &launch.program,
            &launch.arguments,
            &launch.environment,
            options.input.as_deref(),
            timeout,
            options.max_output_bytes,
            options.cancellation.as_deref(),
            options.on_stdout,
        );
        let failure = if out.cancelled {
            if options.keep_cancelled_output.is_some_and(|keep| keep(&out)) {
                return DraftRunnerInvocation::Output(out);
            }
            DraftReply::failure("cancelled", format!("vani {name} was cancelled"))
        } else if let Some(launch_error) = out.launch_error {
            DraftReply::failure("config", launch_error)
        } else if out.timed_out {
            DraftReply::failure(
                "timeout",
                format!("vani {name} did not finish within {} s", timeout.as_secs()),
            )
        } else {
            return DraftRunnerInvocation::Output(out);
        };
        DraftRunnerInvocation::Failure(failure)
    }

    /// Whether a stopped child's stdout is one complete JSON object that says it was cancelled.
    pub(crate) fn single_cancelled_object(out: &VaniProcessOutcome) -> bool {
        !out.truncated
            && json_object(&out.stdout)
                .is_some_and(|o| o.get("code").and_then(Value::as_str) == Some("cancelled"))
    }

    /// The model keys a job that spends budget is given, and what became of the decision model's; the reply
    /// that refuses the launch when a key it cannot run without was not read.
    fn add_keys(
        &self,
        env: &mut BTreeMap<String, String>,
        with_decision_key: bool,
        models: Option<&ModelChoices>,
    ) -> Result<DraftRunnerKeyOutcome, Box<DraftReply>> {
        let refused = |e: BankError| Box::new(DraftReply::failure("keychain", e.to_string()));
        let blank = |k: &String| k.trim().is_empty();
        let no_key = self.keys == DraftRunnerKeySource::NoKey;
        if no_key {
            let key = Self::bounded(self.key.clone(), self.keychain_timeout).map_err(refused)?;
            if let Some(k) = key.filter(|k| !k.is_empty()) {
                env.insert("ANTHROPIC_API_KEY".into(), k);
            }
        }
        if let Some(workspace) = self.workspace.as_ref().filter(|w| !w.is_empty()) {
            env.insert("ANTHROPIC_WORKSPACE_ID".into(), workspace.clone());
        }
        // An LLM provider backed by a login Keychain item (such as Google AI Studio) needs its
        // key before starting: without it every model call fails, so the launch is refused here
        // with the fix rather than started keyless. `NoKey` (the host's --no-keychain) reads no
        // Keychain item for the llm.
        if !no_key
            && let Some(models) = models
            && let Some(route) = models.llm_key_route()
        {
            env.insert("VANI_NO_KEYCHAIN".into(), "1".into());
            let lookup = if route.service == GEMINI_SERVICE {
                self.ai_studio_key.clone()
            } else {
                stored_key(&route.service)
            };
            let id = &models.llm.provider;
            let label = match models.active_llm_provider() {
                Some(p) => p.label.as_str(),
                None if id.is_empty() => "the configured language model",
                None => id,
            };
            let Some(k) = Self::bounded(lookup, self.keychain_timeout)
                .map_err(refused)?
                .filter(|k| !blank(k))
            else {
                let why = format!(
                    "Vani's config uses {label} (llm.provider {id}), and there is no API key in the {LOGIN_KEY_STORE} ({}). Paste one in Settings.",
                    route.service
                );
                return Err(Box::new(DraftReply::failure("keychain", why)));
            };
            env.insert(route.env_var, k);
        }
        // The decision key is optional for a launch (the model is just off without it), but
        // never silently so: the outcome says which of absent, refused or unanswered it was.
        let mut outcome = DraftRunnerKeyOutcome::NotRequested;
        if with_decision_key {
            // The app is the one reader of this key for a vani it starts: whatever it read
            // (or was refused, or was not answered in time) is the outcome, and vani must not
            // ask the Keychain again behind it (a second prompt, from another binary, after a
            // refusal; cmd/vani/keychain.go honours the variable).
            env.insert("VANI_NO_KEYCHAIN".into(), "1".into());
            let route = models.map_or_else(
                ModelSwitchClient::fallback_decision_key_route,
                ModelChoices::decision_key_route,
            );
            outcome = if env.get(&route.env_var).is_some_and(|held| !held.is_empty()) {
                // A decision provider that shares a key with the llm (e.g. Gemini) reuses it.
                DraftRunnerKeyOutcome::Present
            } else {
                let lookup = self
                    .decision_key
                    .clone()
                    .unwrap_or_else(|| stored_key(&route.service));
                match Self::bounded(lookup, self.keychain_timeout) {
                    Ok(Some(k)) if !blank(&k) => {
                        env.insert(route.env_var, k);
                        DraftRunnerKeyOutcome::Present
                    }
                    Ok(_) => DraftRunnerKeyOutcome::NotFound,
                    Err(e) => DraftRunnerKeyOutcome::Failed(e.to_string()),
                }
            };
        }
        self.add_workflow_keys(env, models);
        Ok(outcome)
    }

    /// The keys of providers only a workflow uses (cover letters on a custom gateway, say). An
    /// absent or refused one never refuses the launch: that workflow alone reports it, and every
    /// other runs. The decision model's and the llm's own keys are `add_keys`' to answer for.
    fn add_workflow_keys(&self, env: &mut BTreeMap<String, String>, models: Option<&ModelChoices>) {
        let Some(models) = models.filter(|_| self.keys != DraftRunnerKeySource::NoKey) else {
            return;
        };
        let decision = models.decision_key_route().env_var;
        let llm = models.llm_key_route().map(|r| r.env_var);
        for route in &models.key_routes {
            if env.contains_key(&route.env_var)
                || route.env_var == decision
                || Some(&route.env_var) == llm.as_ref()
                || !is_allowed_model_key_service(&route.service)
            {
                continue;
            }
            let (lookup, service) = (self.workflow_key.clone(), route.service.clone());
            if let Ok(Some(k)) =
                Self::bounded(Arc::new(move || lookup(&service)), self.keychain_timeout)
                && !k.trim().is_empty()
            {
                env.insert(route.env_var.clone(), k);
            }
        }
    }

    /// A run that reads boards, with an Adzuna board on the watchlist, gets the owner's Adzuna
    /// app id and key: a vani the app starts reads no Keychain (VANI_NO_KEYCHAIN). The item
    /// holds "APP_ID:APP_KEY". Its absence never refuses the launch: the Adzuna board fails that
    /// run with its own message, and every other board is read. `NoKey` reads no item.
    fn add_adzuna_key(&self, env: &mut BTreeMap<String, String>, arguments: &[String]) {
        if self.keys == DraftRunnerKeySource::NoKey
            || !arguments
                .first()
                .is_some_and(|a| Self::BOARD_READERS.contains(&a.as_str()))
            || !has_adzuna_board(self.config_path.as_deref())
        {
            return;
        }
        env.insert("VANI_NO_KEYCHAIN".into(), "1".into());
        let item = Self::bounded(self.adzuna_key.clone(), self.keychain_timeout)
            .ok()
            .flatten();
        if let Some((id, key)) = Self::adzuna_pair(item.as_deref()) {
            env.insert("VANI_ADZUNA_APP_ID".into(), id);
            env.insert("VANI_ADZUNA_APP_KEY".into(), key);
        }
    }

    /// The Adzuna item's "APP_ID:APP_KEY" split at the first colon, both halves trimmed, one
    /// line, printable ASCII and at most 128 bytes; `None` for anything else. Never echoes a value.
    pub(crate) fn adzuna_pair(raw: Option<&str>) -> Option<(String, String)> {
        let (id, key) = raw?.trim().split_once(':')?;
        let (id, key) = (id.trim(), key.trim());
        let ok =
            |s: &str| !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic());
        (ok(id) && ok(key)).then(|| (id.to_owned(), key.to_owned()))
    }

    /// Runs `vani data <subargs>` with no model keys, returning whether it succeeded and a message.
    pub fn run_data_command(&self, subargs: &[String], timeout: Duration) -> (bool, String) {
        let mut arguments = vec!["data".to_owned()];
        arguments.extend_from_slice(subargs);
        let options = DraftRunnerInvokeOptions {
            timeout: Some(timeout),
            uses_model: false,
            ..Default::default()
        };
        let out = match self.invoke(&arguments, options) {
            DraftRunnerInvocation::Failure(f) => {
                return (false, f.error.unwrap_or_else(|| "vani data failed".into()));
            }
            DraftRunnerInvocation::Output(out) => out,
        };
        let error = json_object(&out.stdout)
            .and_then(|o| o.get("error")?.as_str().map(str::to_owned))
            .filter(|e| !e.is_empty());
        if let Some(error) = error {
            return (false, error);
        }
        // A non-zero exit is a failure even when stdout carries no error text (a partial wipe or export).
        if out.status != Some(0) {
            let status = out
                .status
                .map_or_else(|| "unknown".to_owned(), |s| s.to_string());
            return (false, format!("vani data exited with status {status}"));
        }
        if out.truncated {
            return (false, "vani data output was cut short".into());
        }
        (true, String::new())
    }

    /// One `vani contacts` call. The reply may hold a contact value for the
    /// extension to write; this method does not log it. `timeout` `None` is the
    /// operation's own (`contacts::CHOOSE_TIMEOUT` or `contacts::SHORT_TIMEOUT`).
    pub fn contacts(
        &self,
        request: &Map<String, Value>,
        jarvis: &JarvisLocation,
        timeout: Option<Duration>,
    ) -> Map<String, Value> {
        if jarvis.checked().is_none() {
            return not_run_reply("unavailable", "jarvis serve is not configured".into());
        }
        let Ok(input) = serde_json::to_vec(request) else {
            return bad_request_reply();
        };
        let model = request.get("op").and_then(Value::as_str) == Some("choose");
        let mut extra_environment = jarvis.environment();
        extra_environment.insert("VANI_NO_KEYCHAIN".into(), "1".into());
        let options = DraftRunnerInvokeOptions {
            input: Some(input),
            timeout: Some(timeout.unwrap_or(if model { CHOOSE_TIMEOUT } else { SHORT_TIMEOUT })),
            with_decision_key: model,
            uses_model: model,
            extra_environment,
            ..Default::default()
        };
        let unanswered = "jarvis serve did not answer";
        match self.invoke(&["contacts".to_owned()], options) {
            DraftRunnerInvocation::Failure(f) => {
                let code = f.code.as_deref().unwrap_or("unavailable");
                let mut reply = not_run_reply(code, f.error.unwrap_or_else(|| unanswered.into()));
                if model && code == "timeout" {
                    reply.insert("failure_scope".into(), "model".into());
                }
                reply
            }
            DraftRunnerInvocation::Output(out) => json_object(&out.stdout)
                .unwrap_or_else(|| not_run_reply("unavailable", unanswered.into())),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
