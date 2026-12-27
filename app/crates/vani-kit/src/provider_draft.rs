//! Port of `macos/Sources/VaniApplyKit/ProviderDraft.swift`.

use crate::model_switch::{CustomProviderSpec, ModelChoicesLLMProvider};

/// The "Add provider" form: a name and an address are enough; the id, the key's Keychain item
/// and the variable vani reads it from follow from the name unless the person sets them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDraft {
    pub name: String,
    pub base_url: String,
    pub api: ProviderDraftAPI,
    pub needs_key: bool,
    pub input_price: String,
    pub output_price: String,
    /// Typed in Advanced; empty derives them from the name.
    pub custom_id: String,
    pub custom_key_env: String,
    pub custom_keychain_service: String,
    /// The provider being edited keeps its id; `None` adds a new one. Fixed once made.
    editing: Option<String>,
}

/// A provider the form can fill in. The addresses are the ones Manvi's own adapters use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderDraftTemplate {
    Custom,
    Xai,
    Ollama,
    LmStudio,
}

impl ProviderDraftTemplate {
    pub const ALL_CASES: [Self; 4] = [Self::Custom, Self::Xai, Self::Ollama, Self::LmStudio];

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::Xai => "xai",
            Self::Ollama => "ollama",
            Self::LmStudio => "lmStudio",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<Self> {
        Self::ALL_CASES.into_iter().find(|t| t.raw_value() == raw)
    }

    pub fn id(self) -> &'static str {
        self.raw_value()
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Custom => "Other",
            Self::Xai => "xAI",
            Self::Ollama if cfg!(target_os = "macos") => "Ollama (this Mac)",
            Self::Ollama => "Ollama (this computer)",
            Self::LmStudio if cfg!(target_os = "macos") => "LM Studio (this Mac)",
            Self::LmStudio => "LM Studio (this computer)",
        }
    }

    pub(crate) fn base_url(self) -> &'static str {
        match self {
            Self::Custom => "",
            Self::Xai => "https://api.x.ai/v1",
            Self::Ollama => "http://localhost:11434/v1",
            Self::LmStudio => "http://localhost:1234/v1",
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Custom => "",
            Self::Xai => "xAI",
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
        }
    }
}

/// The protocol the provider speaks (vani's `providers.<id>.type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderDraftAPI {
    OpenAI,
    Anthropic,
    Gemini,
    Decisions,
}

impl ProviderDraftAPI {
    pub const ALL_CASES: [Self; 4] = [Self::OpenAI, Self::Anthropic, Self::Gemini, Self::Decisions];

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::OpenAI => "openai_compat",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Decisions => "decisions",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<Self> {
        Self::ALL_CASES.into_iter().find(|a| a.raw_value() == raw)
    }

    pub fn id(self) -> &'static str {
        self.raw_value()
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::OpenAI => "OpenAI-compatible",
            Self::Anthropic => "Anthropic-compatible",
            Self::Gemini => "Gemini-compatible",
            Self::Decisions => "Decisions API",
        }
    }
}

impl Default for ProviderDraft {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderDraft {
    pub fn new() -> Self {
        Self {
            name: String::new(),
            base_url: String::new(),
            api: ProviderDraftAPI::OpenAI,
            needs_key: true,
            input_price: String::new(),
            output_price: String::new(),
            custom_id: String::new(),
            custom_key_env: String::new(),
            custom_keychain_service: String::new(),
            editing: None,
        }
    }

    pub fn from_provider(p: &ModelChoicesLLMProvider) -> Self {
        let _ = p;
        todo!()
    }

    pub fn editing(&self) -> Option<&str> {
        self.editing.as_deref()
    }

    pub fn apply(&mut self, t: ProviderDraftTemplate) {
        self.name = t.name().into();
        self.base_url = t.base_url().into();
        self.api = ProviderDraftAPI::OpenAI;
        self.needs_key = !t.base_url().starts_with("http://localhost");
    }

    /// Lowercase letters, digits and single hyphens, so the Keychain item built on it is valid.
    pub fn slug(s: &str) -> String {
        let _ = s;
        todo!()
    }

    pub fn id(&self) -> String {
        todo!()
    }

    pub fn keychain_service(&self) -> String {
        todo!()
    }

    pub fn key_env(&self) -> String {
        todo!()
    }

    /// The first thing that stops the form from being saved; vani checks the rest.
    pub fn problem(&self, existing: &[String]) -> Option<String> {
        let _ = existing;
        todo!()
    }

    pub fn spec(&self) -> CustomProviderSpec {
        todo!()
    }
}
