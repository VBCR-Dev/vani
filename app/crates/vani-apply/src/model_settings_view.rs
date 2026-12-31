//! Settings' model set-up: the decision model that triages postings, the language model that drafts, any provider
//! for either, a route per workflow, and the keys they need. Vani owns the provider registry and writes the config
//! (`vani config models`); the edits and what they save are `ModelSettingsDraft`'s. A key goes to the system's key
//! store only and never through vani's arguments, a file or a log.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Window, div, px,
};
use vani_kit::drafting::{KEY_STORE, LOGIN_KEY_STORE, validated_model_key};
use vani_kit::model_catalog::ModelCatalogClient;
use vani_kit::model_price;
use vani_kit::model_settings_draft::ModelSettingsDraft;
use vani_kit::model_switch::{
    ModelChoices, ModelChoicesLLMModel, ModelChoicesLLMProvider, ModelChoicesWorkflowStatus,
    ModelKeyItem, ModelKeyStore, ModelSwitchClient,
};
use vani_kit::provider_draft::ProviderDraft;
use vani_kit::user_facing_error::UserFacingError;

use crate::AppModels;
use crate::accessibility_controls::{Disclosure, InlineLoadingStatus};
use crate::app_model::AppModel;
use crate::feedback_coordinator::InlineErrorBanner;
use crate::model_catalog_sheet::ModelCatalogSheet;
use crate::model_id_field::ModelIDField;
use crate::model_work::{Action, Completion, blocking, mapped, run};
use crate::provider_editor_sheet::ProviderEditorSheet;
use crate::responsive_layout::{open_sheet, wrap_layout};
use crate::settings_view::form::{
    FormSection, Picker, THIS_COMPUTER, caption, icon_line, in_words, labeled_row, set_text,
    text_input,
};

/// The field a model picked from a live list goes to.
#[derive(Clone)]
enum ModelSlot {
    Draft,
    Triage,
    Workflow(String),
}

/// The changes a failed call is tried again with.
#[derive(Clone)]
enum Call {
    Load,
    Save,
    RemoveProvider(String),
}

struct Fields {
    decision_model: Entity<InputState>,
    draft_model: Entity<InputState>,
    triage_model: Entity<InputState>,
    input_price: Entity<InputState>,
    output_price: Entity<InputState>,
    /// The model of each workflow that has a route of its own.
    workflows: HashMap<String, Entity<InputState>>,
    /// Where a key is pasted, by its place in the store.
    keys: HashMap<String, Entity<InputState>>,
}

type CatalogClient = Rc<dyn Fn(&App) -> ModelCatalogClient>;

pub struct ModelSettingsSection {
    app: Entity<AppModel>,
    keys: Arc<dyn ModelKeyStore>,
    catalog: CatalogClient,
    /// The config the choices were read from.
    config_path: Option<String>,
    choices: Option<ModelChoices>,
    edits: Option<ModelSettingsDraft>,
    fields: Fields,
    /// The program changed the edits, so the fields follow at the next draw.
    needs_sync: bool,
    shows_all_workflows: bool,
    is_busy: bool,
    shows_saved: bool,
    problem: Option<UserFacingError>,
    retry: Call,
    /// Whether each key is saved; one that is missing here, the store could not say.
    stored: HashMap<String, bool>,
    key_problem: Option<UserFacingError>,
    /// The `vani` call, and the look at the key store, whose answers count.
    generation: u64,
    key_generation: u64,
}

impl ModelSettingsSection {
    pub fn new(keys: Arc<dyn ModelKeyStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = cx.global::<AppModels>().app.clone();
        let live = app.clone();
        let catalog = Rc::new(move |cx: &App| {
            let app = live.read(cx);
            app.draft_settings().model_catalog_client(app.vani_binary())
        });
        Self::with_catalog(keys, catalog, window, cx)
    }

    pub(crate) fn with_catalog(
        keys: Arc<dyn ModelKeyStore>,
        catalog: CatalogClient,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let app = cx.global::<AppModels>().app.clone();
        let mut field = |prompt: &'static str, set: fn(&mut ModelSettingsDraft, String)| {
            text_input("", prompt, window, cx, move |this: &mut Self, text, cx| {
                this.edit(|edits| set(edits, text), cx)
            })
        };
        let fields = Fields {
            decision_model: field("", |e, v| e.set_decision_model(v)),
            draft_model: field("", |e, v| e.draft_model = v),
            triage_model: field("", |e, v| e.triage_model = v),
            input_price: field("US$", |e, v| e.input_price = v),
            output_price: field("US$", |e, v| e.output_price = v),
            workflows: HashMap::new(),
            keys: HashMap::new(),
        };
        // Another config has other models.
        cx.observe(&app, |this, _, cx| {
            if this.client(cx).config_path != this.config_path {
                this.call(Call::Load, cx);
            }
        })
        .detach();
        let mut this = Self {
            app,
            keys,
            catalog,
            config_path: None,
            choices: None,
            edits: None,
            fields,
            needs_sync: false,
            shows_all_workflows: false,
            is_busy: false,
            shows_saved: false,
            problem: None,
            retry: Call::Load,
            stored: HashMap::new(),
            key_problem: None,
            generation: 0,
            key_generation: 0,
        };
        this.call(Call::Load, cx);
        this
    }

    fn client(&self, cx: &App) -> ModelSwitchClient {
        let app = self.app.read(cx);
        app.draft_settings().model_switch_client(app.vani_binary())
    }

    // MARK: actions

    fn edit(&mut self, change: impl FnOnce(&mut ModelSettingsDraft), cx: &mut Context<Self>) {
        let Some(edits) = &mut self.edits else { return };
        change(edits);
        if edits.selection().is_some() {
            self.shows_saved = false;
        }
        self.needs_sync = true;
        cx.notify();
    }

    fn call(&mut self, call: Call, cx: &mut Context<Self>) {
        let client = self.client(cx);
        let selection = self.edits.as_ref().and_then(ModelSettingsDraft::selection);
        if matches!(call, Call::Save) && selection.is_none() {
            return;
        }
        self.config_path = client.config_path.clone();
        self.is_busy = true;
        self.generation += 1;
        let generation = self.generation;
        let running = call.clone();
        let work = blocking(cx, move || match (running, selection) {
            (Call::Save, Some(selection)) => client.save(&selection),
            (Call::RemoveProvider(id), _) => client.remove_provider(&id),
            _ => client.load(),
        });
        // Dropped: the section shows the answer when it comes.
        drop(run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.is_busy = false;
                match result {
                    Ok(choices) => {
                        this.show(choices, cx);
                        this.shows_saved = matches!(call, Call::Save);
                    }
                    Err(e) => {
                        this.problem = Some(mapped(&e));
                        this.retry = call;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn show(&mut self, choices: ModelChoices, cx: &mut Context<Self>) {
        self.edits = Some(ModelSettingsDraft::new(&choices));
        self.choices = Some(choices);
        self.needs_sync = true;
        self.problem = None;
        self.refresh_keys(cx);
    }

    /// Asks the key store which keys it has. It may block on the owner, so not on this thread.
    fn refresh_keys(&mut self, cx: &mut Context<Self>) {
        self.key_generation += 1;
        let generation = self.key_generation;
        let services: Vec<String> = self
            .choices
            .iter()
            .flat_map(ModelChoices::key_items)
            .map(|item| item.service)
            .collect();
        let keys = Arc::clone(&self.keys);
        let looking = blocking(cx, move || {
            services
                .into_iter()
                .filter_map(|s| keys.exists(&s).map(|is_saved| (s, is_saved)))
                .collect()
        });
        drop(run(cx, async move |this, cx| {
            let stored = looking.await;
            let _ = this.update(cx, |this, cx| {
                if this.key_generation == generation {
                    this.stored = stored;
                    cx.notify();
                }
            });
        }));
    }

    /// Runs a change of the key store, then looks again at what it has.
    fn change_key(
        &mut self,
        service: String,
        change: impl FnOnce(&dyn ModelKeyStore, &str) -> Result<(), UserFacingError> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Completion<bool> {
        let keys = Arc::clone(&self.keys);
        let work = blocking(cx, move || change(keys.as_ref(), &service));
        run(cx, async move |this, cx| {
            let result = work.await;
            let is_done = result.is_ok();
            let _ = this.update(cx, |this, cx| {
                this.key_problem = result.err();
                this.refresh_keys(cx);
                cx.notify();
            });
            is_done
        })
    }

    fn save_key(&mut self, service: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.fields.keys.get(service).cloned() else {
            return;
        };
        let pasted = field.read(cx).value().to_string();
        if pasted.trim().is_empty() {
            return;
        }
        let saving = self.change_key(
            service.to_owned(),
            move |keys, service| keys.save(&pasted, service).map_err(|e| in_words(&e)),
            cx,
        );
        cx.spawn_in(window, async move |_, cx| {
            if saving.await {
                // No copy of a saved key stays in the field.
                let _ = cx.update(|window, cx| {
                    field.update(cx, |field, cx| field.set_value("", window, cx))
                });
            }
        })
        .detach();
    }

    fn confirm_remove_key(&mut self, item: &ModelKeyItem, cx: &mut Context<Self>) {
        let used_by = item.used_by.join(", ");
        let message = if used_by.is_empty() {
            format!(
                "This deletes the saved key from your {LOGIN_KEY_STORE} until you paste a key again."
            )
        } else {
            format!(
                "This deletes the saved key from your {LOGIN_KEY_STORE}. {used_by} will stop working until you paste \
                 a key again."
            )
        };
        let (view, service) = (cx.entity(), item.service.clone());
        let action: Action = Rc::new(move |cx| {
            let removing = view.update(cx, |this, cx| {
                let remove = |keys: &dyn ModelKeyStore, service: &str| {
                    keys.remove(service).map_err(|e| in_words(&e))
                };
                this.change_key(service.clone(), remove, cx)
            });
            crate::model_work::run_app(cx, async move |_| {
                removing.await;
            })
        });
        self.confirm(
            format!("Remove {}?", item.title()),
            message,
            "Remove Key",
            action,
            cx,
        );
    }

    fn confirm_remove_provider(&mut self, id: String, label: &str, cx: &mut Context<Self>) {
        let message = format!(
            "This removes the provider and its saved models from the Vani config. Its key stays in the {KEY_STORE} \
             until you remove it."
        );
        let view = cx.entity();
        let action: Action = Rc::new(move |cx| {
            view.update(cx, |this, cx| {
                this.call(Call::RemoveProvider(id.clone()), cx)
            });
            Completion::ready(())
        });
        self.confirm(
            format!("Remove {label}?"),
            message,
            "Remove Provider",
            action,
            cx,
        );
    }

    fn confirm(
        &self,
        title: String,
        message: String,
        label: &str,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        let feedback = cx.global::<AppModels>().feedback.clone();
        feedback.update(cx, |f, cx| f.confirm(title, message, label, action, cx));
    }

    /// The provider first, then its key, so a refused provider leaves no stray key behind. Unsaved edits elsewhere
    /// in the section are kept.
    fn save_provider(
        &mut self,
        draft: &ProviderDraft,
        key: String,
        cx: &mut Context<Self>,
    ) -> Completion<Option<UserFacingError>> {
        let has_key = draft.needs_key && !key.trim().is_empty();
        // Before anything is saved: a key refused afterwards would leave the provider added and the sheet unable to
        // add it again.
        if has_key && let Err(e) = validated_model_key(&key) {
            return Completion::ready(Some(in_words(&e)));
        }
        let (client, spec, service) = (self.client(cx), draft.spec(), draft.keychain_service());
        self.is_busy = true;
        // The reply of a call that is still running is from before this one.
        self.generation += 1;
        let generation = self.generation;
        cx.notify();
        let work = blocking(cx, move || client.save_provider(&spec));
        run(cx, async move |this, cx| {
            let result = work.await;
            let problem = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.is_busy = false;
                }
                cx.notify();
                let choices = result.map_err(|e| mapped(&e))?;
                let pending = this.edits.take();
                let rebased = pending.map(|edits| edits.rebased(&choices));
                this.show(choices, cx);
                this.edits = rebased.or(this.edits.take());
                let save = move |keys: &dyn ModelKeyStore, service: &str| {
                    keys.save(&key, service).map_err(|e| in_words(&e))
                };
                Ok(has_key.then(|| this.save_new_key(service, save, cx)))
            });
            match problem {
                Ok(Err(problem)) => Some(problem),
                Ok(Ok(Some(saving))) => saving.await,
                // Saved, with no key to keep; or the section is gone, which the provider was saved from.
                Ok(Ok(None)) | Err(_) => None,
            }
        })
    }

    /// Saves the key of a provider that was just added; what goes wrong is the sheet's to show.
    fn save_new_key(
        &mut self,
        service: String,
        save: impl FnOnce(&dyn ModelKeyStore, &str) -> Result<(), UserFacingError> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Completion<Option<UserFacingError>> {
        let keys = Arc::clone(&self.keys);
        let work = blocking(cx, move || save(keys.as_ref(), &service));
        run(cx, async move |this, cx| {
            let problem = work.await.err();
            let _ = this.update(cx, |this, cx| this.refresh_keys(cx));
            problem
        })
    }

    fn use_model(
        &mut self,
        model: ModelChoicesLLMModel,
        provider: &str,
        slot: &ModelSlot,
        cx: &mut Context<Self>,
    ) {
        self.edit(
            |edits| {
                let id = model.id.clone();
                edits.remember(model, provider);
                match slot {
                    ModelSlot::Draft => edits.draft_model = id,
                    ModelSlot::Triage => edits.triage_model = id,
                    ModelSlot::Workflow(workflow) => edits.set_workflow_model(&id, workflow),
                }
            },
            cx,
        );
    }

    // MARK: sheets

    fn open_catalog(
        &mut self,
        provider: ModelChoicesLLMProvider,
        slot: ModelSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (client, view, id) = ((self.catalog)(cx), cx.entity(), provider.id.clone());
        let choose = move |model, cx: &mut App| {
            view.update(cx, |this, cx| this.use_model(model, &id, &slot, cx))
        };
        let sheet = cx.new(|cx| ModelCatalogSheet::new(provider, client, choose, window, cx));
        open_sheet(&sheet, window, cx);
    }

    fn open_provider(&mut self, draft: ProviderDraft, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choices) = &self.choices else { return };
        let existing = choices
            .llm
            .choices
            .iter()
            .map(|p| p.id.clone())
            .chain(choices.decision.choices.iter().map(|p| p.id.clone()))
            .collect();
        let view = cx.entity();
        let save = move |draft: ProviderDraft, key, cx: &mut App| {
            view.update(cx, |this, cx| this.save_provider(&draft, key, cx))
        };
        let sheet = cx.new(|cx| ProviderEditorSheet::new(draft, existing, save, window, cx));
        open_sheet(&sheet, window, cx);
    }

    // MARK: fields

    /// Puts the edits in the fields, and makes the fields the choices ask for.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(choices), Some(edits)) = (&self.choices, &self.edits) else {
            return;
        };
        for (field, value) in [
            (&self.fields.decision_model, edits.decision_model()),
            (&self.fields.draft_model, &edits.draft_model),
            (&self.fields.triage_model, &edits.triage_model),
            (&self.fields.input_price, &edits.input_price),
            (&self.fields.output_price, &edits.output_price),
        ] {
            set_text(field, value, window, cx);
        }
        if let Some(provider) = edits.active_llm() {
            let known = edits.model(&edits.draft_model, &provider.id);
            for (field, model, default) in [
                (
                    &self.fields.input_price,
                    known.map(|m| m.input_nano_usd),
                    provider.input_nano_usd,
                ),
                (
                    &self.fields.output_price,
                    known.map(|m| m.output_nano_usd),
                    provider.output_nano_usd,
                ),
            ] {
                // The draft model's known price, else the provider's default.
                let price = model.filter(|p| *p > 0).unwrap_or(default);
                let prompt = if price > 0 {
                    format!("${}", model_price::dollars_per_million(price))
                } else {
                    "US$".to_owned()
                };
                field.update(cx, |field, cx| field.set_placeholder(prompt, window, cx));
            }
        }
        for workflow in &choices.workflows {
            let id = workflow.workflow.clone();
            let route = edits.workflow(&id);
            match self.fields.workflows.get(&id) {
                Some(field) => set_text(field, &route.model, window, cx),
                None => {
                    let set = id.clone();
                    let field = text_input(
                        &route.model,
                        "",
                        window,
                        cx,
                        move |this: &mut Self, text, cx| {
                            this.edit(|edits| edits.set_workflow_model(&text, &set), cx);
                        },
                    );
                    self.fields.workflows.insert(id, field);
                }
            }
        }
        for item in choices.key_items() {
            self.fields.keys.entry(item.service).or_insert_with(|| {
                let field = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("Paste key")
                        .masked(true)
                });
                // The Save button follows what is pasted.
                cx.observe(&field, |_, _, cx| cx.notify()).detach();
                field
            });
        }
    }

    /// A picker whose choice changes the edits.
    fn picker(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        selected: &str,
        options: Vec<(SharedString, SharedString)>,
        choose: impl Fn(&mut ModelSettingsDraft, &str) + 'static,
        cx: &Context<Self>,
    ) -> Picker {
        let view = cx.entity().downgrade();
        Picker::new(
            id.into(),
            label,
            selected.to_owned(),
            options,
            move |picked, _, cx| {
                // The pane may be gone.
                let _ = view.update(cx, |this, cx| this.edit(|edits| choose(edits, picked), cx));
            },
        )
    }

    /// A model field with the provider's known models and its live list.
    fn model_field(
        &self,
        id: String,
        title: String,
        state: &Entity<InputState>,
        provider: &ModelChoicesLLMProvider,
        slot: ModelSlot,
        cx: &Context<Self>,
    ) -> ModelIDField {
        self.known_field(id, title, state, provider.models.clone(), slot.clone(), cx)
            .browse({
                let (view, provider) = (cx.entity().downgrade(), provider.clone());
                move |window, cx| {
                    let (provider, slot) = (provider.clone(), slot.clone());
                    let _ =
                        view.update(cx, |this, cx| this.open_catalog(provider, slot, window, cx));
                }
            })
    }

    fn known_field(
        &self,
        id: String,
        title: String,
        state: &Entity<InputState>,
        known: Vec<ModelChoicesLLMModel>,
        slot: ModelSlot,
        cx: &Context<Self>,
    ) -> ModelIDField {
        let view = cx.entity().downgrade();
        ModelIDField::new(id, title, state).known(known, move |picked, _, cx| {
            let _ = view.update(cx, |this, cx| {
                this.edit(
                    |edits| match &slot {
                        ModelSlot::Draft => edits.draft_model = picked.to_owned(),
                        ModelSlot::Triage => edits.triage_model = picked.to_owned(),
                        ModelSlot::Workflow(workflow) => edits.set_workflow_model(picked, workflow),
                    },
                    cx,
                );
            });
        })
    }

    // MARK: sections

    fn decision_section(
        &self,
        c: &ModelChoices,
        edits: &ModelSettingsDraft,
        cx: &mut Context<Self>,
    ) -> FormSection {
        let options = c
            .decision
            .choices
            .iter()
            .map(|p| (p.id.clone().into(), p.label.clone().into()))
            .collect();
        FormSection::new("settings.models", "Decision model")
            .footer(
                "Answers each posting\u{2019}s triage questions. The drop floor was tuned on Liquid\u{2019}s \
                 probabilities, so check \u{201C}vani eval\u{201D} after changing it.",
            )
            .child(labeled_row(
                "Provider",
                self.picker(
                    "settings.models.decision_provider",
                    "Decision model provider",
                    edits.decision_provider(),
                    options,
                    |edits, id| edits.choose_decision_provider(id),
                    cx,
                ),
            ))
            .child(ModelIDField::new("settings.models.decision_model", "Model ID", &self.fields.decision_model))
    }

    fn language_section(
        &self,
        c: &ModelChoices,
        edits: &ModelSettingsDraft,
        cx: &mut Context<Self>,
    ) -> FormSection {
        let not_set = c
            .llm
            .provider
            .is_empty()
            .then(|| ("".into(), "Not set".into()));
        let options = not_set.into_iter().chain(
            c.llm
                .choices
                .iter()
                .map(|p| (p.id.clone().into(), p.label.clone().into())),
        );
        let section = FormSection::new("settings.models.language", "Language model")
            .footer("Writes drafts, and re-reads postings the decision model was unsure about with the triage model.")
            .child(labeled_row(
                "Provider",
                self.picker(
                    "settings.models.llm_provider",
                    "Language model provider",
                    edits.llm_provider(),
                    options.collect(),
                    |edits, id| edits.choose_llm_provider(id),
                    cx,
                ),
            ));
        let Some(provider) = edits.active_llm() else {
            return section;
        };
        let price = |id: &'static str, label: &str, state: &Entity<InputState>| {
            div().w(px(92.)).flex_shrink_0().child(
                Input::new(state)
                    .id(id)
                    .aria_label(format!("{label}, US dollars per million tokens")),
            )
        };
        let fields = &self.fields;
        section
            .child(self.model_field(
                "settings.models.draft_model".into(),
                "Draft model ID".into(),
                &fields.draft_model,
                provider,
                ModelSlot::Draft,
                cx,
            ))
            .child(self.model_field(
                "settings.models.triage_model".into(),
                "Triage model ID".into(),
                &fields.triage_model,
                provider,
                ModelSlot::Triage,
                cx,
            ))
            .child(labeled_row(
                "Price per 1M tokens",
                h_flex()
                    .gap_1p5()
                    .child(price(
                        "settings.models.input_price",
                        "Input price",
                        &fields.input_price,
                    ))
                    .child("in")
                    .child(price(
                        "settings.models.output_price",
                        "Output price",
                        &fields.output_price,
                    ))
                    .child("out"),
            ))
            .children(
                edits
                    .price_notice()
                    .map(|notice| caption("settings.models.price_notice", notice, cx)),
            )
    }

    fn workflow_section(
        &self,
        c: &ModelChoices,
        edits: &ModelSettingsDraft,
        cx: &mut Context<Self>,
    ) -> FormSection {
        let (primary, others): (Vec<_>, Vec<_>) = c.workflows.iter().partition(|w| w.primary);
        let rows = |of: Vec<&ModelChoicesWorkflowStatus>, cx: &mut Context<Self>| {
            of.into_iter()
                .map(|w| self.workflow_row(w, c, edits, cx))
                .collect::<Vec<_>>()
        };
        let section = FormSection::new("settings.models.workflows", "Models per workflow")
            .footer("A workflow set to Default follows the models above.")
            .children(rows(primary, cx));
        if others.is_empty() {
            return section;
        }
        let toggle = cx.listener(|this, _, _, cx| {
            this.shows_all_workflows = !this.shows_all_workflows;
            cx.notify();
        });
        let others = rows(others, cx);
        section.child(
            Disclosure::new(
                "settings.models.workflows_shown",
                "Other workflows",
                self.shows_all_workflows,
                toggle,
            )
            .child(v_flex().w_full().gap_3().pt_2().children(others)),
        )
    }

    fn workflow_row(
        &self,
        w: &ModelChoicesWorkflowStatus,
        c: &ModelChoices,
        edits: &ModelSettingsDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let route = edits.workflow(&w.workflow);
        let default = if w.provider.is_empty() || w.overridden {
            "Default".to_owned()
        } else {
            format!(
                "Default ({})",
                if w.model.is_empty() {
                    &w.provider
                } else {
                    &w.model
                }
            )
        };
        let options = std::iter::once(("".into(), default.into()))
            .chain(
                w.choices
                    .iter()
                    .map(|p| (p.provider.clone().into(), p.label.clone().into())),
            )
            .collect();
        let set = w.workflow.clone();
        let picker = self.picker(
            format!("settings.models.workflow_provider.{}", w.workflow),
            w.label.clone(),
            &route.provider,
            options,
            move |edits, id| edits.choose_workflow_provider(id, &set),
            cx,
        );
        let model = w
            .choices
            .iter()
            .find(|p| p.provider == route.provider && p.provider != "lappi")
            .zip(self.fields.workflows.get(&w.workflow))
            .map(|(choice, state)| {
                let id = format!("settings.models.workflow_model.{}", w.workflow);
                let title = format!("{} model ID", w.label);
                let slot = ModelSlot::Workflow(w.workflow.clone());
                // On a workflow that takes both kinds, "openrouter" is its decision model, which has no list.
                let listed = c.llm.choices.iter().find(|p| {
                    p.id == choice.provider && (p.id != "openrouter" || w.workflow_class == "llm")
                });
                match listed {
                    Some(provider) => self.model_field(id, title, state, provider, slot, cx),
                    None => {
                        let known = choice
                            .models
                            .iter()
                            .filter(|m| !m.is_empty())
                            .map(|m| ModelChoicesLLMModel {
                                id: m.clone(),
                                ..Default::default()
                            })
                            .collect();
                        self.known_field(id, title, state, known, slot, cx)
                    }
                }
            });
        v_flex()
            .w_full()
            .gap_2()
            .child(labeled_row(w.label.clone(), picker))
            .children(model)
            .into_any_element()
    }

    fn problem_banner(
        &self,
        always_retries: bool,
        cx: &mut Context<Self>,
    ) -> Option<InlineErrorBanner> {
        let problem = self.problem.clone()?;
        let can_retry = always_retries || problem.can_retry;
        Some(
            InlineErrorBanner::new("settings.models.problem", problem)
                .on_dismiss(cx.listener(|this, _, _, cx| {
                    this.problem = None;
                    cx.notify();
                }))
                .when(can_retry, |banner| {
                    banner.on_retry(cx.listener(|this, _, _, cx| {
                        let again = this.retry.clone();
                        this.call(again, cx);
                    }))
                }),
        )
    }

    fn save_section(&self, edits: &ModelSettingsDraft, cx: &mut Context<Self>) -> AnyElement {
        let status = match edits.problem() {
            Some(issue) => Some(icon_line(
                "settings.models.issue",
                IconName::TriangleAlert,
                issue,
                None,
                cx,
            )),
            None if self.shows_saved => {
                let text = "Saved. Used from the next run or draft; nothing to reinstall.";
                Some(icon_line(
                    "settings.models.saved",
                    IconName::CircleCheck,
                    text,
                    None,
                    cx,
                ))
            }
            None => None,
        };
        v_flex()
            .w_full()
            .gap_3()
            .child(
                wrap_layout(8.)
                    .justify_end()
                    .child(div().flex_1().min_w(px(200.)).children(status))
                    .child(
                        Button::new("settings.models.reload")
                            .outline()
                            .label("Reload")
                            .disabled(self.is_busy)
                            .on_click(cx.listener(|this, _, _, cx| this.call(Call::Load, cx))),
                    )
                    .child(
                        Button::new("settings.models.save")
                            .outline()
                            .label("Save models")
                            .loading(self.is_busy)
                            .disabled(self.is_busy || edits.selection().is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.call(Call::Save, cx))),
                    ),
            )
            .children(self.problem_banner(false, cx))
            .into_any_element()
    }

    fn provider_section(&self, c: &ModelChoices, cx: &mut Context<Self>) -> FormSection {
        const BUILT_IN: [&str; 3] = ["openrouter", "subq", "gemini"];
        // A provider that only makes decisions has nothing to edit here.
        let llm = c
            .llm
            .choices
            .iter()
            .filter(|p| p.custom)
            .map(|p| (&p.id, &p.label, &p.base_url, Some(p)));
        let decision = c
            .decision
            .choices
            .iter()
            .filter(|p| !BUILT_IN.contains(&p.id.as_str()));
        let rows: Vec<_> = llm
            .chain(decision.map(|p| (&p.id, &p.label, &p.host, None)))
            .map(|(id, label, address, llm)| self.provider_row(id, label, address, llm, cx))
            .collect();
        FormSection::new("settings.models.providers", "Your providers")
            .footer(format!("Any OpenAI-, Anthropic- or Gemini-compatible API, including a server on {THIS_COMPUTER}."))
            .children(rows)
            .child(
                h_flex().child(
                    Button::new("settings.models.provider.add")
                        .outline()
                        .icon(IconName::Plus)
                        .label("Add Provider\u{2026}")
                        .disabled(self.is_busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_provider(ProviderDraft::new(), window, cx);
                        })),
                ),
            )
    }

    fn provider_row(
        &self,
        id: &str,
        label: &str,
        address: &str,
        llm: Option<&ModelChoicesLLMProvider>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let part = |name: &str| SharedString::from(format!("settings.models.provider.{name}.{id}"));
        let edit = llm.cloned().map(|provider| {
            Button::new(part("edit"))
                .outline()
                .label("Edit\u{2026}")
                .accessibility_label(format!("Edit {label}"))
                .disabled(self.is_busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_provider(ProviderDraft::from_provider(&provider), window, cx);
                }))
        });
        let (removed, name) = (id.to_owned(), label.to_owned());
        h_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(label.to_owned()).id(part("label")))
                    .child(caption(part("address"), address.to_owned(), cx)),
            )
            .children(edit)
            .child(
                Button::new(part("remove"))
                    .outline()
                    .label("Remove")
                    .accessibility_label(format!("Remove {label}"))
                    .disabled(self.is_busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_remove_provider(removed.clone(), &name, cx);
                    })),
            )
            .into_any_element()
    }

    fn key_section(&self, c: &ModelChoices, cx: &mut Context<Self>) -> FormSection {
        let rows: Vec<_> = c
            .key_items()
            .iter()
            .filter_map(|item| self.key_row(item, cx))
            .collect();
        let problem = self.key_problem.clone().map(|problem| {
            InlineErrorBanner::new("settings.models.key.problem", problem).on_dismiss(cx.listener(
                |this, _, _, cx| {
                    this.key_problem = None;
                    cx.notify();
                },
            ))
        });
        FormSection::new("settings.models.keys", "API keys")
            .footer(format!(
                "Kept in your {LOGIN_KEY_STORE} and handed only to the vani this app starts, in its environment. \
                 Claude\u{2019}s key stays with anthropic-account (the account picker above)."
            ))
            .children(rows)
            .children(problem)
    }

    fn key_row(&self, item: &ModelKeyItem, cx: &mut Context<Self>) -> Option<AnyElement> {
        let field = self.fields.keys.get(&item.service)?;
        let part =
            |name: &str| SharedString::from(format!("settings.models.key.{name}.{}", item.service));
        let status = match self.stored.get(&item.service) {
            Some(true) => format!("Saved in the {KEY_STORE}"),
            Some(false) => "Not set".to_owned(),
            None => format!("The {KEY_STORE} could not say"),
        };
        let title = item.title();
        let (saved, removed) = (item.service.clone(), item.clone());
        let row = h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(
                div().flex_1().min_w(px(120.)).max_w(px(280.)).child(
                    Input::new(field)
                        .id(part("field"))
                        .aria_label(format!("{title}, paste to replace")),
                ),
            )
            .child(
                Button::new(part("save"))
                    .outline()
                    .label("Save")
                    .accessibility_label(format!("Save {title}"))
                    .disabled(field.read(cx).value().trim().is_empty())
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.save_key(&saved, window, cx)),
                    ),
            )
            .child(
                Button::new(part("remove"))
                    .outline()
                    .label("Remove")
                    .accessibility_label(format!("Remove {title}"))
                    .disabled(self.stored.get(&item.service) != Some(&true))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.confirm_remove_key(&removed, cx)),
                    ),
            );
        Some(
            v_flex()
                .w_full()
                .gap_1()
                .child(labeled_row(title, row))
                .child(caption(
                    part("status"),
                    format!("{status} \u{00B7} used by {}", item.used_by.join(", ")),
                    cx,
                ))
                .into_any_element(),
        )
    }
}

impl Render for ModelSettingsSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.needs_sync) {
            self.sync(window, cx);
        }
        let sections = v_flex().w_full().gap_4();
        // Taken for the time they are read from, so the rows can make listeners of this view.
        let (Some(choices), Some(edits)) = (self.choices.take(), self.edits.take()) else {
            let body = match self.problem_banner(true, cx) {
                Some(banner) => banner.into_any_element(),
                None => {
                    InlineLoadingStatus::new("settings.models.loading", "Loading model settings")
                        .into_any_element()
                }
            };
            return sections.child(FormSection::new("settings.models", "Models").child(body));
        };
        let sections = sections
            .child(self.decision_section(&choices, &edits, cx))
            .child(self.language_section(&choices, &edits, cx))
            .child(self.workflow_section(&choices, &edits, cx))
            .child(self.save_section(&edits, cx))
            .child(self.provider_section(&choices, cx))
            .child(self.key_section(&choices, cx));
        self.choices = Some(choices);
        self.edits = Some(edits);
        sections
    }
}

#[cfg(test)]
mod tests;
