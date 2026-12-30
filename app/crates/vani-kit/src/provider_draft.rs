//! Port of `macos/Sources/VaniApplyKit/ProviderDraft.swift`.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;
use url::Url;

use crate::drafting::{KEY_STORE, is_valid_model_service};
use crate::model_price::{dollars_per_million, nano_usd};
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

/// `s` with case and accents taken off, for comparing and for ids (Foundation's `folding`).
pub(crate) fn folded(s: &str) -> String {
    s.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
        .replace('ß', "ss")
        .nfc()
        .collect()
}

/// An http(s) address with a host. `Url` alone would also take "https:host".
fn is_api_address(text: &str) -> bool {
    let http = text.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
    });
    http && Url::parse(text).is_ok_and(|u| u.host_str().is_some_and(|h| !h.is_empty()))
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
        Self {
            name: p.label.clone(),
            base_url: p.base_url.clone(),
            api: ProviderDraftAPI::from_raw_value(&p.r#type).unwrap_or(ProviderDraftAPI::OpenAI),
            needs_key: !p.keychain_service.is_empty() || !p.key_envs.is_empty(),
            input_price: dollars_per_million(p.input_nano_usd),
            output_price: dollars_per_million(p.output_nano_usd),
            custom_id: p.id.clone(),
            custom_key_env: p.key_envs.join(","),
            custom_keychain_service: p.keychain_service.clone(),
            editing: Some(p.id.clone()),
        }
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
        let folded = folded(s);
        let parts: Vec<&str> = folded
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
            .collect();
        let mut slug = parts.join("-");
        slug.truncate(40);
        slug.trim_end_matches('-').to_owned()
    }

    pub fn id(&self) -> String {
        if let Some(id) = &self.editing {
            return id.clone();
        }
        match self.custom_id.trim() {
            "" => Self::slug(&self.name),
            typed => typed.to_owned(),
        }
    }

    pub fn keychain_service(&self) -> String {
        if !self.needs_key {
            return String::new();
        }
        match self.custom_keychain_service.trim() {
            "" => Self::slug(&self.id()) + "-api-key",
            typed => typed.to_owned(),
        }
    }

    pub fn key_env(&self) -> String {
        if !self.needs_key {
            return String::new();
        }
        let typed = self.custom_key_env.trim();
        if !typed.is_empty() {
            return typed.to_owned();
        }
        let derived = Self::slug(&self.id()).replace('-', "_").to_uppercase() + "_API_KEY";
        if derived.starts_with(|c: char| c.is_ascii_digit()) {
            format!("_{derived}")
        } else {
            derived
        }
    }

    /// The first thing that stops the form from being saved; vani checks the rest.
    pub fn problem(&self, existing: &[String]) -> Option<String> {
        if self.name.trim().is_empty() {
            return Some("Give the provider a name.".into());
        }
        let id = self.id();
        if id.is_empty() {
            return Some("The name needs a letter or a digit.".into());
        }
        if self.editing.is_none() && existing.contains(&id) {
            return Some(format!(
                "A provider with the ID \u{201C}{id}\u{201D} already exists."
            ));
        }
        if !is_api_address(self.base_url.trim()) {
            return Some(
                "Enter the provider's API address, such as https://api.example.com/v1.".into(),
            );
        }
        if self.needs_key && !is_valid_model_service(&self.keychain_service()) {
            return Some(format!(
                "The {KEY_STORE} item must be lowercase letters, digits and hyphens ending in -api-key."
            ));
        }
        for (label, text) in [("input", &self.input_price), ("output", &self.output_price)] {
            if !text.trim().is_empty() && nano_usd(text).is_none() {
                return Some(format!(
                    "The {label} price must be US dollars per 1M tokens, such as 4 or 0.25."
                ));
            }
        }
        None
    }

    pub fn spec(&self) -> CustomProviderSpec {
        CustomProviderSpec {
            id: self.id(),
            r#type: self.api.raw_value().into(),
            label: self.name.trim().into(),
            base_url: self.base_url.trim().into(),
            key_env: self.key_env(),
            keychain_service: self.keychain_service(),
            default_model: String::new(),
            input_nano_usd: nano_usd(&self.input_price).unwrap_or(0),
            output_nano_usd: nano_usd(&self.output_price).unwrap_or(0),
            replaces_fields: self.editing.is_some(),
        }
    }
}

#[cfg(test)]
mod tests;
