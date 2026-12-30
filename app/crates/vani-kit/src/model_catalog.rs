//! Port of `macos/Sources/VaniApplyKit/ModelCatalog.swift`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::bank_validator::BankError;
use crate::demo_mode::DemoMode;
use crate::drafting::{
    DraftRunner, ServiceKeyLookup, candidates, exec_arguments, generic_password, is_valid_name,
    json_object, locate, refusal,
};
use crate::model_switch::{ModelChoicesLLMModel, ModelChoicesLLMProvider, null_default};
use crate::provider_draft::folded;
use crate::vani_process;

/// What a provider says it serves now, as `vani config models --catalog` replies.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelCatalog {
    pub provider: String,
    pub models: Vec<ModelChoicesLLMModel>,
    /// The list is only part of what the provider serves.
    #[serde(default, deserialize_with = "null_default")]
    pub truncated: bool,
}

impl ModelCatalog {
    pub fn new(
        provider: impl Into<String>,
        models: Vec<ModelChoicesLLMModel>,
        truncated: bool,
    ) -> Self {
        Self {
            provider: provider.into(),
            models,
            truncated,
        }
    }

    /// The models whose id or label holds every word of `query`, in the provider's order.
    pub fn matching(&self, query: &str) -> Vec<ModelChoicesLLMModel> {
        let words: Vec<String> = query.split_whitespace().map(folded).collect();
        self.models
            .iter()
            .filter(|m| {
                let (id, label) = (folded(&m.id), folded(&m.label));
                words.iter().all(|w| id.contains(w) || label.contains(w))
            })
            .cloned()
            .collect()
    }
}

/// Reads a provider's live model list through vani. It calls no model and saves nothing. The
/// provider's key goes from the login Keychain into that one child's environment; Claude's
/// comes from anthropic-account, as it does for every other launch.
#[derive(Clone)]
pub struct ModelCatalogClient {
    pub(crate) vani_binary: PathBuf,
    pub(crate) config_path: Option<String>,
    pub(crate) state_dir: Option<String>,
    pub(crate) account: Option<String>,
    pub(crate) launcher: Option<PathBuf>,
    pub(crate) timeout: Duration,
    pub(crate) key: ServiceKeyLookup,
}

/// The defaulted arguments of `ModelCatalogClient::new`.
#[derive(Clone)]
pub struct ModelCatalogClientOptions {
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub account: Option<String>,
    pub launcher: Option<PathBuf>,
    pub timeout: Duration,
    pub key: ServiceKeyLookup,
}

impl Default for ModelCatalogClientOptions {
    fn default() -> Self {
        Self {
            config_path: None,
            state_dir: None,
            account: None,
            launcher: locate(&candidates()),
            timeout: ModelCatalogClient::TIMEOUT,
            key: Arc::new(|service: &str| generic_password(service)),
        }
    }
}

impl ModelCatalogClient {
    pub const TIMEOUT: Duration = Duration::from_secs(30);
    pub(crate) const MAX_OUTPUT_BYTES: usize = 2 << 20;

    pub fn new(vani_binary: impl Into<PathBuf>, options: ModelCatalogClientOptions) -> Self {
        Self {
            vani_binary: vani_binary.into(),
            config_path: options.config_path,
            state_dir: options.state_dir,
            account: options.account,
            launcher: options.launcher,
            timeout: options.timeout,
            key: options.key,
        }
    }

    pub fn load(&self, provider: &ModelChoicesLLMProvider) -> Result<ModelCatalog, BankError> {
        let refused = |why: String| Err(BankError::new(why, None));
        let arguments: Vec<String> = ["config", "models", "--catalog", &provider.id]
            .map(str::to_owned)
            .into();
        let demo = DemoMode::root();
        let mut environment = vani_process::environment(
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            None,
            demo,
        );
        environment.insert("VANI_NO_KEYCHAIN".into(), "1".into()); // this app is the one Keychain reader for a vani it starts
        let (mut program, mut argv) = (self.vani_binary.as_path(), arguments.clone());
        if demo.is_some() {
            // The shim answers from its own list; no account and no key are looked up.
        } else if provider.uses_anthropic_account() {
            let Some(launcher) = &self.launcher else {
                return refused("Listing Claude models needs anthropic-account, which is not installed. You can still type a model ID.".into());
            };
            let account = self.account.as_deref();
            if account.is_some_and(|a| !a.is_empty() && !is_valid_name(a)) {
                return refused(
                    "The saved Anthropic account name is not valid; choose one in Settings".into(),
                );
            }
            program = launcher;
            argv = exec_arguments(account, &self.vani_binary, &arguments);
        } else if provider.list_needs_key()
            && let Some(variable) = provider.key_envs.first()
        {
            let (read, service) = (self.key.clone(), provider.keychain_service.clone());
            let key = DraftRunner::bounded(Arc::new(move || read(&service)), self.timeout)?;
            let Some(key) = key.filter(|k| !k.trim().is_empty()) else {
                return refused(format!(
                    "Save an API key for {} to list its models. You can still type a model ID.",
                    provider.label
                ));
            };
            environment.insert(variable.clone(), key);
        }
        let out = vani_process::run(
            program,
            &argv,
            &environment,
            None,
            self.timeout,
            Self::MAX_OUTPUT_BYTES,
            None,
            None,
        );
        if let Some(launch_error) = out.launch_error {
            return refused(launch_error);
        }
        if out.timed_out {
            return refused(format!(
                "{} did not send its model list within {} s",
                provider.label,
                self.timeout.as_secs()
            ));
        }
        if out.truncated {
            return Err(vani_process::too_large(Self::MAX_OUTPUT_BYTES));
        }
        if let Some(error) =
            json_object(&out.stdout).and_then(|o| o.get("error")?.as_str().map(str::to_owned))
        {
            return refused(error);
        }
        match serde_json::from_slice(&out.stdout) {
            Ok(catalog) if out.status == Some(0) => Ok(catalog),
            _ => refused(
                refusal(&out.stderr)
                    .unwrap_or_else(|| format!("vani could not list {}'s models", provider.label)),
            ),
        }
    }
}

#[cfg(test)]
mod tests;
