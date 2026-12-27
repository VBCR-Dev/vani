//! Port of `macos/Sources/VaniApplyKit/ModelCatalog.swift`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::bank_validator::BankError;
use crate::drafting::{ServiceKeyLookup, candidates, generic_password, locate};
use crate::model_switch::{ModelChoicesLLMModel, ModelChoicesLLMProvider, null_default};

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
    pub fn new(provider: impl Into<String>, models: Vec<ModelChoicesLLMModel>, truncated: bool) -> Self {
        Self { provider: provider.into(), models, truncated }
    }

    /// The models whose id or label holds every word of `query`, in the provider's order.
    pub fn matching(&self, query: &str) -> Vec<ModelChoicesLLMModel> {
        let _ = query;
        todo!()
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
        let _ = provider;
        todo!()
    }
}
