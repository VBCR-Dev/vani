//! Ports `DraftSheet.swift`.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{InputEvent, InputState, NumberInput, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{Disableable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, Styled, Window, div, px,
};
use vani_kit::apply_kit::ApplyKitDraftPrefill;
use vani_kit::drafting::{DraftReply, DraftRequest, DraftRequestJob};

use crate::AppModels;
use crate::accessibility_controls::{AccessibleLabeledField, AccessibleSpinner, FieldAxis};
use crate::model_work::run;
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize, close_sheet, wrap_layout};
use crate::retriage_views::enter_runs;
use crate::vani_chrome::TextStyles;

/// How long a draft may be, in words.
const WORDS: std::ops::RangeInclusive<i64> = 40..=400;
const DEFAULT_WORDS: i64 = 180;
const LABEL_WIDTH: f32 = 72.;

/// Draft a long free-text answer with the configured language model (through `vani draft`), edit it, and save it as a
/// review-flagged answer.
pub struct DraftSheet {
    question: Entity<InputState>,
    company: Entity<InputState>,
    title: Entity<InputState>,
    words: Entity<InputState>,
    posting: Entity<TextareaState>,
    draft: Entity<TextareaState>,
    running: bool,
    saving: bool,
    status: Option<String>,
    error: Option<String>,
    /// The Apply kit's copy of the sheet has its own names.
    for_job: bool,
    focus: FocusHandle,
}

impl DraftSheet {
    /// Empty, as Answers opens it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let empty = ApplyKitDraftPrefill {
            company: String::new(),
            title: String::new(),
            posting: String::new(),
        };
        Self::with(empty, false, window, cx)
    }

    /// With the job's fields filled in, as the Apply kit opens it.
    pub fn for_job(
        prefill: ApplyKitDraftPrefill,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with(prefill, true, window, cx)
    }

    fn with(
        prefill: ApplyKitDraftPrefill,
        for_job: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut line = |value: String, placeholder: &'static str| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(value)
                    .placeholder(placeholder)
            })
        };
        let question = line(String::new(), "Why do you want to work here?");
        let company = line(prefill.company, "");
        let title = line(prefill.title, "");
        let words = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(DEFAULT_WORDS.to_string())
                .min(*WORDS.start() as f64)
                .max(*WORDS.end() as f64)
                .step(20.)
        });
        let posting = cx.new(|cx| TextareaState::new(window, cx).default_value(prefill.posting));
        let draft = cx.new(|cx| TextareaState::new(window, cx));
        // The buttons follow what is typed, and Enter in a line saves, as the default button does.
        for field in [&question, &company, &title, &words] {
            cx.subscribe(field, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.save(cx),
                _ => {}
            })
            .detach();
        }
        cx.subscribe(&draft, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let app = cx.global::<AppModels>().app.clone();
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            question,
            company,
            title,
            words,
            posting,
            draft,
            running: false,
            saving: false,
            status: None,
            error: None,
            for_job,
            focus: cx.focus_handle(),
        };
        this.watch_window(window, cx);
        this
    }

    /// The first field has the focus once the sheet is up.
    fn watch_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let question = self.question.clone();
        cx.defer_in(window, move |_, window, cx| {
            question.update(cx, |field, cx| field.focus(window, cx))
        });
    }

    fn part(&self, name: &str) -> SharedString {
        format!(
            "{}.draft.{name}",
            if self.for_job { "jobs" } else { "answers" }
        )
        .into()
    }

    fn can_run(&self, cx: &Context<Self>) -> bool {
        !self.running && !self.question.read(cx).value().trim().is_empty()
    }

    fn can_save(&self, cx: &Context<Self>) -> bool {
        let app = cx.global::<AppModels>().app.read(cx);
        !self.saving
            && !self.draft.read(cx).value().trim().is_empty()
            && app.store_error().is_none()
    }

    /// The words asked for, held to what the sheet promises.
    fn max_words(&self, cx: &Context<Self>) -> i64 {
        let typed = self
            .words
            .read(cx)
            .unmask_value()
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite());
        typed
            .map_or(DEFAULT_WORDS, |n| n.round() as i64)
            .clamp(*WORDS.start(), *WORDS.end())
    }

    /// Saves the draft and closes the sheet. One that was not saved keeps the sheet, with the reason in it.
    fn save(&mut self, cx: &mut Context<Self>) {
        if !self.can_save(cx) {
            return;
        }
        self.error = None;
        self.saving = true;
        cx.notify();
        let (question, text) = (self.question.read(cx).value(), self.draft.read(cx).value());
        let app = cx.global::<AppModels>().app.clone();
        let saved = app.update(cx, |app, cx| app.save_draft(&question, &text, cx));
        let id = cx.entity_id();
        drop(run(cx, async move |this, cx| {
            let saved = saved.await;
            let gone = this.update(cx, |this, cx| {
                this.saving = false;
                cx.notify();
            });
            if gone.is_ok() && saved {
                cx.update(|cx| close_everywhere(id, cx));
            }
        }));
    }

    fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_run(cx) {
            return;
        }
        let words = self.max_words(cx);
        self.words.update(cx, |field, cx| {
            field.set_value(words.to_string(), window, cx)
        });
        self.running = true;
        self.status = None;
        self.error = None;
        cx.notify();
        let said = |text: SharedString| Some(text.to_string()).filter(|t| !t.is_empty());
        let job = DraftRequestJob {
            company: said(self.company.read(cx).value()),
            title: said(self.title.read(cx).value()),
            description: said(self.posting.read(cx).value()),
        };
        let request = DraftRequest::new(
            self.question.read(cx).value().to_string(),
            job,
            Some(words),
            None,
        );
        let app = cx.global::<AppModels>().app.clone();
        let reply = app.update(cx, |app, cx| app.draft(request, cx));
        cx.spawn_in(window, async move |this, cx| {
            let reply = reply.await;
            // Closed meanwhile: the draft has nowhere to go, as in the app this ports.
            _ = this.update_in(cx, |this, window, cx| this.take(reply, window, cx));
        })
        .detach();
    }

    fn take(&mut self, reply: DraftReply, window: &mut Window, cx: &mut Context<Self>) {
        self.running = false;
        cx.notify();
        let Some(text) = reply.draft.clone() else {
            self.error = Some(message(&reply));
            return;
        };
        self.draft
            .update(cx, |field, cx| field.set_value(text, window, cx));
        let status = format!(
            "Drafted with {} from {} knowledge-base entries.",
            reply
                .model
                .as_deref()
                .unwrap_or("the configured language model"),
            reply.evidence_items.unwrap_or(0)
        );
        let feedback = cx.global::<AppModels>().feedback.clone();
        feedback.update(cx, |f, cx| f.announce_status(&status, cx));
        self.status = Some(status);
    }
}

/// The work that ends a sheet runs outside any window: the sheet is closed in the one it is in.
fn close_everywhere(view: gpui_kit::EntityId, cx: &mut gpui_kit::App) {
    for window in cx.windows() {
        _ = window.update(cx, |_, window, cx| close_sheet(view, window, cx));
    }
}

fn message(reply: &DraftReply) -> String {
    let error = reply.error.as_deref();
    let said = error.unwrap_or_default();
    match reply.code.as_deref() {
        Some("budget_exhausted") => {
            "Today's drafting budget is spent (decide.daily_usd.llm in Vani's config). Try again tomorrow.".to_owned()
        }
        Some("account") => format!(
            "anthropic-account could not start Vani with an Anthropic key: {said}. Check the Anthropic account in Settings, or run `anthropic-account doctor`."
        ),
        Some("config") => {
            format!("Vani is not set up for drafting: {said}. Check Settings ▸ Vani (Jobs and drafting).")
        }
        Some("timeout") => "The configured language model did not answer in time. Try again.".to_owned(),
        Some("ungrounded") => reply.ungrounded_text().unwrap_or_else(|| "Drafting failed.".to_owned()),
        _ => error.unwrap_or("Drafting failed.").to_owned(),
    }
}

impl Sheet for DraftSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(620., 640.)
    }

    fn error_slot(&mut self) -> Option<&mut Option<String>> {
        Some(&mut self.error)
    }
}

impl Render for DraftSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (can_run, can_save) = (self.can_run(cx), self.can_save(cx));
        let field = |label: &'static str, state: &Entity<InputState>, name: &str| {
            AccessibleLabeledField::new(label, state)
                .axis(FieldAxis::Horizontal(Some(LABEL_WIDTH)))
                .field_identifier(self.part(name))
        };
        let caption = |id: &str, text: &'static str| {
            Label::new(text)
                .id(self.part(id))
                .w_full()
                .font_caption()
                .text_secondary(cx)
        };
        let editor =
            |state: &Entity<TextareaState>, label: &'static str, name: &str, height: f32| {
                div()
                    .id(self.part(name))
                    .test_support()
                    .w_full()
                    .flex_shrink_0()
                    .child(
                        Textarea::new(state)
                            .aria_label(label)
                            .accessibility_id(self.part(name))
                            .h(px(height)),
                    )
            };
        let sheet_id = self.part("sheet");
        let body = v_flex()
            .w_full()
            .gap_3()
            .child(field("Question", &self.question, "question"))
            .child(field("Company", &self.company, "company"))
            .child(field("Job title", &self.title, "title"))
            .child(
                wrap_layout(8.)
                    .child(div().w(px(LABEL_WIDTH)).flex_shrink_0().font_caption().text_secondary(cx).child("Length"))
                    .child(
                        div().w(px(116.)).flex_shrink_0().child(
                            NumberInput::new(&self.words)
                                .accessibility_label("Maximum words")
                                .accessibility_id(self.part("words")),
                        ),
                    )
                    .child(Label::new("words").id(self.part("words.unit")).font_body()),
            )
            .child(caption("words.help", "How long the draft may be. From 40 to 400 words."))
            .child(caption("posting.title", "Job posting (paste the description)"))
            .child(editor(&self.posting, "Job posting", "posting", 90.))
            .child(caption(
                "privacy",
                "The configured language model sees the question, the posting and matching knowledge-base bullets. Never your name, contact details or work authorization.",
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new(self.part("run"))
                            .outline()
                            .label(if self.running { "Drafting…" } else { "Draft" })
                            .disabled(!can_run)
                            .on_click(cx.listener(|this, _, window, cx| this.run(window, cx))),
                    )
                    .when(self.running, |this| {
                        this.child(AccessibleSpinner::new(self.part("running"), "Drafting answer"))
                    }),
            )
            .children(self.status.clone().map(|status| {
                let status = Label::new(status).id(self.part("status")).selectable(true).w_full();
                status.font_callout().text_secondary(cx)
            }))
            .child(caption("text.title", "Draft (edit before saving)"))
            .child(editor(&self.draft, "Draft", "text", 150.));
        let footer = caption(
            "footer",
            "Saved drafts fill yellow, for you to review on each form.",
        );
        let save = Button::new(self.part("save"))
            .primary()
            .label("Save as Answer")
            .disabled(!can_save)
            .on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        let close = self.part("close");
        let sheet = AdaptiveModalSheet::new(sheet_id, "Draft an answer", self, cx)
            .dismiss_label("Close")
            .dismiss_id(close)
            .footer_leading(footer)
            .primary_action(save)
            .child(body);
        let this = cx.entity();
        enter_runs(&self.focus, sheet, move |_, cx| {
            this.update(cx, |this, cx| this.save(cx))
        })
    }
}

#[cfg(test)]
mod tests;
