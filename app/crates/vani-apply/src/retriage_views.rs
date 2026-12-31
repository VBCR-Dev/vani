//! Ports `RetriageViews.swift`.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use time::OffsetDateTime;
use vani_kit::jobs::Job;
use vani_kit::retriage::{
    self, ManualTriage, RetriageCleared, RetriageClient, RetriageDryRun, RetriageFailure,
    RetriageResult,
};
use vani_kit::user_facing_error::UserFacingError;

use crate::AppModels;
use crate::accessibility_controls::{AccessibleSectionCard, AccessibleSpinner};
use crate::feedback_coordinator::InlineErrorBanner;
use crate::jobs_pieces::{Chip, helped};
use crate::model_work::Completion;
use crate::responsive_layout::{
    AdaptiveModalSheet, Sheet, SheetSize, close_sheet, is_sheet_open, open_sheet,
};
use crate::retriage_model::{RetriageModel, RetriageModelPhase};
use crate::vani_chrome::{SemanticTone, TextStyles};
use crate::window_key_monitor::shortcut_text;

/// The detail's card for a triaged posting: the stored manual reading (or that it is out of date), the action, and
/// the progress, comparison or error of the one re-triage that is in flight for this posting. The logic is
/// `RetriageModel` and `vani_kit::retriage`; this only draws it. Nothing for a posting no run has read.
#[derive(IntoElement)]
pub struct RetriageSection {
    pub job: Rc<Job>,
}

/// The key of "Re-triage posting": not used elsewhere in the app (Refresh and Run Now have R without Alt).
pub const RETRIAGE_SHORTCUT: &str = "secondary-alt-r";

fn model(cx: &App) -> Entity<RetriageModel> {
    cx.global::<AppModels>().jobs.read(cx).retriage.clone()
}

/// This posting's state; another posting's is not shown here.
fn phase_of(job: &Job, model: &RetriageModel) -> RetriageModelPhase {
    if model.phase().key() == Some(&job.key) {
        model.phase().clone()
    } else {
        RetriageModelPhase::Idle
    }
}

impl RetriageSection {
    /// Whether there is a card at all.
    pub fn is_shown(job: &Job, cx: &App) -> bool {
        !job.is_untriaged() && model(cx).read(cx).is_available()
    }

    /// Whether the action is on the screen and may be pressed, for its key.
    pub fn can_start(job: &Job, cx: &App) -> bool {
        let model = model(cx).read(cx);
        Self::is_shown(job, cx)
            && !is_working(&phase_of(job, model))
            && model.blocked_reason(job, cx).is_none()
    }

    pub fn start(job: &Job, cx: &mut App) {
        let jobs = cx.global::<AppModels>().jobs.clone();
        jobs.update(cx, |m, cx| m.start_retriage(job, cx));
    }
}

fn is_working(phase: &RetriageModelPhase) -> bool {
    use RetriageModelPhase::*;
    matches!(
        phase,
        Estimating { .. } | Confirming { .. } | Running { .. } | Clearing { .. }
    )
}

impl RenderOnce for RetriageSection {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        use RetriageModelPhase::*;
        let job = self.job;
        let holder = div()
            .id("retriage")
            .test_support()
            .role(Role::Group)
            .aria_label("Manual re-triage")
            .w_full();
        if !Self::is_shown(&job, cx) {
            return holder;
        }
        let phase = phase_of(&job, model(cx).read(cx));
        let stored = |cx: &App| job.manual_triage().map(|m| stored_reading(&job, &m, cx));
        let working = is_working(&phase);
        let state: Vec<AnyElement> = match phase {
            Idle => stored(cx).into_iter().collect(),
            Estimating { .. } => {
                vec![progress(
                    "Asking Vani what this would cost…",
                    "Nothing is spent yet.".into(),
                    true,
                    cx,
                )]
            }
            Confirming { .. } => {
                let detail = "Nothing is spent until you confirm.".to_owned();
                vec![progress(
                    "Waiting for your confirmation…",
                    detail,
                    false,
                    cx,
                )]
            }
            Running {
                cancelling: true, ..
            } => {
                let detail = "Vani is being stopped. If the triage model had already answered, its reading appears here.";
                vec![progress("Stopping…", detail.into(), false, cx)]
            }
            Running {
                cancelling: false, ..
            } => {
                let detail = format!(
                    "This can take up to {} s.",
                    RetriageClient::RUN_TIMEOUT.as_secs()
                );
                vec![progress("Asking the triage model…", detail, true, cx)]
            }
            Succeeded { result, at, .. } => vec![comparison(&result, at, cx)],
            Failed { failure, .. } => failure_view(&failure)
                .into_iter()
                .chain(stored(cx))
                .collect(),
            Clearing { .. } => vec![progress(
                "Clearing manual reading…",
                "Nothing is spent.".into(),
                false,
                cx,
            )],
            Cleared {
                result,
                relevance_before,
                ..
            } => vec![cleared_note(&result, relevance_before, cx)],
        };
        holder.child(
            AccessibleSectionCard::new("retriage.card", "Manual re-triage")
                .caption("manual: you confirm the cost first")
                .children(state)
                .when(!working, |this| this.child(action_row(&job, cx))),
        )
    }
}

/// The spinner, what is going on, and what it means for the owner.
fn progress(title: &'static str, detail: String, stoppable: bool, cx: &App) -> AnyElement {
    h_flex()
        .id("retriage.progress")
        .test_support()
        .role(Role::Group)
        .w_full()
        .gap(px(10.))
        .child(AccessibleSpinner::new("retriage.spinner", title))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(Label::new(title).id("title").w_full().font_body())
                .child(
                    Label::new(detail)
                        .id("detail")
                        .w_full()
                        .font_caption()
                        .text_secondary(cx),
                ),
        )
        .when(stoppable, |this| {
            this.child(
                Button::new("retriage.cancel")
                    .outline()
                    .small()
                    .label("Cancel")
                    .tooltip("Stop. Nothing more is asked or spent.")
                    .on_click(|_, _, cx| model(cx).update(cx, |m, cx| m.cancel(cx))),
            )
        })
        .into_any_element()
}

/// The heading of a reading: whose it is, and when.
fn reading_header(text: String) -> impl IntoElement {
    h_flex()
        .min_w_0()
        .gap(px(6.))
        .child(
            Icon::new(IconName::Sparkles)
                .with_size(px(14.))
                .flex_shrink_0(),
        )
        .child(
            Label::new(text)
                .id("header")
                .min_w_0()
                .font_subheadline()
                .font_semibold(),
        )
}

/// A name in its own column, and what it holds beside it.
pub(crate) fn value_row(title: impl Into<SharedString>, title_width: f32, cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap(px(12.))
        .font_callout()
        .child(
            div()
                .w(px(title_width))
                .flex_shrink_0()
                .text_right()
                .text_secondary(cx)
                .child(title.into()),
        )
}

/// The width of the names of the four questions.
const SLOT_WIDTH: f32 = 84.;

fn rule_notes(status: Option<&str>, cx: &App) -> Vec<Label> {
    let notes = retriage::rule_notes(status).into_iter();
    notes
        .map(|note| {
            Label::new(note)
                .id(note)
                .w_full()
                .font_caption()
                .text_secondary(cx)
        })
        .collect()
}

fn stored_reading(job: &Rc<Job>, m: &ManualTriage, cx: &App) -> AnyElement {
    let stale = retriage::stale_note(m);
    let is_busy = {
        let model = model(cx).read(cx);
        model.is_busy() || (model.other_busy)(cx)
    };
    let cleared = Rc::clone(job);
    v_flex()
        .id("retriage.stored")
        .test_support()
        .role(Role::Group)
        .w_full()
        .gap_2()
        // One that ranking ignores keeps its full contrast: its badge, its warning and its border tell it.
        .when(stale.is_some(), |this| {
            this.p_2().rounded(px(8.)).border_1().border_color(SemanticTone::Warning.border(cx))
        })
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(reading_header(retriage::header(m.at, m.model.as_deref(), OffsetDateTime::now_utc())))
                .when(stale.is_some(), |this| this.child(Chip::new("out of date", SemanticTone::Warning)))
                .child(div().flex_1())
                .child(
                    Button::new("retriage.clear")
                        .ghost()
                        .small()
                        .icon(IconName::CircleX)
                        .label("Clear")
                        .tooltip(
                            "Remove the stored manual reading. Ranking goes back to the readings it used before. Spends nothing.",
                        )
                        .disabled(is_busy)
                        .on_click(move |_, _, cx| ask_to_clear(&cleared, cx)),
                ),
        )
        .child(v_flex().w_full().gap_1().children(retriage::value_rows(m).into_iter().map(|row| {
            let value = Label::new(row.value.clone()).id(row.id()).flex_1().min_w_0();
            value_row(row.title(), SLOT_WIDTH, cx).child(value)
        })))
        .children(stale.map(|stale| {
            h_flex()
                .w_full()
                .items_start()
                .gap(px(6.))
                .semantic_foreground(SemanticTone::Warning, cx)
                .child(Icon::new(IconName::ClockAlert).with_size(px(13.)).mt(px(1.)).flex_shrink_0())
                .child(Label::new(stale).id("stale").flex_1().min_w_0().font_caption().semantic_foreground(SemanticTone::Warning, cx))
        }))
        .children(rule_notes(Some(&job.status), cx))
        .into_any_element()
}

fn ask_to_clear(job: &Rc<Job>, cx: &mut App) {
    let model = model(cx);
    let feedback = cx.global::<AppModels>().feedback.clone();
    let job = Rc::clone(job);
    feedback.update(cx, |f, cx| {
        f.confirm(
            "Clear manual reading?",
            "This removes the stored manual reading for this posting and returns ranking to the earlier readings. Running manual triage again later will spend from your daily budget.",
            "Clear Reading",
            Rc::new(move |cx| {
                model.update(cx, |m, cx| m.clear(&job, cx));
                Completion::ready(())
            }),
            cx,
        )
    });
}

fn done_button() -> Button {
    Button::new("retriage.done")
        .outline()
        .small()
        .label("Done")
        .on_click(|_, _, cx| model(cx).update(cx, |m, cx| m.dismiss(cx)))
}

fn comparison(result: &RetriageResult, at: OffsetDateTime, cx: &App) -> AnyElement {
    let (before, after) = (result.before.as_ref(), &result.after);
    let model = after.model.as_deref().or(result.model.as_deref());
    let secondary = cx.theme().muted_foreground;
    let scores = [
        retriage::score_line(
            "Relevance",
            before.and_then(|b| b.relevance),
            after.relevance,
        ),
        retriage::score_line("Priority", before.and_then(|b| b.priority), after.priority),
    ];
    v_flex()
        .id("retriage.result")
        .test_support()
        .role(Role::Group)
        .w_full()
        .gap(px(10.))
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .justify_between()
                .child(reading_header(retriage::header(
                    after.at.or(Some(at)),
                    model,
                    OffsetDateTime::now_utc(),
                )))
                .child(done_button()),
        )
        .child(v_flex().w_full().gap(px(6.)).children(
            retriage::diff_rows(before, after).into_iter().map(|row| {
                let said = format!(
                    "{}: {}, now {}, {}",
                    row.title(),
                    row.before,
                    row.after,
                    if row.changed { "changed" } else { "unchanged" }
                );
                let icon = if row.changed {
                    IconName::ArrowRight
                } else {
                    IconName::Equal
                };
                let tint = if row.changed {
                    SemanticTone::Accent.foreground(cx)
                } else {
                    secondary
                };
                value_row(row.title(), SLOT_WIDTH, cx)
                    .id(row.id())
                    .test_support()
                    .role(Role::Group)
                    .aria_label(said)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .flex_wrap()
                            .gap_x(px(10.))
                            .child(
                                div()
                                    .min_w_0()
                                    .when(row.changed, |this| this.text_color(secondary))
                                    .child(SharedString::from(row.before.clone())),
                            )
                            .child(
                                Icon::new(icon)
                                    .with_size(px(13.))
                                    .flex_shrink_0()
                                    .text_color(tint),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .when(row.changed, |this| this.font_semibold())
                                    .child(SharedString::from(row.after.clone())),
                            )
                            .when(row.changed, |this| {
                                this.child(Chip::new("changed", SemanticTone::Accent))
                            }),
                    )
            }),
        ))
        .children(
            scores
                .into_iter()
                .flatten()
                .map(|line| Label::new(line.clone()).id(line).font_callout()),
        )
        .child(
            Label::new(retriage::order_note(before, after))
                .id("order")
                .w_full()
                .font_caption()
                .text_secondary(cx),
        )
        .children(rule_notes(result.status.as_deref(), cx))
        .children(retriage::cost_summary(result.cost.as_ref()).map(|cost| {
            Label::new(cost)
                .id("cost")
                .w_full()
                .font_caption()
                .text_secondary(cx)
        }))
        .into_any_element()
}

fn cleared_note(result: &RetriageCleared, before: Option<f64>, cx: &App) -> AnyElement {
    let said = if result.had_manual == Some(false) {
        "There was no manual reading to clear."
    } else {
        "The manual reading was cleared."
    };
    v_flex()
        .id("retriage.cleared")
        .test_support()
        .role(Role::Group)
        .w_full()
        .gap(px(6.))
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(
                    Icon::new(IconName::CircleCheck)
                        .with_size(px(15.))
                        .flex_shrink_0(),
                )
                .child(Label::new(said).id("said").flex_1().min_w_0().font_body())
                .child(done_button()),
        )
        .children(
            retriage::score_line("Relevance", before, result.relevance)
                .map(|line| Label::new(line).id("relevance").font_callout()),
        )
        .child(
            Label::new("Nothing was spent.")
                .id("spent")
                .font_caption()
                .text_secondary(cx),
        )
        .into_any_element()
}

/// Nothing for a cancelled run that cost nothing.
fn failure_view(failure: &RetriageFailure) -> Option<AnyElement> {
    let text = retriage::error_text(failure, None)?;
    let error = UserFacingError::new(
        &text.message,
        None,
        text.can_retry,
        text.cost_note.as_deref(),
    );
    let banner = InlineErrorBanner::new("retriage.error", error)
        .silent()
        .when(text.can_retry, |b| {
            b.on_retry(|_, _, cx| model(cx).update(cx, |m, cx| m.retry(cx)))
        })
        .on_dismiss(|_, _, cx| model(cx).update(cx, |m, cx| m.dismiss(cx)));
    Some(banner.into_any_element())
}

fn action_row(job: &Rc<Job>, cx: &App) -> AnyElement {
    let reason = model(cx).read(cx).blocked_reason(job, cx);
    let label = if job.manual_triage().is_some() {
        "Re-run manual triage"
    } else {
        "Re-triage posting"
    };
    let help = reason.clone().unwrap_or_else(|| {
        format!(
            "Ask the triage model to read this posting again, with the same four questions ({}). It shows the cost first; nothing is spent until you confirm.",
            shortcut_text(RETRIAGE_SHORTCUT, cx)
        )
    });
    let started = Rc::clone(job);
    v_flex()
        .w_full()
        .items_start()
        .gap_1()
        .child(
            Button::new("retriage.start")
                .outline()
                .icon(IconName::Sparkles)
                .label(label)
                .tooltip(help)
                .disabled(reason.is_some())
                .on_click(move |_, _, cx| RetriageSection::start(&started, cx)),
        )
        .children(reason.map(|r| {
            Label::new(r)
                .id("retriage.reason")
                .w_full()
                .font_caption()
                .text_secondary(cx)
        }))
        .into_any_element()
}

/// Runs `action` on Enter, as Swift's `.keyboardShortcut(.defaultAction)`, unless a control of `content` has the
/// focus: Enter is then that control's own. `focus` takes the focus when the sheet opens.
pub(crate) fn enter_runs(
    focus: &FocusHandle,
    content: impl IntoElement,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let own = focus.clone();
    div()
        .size_full()
        .track_focus(focus)
        .child(content)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let key = &event.keystroke;
            if key.key == "enter"
                && !key.modifiers.modified()
                && !event.is_held
                && own.is_focused(window)
            {
                cx.stop_propagation();
                action(window, cx);
            }
        })
}

/// The cost confirmation: what it would cost, what is sent, and the only button that spends. It is up for as long as
/// the model waits for it.
pub struct RetriageConfirmSheet {
    /// What is asked; kept while the sheet closes.
    pending: Option<(String, RetriageDryRun)>,
    focus: FocusHandle,
}

impl RetriageConfirmSheet {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let retriage = model(cx);
        cx.observe_in(&retriage, window, |this, retriage, window, cx| {
            this.follow(&retriage, cx);
            if retriage.read(cx).confirming().is_none() {
                close_sheet(cx.entity_id(), window, cx);
            }
            cx.notify();
        })
        .detach();
        let mut this = Self {
            pending: None,
            focus: cx.focus_handle(),
        };
        this.follow(&retriage, cx);
        this
    }

    fn follow(&mut self, retriage: &Entity<RetriageModel>, cx: &App) {
        if let Some((key, dry)) = retriage.read(cx).confirming() {
            self.pending = Some((key.to_owned(), dry.clone()));
        }
    }

    /// Opens the sheet when the model waits for the owner's word and it is not up yet.
    pub fn present(sheet: &Entity<Self>, window: &mut Window, cx: &mut App) {
        if is_sheet_open(sheet.entity_id(), cx) || model(cx).read(cx).confirming().is_none() {
            return;
        }
        let retriage = model(cx);
        sheet.update(cx, |this, cx| this.follow(&retriage, cx));
        open_sheet(sheet, window, cx);
        sheet.read(cx).focus.clone().focus(window, cx);
    }
}

impl Sheet for RetriageConfirmSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(460., 360.)
    }

    fn dismiss(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        model(cx).update(cx, |m, cx| m.cancel(cx));
        true
    }
}

/// "Staff Engineer · Acme", without what is not known.
pub(crate) fn job_subtitle(job: &Job) -> String {
    [job.title.as_str(), job.company.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

impl Render for RetriageConfirmSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((key, dry)) = self.pending.clone() else {
            return div().into_any_element();
        };
        let confirmation = retriage::confirmation(&dry);
        let subtitle = {
            let jobs = cx.global::<AppModels>().jobs.read(cx);
            jobs.jobs().iter().find(|j| j.key == key).map(job_subtitle)
        };
        let can_confirm = confirmation.can_confirm;
        let confirm = |cx: &mut App| model(cx).update(cx, |m, cx| m.confirm(cx));
        let sheet = AdaptiveModalSheet::new("retriage.sheet", "Manual re-triage", self, cx)
            .when_some(subtitle, |this, subtitle| this.subtitle(subtitle))
            .dismiss_label("Cancel")
            .dismiss_id("retriage.sheetCancel")
            .child(helped(
                "retriage.costHelp",
                confirmation.price_source.unwrap_or_default(),
                Label::new(confirmation.cost_text)
                    .id("retriage.cost")
                    .w_full()
                    .font_body(),
            ))
            .child(
                Label::new(confirmation.sent_text)
                    .id("retriage.sent")
                    .w_full()
                    .font_callout()
                    .text_secondary(cx),
            )
            .children(confirmation.replaces_text.map(|text| {
                Label::new(text)
                    .id("retriage.replaces")
                    .w_full()
                    .font_callout()
                    .text_secondary(cx)
            }))
            .child(
                Label::new(format!(
                    "This spends from the same daily cap as drafts and the daily run. {}",
                    retriage::RULE_SEVEN
                ))
                .id("retriage.rule")
                .w_full()
                .font_caption()
                .text_secondary(cx),
            )
            .children(
                confirmation
                    .blocked_reason
                    .map(|reason| warning_line("retriage.blocked", reason, cx)),
            )
            .primary_action(
                Button::new("retriage.confirm")
                    .primary()
                    .label(format!(
                        "Ask {}",
                        retriage::display_model(dry.model.as_deref())
                    ))
                    .disabled(!can_confirm)
                    .on_click(move |_, _, cx| confirm(cx)),
            );
        enter_runs(&self.focus, sheet, move |_, cx| {
            if can_confirm {
                confirm(cx);
            }
        })
        .into_any_element()
    }
}

/// Why something is not offered, with its sign.
pub(crate) fn warning_line(id: &'static str, text: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .w_full()
        .items_start()
        .gap(px(6.))
        .semantic_foreground(SemanticTone::Warning, cx)
        .child(
            Icon::new(IconName::TriangleAlert)
                .with_size(px(15.))
                .mt(px(2.))
                .flex_shrink_0(),
        )
        // A label has its own colour.
        .child(
            Label::new(text)
                .id(id)
                .flex_1()
                .min_w_0()
                .font_callout()
                .semantic_foreground(SemanticTone::Warning, cx),
        )
}

#[cfg(test)]
mod tests;
