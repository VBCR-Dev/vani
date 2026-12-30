//! The sheets that change one answer.

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window, div,
};
use vani_kit::bank::{Answer, FieldKind, REVIEW_CHARS, Sensitivity};
use vani_kit::classifier;
use vani_kit::editing::{self, EditError};

use crate::AppModels;
use crate::accessibility_controls::Disclosure;
use crate::app_model::AppModel;
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize};
use crate::settings_view::form::{
    Picker, caption, close_when_saved, confirming, focus_first, icon_line, labeled_row, text_area,
    text_input,
};
use crate::vani_chrome::{SemanticTone, TextStyles as _};

/// Changes the text of one answer.
pub struct AnswerEditor {
    app: Entity<AppModel>,
    answer: Answer,
    text: String,
    field: Entity<TextareaState>,
    is_revealed: bool,
    shows_wordings: bool,
    error: Option<String>,
}

impl AnswerEditor {
    pub fn new(answer: Answer, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = editing::text(&answer);
        let field = text_area(&text, 6, window, cx, |this: &mut Self, text, _| {
            this.text = text
        });
        focus_first(&field, window, cx);
        Self {
            app: cx.global::<AppModels>().app.clone(),
            answer,
            text,
            field,
            is_revealed: false,
            shows_wordings: false,
            error: None,
        }
    }

    fn is_hidden(&self) -> bool {
        self.answer.sensitivity == Sensitivity::SelfID && !self.is_revealed
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_hidden() {
            return;
        }
        self.error = None;
        let saving = self
            .app
            .clone()
            .update(cx, |app, cx| app.edit(&self.answer.key, &self.text, cx));
        close_when_saved(saving, window, cx);
        cx.notify();
    }

    fn caption(&self) -> String {
        let a = &self.answer;
        let mut parts = vec![
            format!("Kind: {}", a.kind.raw_value()),
            format!("saved {}×", a.uses),
            format!("filled {}×", a.fills),
        ];
        if !a.signatures.is_empty() {
            let sites: std::collections::HashSet<_> = a
                .signatures
                .iter()
                .map(|s| {
                    s.split('|')
                        .find(|part| !part.is_empty())
                        .unwrap_or_default()
                })
                .collect();
            parts.push(format!("known on {} sites", sites.len()));
        }
        parts.push(format!(
            "Over {REVIEW_CHARS} characters fills as a yellow draft."
        ));
        parts.join(" · ")
    }

    fn wordings(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let labels = &self.answer.labels;
        if labels.len() <= 1 {
            return None;
        }
        let toggle = cx.listener(|this, _, _, cx| {
            this.shows_wordings = !this.shows_wordings;
            cx.notify();
        });
        let title = format!("Seen as {} wordings", labels.len());
        Some(
            Disclosure::new("answers.edit.wordings", title, self.shows_wordings, toggle).child(
                v_flex()
                    .gap_1()
                    .children(labels.iter().enumerate().map(|(ix, label)| {
                        Label::new(label.clone())
                            .id(SharedString::from(format!("answers.edit.wording.{ix}")))
                            .text_secondary(cx)
                    })),
            ),
        )
    }
}

impl Sheet for AnswerEditor {
    fn size(&self) -> SheetSize {
        SheetSize::new(500., 420.)
    }

    fn error_slot(&mut self) -> Option<&mut Option<String>> {
        Some(&mut self.error)
    }
}

impl Render for AnswerEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_choice = self.answer.kind.is_choice();
        let body: AnyElement = if self.is_hidden() {
            h_flex()
                .gap_2()
                .child(
                    Label::new("Self-identification answer hidden.")
                        .id("answers.edit.hidden")
                        .text_secondary(cx),
                )
                .child(
                    Button::new("answers.edit.show")
                        .outline()
                        .label("Show")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.is_revealed = true;
                            focus_first(&this.field, window, cx);
                            cx.notify();
                        })),
                )
                .into_any_element()
        } else {
            v_flex()
                .gap_1p5()
                .child(caption(
                    "answers.edit.label",
                    if is_choice {
                        "One choice per line"
                    } else {
                        "Answer"
                    },
                    cx,
                ))
                .child(div().id("answers.edit.text").test_support().child(
                    Textarea::new(&self.field).aria_label(if is_choice {
                        "Choices, one per line"
                    } else {
                        "Answer"
                    }),
                ))
                .into_any_element()
        };
        let wordings = self.wordings(cx);
        let save = Button::new("answers.edit.save")
            .primary()
            .label("Save")
            .disabled(self.is_hidden())
            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)));
        confirming(cx, Self::save).child(
            AdaptiveModalSheet::new("answers.edit", self.answer.key.clone(), self, cx)
                .children(wordings)
                .child(body)
                .child(caption("answers.edit.caption", self.caption(), cx))
                .primary_action(save),
        )
    }
}

/// Adds an answer the bank has no question for, or the question to one it has.
pub struct AddAnswerSheet {
    app: Entity<AppModel>,
    question: String,
    question_field: Entity<InputState>,
    kind: FieldKind,
    text: String,
    text_field: Entity<TextareaState>,
    error: Option<String>,
}

impl AddAnswerSheet {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let question_field = text_input(
            "",
            "as the form asks it, e.g. Notice period",
            window,
            cx,
            |this: &mut Self, text, cx| {
                this.question = text;
                cx.notify();
            },
        );
        let text_field = text_area("", 5, window, cx, |this: &mut Self, text, _| {
            this.text = text
        });
        focus_first(&question_field, window, cx);
        Self {
            app: cx.global::<AppModels>().app.clone(),
            question: String::new(),
            question_field,
            kind: FieldKind::Text,
            text: String::new(),
            text_field,
            error: None,
        }
    }

    fn sensitivity(&self) -> Sensitivity {
        classifier::classify(self.kind, &self.question, "", "")
    }

    /// The row of another wording that already holds this question. (Its own row is "edit it".)
    fn existing(&self, cx: &App) -> Option<String> {
        if self.sensitivity() == Sensitivity::Secret {
            return None;
        }
        let bank = &self.app.read(cx).snapshot().bank;
        let owner = editing::owner(&self.question, self.kind, bank)?;
        (owner.key != classifier::normalize_label(&self.question)).then(|| owner.key.clone())
    }

    fn can_save(&self) -> bool {
        self.sensitivity() != Sensitivity::Secret && !self.question.trim().is_empty()
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_save() {
            return;
        }
        self.error = None;
        let saving = self.app.clone().update(cx, |app, cx| {
            app.add(&self.question, self.kind, &self.text, cx)
        });
        close_when_saved(saving, window, cx);
        cx.notify();
    }

    fn add_wording(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let saving = self
            .app
            .clone()
            .update(cx, |app, cx| app.add_wording(&self.question, key, cx));
        close_when_saved(saving, window, cx);
        cx.notify();
    }

    fn note(&self, cx: &App) -> AnyElement {
        let id = "answers.add.note";
        match self.sensitivity() {
            Sensitivity::Secret => icon_line(
                id,
                IconName::Lock,
                EditError::Secret.to_string(),
                Some(SemanticTone::Problem),
                cx,
            )
            .into_any_element(),
            Sensitivity::SelfID if !self.app.read(cx).settings().capture_self_id => {
                let text =
                    "Self-identification: saved, but filled only after you turn it on in Settings.";
                icon_line(id, IconName::EyeOff, text, None, cx).into_any_element()
            }
            _ => {
                let text = "Matching uses the question's wording; the extension also learns other wordings when you submit.";
                caption(id, text, cx).into_any_element()
            }
        }
    }
}

impl Sheet for AddAnswerSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(520., 480.)
    }

    fn error_slot(&mut self) -> Option<&mut Option<String>> {
        Some(&mut self.error)
    }
}

impl Render for AddAnswerSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_choice = self.kind.is_choice();
        let view = cx.entity().downgrade();
        let kinds = editing::MANUAL_KINDS
            .iter()
            .map(|k| (k.raw_value().into(), k.raw_value().into()))
            .collect();
        let kind = Picker::new(
            "answers.add.kind",
            "Kind",
            self.kind.raw_value(),
            kinds,
            move |picked, _, cx| {
                let chosen = editing::MANUAL_KINDS
                    .iter()
                    .find(|k| k.raw_value() == picked);
                // The sheet may be gone.
                let _ = view.update(cx, |this, cx| {
                    this.kind = chosen.copied().unwrap_or(this.kind);
                    cx.notify();
                });
            },
        );
        let existing = self.existing(cx).map(|key| {
            let words = format!("“{key}” already answers this question.");
            let button = Button::new("answers.add.wording")
                .outline()
                .label(format!("Add as a wording of “{key}”"))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.add_wording(&key, window, cx)),
                );
            v_flex()
                .items_start()
                .gap_2()
                .child(icon_line(
                    "answers.add.existing",
                    IconName::Files,
                    words,
                    Some(SemanticTone::Warning),
                    cx,
                ))
                .child(button)
        });
        let what = if is_choice {
            "Choices to pick, one per line (matched to the form's options)"
        } else {
            "Answer"
        };
        let note = self.note(cx);
        let save = Button::new("answers.add.save")
            .primary()
            .label("Add")
            .disabled(!self.can_save())
            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)));
        confirming(cx, Self::save).child(
            AdaptiveModalSheet::new("answers.add.sheet", "Add an answer", self, cx)
                .child(labeled_row(
                    "Question",
                    Input::new(&self.question_field)
                        .id("answers.add.question")
                        .aria_label("Question"),
                ))
                .child(labeled_row("Kind", kind))
                .child(caption("answers.add.label", what, cx))
                .child(div().id("answers.add.text").test_support().child(
                    Textarea::new(&self.text_field).aria_label(if is_choice {
                        "Choices, one per line"
                    } else {
                        "Answer"
                    }),
                ))
                .child(note)
                .children(existing)
                .primary_action(save),
        )
    }
}
