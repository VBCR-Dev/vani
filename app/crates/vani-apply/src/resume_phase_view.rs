//! The progress, result or error of the one resume step in flight for a posting (`ResumeStudioModel::phase`), drawn the
//! same in the detail pane's card and in the Studio window: nothing for another posting's step. And the line, note and
//! chip shapes the résumé views share.

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AnyView, App, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderOnce, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};
use vani_kit::jobs::Job;
use vani_kit::resume_card::{self, ResumeUseAction};
use vani_kit::resume_studio::{ResumeFailure, ResumeSaved, ResumeStudioClientTimeouts};
use vani_kit::resume_studio_words::{self as words, ResumeOffer};

use crate::accessibility_controls::heading;
use crate::resume_studio_model::{ResumeStudioModel, ResumeStudioModelPhase as Phase};
use crate::vani_chrome::{Chrome as _, SemanticTone, TextStyles as _};

// MARK: - Shared shapes

/// A small word on a tone's surface.
pub(crate) fn chip(text: impl Into<SharedString>, tone: SemanticTone, cx: &App) -> gpui_kit::Div {
    div()
        .flex_shrink_0()
        .max_w_full()
        .px(px(6.))
        .py(px(2.))
        .rounded_full()
        .semantic_surface(tone, false, cx)
        .semantic_foreground(tone, cx)
        .font_caption()
        .child(
            Label::new(text)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
        )
}

/// The same with a tooltip that says more.
pub(crate) fn chip_with_help(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    tone: SemanticTone,
    help: impl Into<SharedString>,
    cx: &App,
) -> impl IntoElement {
    let help = help.into();
    chip(text, tone, cx).id(id).when(!help.is_empty(), |this| {
        this.tooltip(move |window, cx| help_tooltip(help.clone(), window, cx))
    })
}

/// A quiet line that wraps.
pub(crate) fn note(text: impl Into<SharedString>, cx: &App) -> Label {
    Label::new(text).min_w_0().font_caption().text_secondary(cx)
}

/// The same in a tone.
pub(crate) fn toned_note(text: impl Into<SharedString>, tone: SemanticTone, cx: &App) -> Label {
    Label::new(text)
        .min_w_0()
        .font_caption()
        .semantic_foreground(tone, cx)
}

/// An icon beside text that wraps. The icon's tone is said by the text too.
pub(crate) fn line(
    icon: IconName,
    tone: SemanticTone,
    text: impl Into<SharedString>,
    cx: &App,
) -> gpui_kit::Div {
    line_with(icon, tone, Label::new(text), cx)
}

/// The same with the text in the icon's tone.
pub(crate) fn toned_line(
    icon: IconName,
    tone: SemanticTone,
    text: impl Into<SharedString>,
    cx: &App,
) -> gpui_kit::Div {
    line_with(
        icon,
        tone,
        Label::new(text).semantic_foreground(tone, cx),
        cx,
    )
}

fn line_with(icon: IconName, tone: SemanticTone, text: Label, cx: &App) -> gpui_kit::Div {
    h_flex()
        .min_w_0()
        .items_start()
        .gap(px(6.))
        .child(
            Icon::new(icon)
                .with_size(px(16.))
                .flex_shrink_0()
                .mt(px(2.))
                .text_color(tone.foreground(cx)),
        )
        .child(text.selectable(true).flex_1().min_w_0())
}

/// What went wrong, as `line` with a warning sign.
pub(crate) fn warning_line(text: impl Into<SharedString>, cx: &App) -> gpui_kit::Div {
    line(IconName::TriangleAlert, SemanticTone::Warning, text, cx)
}

/// A group that is found and read by its id.
pub(crate) fn group(
    id: impl Into<ElementId>,
) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    v_flex()
        .id(id)
        .test_support()
        .role(Role::Group)
        .w_full()
        .min_w_0()
}

/// A tooltip whose text wraps: the stock one is a single line, which runs out of a small window.
pub(crate) fn help_tooltip(
    text: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    let text = text.into();
    Tooltip::element(move |_, _| div().max_w(px(360.)).child(text.clone())).build(window, cx)
}

/// A plain button of the résumé views, with what it does in its tooltip.
pub(crate) fn plain_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    help: impl Into<SharedString>,
) -> Button {
    let help = help.into();
    Button::new(id)
        .outline()
        .small()
        .label(label)
        .when(!help.is_empty(), |b| b.tooltip(help))
}

/// A spinner beside what is running and what to expect of it.
pub(crate) fn progress_line(title: &str, detail: &str, cx: &App) -> gpui_kit::Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(10.))
        .child(
            div().mt(px(2.)).flex_shrink_0().child(
                Spinner::new()
                    .with_size(px(16.))
                    .color(cx.theme().muted_foreground),
            ),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(Label::new(title.to_owned()).min_w_0())
                .child(note(detail.to_owned(), cx)),
        )
}

// MARK: - The phase

/// The view that shows it observes the model; this only reads it.
#[derive(IntoElement)]
pub struct ResumePhaseView {
    job: Job,
    resume: Entity<ResumeStudioModel>,
}

impl ResumePhaseView {
    pub fn new(job: Job, resume: Entity<ResumeStudioModel>) -> Self {
        Self { job, resume }
    }

    /// Whether there is anything to show for this posting.
    pub fn is_shown(key: &str, resume: &Entity<ResumeStudioModel>, cx: &App) -> bool {
        resume.read(cx).phase().key() == Some(key)
    }

    fn button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        help: &'static str,
        press: impl Fn(&mut ResumeStudioModel, &Job, &mut gpui_kit::Context<ResumeStudioModel>)
        + 'static,
    ) -> Button {
        let (job, resume) = (self.job.clone(), self.resume.clone());
        plain_button(id, label, help)
            .on_click(move |_, _, cx| resume.update(cx, |m, cx| press(m, &job, cx)))
    }

    fn progress(&self, title: &str, detail: &str, stoppable: bool, cx: &App) -> AnyElement {
        group("resume.progress")
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(progress_line(title, detail, cx))
                    .when(stoppable, |this| {
                        let help = "Stop. Nothing more is asked or spent.";
                        this.child(
                            self.button("resume.cancel", "Cancel", help, |m, _, cx| m.cancel(cx)),
                        )
                    }),
            )
            .into_any_element()
    }

    fn done(&self) -> Button {
        self.button("resume.done", "Done", "", |m, _, cx| m.dismiss(cx))
    }

    fn built(&self, saved: &ResumeSaved, cx: &App) -> AnyElement {
        let v = &saved.version;
        let dropped = v.unverified_dropped.join(", ");
        group("resume.built")
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        line(IconName::FileCheck, SemanticTone::Healthy, words::saved_line(saved), cx)
                            .flex_1()
                            .font_subheadline()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD),
                    )
                    .child(self.done()),
            )
            .children(words::cost_line(v.cost.as_ref()).map(|cost| note(cost, cx)))
            .children(v.notes.iter().map(|n| toned_note(n.clone(), SemanticTone::Warning, cx)))
            .when(!v.unverified_dropped.is_empty(), |this| {
                this.child(note(format!("Left off: a figure the validator does not back ({dropped})."), cx))
            })
            .map(|this| match resume_card::use_action_for_saved(v, false) {
                ResumeUseAction::Available { .. } => {
                    let version = v.version;
                    this.child(h_flex().child(self.button(
                        "resume.useBuilt",
                        format!("Use v{version} for this job"),
                        "Check this version afresh, then save it for the browsers under this job's addresses.",
                        move |m, job, cx| m.r#use(job, version, cx),
                    )))
                }
                ResumeUseAction::Blocked { reason, .. } => this.child(note(reason, cx)),
                _ => this,
            })
            .into_any_element()
    }

    fn used(&self, version: i64, said: &str, cx: &App) -> AnyElement {
        group("resume.used")
            .gap(px(6.))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        toned_line(
                            IconName::CircleCheck,
                            SemanticTone::Healthy,
                            format!("v{version} is in use for this job."),
                            cx,
                        )
                        .flex_1(),
                    )
                    .child(self.done()),
            )
            .child(note(said.to_owned(), cx))
            .child(note(
                "Open the application page and press Fill in the Vani Apply extension: it attaches this resume.",
                cx,
            ))
            .into_any_element()
    }

    fn failure(&self, failure: &ResumeFailure, cx: &App) -> AnyElement {
        // The owner stopped it: nothing went wrong.
        let Some(text) = words::failure(failure, None) else {
            return div().into_any_element();
        };
        group("resume.error")
            .gap(px(6.))
            .child(warning_line(text.message, cx))
            .children(text.cost_note.map(|cost| Label::new(cost).min_w_0().font_callout()))
            .child(
                h_flex()
                    .gap_2()
                    .map(|this| match text.offer {
                        Some(offer) => this.child(self.offer(offer)),
                        None if text.can_retry => this.child(self.button(
                            "resume.retry",
                            "Retry",
                            "Try the step again. A build asks for the cost again and you confirm before anything is \
                             spent.",
                            |m, _, cx| m.retry(cx),
                        )),
                        None => this,
                    })
                    .child(self.button("resume.dismiss", "Dismiss", "", |m, _, cx| m.dismiss(cx))),
            )
            .into_any_element()
    }

    fn offer(&self, offer: ResumeOffer) -> Button {
        let (id, label, help) = match offer {
            ResumeOffer::Revalidate => (
                "resume.revalidate",
                "Revalidate",
                "Drop what your knowledge base no longer vouches for and rebuild the page. No model, nothing is spent.",
            ),
            ResumeOffer::BuildAgain => (
                "resume.buildAgain",
                "Build again…",
                "Ask for the cost again. You confirm before anything is spent.",
            ),
            ResumeOffer::BuildBase => (
                "resume.buildBaseAnyway",
                "Build base anyway…",
                "Asks for the estimate again; the choice to build your base selection without the model is on that \
                 confirmation.",
            ),
        };
        self.button(id, label, help, move |m, job, cx| m.take(offer, job, cx))
    }
}

impl RenderOnce for ResumePhaseView {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let model = self.resume.read(cx);
        // This posting's state; another posting's is not shown here.
        let phase = if model.phase().key() == Some(&self.job.key) {
            model.phase().clone()
        } else {
            Phase::Idle
        };
        match phase {
            Phase::Idle => div().into_any_element(),
            Phase::Estimating { .. } => self.progress(
                "Asking Vani what this would cost…",
                "Nothing is spent yet.",
                true,
                cx,
            ),
            Phase::Confirming { .. } => self.progress(
                "Waiting for your confirmation…",
                "Nothing is spent until you confirm.",
                false,
                cx,
            ),
            Phase::Building {
                allow_base,
                cancelling,
                ..
            } => {
                let asking = match model.active_redraft() {
                    Some(redraft) => {
                        format!("Asking {} to redraft v{}…", words::MODEL_NAME, redraft.from)
                    }
                    None => format!("Asking {}…", words::MODEL_NAME),
                };
                let title = match (cancelling, allow_base) {
                    (true, _) => "Stopping…",
                    (_, true) => "Building the base selection…",
                    _ => &asking,
                };
                let minutes = ResumeStudioClientTimeouts::STANDARD.build.as_secs() / 60;
                let detail = if cancelling {
                    "Vani is being stopped. A version saved a moment before the stop still appears here.".to_owned()
                } else {
                    format!("This can take up to {minutes} minutes. Stop keeps nothing half-made.")
                };
                self.progress(title, &detail, !cancelling, cx)
            }
            Phase::Revalidating {
                version,
                cancelling,
                ..
            } => {
                let title = if cancelling {
                    "Stopping…".to_owned()
                } else {
                    format!("Revalidating v{version}…")
                };
                let detail = "Dropping what your knowledge base no longer vouches for, then fitting the page. Nothing is \
                              spent.";
                self.progress(&title, detail, !cancelling, cx)
            }
            Phase::Using { version, .. } => self.progress(
                &format!("Checking v{version} and saving it for the browsers…"),
                "A version that is out of date or could not be checked is refused.",
                false,
                cx,
            ),
            Phase::Built { saved, .. } => self.built(&saved, cx),
            Phase::Used { version, note, .. } => self.used(version, &note, cx),
            Phase::Failed { failure, .. } => self.failure(&failure, cx),
        }
    }
}

/// A small heading with an icon, for a part of a card.
pub(crate) fn part_heading(
    id: impl Into<ElementId>,
    icon: IconName,
    title: impl Into<SharedString>,
    tone: Option<SemanticTone>,
    cx: &App,
) -> impl IntoElement {
    h_flex()
        .gap(px(6.))
        .font_subheadline()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .when_some(tone, |this, tone| this.semantic_foreground(tone, cx))
        .child(Icon::new(icon).with_size(px(15.)).flex_shrink_0())
        .child(heading(id, title, 3))
}

#[cfg(test)]
mod tests;
