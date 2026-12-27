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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::agent::JobKind;
use crate::bank_validator::BankError;
use crate::contacts::{JarvisLocation, JarvisLocationState};
use crate::demo_mode::DemoMode;
use crate::model_switch::{ModelChoices, null_default};
use crate::vani_process::{CancelFlag, VaniProcessOutcome};

// MARK: the request and the reply

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "DraftRequestWire")]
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DraftRequestJob {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// `job` and `max_words` may be absent; vani applies its own defaults.
#[derive(Deserialize)]
struct DraftRequestWire {
    question: String,
    #[serde(default, deserialize_with = "null_default")]
    job: DraftRequestJob,
    max_words: Option<i64>,
    attempt: Option<i64>,
}

impl TryFrom<DraftRequestWire> for DraftRequest {
    type Error = &'static str;

    fn try_from(w: DraftRequestWire) -> Result<Self, Self::Error> {
        if w.attempt.is_some_and(|a| !(0..=8).contains(&a)) {
            return Err("attempt is out of range");
        }
        Ok(Self { question: w.question, job: w.job, max_words: w.max_words, attempt: w.attempt })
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
        Self { question: question.into(), job, max_words, attempt }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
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

impl DraftReply {
    /// What to tell the person about a draft vani refused for something its records do not back, naming
    /// what that was; the general wording when `kind` is missing or one this app does not know. `None` for any
    /// other reply.
    pub fn ungrounded_text(&self) -> Option<String> {
        todo!()
    }

    pub(crate) fn failure(code: impl Into<String>, message: impl Into<String>) -> DraftReply {
        DraftReply { error: Some(message.into()), code: Some(code.into()), ..Default::default() }
    }

    pub fn as_json_object(&self) -> Map<String, Value> {
        todo!()
    }
}

// MARK: AnthropicAccount
//
// Manvi's `anthropic-account` launcher: where it is installed, which accounts
// it lists, and the argv that starts a command through it. It reads no secret
// here; only its `exec` does, inside the child it becomes.

/// Where the launcher is installed (`go install` / Homebrew), checked in order.
pub fn candidates() -> Vec<PathBuf> {
    todo!()
}

/// The first executable candidate, or `None` when the launcher is not installed.
pub fn locate(candidates: &[PathBuf]) -> Option<PathBuf> {
    let _ = candidates;
    todo!()
}

/// The launcher's own account-name rule (anthropic-account's accountName),
/// plus no leading "-" so a saved name never reads as a flag, checked here
/// so a bad saved name never reaches its argv.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `anthropic-account exec [--account NAME] -- CMD ARGS…`. An empty account
/// leaves the pick to the launcher (its registry's first line by default).
pub fn exec_arguments(account: Option<&str>, command: &Path, arguments: &[String]) -> Vec<String> {
    let _ = (account, command, arguments);
    todo!()
}

/// The launcher's refusal, from its stderr: only lines it wrote itself
/// ("anthropic-account: …"), which name accounts and files but never a key.
/// `None` when it wrote none, so the failure is the child's.
pub(crate) fn refusal(stderr: &[u8]) -> Option<String> {
    let _ = stderr;
    todo!()
}

/// The default of `list`'s `timeout`.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// The account names `anthropic-account list --json` reports, in registry
/// order (the first is the default). Returns the launcher's own refusal, such
/// as no ~/.anthropic-accounts yet.
pub fn list(launcher: &Path, timeout: Duration) -> Result<Vec<String>, BankError> {
    let _ = (launcher, timeout);
    todo!()
}

// MARK: VaniConfig
//
// Minimal watchlist inspection for Adzuna board detection. Provider and key routing
// come from `vani config models` (`ModelSwitchClient::load`), never duplicated here.

pub(crate) const MAX_BYTES: usize = 1 << 20;

/// `autofill.provider`: "claude-code" (also for an absent or empty key or an unreadable
/// config, as vani reads it), "antigravity" or "manvi". Read here, not from
/// `vani config models`, because it decides whether a form review needs model keys at all.
pub fn autofill_provider(config_path: Option<&str>) -> String {
    let _ = config_path;
    todo!()
}

/// Whether the config's watchlist has an Adzuna board (`ats` "ad"), whose adapter needs the
/// owner's Adzuna app id and key (cmd/vani adzunaCredentials reads the same variables).
/// False when the file is missing, unreadable, oversized or not the shape vani writes.
pub fn has_adzuna_board(config_path: Option<&str>) -> bool {
    let _ = config_path;
    todo!()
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
        Self { service: GEMINI_SERVICE.into(), env_var: "GEMINI_API_KEY".into() }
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

/// Whether `service` is a valid provider-keyed Keychain service name matching
/// `^[a-z0-9-]+-api-key$` up to 64 bytes, rejecting empty segments, leading or
/// trailing hyphens in the provider slug, uppercase letters, whitespace, non-ASCII,
/// and path separators.
pub fn is_valid_model_service(service: &str) -> bool {
    let _ = (service, MODEL_SERVICE_SUFFIX);
    todo!()
}

/// A pasted key as it will be stored: trimmed, one line, printable ASCII, bounded. The
/// error never repeats the value.
pub fn validated_model_key(raw: &str) -> Result<String, BankError> {
    let _ = raw;
    todo!()
}

/// Reports whether `service` is a built-in model-key service or a valid custom provider
/// Keychain service name (`<lowercase-slug>-api-key`, never `anthropic-api-key`).
pub fn is_allowed_model_key_service(service: &str) -> bool {
    let _ = service;
    todo!()
}

/// How the key store answered when it did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeychainFailure {
    /// There is no such item.
    NotFound,
    /// Refused or unreachable; the store's own status, never a value.
    Status(String),
}

/// Saves a model key for (service, current user), replacing any earlier one. Only valid
/// `{provider}-api-key` services may be written. The value goes to the Keychain only: never
/// to a file, an argument or a log.
pub fn set_model_key(raw: &str, service: &str) -> Result<(), BankError> {
    let _ = (raw, service);
    todo!()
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
    let _ = (raw, service, account, update, add);
    todo!()
}

/// Removes the model key for (service, current user); removing an absent one is not an error.
pub fn remove_model_key(service: &str) -> Result<(), BankError> {
    let _ = service;
    todo!()
}

/// `remove_model_key` with the store's delete injected, given the service and the account.
pub(crate) fn remove_model_key_with(
    service: &str,
    account: &str,
    delete: impl FnOnce(&str, &str) -> Result<(), KeychainFailure>,
) -> Result<(), BankError> {
    let _ = (service, account, delete);
    todo!()
}

/// Attributes-only metadata for a Keychain item, read without its data so polling
/// never triggers a macOS Keychain access prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainItemMetadata {
    Missing,
    Present { modification_date: Option<OffsetDateTime> },
}

/// Attributes-only metadata for (service, current user), without reading its secret value.
/// `None` when the Keychain cannot answer.
pub fn item_metadata(service: &str) -> Option<KeychainItemMetadata> {
    let _ = service;
    todo!()
}

/// Whether an item for (service, current user) exists, without reading its value: an
/// attributes-only query is never an access prompt. `None` when the Keychain cannot say.
pub fn item_exists(service: &str) -> Option<bool> {
    item_metadata(service).map(|m| matches!(m, KeychainItemMetadata::Present { .. }))
}

/// The generic password for (service, current user), or `None` when there is none.
pub fn generic_password(service: &str) -> Result<Option<String>, BankError> {
    let _ = service;
    todo!()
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
    pub(crate) on_stdout: Option<Arc<dyn Fn(&[u8]) + Send + Sync>>,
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
            keys: if DemoMode::root().is_none() { options.keys } else { DraftRunnerKeySource::NoKey },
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
        let _ = raw;
        todo!()
    }

    /// Run one draft. Never fails: every failure is a reply with a code.
    pub fn run(&self, request: &DraftRequest) -> DraftReply {
        let _ = request;
        todo!()
    }

    /// Run `vani <kind>` on a JSON request for the agent and return the reply
    /// as JSON bytes: vani's own object when it wrote one (it always has
    /// "error" on failure), else a {"error","code"} object. Never fails.
    pub fn run_job(&self, kind: JobKind, input: &[u8]) -> Vec<u8> {
        let _ = (kind, input);
        todo!()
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
        let _ = (arguments, uses_model, models);
        todo!()
    }

    /// The launch for `vani <arguments>` with the minimal environment and, for a
    /// job that calls a model, its keys (`add_keys`), or the reply that refuses
    /// it. It may wait on a Keychain prompt, up to `keychain_timeout`, so call it
    /// off the main thread.
    pub fn prepare(&self, arguments: &[String], with_decision_key: bool, uses_model: bool) -> DraftRunnerPrepared {
        let _ = (arguments, with_decision_key, uses_model);
        todo!()
    }

    /// A Keychain read can block on a macOS "allow access" prompt that nobody
    /// answers; the agent has one job slot, so the wait is capped. A read that
    /// outlives the cap is abandoned (its thread ends when the prompt does).
    pub(crate) fn bounded(lookup: KeyLookup, seconds: Duration) -> Result<Option<String>, BankError> {
        let _ = (lookup, seconds);
        todo!()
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
    pub(crate) fn invoke(&self, arguments: &[String], options: DraftRunnerInvokeOptions) -> DraftRunnerInvocation {
        let _ = (arguments, options);
        todo!()
    }

    /// Whether a stopped child's stdout is one complete JSON object that says it was cancelled.
    pub(crate) fn single_cancelled_object(out: &VaniProcessOutcome) -> bool {
        let _ = out;
        todo!()
    }

    /// The Adzuna item's "APP_ID:APP_KEY" split at the first colon, both halves trimmed, one
    /// line, printable ASCII and at most 128 bytes; `None` for anything else. Never echoes a value.
    pub(crate) fn adzuna_pair(raw: Option<&str>) -> Option<(String, String)> {
        let _ = raw;
        todo!()
    }

    /// Runs `vani data <subargs>` with no model keys, returning whether it succeeded and a message.
    pub fn run_data_command(&self, subargs: &[String], timeout: Duration) -> (bool, String) {
        let _ = (subargs, timeout);
        todo!()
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
        let _ = (request, jarvis, timeout);
        todo!()
    }
}
