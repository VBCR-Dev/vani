//! Adds or edits a provider: a name, an address and a key. Everything else follows from the name and can be changed
//! under Advanced.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Window, div,
};
use vani_kit::drafting::KEY_STORE;
use vani_kit::provider_draft::{ProviderDraft, ProviderDraftAPI, ProviderDraftTemplate};
use vani_kit::user_facing_error::UserFacingError;

use crate::accessibility_controls::Disclosure;
use crate::feedback_coordinator::InlineErrorBanner;
use crate::model_work::Completion;
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize, close_sheet};
use crate::settings_view::form::{
    Picker, THIS_COMPUTER, caption, confirming, focus_first, labeled_row, set_text, text_input,
};

/// Saves the provider and, when one was pasted, its key. Gives back the problem to show.
type Save = Rc<dyn Fn(ProviderDraft, String, &mut App) -> Completion<Option<UserFacingError>>>;

pub struct ProviderEditorSheet {
    existing: Vec<String>,
    save: Save,
    draft: ProviderDraft,
    template: ProviderDraftTemplate,
    is_busy: bool,
    problem: Option<UserFacingError>,
    shows_advanced: bool,
    name: Entity<InputState>,
    address: Entity<InputState>,
    key: Entity<InputState>,
    input_price: Entity<InputState>,
    output_price: Entity<InputState>,
    custom_id: Entity<InputState>,
    keychain_service: Entity<InputState>,
    key_env: Entity<InputState>,
    /// What the last three stand for when they are empty, as their prompts say it.
    derived: [String; 3],
}

impl ProviderEditorSheet {
    pub fn new(
        draft: ProviderDraft,
        existing: Vec<String>,
        save: impl Fn(ProviderDraft, String, &mut App) -> Completion<Option<UserFacingError>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // A field of the draft: what is typed goes in it, and the rest of the form follows.
        let mut field = |value: &str, prompt: &'static str, set: fn(&mut ProviderDraft, String)| {
            text_input(
                value,
                prompt,
                window,
                cx,
                move |this: &mut Self, text, cx| {
                    set(&mut this.draft, text);
                    cx.notify();
                },
            )
        };
        let price = "US$ per 1M tokens";
        let name = field(&draft.name, "My gateway", |d, v| d.name = v);
        let address = field(&draft.base_url, "https://api.example.com/v1", |d, v| {
            d.base_url = v
        });
        let input_price = field(&draft.input_price, price, |d, v| d.input_price = v);
        let output_price = field(&draft.output_price, price, |d, v| d.output_price = v);
        let custom_id = field(&draft.custom_id, "", |d, v| d.custom_id = v);
        let keychain_service = field(&draft.custom_keychain_service, "", |d, v| {
            d.custom_keychain_service = v
        });
        let key_env = field(&draft.custom_key_env, "", |d, v| d.custom_key_env = v);
        let key_prompt = if draft.editing().is_none() {
            "Paste key"
        } else {
            "Paste to replace the saved key"
        };
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(key_prompt)
                .masked(true)
        });
        focus_first(&name, window, cx);
        Self {
            existing,
            save: Rc::new(save),
            draft,
            template: ProviderDraftTemplate::Custom,
            is_busy: false,
            problem: None,
            shows_advanced: false,
            name,
            address,
            key,
            input_price,
            output_price,
            custom_id,
            keychain_service,
            key_env,
            derived: Default::default(),
        }
    }

    fn apply(
        &mut self,
        template: ProviderDraftTemplate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.template == template {
            return;
        }
        self.template = template;
        self.draft.apply(template);
        for (field, value) in [
            (&self.name, &self.draft.name),
            (&self.address, &self.draft.base_url),
            (&self.input_price, &self.draft.input_price),
            (&self.output_price, &self.draft.output_price),
            (&self.custom_id, &self.draft.custom_id),
            (&self.keychain_service, &self.draft.custom_keychain_service),
            (&self.key_env, &self.draft.custom_key_env),
        ] {
            set_text(field, value, window, cx);
        }
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy || self.draft.problem(&self.existing).is_some() {
            return;
        }
        self.is_busy = true;
        self.problem = None;
        cx.notify();
        let (save, draft) = (Rc::clone(&self.save), self.draft.clone());
        let key = self.key.read(cx).value().to_string();
        cx.spawn_in(window, async move |this, cx| {
            // Outside the sheet: what saves reads and changes the views under it.
            let Ok(saving) = cx.update(|_, cx| save(draft, key, cx)) else {
                return;
            };
            let problem = saving.await;
            // The window may be closed by now.
            let _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                this.problem = problem;
                if this.problem.is_none() {
                    // The key is in its store; no copy stays in a field.
                    this.key.update(cx, |key, cx| key.set_value("", window, cx));
                    close_sheet(cx.entity_id(), window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn advanced(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        let types = ProviderDraftAPI::ALL_CASES
            .iter()
            .map(|api| (api.raw_value().into(), api.title().into()))
            .collect();
        let raw = self.draft.api.raw_value();
        let api = Picker::new(
            "settings.models.provider.api",
            "API type",
            raw,
            types,
            move |picked, _, cx| {
                // The sheet may be gone.
                let _ = view.update(cx, |this, cx| {
                    this.draft.api =
                        ProviderDraftAPI::from_raw_value(picked).unwrap_or(this.draft.api);
                    cx.notify();
                });
            },
        );
        let toggle = cx.listener(|this, _, _, cx| {
            this.shows_advanced = !this.shows_advanced;
            cx.notify();
        });
        let mut rows = v_flex()
            .w_full()
            .gap_3()
            .pt_2()
            .child(labeled_row("API type", api));
        if self.draft.editing().is_none() {
            rows = rows.child(text_row(
                "settings.models.provider.id",
                "Provider ID",
                &self.custom_id,
            ));
        }
        if self.draft.needs_key {
            let item = format!("{KEY_STORE} item");
            rows = rows
                .child(text_row(
                    "settings.models.provider.keychain",
                    item,
                    &self.keychain_service,
                ))
                .child(text_row(
                    "settings.models.provider.key_env",
                    "Key variable",
                    &self.key_env,
                ));
        }
        Disclosure::new(
            "settings.models.provider.advanced",
            "Advanced",
            self.shows_advanced,
            toggle,
        )
        .child(rows)
    }

    /// What an empty field stands for follows the name as it is typed.
    fn show_derived(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let derived = [
            self.draft.id(),
            self.draft.keychain_service(),
            self.draft.key_env(),
        ];
        if self.derived == derived {
            return;
        }
        for (field, derived) in [&self.custom_id, &self.keychain_service, &self.key_env]
            .into_iter()
            .zip(&derived)
        {
            field.update(cx, |field, cx| {
                field.set_placeholder(derived.clone(), window, cx)
            });
        }
        self.derived = derived;
    }
}

fn text_row(
    id: &'static str,
    label: impl Into<SharedString>,
    state: &Entity<InputState>,
) -> impl IntoElement {
    let label = label.into();
    labeled_row(label.clone(), Input::new(state).id(id).aria_label(label))
}

impl Sheet for ProviderEditorSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(540., 580.)
    }

    fn dismiss(&mut self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.is_busy
    }
}

impl Render for ProviderEditorSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.show_derived(window, cx);
        let is_new = self.draft.editing().is_none();
        let issue = self.draft.problem(&self.existing);
        let view = cx.entity().downgrade();
        let template = is_new.then(|| {
            let all = ProviderDraftTemplate::ALL_CASES
                .iter()
                .map(|t| (t.raw_value().into(), t.title().into()))
                .collect();
            let raw = self.template.raw_value();
            let picker = Picker::new(
                "settings.models.provider.template",
                "Provider",
                raw,
                all,
                move |picked, window, cx| {
                    let Some(template) = ProviderDraftTemplate::from_raw_value(picked) else {
                        return;
                    };
                    // The sheet may be gone.
                    let _ = view.update(cx, |this, cx| this.apply(template, window, cx));
                },
            );
            labeled_row("Provider", picker)
        });
        let needs_key = Switch::new("settings.models.provider.needs_key")
            .checked(self.draft.needs_key)
            .label("Needs an API key")
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                this.draft.needs_key = *on;
                cx.notify();
            }));
        let key = self
            .draft
            .needs_key
            .then(|| text_row("settings.models.provider.key", "API key", &self.key));
        let prices = format!(
            "Used for models whose own price is not known, so the daily cap can measure them. Not needed for a server \
             on {THIS_COMPUTER}."
        );
        let advanced = self.advanced(cx);
        let problem = self.problem.clone().map(|problem| {
            InlineErrorBanner::new("settings.models.provider.problem", problem).on_dismiss(
                cx.listener(|this, _, _, cx| {
                    this.problem = None;
                    cx.notify();
                }),
            )
        });
        let save = Button::new("settings.models.provider.save")
            .primary()
            .label(if is_new {
                "Add Provider"
            } else {
                "Save Provider"
            })
            .loading(self.is_busy)
            .disabled(self.is_busy || issue.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)));
        let title = if is_new {
            "Add provider"
        } else {
            "Edit provider"
        };
        let form = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap_3()
            .px_5()
            .py_3()
            .children(template)
            .child(text_row(
                "settings.models.provider.name",
                "Name",
                &self.name,
            ))
            .child(text_row(
                "settings.models.provider.address",
                "API address",
                &self.address,
            ))
            .child(needs_key)
            .children(key)
            .child(text_row(
                "settings.models.provider.input_price",
                "Input price",
                &self.input_price,
            ))
            .child(text_row(
                "settings.models.provider.output_price",
                "Output price",
                &self.output_price,
            ))
            .child(caption("settings.models.provider.prices", prices, cx))
            .child(advanced);
        // The problem stays in sight under the form, however far it is scrolled.
        let sheet = AdaptiveModalSheet::new("settings.models.provider", title, self, cx)
            .scrolls_body(false)
            .dismiss_disabled(self.is_busy)
            .child(
                div()
                    .id("scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(form),
            )
            .children(problem.map(|problem| div().flex_shrink_0().px_5().py_2().child(problem)))
            .primary_action(save);
        let sheet = match issue {
            Some(issue) => {
                sheet.footer_leading(caption("settings.models.provider.issue", issue, cx))
            }
            None => sheet,
        };
        confirming(cx, Self::submit).child(sheet)
    }
}

#[cfg(all(test, unix))]
mod tests;
