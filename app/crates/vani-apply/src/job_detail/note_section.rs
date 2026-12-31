//! The private note of a job: a line that asks for one, and the editor.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement,
    Render, Styled, Window, div, px,
};
use time::OffsetDateTime;
use vani_kit::jobs::{Job, JobsClient};
use vani_kit::pipeline::local_date_time;

use super::jobs;
use crate::accessibility_controls::heading;
use crate::model_work::run;
use crate::responsive_layout::wrap_layout;
use crate::vani_chrome::{Chrome, SemanticTone, TextStyles};

const HERE: &str = if cfg!(target_os = "macos") {
    "this Mac"
} else {
    "this computer"
};
/// How long a save is said to have worked.
const SAVED: Duration = Duration::from_secs(2);

/// Its own view, so typing does not draw the rest of the detail again. The typed note lives in the model, by job, and
/// the model saves it when the selection moves away (`JobsModel::set_selection`).
pub(super) struct JobDetailNoteSection {
    key: String,
    saved: String,
    saved_at: Option<OffsetDateTime>,
    text: Entity<TextareaState>,
    is_open: bool,
    is_saving: bool,
    just_saved: bool,
    /// While it has the focus, some keys of the detail are the note's.
    focused: Rc<Cell<bool>>,
}

impl JobDetailNoteSection {
    pub(super) fn new(job: &Job, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = job.note.clone().unwrap_or_default();
        let typed = jobs(cx)
            .read(cx)
            .note_drafts()
            .get(&job.key)
            .cloned()
            .unwrap_or_else(|| saved.clone());
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 7)
                .default_value(typed)
        });
        cx.subscribe(&text, |this, text, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                let typed = text.read(cx).value();
                jobs(cx).update(cx, |m, cx| m.edit_note(&this.key, &typed, cx));
                cx.notify();
            }
            InputEvent::Focus => this.focus_changed(true, cx),
            InputEvent::Blur => this.focus_changed(false, cx),
            _ => {}
        })
        .detach();
        cx.on_release(|this, cx| {
            drop(jobs(cx).update(cx, |m, cx| m.commit_note(&this.key, cx)));
        })
        .detach();
        Self {
            key: job.key.clone(),
            saved,
            saved_at: job.note_at,
            text,
            is_open: false,
            is_saving: false,
            just_saved: false,
            focused: Rc::default(),
        }
    }

    pub(super) fn focused(&self) -> Rc<Cell<bool>> {
        Rc::clone(&self.focused)
    }

    pub(super) fn set_job(&mut self, job: &Job, cx: &mut Context<Self>) {
        self.saved = job.note.clone().unwrap_or_default();
        self.saved_at = job.note_at;
        cx.notify();
    }

    fn typed(&self, cx: &Context<Self>) -> String {
        self.text.read(cx).value().trim().to_owned()
    }

    fn may_save(&self, cx: &Context<Self>) -> bool {
        let typed = self.typed(cx);
        !self.is_saving && typed != self.saved && typed.len() <= JobsClient::MAX_NOTE_BYTES
    }

    fn focus_changed(&mut self, focused: bool, cx: &mut Context<Self>) {
        self.focused.set(focused);
        if !focused {
            // An empty note that lost the focus folds back to the line that asks for one.
            if self.text.read(cx).value().is_empty() {
                self.is_open = false;
            }
            self.save_if_changed(cx);
        }
        cx.notify();
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_open = true;
        // Drawn first: what is not in the window yet cannot take the focus.
        let text = self.text.clone();
        window.defer(cx, move |window, cx| {
            text.update(cx, |text, cx| text.focus(window, cx))
        });
        cx.notify();
    }

    pub(super) fn save_if_changed(&mut self, cx: &mut Context<Self>) {
        if !self.may_save(cx) {
            return;
        }
        self.is_saving = true;
        cx.notify();
        let text = self.text.read(cx).value();
        let saved = jobs(cx).update(cx, |m, cx| m.save_note(&self.key, &text, cx));
        drop(run(cx, async move |this, cx| {
            let is_saved = saved.await;
            let told = this.update(cx, |this, cx| {
                this.is_saving = false;
                this.just_saved = is_saved;
                cx.notify();
            });
            if told.is_err() || !is_saved {
                return;
            }
            let wait = cx.update(|cx| cx.background_executor().timer(SAVED));
            wait.await;
            _ = this.update(cx, |this, cx| {
                this.just_saved = false;
                cx.notify();
            });
        }));
    }

    fn prompt(&self, cx: &mut Context<Self>) -> AnyElement {
        wrap_layout(8.)
            .py(px(2.))
            .child(
                Button::new("jobs.note.add")
                    .ghost()
                    .small()
                    .icon(IconName::SquarePen)
                    .label("Add a private note")
                    .tooltip(format!(
                        "Write a note for this role. It stays on {HERE} and is never sent to a model."
                    ))
                    .on_click(cx.listener(|this, _, window, cx| this.open(window, cx))),
            )
            .child(
                Label::new(format!("Kept on {HERE}; never sent to a model."))
                    .id("jobs.note.kept")
                    .font_caption()
                    .text_secondary(cx),
            )
            .into_any_element()
    }

    fn editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let bytes = self.typed(cx).len();
        let is_changed = self.typed(cx) != self.saved;
        let is_over = bytes > JobsClient::MAX_NOTE_BYTES;
        let secondary = cx.theme().muted_foreground;
        let status = if self.just_saved {
            let healthy = SemanticTone::Healthy.foreground(cx);
            h_flex()
                .gap(px(5.))
                .text_color(healthy)
                .child(
                    Icon::new(IconName::CircleCheck)
                        .with_size(px(13.))
                        .flex_shrink_0(),
                )
                .child(
                    Label::new("Saved")
                        .id("jobs.note.status")
                        .font_caption()
                        .text_color(healthy),
                )
                .into_any_element()
        } else {
            let text = match self.saved_at.filter(|_| !is_changed) {
                Some(at) => format!(
                    "Saved {}. Kept on {HERE}; never sent to a model.",
                    local_date_time(at)
                ),
                None => format!("Kept on {HERE} in Vani's state folder. Never sent to a model."),
            };
            Label::new(text)
                .id("jobs.note.status")
                .w_full()
                .font_caption()
                .text_color(secondary)
                .into_any_element()
        };
        v_flex()
            .w_full()
            .gap(px(6.))
            .card_style_with(12., 12., cx)
            .child(heading("jobs.note.title", "Private note", 2).font_headline())
            .child(
                Textarea::new(&self.text)
                    .aria_label("Private note")
                    .accessibility_id("jobs.note"),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    // In a narrow pane the count and the button go under it.
                    .child(
                        div()
                            .flex_grow_1()
                            .flex_shrink_1()
                            .flex_basis(px(220.))
                            .min_w_0()
                            .child(status),
                    )
                    .child(
                        Label::new(format!("{bytes} / {}", JobsClient::MAX_NOTE_BYTES))
                            .id("jobs.note.count")
                            .flex_shrink_0()
                            .font_caption()
                            .text_color(if is_over {
                                SemanticTone::Problem.foreground(cx)
                            } else {
                                secondary
                            }),
                    )
                    .child(
                        Button::new("jobs.note.save")
                            .outline()
                            .small()
                            .label(if self.is_saving {
                                "Saving…"
                            } else {
                                "Save Note"
                            })
                            .tooltip(format!(
                                "Save the note ({} while typing)",
                                crate::window_key_monitor::shortcut_text(super::SAVE_KEYS, cx)
                            ))
                            .disabled(!self.may_save(cx))
                            .on_click(cx.listener(|this, _, _, cx| this.save_if_changed(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for JobDetailNoteSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A window that is not the active one tells of no focus.
        self.focused
            .set(self.text.read(cx).focus_handle(cx).is_focused(window));
        let is_editing =
            self.is_open || self.focused.get() || !self.text.read(cx).value().is_empty();
        div()
            .w_full()
            .when(is_editing, |this| this.child(self.editor(cx)))
            .when(!is_editing, |this| this.child(self.prompt(cx)))
    }
}
