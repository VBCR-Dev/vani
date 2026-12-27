//! Port of `macos/Sources/VaniApplyKit/ModelSettingsDraft.swift`.

use std::collections::BTreeMap;

use crate::model_switch::{ModelChoices, ModelChoicesLLMModel, ModelChoicesLLMProvider, ModelSelection};

/// The edits in Settings > Models before they are saved: what the person chose, and the one
/// `ModelSelection` that turns the saved config into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSettingsDraft {
    decision_provider: String,
    llm_provider: String,
    pub draft_model: String,
    pub triage_model: String,
    /// US dollars per million tokens. Empty lets vani use the model's own price.
    pub input_price: String,
    pub output_price: String,
    /// Each decision provider's model id: switching between providers keeps every edit.
    decision_models: BTreeMap<String, String>,
    workflows: BTreeMap<String, ModelSettingsDraftWorkflow>,
    /// Models taken from a live list, by provider and id: saved with their prices and limits.
    picked: BTreeMap<String, BTreeMap<String, ModelChoicesLLMModel>>,
    saved: ModelChoices,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelSettingsDraftWorkflow {
    /// Empty follows the default route.
    pub provider: String,
    pub model: String,
}

impl ModelSettingsDraft {
    pub fn new(choices: &ModelChoices) -> Self {
        let _ = choices;
        todo!()
    }

    /// These edits over a config that changed under them (a provider was added): what was edited
    /// is kept, and what was not shows the new config.
    pub fn rebased(&self, choices: &ModelChoices) -> ModelSettingsDraft {
        let _ = choices;
        todo!()
    }

    // MARK: decision model

    pub fn decision_provider(&self) -> &str {
        &self.decision_provider
    }

    pub fn decision_model(&self) -> &str {
        self.decision_models.get(&self.decision_provider).map_or("", String::as_str)
    }

    pub fn set_decision_model(&mut self, model: impl Into<String>) {
        self.decision_models.insert(self.decision_provider.clone(), model.into());
    }

    pub fn choose_decision_provider(&mut self, id: &str) {
        self.decision_provider = id.into();
    }

    // MARK: language model

    pub fn llm_provider(&self) -> &str {
        &self.llm_provider
    }

    pub fn active_llm(&self) -> Option<&ModelChoicesLLMProvider> {
        self.saved.llm.choices.iter().find(|p| p.id == self.llm_provider)
    }

    /// Switching provider brings that provider's own models, and a triage model that differs
    /// from the draft model when it has one (escalation needs two). Going back to the saved
    /// provider brings back what is saved.
    pub fn choose_llm_provider(&mut self, id: &str) {
        let _ = id;
        todo!()
    }

    /// Remembers a model taken from provider `provider`'s live list.
    pub fn remember(&mut self, model: ModelChoicesLLMModel, provider: &str) {
        self.picked.entry(provider.into()).or_default().insert(model.id.clone(), model);
    }

    /// What is known about a model: the live list's row, else the provider's saved entry.
    pub fn model(&self, id: &str, provider: &str) -> Option<&ModelChoicesLLMModel> {
        let _ = (id, provider);
        todo!()
    }

    /// Why the draft model needs a price, or `None` when one is known or was typed.
    pub fn price_notice(&self) -> Option<String> {
        todo!()
    }

    // MARK: workflows

    pub fn workflow(&self, id: &str) -> ModelSettingsDraftWorkflow {
        self.workflows.get(id).cloned().unwrap_or_default()
    }

    pub fn choose_workflow_provider(&mut self, provider: &str, id: &str) {
        let _ = (provider, id);
        todo!()
    }

    pub fn set_workflow_model(&mut self, model: &str, id: &str) {
        self.workflows.entry(id.into()).or_default().model = model.into();
    }

    // MARK: saving

    /// The first thing that stops these edits from being saved, in words for the person.
    pub fn problem(&self) -> Option<String> {
        todo!()
    }

    /// What differs from the saved config, or `None` when nothing does or `problem` says why not.
    pub fn selection(&self) -> Option<ModelSelection> {
        todo!()
    }
}
