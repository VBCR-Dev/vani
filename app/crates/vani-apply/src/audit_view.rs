//! Ports `AuditView.swift`: the weekly Audit, one posting at a time, "would you apply?", one key each (Y, M, N, S).
//! Vani's own readings are hidden so they cannot sway the answer; the answers are the labels `vani relevance`
//! measures the ranking against.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    Keystroke, ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, px,
};
use vani_kit::audit::{AuditCard, AuditClient, AuditReason, AuditSession, AuditVerdict};
use vani_kit::user_facing_error::UserFacingError;

use crate::AppModels;
use crate::accessibility_controls::{AccessibleIconButton, InlineLoadingStatus, heading};
use crate::audit_model::AuditModel;
use crate::feedback_coordinator::InlineErrorBanner;
use crate::pipeline_board_view::{progress_bar, shown};
use crate::pipeline_view::pane_toolbar;
use crate::responsive_layout::wrap_layout;
use crate::vani_chrome::{PaneScroll, TextStyles, divider, pane_column_of};
use crate::window_key_monitor::{WindowKeyDownMonitor, WindowKeyFocus};

const COLUMN_WIDTH: f32 = 760.;

pub struct AuditView {
    model: Entity<AuditModel>,
    show_draw_options: bool,
    /// The buttons that ask why. Return on one of them is that button's.
    reasons: FocusHandle,
    takes: Rc<Cell<KeysTaken>>,
    _keys: WindowKeyDownMonitor,
    _observing: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum AuditKey {
    Verdict(AuditVerdict),
    Reason(Option<AuditReason>),
    Cancel,
}

/// What the keys do now, as of the last draw.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct KeysTaken {
    /// The verdict buttons are there to press.
    verdicts: bool,
    /// The buttons that ask why are.
    reasons: bool,
    /// The keyboard is on one of them.
    on_a_reason: bool,
}

impl KeysTaken {
    fn action(self, key: &Keystroke, focus: WindowKeyFocus) -> Option<AuditKey> {
        if focus.text_editing || focus.sheet || key.modifiers.modified() {
            return None;
        }
        if self.reasons {
            match key.key.as_str() {
                "enter" if !self.on_a_reason => return Some(AuditKey::Reason(None)),
                "escape" => return Some(AuditKey::Cancel),
                _ => {}
            }
        }
        let mut letters = key.key.chars();
        let letter = letters.next().filter(|_| letters.next().is_none())?;
        if self.reasons
            && let Some(reason) = AuditReason::ALL_CASES
                .into_iter()
                .find(|r| r.shortcut() == letter)
        {
            return Some(AuditKey::Reason(Some(reason)));
        }
        AuditVerdict::from_shortcut(letter)
            .filter(|_| self.verdicts)
            .map(AuditKey::Verdict)
    }
}

impl AuditView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = cx.global::<AppModels>().audit.clone();
        let takes = Rc::<Cell<KeysTaken>>::default();
        let keys = {
            let (takes, model) = (takes.clone(), model.clone());
            WindowKeyDownMonitor::new(
                window,
                cx,
                move |key, focus| takes.get().action(key, focus),
                move |key, _, cx| {
                    model.update(cx, |model, cx| match key {
                        AuditKey::Verdict(verdict) => drop(model.choose(verdict, cx)),
                        AuditKey::Reason(reason) => drop(model.give_reason(reason, cx)),
                        AuditKey::Cancel => model.cancel_reason(cx),
                    })
                },
            )
        };
        if model.read(cx).session().is_none() && !model.read(cx).loading() {
            drop(model.update(cx, |model, cx| model.start(cx)));
        }
        let observing = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            show_draw_options: false,
            reasons: cx.focus_handle(),
            takes,
            _keys: keys,
            _observing: observing,
        }
    }

    fn keys_taken(&self, window: &Window, cx: &App) -> KeysTaken {
        let model = self.model.read(cx);
        let open = !self.show_draw_options && !model.saving();
        KeysTaken {
            verdicts: open && verdict_blocked_reason(model).is_none(),
            reasons: open && model.load_error().is_none() && model.pending_verdict().is_some(),
            on_a_reason: self.reasons.contains_focused(window, cx),
        }
    }

    fn banners(&self, cx: &App) -> Vec<AnyElement> {
        let model = self.model.read(cx);
        let mut banners = Vec::new();
        if let Some(error) = model.impressions_error() {
            let (retry, dismiss) = (self.model.clone(), self.model.clone());
            let error = model
                .impressions_user_error()
                .cloned()
                .unwrap_or_else(|| retryable(error, true));
            banners.push(
                InlineErrorBanner::new("audit.impressions", error)
                    .on_retry(move |_, _, cx| {
                        drop(retry.update(cx, |m, cx| m.retry_impressions(cx)))
                    })
                    .on_dismiss(move |_, _, cx| {
                        dismiss.update(cx, |m, cx| m.dismiss_impressions_error(cx))
                    })
                    .into_any_element(),
            );
        }
        // The app's own alert says an answer that was not saved; without one, the pane does.
        if let Some(error) = model.answer_error().filter(|_| model.feedback.is_none()) {
            let dismiss = self.model.clone();
            let retry = model
                .answer_retry()
                .map(|retry| (retry, self.model.clone()));
            let banner =
                InlineErrorBanner::new("audit.answer_error", retryable(error, retry.is_some()))
                    .on_dismiss(move |_, _, cx| {
                        dismiss.update(cx, |m, cx| m.clear_answer_error(cx))
                    });
            banners.push(
                match retry {
                    Some((retry, model)) => banner.on_retry(move |_, _, cx| {
                        model.update(cx, |m, cx| m.clear_answer_error(cx));
                        drop(retry(cx));
                    }),
                    None => banner,
                }
                .into_any_element(),
            );
        }
        if !model.skipped().is_empty() {
            // What vani could not draw this week, in its own words: a skipped overlay is not an empty one.
            banners.push(
                v_flex()
                    .id("audit.skipped")
                    .test_support()
                    .w_full()
                    .gap(px(2.))
                    .children(
                        model
                            .skipped()
                            .iter()
                            .take(6)
                            .enumerate()
                            .map(|(ix, line)| {
                                Label::new(not_drawn(line))
                                    .id(SharedString::from(format!("audit.skipped.{ix}")))
                                    .font_caption()
                                    .text_secondary(cx)
                                    .line_clamp(2)
                                    .text_ellipsis()
                            }),
                    )
                    .into_any_element(),
            );
        }
        banners
    }

    fn draw_options(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let model = self.model.clone();
        Popover::new("audit.options")
            .anchor(Anchor::TopRight)
            .open(self.show_draw_options)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                this.show_draw_options = *open;
                cx.notify();
            }))
            .trigger(
                Button::new("audit.options.button")
                    .outline()
                    .icon(IconName::SlidersHorizontal)
                    .label("Draw options")
                    .tooltip(
                        "Configure disagreement, near-yes, and engineering picks for the next draw",
                    ),
            )
            .content(move |_, _, cx| draw_options(&model, cx))
    }

    fn start_button(&self, label: &'static str) -> Button {
        let model = self.model.clone();
        Button::new("audit.start")
            .outline()
            .label(label)
            .on_click(move |_, _, cx| drop(model.update(cx, |m, cx| m.start(cx))))
    }

    fn message(
        &self,
        title: &'static str,
        detail: String,
        button: &'static str,
        cx: &App,
    ) -> AnyElement {
        PaneScroll::new("audit.message")
            .column(pane_column_of(COLUMN_WIDTH).gap(px(10.)).items_start())
            .child(
                heading("audit.message.title", title, 1)
                    .font_title3()
                    .font_semibold(),
            )
            .child(
                Label::new(detail)
                    .id("audit.message.detail")
                    .selectable(true)
                    .max_w_full()
                    .text_secondary(cx),
            )
            .child(self.start_button(button))
            .into_any_element()
    }

    fn done(&self, session: &AuditSession, seed: Option<&str>, cx: &App) -> AnyElement {
        let draw = seed
            .map(|seed| format!(" (draw {seed})"))
            .unwrap_or_default();
        PaneScroll::new("audit.done")
            .column(pane_column_of(COLUMN_WIDTH).gap(px(10.)).items_start())
            .child(
                heading("audit.done.title", "Audit done", 1)
                    .font_title3()
                    .font_semibold(),
            )
            .child(
                Label::new(format!("{} answered{draw}", session.answered()))
                    .id("audit.done.answered")
                    .text_secondary(cx),
            )
            .child(wrap_layout(16.).children(AuditVerdict::ALL_CASES.map(|v| {
                Label::new(format!("{}: {}", v.title(), session.count(v)))
                    .id(SharedString::from(format!("audit.done.{}", v.raw_value())))
            })))
            .child(self.start_button("Check for More"))
            .into_any_element()
    }

    fn cards(&self, session: &AuditSession, seed: Option<&str>, cx: &App) -> AnyElement {
        let model = self.model.read(cx);
        let (answered, picks) = (session.answered(), session.picks().len());
        let loading = |model: &AuditModel| {
            if let Some(error) = model.card_error() {
                let again = self.model.clone();
                return v_flex()
                    .id("audit.card_error")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        Label::new(
                            "This posting could not be read, and it cannot be judged unseen.",
                        )
                        .id("audit.card_error.title")
                        .font_medium(),
                    )
                    .child(
                        Label::new(error.to_owned())
                            .id("audit.card_error.detail")
                            .selectable(true)
                            .max_w_full()
                            .font_caption()
                            .text_secondary(cx),
                    )
                    .child(
                        Button::new("audit.card.retry")
                            .outline()
                            .label("Try Again")
                            .on_click(move |_, _, cx| {
                                drop(again.update(cx, |m, cx| m.load_card(cx)))
                            }),
                    )
                    .into_any_element();
            }
            h_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .justify_center()
                .child(InlineLoadingStatus::new(
                    "audit.card.loading",
                    "Loading posting",
                ))
                .into_any_element()
        };
        pane_column_of(COLUMN_WIDTH)
            .h_full()
            .gap(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .gap_2()
                    .child(heading("audit.title", "Weekly audit", 1).font_headline())
                    .children(seed.map(|seed| Label::new(seed.to_owned()).id("audit.seed").text_secondary(cx)))
                    .child(div().flex_1())
                    .child(Label::new(session.position()).id("audit.position").text_secondary(cx)),
            )
            .child(
                progress_bar("audit.progress", answered as i64, picks as i64)
                    .accessibility_label(format!("Audit progress, {answered} of {picks} answered")),
            )
            .child(match model.card() {
                Some(card) => card_body(card, cx).into_any_element(),
                None => loading(model),
            })
            .child(self.verdicts(cx))
            .children(model.pending_verdict().map(|pending| self.reason_row(pending, cx)))
            .child(
                Label::new("Would you apply to this posting? Vani's own reading is hidden so it cannot sway you.")
                    .id("audit.question")
                    .flex_shrink_0()
                    .font_caption()
                    .text_secondary(cx),
            )
            .into_any_element()
    }

    fn verdicts(&self, cx: &App) -> impl IntoElement + use<> {
        let model = self.model.read(cx);
        let off = model.card().is_none() || model.saving();
        h_flex()
            .id("audit.verdicts")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .gap(px(10.))
            .children(AuditVerdict::ALL_CASES.map(|v| {
                let model = self.model.clone();
                let key = v.shortcut().to_ascii_uppercase();
                Button::new(SharedString::from(format!(
                    "audit.verdict.{}",
                    v.raw_value()
                )))
                .outline()
                .large()
                .flex_1()
                .label(format!("{}  {key}", v.title()))
                .tooltip(format!("Keyboard shortcut {key}"))
                .disabled(off)
                .on_click(move |_, _, cx| drop(model.update(cx, |m, cx| m.choose(v, cx))))
            }))
    }

    /// What kept a maybe or a no from a yes: one digit each, Return for no reason, Escape to take the verdict back. The
    /// answer is written only from here.
    fn reason_row(&self, verdict: AuditVerdict, cx: &App) -> impl IntoElement + use<> {
        let saving = self.model.read(cx).saving();
        let give = |id: String, label: String, help: String, reason: Option<AuditReason>| {
            let model = self.model.clone();
            Button::new(SharedString::from(id))
                .outline()
                .label(label)
                .tooltip(help)
                .disabled(saving)
                .on_click(move |_, _, cx| drop(model.update(cx, |m, cx| m.give_reason(reason, cx))))
        };
        let cancel = self.model.clone();
        v_flex()
            .id("audit.reasons")
            .test_support()
            .track_focus(&self.reasons)
            .role(Role::Group)
            .w_full()
            .flex_shrink_0()
            .gap(px(6.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(cx.theme().muted)
            .child(
                Label::new(format!("{}: what kept it from a yes?", verdict.title()))
                    .id("audit.reasons.title")
                    .font_subheadline()
                    .font_medium(),
            )
            .child(
                wrap_layout(8.)
                    .children(AuditReason::ALL_CASES.map(|r| {
                        let key = r.shortcut();
                        give(
                            format!("audit.reason.{}", r.raw_value()),
                            format!("{}  {key}", r.title()),
                            format!("Keyboard shortcut {key}"),
                            Some(r),
                        )
                    }))
                    .child(give(
                        "audit.reason.none".to_owned(),
                        "No reason".to_owned(),
                        "Keyboard shortcut Return".to_owned(),
                        None,
                    ))
                    .child(
                        Button::new("audit.reason.cancel")
                            .ghost()
                            .label("Cancel")
                            .tooltip("Keyboard shortcut Escape")
                            .disabled(saving)
                            .on_click(move |_, _, cx| {
                                cancel.update(cx, |m, cx| m.cancel_reason(cx))
                            }),
                    ),
            )
    }

    fn content(&self, cx: &App) -> AnyElement {
        let model = self.model.read(cx);
        let waiting = |message: &str| {
            pane_column_of(COLUMN_WIDTH)
                .child(InlineLoadingStatus::new("audit.loading", message))
                .into_any_element()
        };
        if let Some(error) = model.load_error() {
            return self.message(
                "The audit could not be read",
                error.to_owned(),
                "Try Again",
                cx,
            );
        }
        match model.session() {
            None if model.loading() => waiting("Drawing this week's postings…"),
            None => waiting("Loading audit"),
            Some(session) if session.picks().is_empty() => self.message(
                "Nothing to audit",
                "Every posting in the scored and dropped pools has an answer already.".to_owned(),
                "Check Again",
                cx,
            ),
            Some(session) if session.is_done() => self.done(session, model.seed(), cx),
            Some(session) => self.cards(session, model.seed(), cx),
        }
    }
}

impl Render for AuditView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.takes.set(self.keys_taken(window, cx));
        let banners = self.banners(cx);
        v_flex()
            .size_full()
            .child(pane_toolbar("Audit", cx).child(self.draw_options(cx)))
            .children(banners.into_iter().map(|banner| {
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px_5()
                    .py(px(6.))
                    .child(banner)
            }))
            .child(div().flex_1().min_h_0().w_full().child(self.content(cx)))
    }
}

/// When the pane's buttons are there to press, and why not when they are not.
pub fn defaults_blocked_reason(model: &AuditModel) -> Option<&'static str> {
    if model.loading() {
        return Some("The audit is being drawn.");
    }
    model
        .chosen()
        .is_empty()
        .then_some("The picks are already vani's defaults.")
}

/// A draw is offered by "Try Again", "Check Again" and "Check for More", never over cards still to answer.
pub fn draw_blocked_reason(model: &AuditModel) -> Option<&'static str> {
    if model.loading() {
        return Some("The audit is being drawn.");
    }
    if model.saving() {
        return Some("An answer is being saved.");
    }
    if model.load_error().is_some() {
        return None;
    }
    let Some(session) = model.session() else {
        return Some("The audit is still loading.");
    };
    (!session.picks().is_empty() && !session.is_done()).then_some(
        "This draw still has postings to answer; a new one is offered once they are done.",
    )
}

pub fn verdict_blocked_reason(model: &AuditModel) -> Option<String> {
    if model.load_error().is_some() {
        return Some("The audit could not be read.".to_owned());
    }
    if model.session().is_none_or(|s| s.current().is_none()) {
        return Some("There is no posting to judge.".to_owned());
    }
    if model.card().is_none() {
        return Some(
            model
                .card_error()
                .unwrap_or("The posting is still being read.")
                .to_owned(),
        );
    }
    model
        .saving()
        .then(|| "An answer is being saved.".to_owned())
}

fn retryable(message: &str, can_retry: bool) -> UserFacingError {
    UserFacingError::new(message, None, can_retry, None)
}

/// One line vani could not draw, cut to its first 300 characters.
fn not_drawn(line: &str) -> String {
    format!(
        "Not drawn: {}",
        shown(line).chars().take(300).collect::<String>()
    )
}

fn draw_options(model: &Entity<AuditModel>, cx: &App) -> impl IntoElement + use<> {
    let m = model.read(cx);
    let off = m.loading();
    let blocked = defaults_blocked_reason(m);
    let defaults = model.clone();
    v_flex()
        .id("audit.options.panel")
        .test_support()
        .w(px(300.))
        .gap_3()
        .child(heading("audit.options.title", "Draw options", 2).font_headline())
        .child(stepper(
            model,
            "audit.options.disagree",
            "Disagreement picks",
            (m.disagree(), m.max_disagree()),
            "Postings a teacher model wants that the engine dropped or ranked low, added to the next draw. Vani skips them, and says why, until the teacher has read the postings. Their answers stay out of every estimate.".to_owned(),
            off,
            AuditModel::set_disagree,
        ))
        .child(stepper(
            model,
            "audit.options.neighbours",
            "Near your yeses",
            (m.neighbours(), m.max_neighbours()),
            format!("Postings nearest the ones you answered yes, added to the next draw. Vani skips them, and says why, until nearness orders your answers better than titles do. With the disagreement picks, at most {}. Their answers stay out of every estimate.", AuditClient::MAX_DISAGREE),
            off,
            AuditModel::set_neighbours,
        ))
        .child(stepper(
            model,
            "audit.options.engineering",
            "Engineering picks",
            (m.engineering(), AuditClient::MAX_ENGINEERING),
            "Random engineering-titled postings, kept and dropped, added to the next draw. Their answers score the auditor but stay out of the ranking estimates and the weight fit.".to_owned(),
            off,
            AuditModel::set_engineering,
        ))
        .child(divider(cx))
        .child(h_flex().w_full().justify_end().child(
            Button::new("audit.options.defaults")
                .outline()
                .label("Vani's Defaults")
                .tooltip(blocked.map_or_else(
                    || format!("Forget the picks set here and use vani's own defaults: {} disagreement, {} near your yeses, {} engineering. Every one is on by default.", AuditClient::DEFAULT_DISAGREE, AuditClient::DEFAULT_NEIGHBOURS, AuditClient::DEFAULT_ENGINEERING),
                    str::to_owned,
                ))
                .disabled(blocked.is_some())
                .on_click(move |_, _, cx| defaults.update(cx, |m, cx| m.use_vani_defaults(cx))),
        ))
}

fn stepper(
    model: &Entity<AuditModel>,
    id: &'static str,
    title: &'static str,
    (value, max): (i64, i64),
    help: String,
    off: bool,
    set: fn(&mut AuditModel, i64, &mut Context<AuditModel>),
) -> impl IntoElement {
    let part = |name: &str| SharedString::from(format!("{id}.{name}"));
    let step = |name: &str, label: &str, icon: IconName, to: i64| {
        let model = model.clone();
        AccessibleIconButton::new(
            part(name),
            format!("{label} {}", title.to_lowercase()),
            icon,
        )
        .bordered()
        .disabled(off || !(0..=max).contains(&to))
        .on_click(move |_, _, cx| model.update(cx, |m, cx| set(m, to, cx)))
    };
    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .gap_1()
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(help.clone()).build(window, cx)
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Label::new(format!("{title}: {value}")).id(part("value"))),
        )
        .child(step("less", "Fewer", IconName::Minus, value - 1))
        .child(step("more", "More", IconName::Plus, value + 1))
}

/// Untrusted board text, shown as plain text and never as Markdown or a link. All of it scrolls, the title too: in a low
/// window the buttons stay on the screen and the card takes what is left.
fn card_body(card: &AuditCard, cx: &App) -> impl IntoElement + use<> {
    let description = Label::new(
        card.description
            .clone()
            .unwrap_or_else(|| "No description.".to_owned()),
    )
    .id("audit.card.description")
    .selectable(true);
    let title = div()
        .id("audit.card.title")
        .test_support()
        .role(Role::Heading)
        .aria_level(2)
        .aria_label(card.title.clone())
        .font_title2()
        .font_semibold()
        .child(Label::new(card.title.clone()).selectable(true));
    let body = v_flex()
        .w_full()
        .flex_shrink_0()
        .pr_3()
        .gap(px(6.))
        .child(title)
        .child(
            Label::new(card.company.clone())
                .id("audit.card.company")
                .font_title3(),
        )
        .children(card.location.clone().map(|place| {
            Label::new(place)
                .id("audit.card.location")
                .text_secondary(cx)
        }))
        .child(divider(cx))
        .child(if card.description.is_none() {
            description.text_secondary(cx)
        } else {
            description
        });
    div()
        .id("audit.card")
        .test_support()
        .role(Role::Group)
        .flex_1()
        .min_h_0()
        .w_full()
        .child(
            // Another posting starts at its top.
            div()
                .id(SharedString::from(format!(
                    "audit.card.scroll.{}",
                    card.key
                )))
                .size_full()
                .overflow_y_scrollbar()
                .child(body),
        )
}

#[cfg(test)]
mod tests;
