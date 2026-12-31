//! Port of `macos/Sources/VaniApplyKit/ModelSettingsDraft.swift`.

use std::collections::BTreeMap;

use crate::model_price::nano_usd;
use crate::model_switch::{
    ModelChoices, ModelChoicesLLMModel, ModelChoicesLLMProvider, ModelSelection, SavedModel,
    WorkflowSelection,
};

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
        let mut decision_models = BTreeMap::new();
        for c in &choices.decision.choices {
            decision_models
                .entry(c.id.clone())
                .or_insert_with(|| c.model.clone());
        }
        // The configured model, also when it is empty: decide.openrouter_model "" is off.
        decision_models.insert(
            choices.decision.provider.clone(),
            choices.decision.model.clone(),
        );
        let mut workflows = BTreeMap::new();
        for w in &choices.workflows {
            workflows.entry(w.workflow.clone()).or_insert_with(|| {
                if w.overridden {
                    ModelSettingsDraftWorkflow {
                        provider: w.provider.clone(),
                        model: w.model.clone(),
                    }
                } else {
                    ModelSettingsDraftWorkflow::default()
                }
            });
        }
        Self {
            decision_provider: choices.decision.provider.clone(),
            llm_provider: choices.llm.provider.clone(),
            draft_model: choices.llm.model.clone(),
            triage_model: choices.llm.triage_model.clone(),
            input_price: String::new(),
            output_price: String::new(),
            decision_models,
            workflows,
            picked: BTreeMap::new(),
            saved: choices.clone(),
        }
    }

    /// These edits over a config that changed under them (a provider was added): what was edited
    /// is kept, and what was not shows the new config.
    pub fn rebased(&self, choices: &ModelChoices) -> ModelSettingsDraft {
        let mut d = Self::new(choices);
        let before = Self::new(&self.saved);
        if self.decision_provider != before.decision_provider {
            d.decision_provider.clone_from(&self.decision_provider);
        }
        for (id, model) in &self.decision_models {
            if Some(model) != before.decision_models.get(id) {
                d.decision_models.insert(id.clone(), model.clone());
            }
        }
        let llm = |d: &Self| {
            (
                d.llm_provider.clone(),
                d.draft_model.clone(),
                d.triage_model.clone(),
            )
        };
        if llm(self) != llm(&before) {
            (d.llm_provider, d.draft_model, d.triage_model) = llm(self);
        }
        d.input_price.clone_from(&self.input_price);
        d.output_price.clone_from(&self.output_price);
        d.picked.clone_from(&self.picked);
        for (id, route) in &self.workflows {
            if Some(route) != before.workflows.get(id) {
                d.workflows.insert(id.clone(), route.clone());
            }
        }
        d
    }

    // MARK: decision model

    pub fn decision_provider(&self) -> &str {
        &self.decision_provider
    }

    pub fn decision_model(&self) -> &str {
        self.decision_models
            .get(&self.decision_provider)
            .map_or("", String::as_str)
    }

    pub fn set_decision_model(&mut self, model: impl Into<String>) {
        self.decision_models
            .insert(self.decision_provider.clone(), model.into());
    }

    pub fn choose_decision_provider(&mut self, id: &str) {
        self.decision_provider = id.into();
    }

    // MARK: language model

    pub fn llm_provider(&self) -> &str {
        &self.llm_provider
    }

    pub fn active_llm(&self) -> Option<&ModelChoicesLLMProvider> {
        self.saved
            .llm
            .choices
            .iter()
            .find(|p| p.id == self.llm_provider)
    }

    /// Switching provider brings that provider's own models, and a triage model that differs
    /// from the draft model when it has one (escalation needs two). Going back to the saved
    /// provider brings back what is saved.
    pub fn choose_llm_provider(&mut self, id: &str) {
        if id == self.llm_provider {
            return;
        }
        self.llm_provider = id.into();
        self.input_price.clear();
        self.output_price.clear();
        if id == self.saved.llm.provider {
            self.draft_model.clone_from(&self.saved.llm.model);
            self.triage_model.clone_from(&self.saved.llm.triage_model);
            return;
        }
        let Some(p) = self.active_llm() else { return };
        let draft = if p.default_model.is_empty() {
            p.models.first().map_or_else(String::new, |m| m.id.clone())
        } else {
            p.default_model.clone()
        };
        let triage = p.suggested_triage_model(&draft);
        self.draft_model = draft;
        self.triage_model = triage;
    }

    /// Remembers a model taken from provider `provider`'s live list.
    pub fn remember(&mut self, model: ModelChoicesLLMModel, provider: &str) {
        self.picked
            .entry(provider.into())
            .or_default()
            .insert(model.id.clone(), model);
    }

    /// What is known about a model: the live list's row, else the provider's saved entry.
    pub fn model(&self, id: &str, provider: &str) -> Option<&ModelChoicesLLMModel> {
        let id = id.trim();
        self.picked
            .get(provider)
            .and_then(|models| models.get(id))
            .or_else(|| {
                let p = self.saved.llm.choices.iter().find(|p| p.id == provider)?;
                p.models.iter().find(|m| m.id == id)
            })
    }

    /// Why the draft model needs a price, or `None` when one is known or was typed.
    pub fn price_notice(&self) -> Option<String> {
        let p = self.active_llm()?;
        if self.draft_model.trim().is_empty() || self.typed_prices().is_some() {
            return None;
        }
        if self
            .model(&self.draft_model, &p.id)
            .is_some_and(|m| m.input_nano_usd > 0 && m.output_nano_usd > 0)
        {
            return None;
        }
        if p.input_nano_usd > 0 && p.output_nano_usd > 0 {
            return Some(
                "No price is known for this model. It is metered at the provider's default until you set one.".into(),
            );
        }
        p.uses_anthropic_account().then(|| {
            "No price is known for this model. It is metered at Claude's highest list price until you set one, so the daily cap can only stop early.".into()
        })
    }

    /// vani refuses a model it cannot meter: a provider of the person's own needs a price, its
    /// own or the model's, unless it runs on this Mac.
    fn lacks_price(&self, id: &str, provider: &str) -> bool {
        let Some(p) = self.saved.llm.choices.iter().find(|p| p.id == provider) else {
            return false;
        };
        let priced = p.input_nano_usd != 0 && p.output_nano_usd != 0;
        if !p.custom || p.r#type == "anthropic" || p.is_on_this_mac() || priced {
            return false;
        }
        self.model(id, provider)
            .is_none_or(|m| m.input_nano_usd == 0 || m.output_nano_usd == 0)
    }

    /// Both prices as typed, or `None` when either is not a price.
    fn typed_prices(&self) -> Option<(i64, i64)> {
        nano_usd(&self.input_price).zip(nano_usd(&self.output_price))
    }

    // MARK: workflows

    pub fn workflow(&self, id: &str) -> ModelSettingsDraftWorkflow {
        self.workflows.get(id).cloned().unwrap_or_default()
    }

    pub fn choose_workflow_provider(&mut self, provider: &str, id: &str) {
        let model = self
            .saved
            .workflows
            .iter()
            .find(|w| w.workflow == id)
            .and_then(|w| w.choices.iter().find(|c| c.provider == provider))
            .map_or_else(String::new, |c| c.default_model.clone());
        self.workflows.insert(
            id.into(),
            ModelSettingsDraftWorkflow {
                provider: provider.into(),
                model,
            },
        );
    }

    pub fn set_workflow_model(&mut self, model: &str, id: &str) {
        self.workflows.entry(id.into()).or_default().model = model.into();
    }

    // MARK: saving

    fn llm_changed(&self) -> bool {
        self.llm_provider != self.saved.llm.provider
            || self.draft_model.trim() != self.saved.llm.model
            || self.triage_model.trim() != self.saved.llm.triage_model
    }

    fn decision_changed(&self) -> bool {
        self.decision_provider != self.saved.decision.provider
            || self.decision_model().trim() != self.saved.decision.model
    }

    /// The first thing that stops these edits from being saved, in words for the person.
    pub fn problem(&self) -> Option<String> {
        let decision_model = self.decision_model().trim();
        if !self.decision_provider.is_empty()
            && self.decision_changed()
            && decision_model.is_empty()
        {
            return Some("Enter the decision model's ID.".into());
        }
        let (draft, triage) = (self.draft_model.trim(), self.triage_model.trim());
        if !self.llm_provider.is_empty() && draft.is_empty() {
            return Some("Enter the draft model's ID.".into());
        }
        for (name, text) in [("input", &self.input_price), ("output", &self.output_price)] {
            if !text.trim().is_empty() && nano_usd(text).is_none() {
                return Some(format!(
                    "The {name} price must be US dollars per 1M tokens, such as 4 or 0.25."
                ));
            }
        }
        let mut ids = [decision_model, draft, triage]
            .into_iter()
            .chain(self.workflows.values().map(|w| w.model.trim()));
        if ids.any(|id| id.contains(char::is_whitespace)) {
            return Some("A model ID cannot contain spaces.".into());
        }
        // What is already saved is metered as it was saved; only a change needs a price.
        if self.llm_changed()
            && self.typed_prices().is_none()
            && let Some(id) = [draft, triage]
                .into_iter()
                .find(|id| !id.is_empty() && self.lacks_price(id, &self.llm_provider))
        {
            return Some(format!(
                "Enter the price of {id} per 1M tokens, so the daily cap can measure it."
            ));
        }
        for w in &self.saved.workflows {
            let now = self.workflow(&w.workflow);
            let id = now.model.trim();
            let changed = now.provider != w.provider || now.model != w.model;
            if !id.is_empty() && changed && self.lacks_price(id, &now.provider) {
                return Some(format!(
                    "{}: no price is known for {id}. Edit its provider under Your providers and enter one.",
                    w.label
                ));
            }
        }
        None
    }

    /// What differs from the saved config, or `None` when nothing does or `problem` says why not.
    pub fn selection(&self) -> Option<ModelSelection> {
        if self.problem().is_some() {
            return None;
        }
        let mut s = ModelSelection::default();
        if !self.decision_provider.is_empty() && self.decision_changed() {
            if self.decision_provider != self.saved.decision.provider {
                s.decision_provider.clone_from(&self.decision_provider);
            }
            s.decision_model = self.decision_model().trim().into();
        }
        let mut used: Vec<(String, String)> = Vec::new();
        let (input, output) = (nano_usd(&self.input_price), nano_usd(&self.output_price));
        if !self.llm_provider.is_empty()
            && (self.llm_changed() || input.is_some() || output.is_some())
        {
            s.llm_provider.clone_from(&self.llm_provider);
            s.model = self.draft_model.trim().into();
            s.triage_model = self.triage_model.trim().into();
            s.input_nano_usd = input;
            s.output_nano_usd = output;
            used.extend(
                [&s.model, &s.triage_model].map(|m| (self.llm_provider.clone(), m.clone())),
            );
        }
        for w in &self.saved.workflows {
            let now = self.workflow(&w.workflow);
            let model = now.model.trim();
            if now.provider.is_empty() {
                if w.overridden {
                    s.workflows
                        .push(WorkflowSelection::new(&w.workflow, "", "", true));
                }
            } else if !w.overridden || now.provider != w.provider || model != w.model {
                s.workflows.push(WorkflowSelection::new(
                    &w.workflow,
                    &now.provider,
                    model,
                    false,
                ));
                used.push((now.provider.clone(), model.to_owned()));
            }
        }
        for (provider, id) in used {
            if let Some(m) = self
                .picked
                .get(&provider)
                .and_then(|models| models.get(&id))
            {
                let entry = SavedModel::new(provider, m.clone());
                if !s.save_models.contains(&entry) {
                    s.save_models.push(entry);
                }
            }
        }
        (!s.is_empty()).then_some(s)
    }
}

#[cfg(test)]
pub(crate) mod tests;
