//! Port of `macos/Sources/VaniApplyKit/ModelSwitch.swift`.

use std::path::PathBuf;
use std::time::Duration;

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::bank_validator::BankError;
use crate::drafting::{
    GEMINI_SERVICE, ModelKeyRoute, OPEN_ROUTER_SERVICE, SUBQ_SERVICE, item_exists, remove_model_key, set_model_key,
};

/// Swift's `decodeIfPresent(...) ?? default`, with `#[serde(default)]` for the absent key: null
/// is the default too, and a value of another type is still an error.
pub(crate) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Non-interactive credential or CLI readiness for one AI subsystem, as reported by
/// `vani config models` and `vani config check --json`. Never carries a secret value.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AIReadiness {
    #[serde(default, deserialize_with = "null_default")]
    pub configured: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub ready: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
    #[serde(default, deserialize_with = "null_default")]
    pub provider: String,
    #[serde(default, deserialize_with = "null_default")]
    pub model: String,
    #[serde(default, deserialize_with = "null_default")]
    pub source: String,
    #[serde(default, deserialize_with = "null_default")]
    pub key_envs: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub keychain_service: String,
    #[serde(default, deserialize_with = "null_default")]
    pub detail: String,
    #[serde(default, deserialize_with = "null_default")]
    pub hint: String,
}

/// Which decision model and which language model Vani uses, and every choice it offers, as
/// `vani config models` replies. Vani owns the provider tables, the prices and the write; the
/// app shows what it replies and saves a choice through it. Keys are never part of a reply.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelChoices {
    pub decision: ModelChoicesDecision,
    pub llm: ModelChoicesLLM,
    pub autofill: Option<AIReadiness>,
    #[serde(default, deserialize_with = "null_default")]
    pub workflows: Vec<ModelChoicesWorkflowStatus>,
    /// Every key the config's workflows need, each once. Empty from an older vani.
    #[serde(rename = "keys", default, deserialize_with = "key_routes")]
    pub key_routes: Vec<ModelKeyRoute>,
}

fn key_routes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<ModelKeyRoute>, D::Error> {
    #[derive(Deserialize)]
    struct WireKeyRoute {
        service: String,
        env: String,
    }
    Ok(Option::<Vec<WireKeyRoute>>::deserialize(deserializer)?
        .unwrap_or_default()
        .into_iter()
        .map(|r| ModelKeyRoute { service: r.service, env_var: r.env })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelChoicesWorkflowStatus {
    pub workflow: String,
    pub label: String,
    #[serde(rename = "class")]
    pub workflow_class: String,
    #[serde(default, deserialize_with = "null_default")]
    pub primary: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub provider: String,
    #[serde(default, deserialize_with = "null_default")]
    pub model: String,
    #[serde(default, deserialize_with = "null_default")]
    pub backend_kind: String,
    #[serde(default, deserialize_with = "null_default")]
    pub source: String,
    #[serde(default, deserialize_with = "null_default")]
    pub overridden: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub key_env: String,
    #[serde(default, deserialize_with = "null_default")]
    pub keychain_service: String,
    #[serde(default, deserialize_with = "null_default")]
    pub choices: Vec<ModelChoicesWorkflowChoice>,
}

impl ModelChoicesWorkflowStatus {
    pub fn id(&self) -> &str {
        &self.workflow
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelChoicesWorkflowChoice {
    pub provider: String,
    pub label: String,
    #[serde(default, deserialize_with = "null_default")]
    pub default_model: String,
    #[serde(default, deserialize_with = "null_default")]
    pub models: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub keychain_service: String,
}

impl ModelChoicesWorkflowChoice {
    pub fn id(&self) -> &str {
        &self.provider
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelChoicesDecision {
    pub provider: String,
    pub model: String,
    pub choices: Vec<ModelChoicesDecisionChoice>,
    pub readiness: Option<AIReadiness>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelChoicesDecisionChoice {
    pub id: String,
    pub label: String,
    pub model: String,
    pub host: String,
    pub keychain_service: String,
    pub key_envs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelChoicesLLM {
    pub provider: String,
    pub model: String,
    pub triage_model: String,
    #[serde(rename = "input_nano_usd_per_token", default, deserialize_with = "null_default")]
    pub input_nano_usd: i64,
    #[serde(rename = "output_nano_usd_per_token", default, deserialize_with = "null_default")]
    pub output_nano_usd: i64,
    pub choices: Vec<ModelChoicesLLMProvider>,
    pub readiness: Option<AIReadiness>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelChoicesLLMProvider {
    pub id: String,
    pub label: String,
    /// Protocol type ("anthropic", "gemini", "openai_compat").
    #[serde(default, deserialize_with = "null_default")]
    pub r#type: String,
    /// Custom or OpenAI-compatible API root URL, when applicable.
    #[serde(default, deserialize_with = "null_default")]
    pub base_url: String,
    /// Empty for Claude, whose key anthropic-account supplies.
    #[serde(default, deserialize_with = "null_default")]
    pub keychain_service: String,
    #[serde(default, deserialize_with = "null_default")]
    pub key_envs: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub default_model: String,
    #[serde(default, deserialize_with = "null_default")]
    pub default_triage_model: String,
    #[serde(rename = "input_nano_usd_per_token", default, deserialize_with = "null_default")]
    pub input_nano_usd: i64,
    #[serde(rename = "output_nano_usd_per_token", default, deserialize_with = "null_default")]
    pub output_nano_usd: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub custom: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub models: Vec<ModelChoicesLLMModel>,
}

impl ModelChoicesLLMProvider {
    /// The provider runs on this Mac, so its calls cost nothing.
    pub fn is_on_this_mac(&self) -> bool {
        todo!()
    }

    /// The default triage model to assign when switching to this provider:
    /// prefers `default_triage_model` when distinct from `draft`, otherwise any
    /// distinct preset model, falling back to `draft`.
    pub fn suggested_triage_model(&self, draft: &str) -> String {
        let _ = draft;
        todo!()
    }

    /// Claude itself: its key is anthropic-account's, never a Keychain item this app edits.
    pub fn uses_anthropic_account(&self) -> bool {
        self.r#type == "anthropic" && !self.custom
    }

    /// OpenRouter publishes its list; every other provider with a key wants it.
    pub(crate) fn list_needs_key(&self) -> bool {
        self.id != "openrouter" && !self.keychain_service.is_empty()
    }
}

/// One model, as a preset, a saved entry or a row of a live list. A zero price or limit,
/// or an empty list, is "not stated".
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModelChoicesLLMModel {
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub label: String,
    #[serde(rename = "input_nano_usd_per_token", default, deserialize_with = "null_default")]
    pub input_nano_usd: i64,
    #[serde(rename = "output_nano_usd_per_token", default, deserialize_with = "null_default")]
    pub output_nano_usd: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub context_window: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub max_output_tokens: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub effort_levels: Vec<String>,
}

impl ModelChoicesLLMModel {
    /// The label, or the id when there is none.
    pub fn name(&self) -> &str {
        if self.label.is_empty() { &self.id } else { &self.label }
    }
}

impl ModelChoices {
    pub fn new(
        decision: ModelChoicesDecision,
        llm: ModelChoicesLLM,
        workflows: Vec<ModelChoicesWorkflowStatus>,
    ) -> Self {
        Self { decision, llm, autofill: None, workflows, key_routes: Vec::new() }
    }

    /// The model keys Settings lets the user paste: each Keychain item once, with what uses it.
    pub fn key_items(&self) -> Vec<ModelKeyItem> {
        todo!()
    }

    /// The configured decision provider entry from `vani config models`, if listed.
    pub fn active_decision_choice(&self) -> Option<&ModelChoicesDecisionChoice> {
        self.decision.choices.iter().find(|c| c.id == self.decision.provider)
    }

    /// The configured LLM provider entry from `vani config models`, if listed.
    pub fn active_llm_provider(&self) -> Option<&ModelChoicesLLMProvider> {
        self.llm.choices.iter().find(|c| c.id == self.llm.provider)
    }

    /// Keychain item and environment variable for the active decision provider, falling back
    /// to OpenRouter when the provider is unknown so `vani` can report its own config error.
    pub fn decision_key_route(&self) -> ModelKeyRoute {
        todo!()
    }

    /// Keychain item and environment variable for the active LLM provider, or `None` when the
    /// provider does not read a login Keychain item directly (e.g. anthropic-account or unset).
    pub fn llm_key_route(&self) -> Option<ModelKeyRoute> {
        todo!()
    }
}

/// One login Keychain item a model key is pasted into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelKeyItem {
    pub service: String,
    /// The choices that read this key ("SubQ Snap", "Google AI Studio", ...).
    pub used_by: Vec<String>,
}

impl ModelKeyItem {
    pub fn id(&self) -> &str {
        &self.service
    }

    /// The name Settings shows for the key.
    pub fn title(&self) -> String {
        match self.service.as_str() {
            OPEN_ROUTER_SERVICE => "OpenRouter API key".into(),
            SUBQ_SERVICE => "SubQ API key".into(),
            GEMINI_SERVICE => "Google AI Studio API key".into(),
            _ => self.used_by.first().map_or_else(|| self.service.clone(), |u| format!("{u} API key")),
        }
    }
}

/// One per-workflow model routing change for `vani config models --set --workflow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowSelection {
    pub workflow: String,
    pub provider: String,
    pub model: String,
    pub clear: bool,
}

impl WorkflowSelection {
    pub fn new(
        workflow: impl Into<String>,
        provider: impl Into<String>,
        model: impl Into<String>,
        clear: bool,
    ) -> Self {
        Self { workflow: workflow.into(), provider: provider.into(), model: model.into(), clear }
    }

    /// The value passed to `--workflow`.
    pub fn flag_value(&self) -> String {
        if self.clear || self.provider.is_empty() {
            return format!("{}=default", self.workflow);
        }
        if self.model.is_empty() {
            return format!("{}={}", self.workflow, self.provider);
        }
        format!("{}={}:{}", self.workflow, self.provider, self.model)
    }
}

/// A model entry kept under a provider (`--save-model`), so it is offered from then on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedModel {
    pub provider: String,
    pub model: ModelChoicesLLMModel,
}

/// The model's own object with `provider` added, keys sorted.
impl Serialize for SavedModel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut m = serializer.serialize_map(Some(8))?;
        m.serialize_entry("context_window", &self.model.context_window)?;
        m.serialize_entry("effort_levels", &self.model.effort_levels)?;
        m.serialize_entry("id", &self.model.id)?;
        m.serialize_entry("input_nano_usd_per_token", &self.model.input_nano_usd)?;
        m.serialize_entry("label", &self.model.label)?;
        m.serialize_entry("max_output_tokens", &self.model.max_output_tokens)?;
        m.serialize_entry("output_nano_usd_per_token", &self.model.output_nano_usd)?;
        m.serialize_entry("provider", &self.provider)?;
        m.end()
    }
}

impl SavedModel {
    pub fn new(provider: impl Into<String>, model: ModelChoicesLLMModel) -> Self {
        Self { provider: provider.into(), model }
    }

    /// The value passed to `--save-model`: one JSON object, keys sorted.
    pub(crate) fn flag_value(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// What the switch saves: an empty field leaves that part of the config as it is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelSelection {
    pub decision_provider: String,
    /// The model id for `decision_provider`, or for the configured provider when that is empty.
    pub decision_model: String,
    pub save_models: Vec<SavedModel>,
    pub llm_provider: String,
    pub model: String,
    pub triage_model: String,
    pub input_nano_usd: Option<i64>,
    pub output_nano_usd: Option<i64>,
    pub workflows: Vec<WorkflowSelection>,
}

impl ModelSelection {
    pub fn is_empty(&self) -> bool {
        self.decision_provider.is_empty()
            && self.decision_model.is_empty()
            && self.llm_provider.is_empty()
            && self.workflows.is_empty()
            && self.save_models.is_empty()
    }

    /// `vani config models --set` arguments for this selection.
    pub fn arguments(&self) -> Vec<String> {
        todo!()
    }
}

/// A custom OpenAI-compatible (or other) provider entry saved via `vani config models --add-provider`.
/// Carries only metadata (env var name or Keychain service name), never a secret value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomProviderSpec {
    pub id: String,
    pub r#type: String,
    pub label: String,
    pub base_url: String,
    pub key_env: String,
    pub keychain_service: String,
    pub default_model: String,
    pub input_nano_usd: i64,
    pub output_nano_usd: i64,
    /// An edit: every field the form holds is sent, so one the person emptied is cleared. The
    /// default model and the saved models, which the form does not hold, are left alone.
    pub replaces_fields: bool,
}

/// The defaults of Swift's initializer; `id` and `base_url` have none there and must be set.
impl Default for CustomProviderSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            r#type: "openai_compat".into(),
            label: String::new(),
            base_url: String::new(),
            key_env: String::new(),
            keychain_service: String::new(),
            default_model: String::new(),
            input_nano_usd: 0,
            output_nano_usd: 0,
            replaces_fields: false,
        }
    }
}

impl CustomProviderSpec {
    /// `vani config models --add-provider` arguments for this provider entry.
    pub fn arguments(&self) -> Vec<String> {
        todo!()
    }
}

#[derive(Debug, Clone)]
pub struct ModelSwitchClient {
    pub vani_binary: PathBuf,
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub(crate) timeout: Duration,
}

impl ModelSwitchClient {
    pub const TIMEOUT: Duration = Duration::from_secs(15);
    /// Every provider with its presets and saved models (at most 200 each), for every workflow.
    pub(crate) const MAX_OUTPUT_BYTES: usize = 1 << 20;

    /// Fallback decision key route used when `vani config models` is unavailable or times out.
    pub fn fallback_decision_key_route() -> ModelKeyRoute {
        ModelKeyRoute { service: OPEN_ROUTER_SERVICE.into(), env_var: "OPENROUTER_API_KEY".into() }
    }

    pub fn new(
        vani_binary: impl Into<PathBuf>,
        config_path: Option<String>,
        state_dir: Option<String>,
        timeout: Duration,
    ) -> Self {
        Self { vani_binary: vani_binary.into(), config_path, state_dir, timeout }
    }

    pub fn load(&self) -> anyhow::Result<ModelChoices> {
        todo!()
    }

    /// Saves the selection. Vani validates the whole config before it writes, so a refused
    /// selection leaves the file as it was.
    pub fn save(&self, selection: &ModelSelection) -> anyhow::Result<ModelChoices> {
        let _ = selection;
        todo!()
    }

    /// Adds or updates a provider entry in `providers.<id>`. Vani validates the config atomically.
    pub fn save_provider(&self, provider: &CustomProviderSpec) -> anyhow::Result<ModelChoices> {
        let _ = provider;
        todo!()
    }

    /// Removes a provider entry from `providers.<id>`.
    pub fn remove_provider(&self, id: &str) -> anyhow::Result<ModelChoices> {
        let _ = id;
        todo!()
    }
}

/// Reads, saves and removes model keys. The live store is the login Keychain; tests use a fake.
pub trait ModelKeyStore: Send + Sync {
    /// `None` when the store cannot say.
    fn exists(&self, service: &str) -> Option<bool>;
    fn save(&self, key: &str, service: &str) -> Result<(), BankError>;
    fn remove(&self, service: &str) -> Result<(), BankError>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct KeychainModelKeyStore;

impl KeychainModelKeyStore {
    pub fn new() -> Self {
        Self
    }
}

impl ModelKeyStore for KeychainModelKeyStore {
    fn exists(&self, service: &str) -> Option<bool> {
        item_exists(service)
    }

    fn save(&self, key: &str, service: &str) -> Result<(), BankError> {
        set_model_key(key, service)
    }

    fn remove(&self, service: &str) -> Result<(), BankError> {
        remove_model_key(service)
    }
}
