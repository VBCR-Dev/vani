//! Ports `ResumeViews.swift`.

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
    ParentElement, Render, Role, StatefulInteractiveElement, Styled, Window, div, px,
};
use vani_kit::jobs::Job;
use vani_kit::resume_card::{self, ResumeCard, ResumeCardKind, ResumeKnowledge, ResumeUseAction};
use vani_kit::resume_studio::ResumeDryRun;
use vani_kit::resume_studio_words::{
    self as words, ResumeCheckLevel, ResumeCheckWord, ResumeOffer,
};

use crate::AppModels;
use crate::accessibility_controls::{AccessibleSectionCard, InlineLoadingStatus};
use crate::cover_letter_model::CoverLetterModel;
use crate::external;
use crate::feedback_coordinator::InlineErrorBanner;
use crate::jobs_model::JobsModel;
use crate::jobs_pieces::{Chip, helped};
use crate::model_work::{Completion, run};
use crate::responsive_layout::{
    AdaptiveModalSheet, Sheet, SheetSize, close_sheet, is_sheet_open, open_sheet, wrap_layout,
};
use crate::resume_phase_view::ResumePhaseView;
use crate::resume_studio_model::{ResumeStudioModel, ResumeStudioModelPhase};
use crate::retriage_views::{enter_runs, job_subtitle, warning_line};
use crate::vani_chrome::{SemanticTone, TextStyles};
use crate::window_key_monitor::shortcut_text;

/// The key of "Build tailored resume…", used nowhere else in the app.
pub const RESUME_SHORTCUT: &str = "secondary-alt-b";

/// What opens a PDF on this system.
const PREVIEW: &str = if cfg!(target_os = "macos") {
    "Open in Preview"
} else {
    "Open the PDF"
};
const PREVIEW_HELP: &str = if cfg!(target_os = "macos") {
    "Open this version's PDF in Preview and check it before you use it."
} else {
    "Open this version's PDF in your PDF viewer and check it before you use it."
};

fn jobs(cx: &App) -> Entity<JobsModel> {
    cx.global::<AppModels>().jobs.clone()
}

fn resume(cx: &App) -> Entity<ResumeStudioModel> {
    jobs(cx).read(cx).resume.clone()
}

fn cover(cx: &App) -> Entity<CoverLetterModel> {
    jobs(cx).read(cx).cover.clone()
}

/// The detail's "Tailored resume" card: the job's current version in honest words (what ran and what did not), the
/// action that is next, and the progress, result or error of the one resume step in flight for this posting. The
/// logic is `ResumeStudioModel`, `resume_card` and `resume_studio_words`; this only draws it.
pub struct ResumeSection {
    job: Rc<Job>,
    previewing: bool,
    preview_error: Option<String>,
}

impl ResumeSection {
    pub fn new(job: Rc<Job>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        // Its changes and those of `resume` and `cover`, which it passes on.
        cx.observe(&jobs(cx), |_, _, cx| cx.notify()).detach();
        Self {
            job,
            previewing: false,
            preview_error: None,
        }
    }

    pub fn set_job(&mut self, job: Rc<Job>, cx: &mut Context<Self>) {
        self.job = job;
        cx.notify();
    }

    fn summary_view(&self, card: &ResumeCard, cx: &App) -> AnyElement {
        match &card.kind {
            ResumeCardKind::None => Label::new(
                "No tailored resume yet. A build picks the bullets from your knowledge base that answer this posting.",
            )
            .id("resume.none")
            .w_full()
            .font_callout()
            .text_secondary(cx)
            .into_any_element(),
            ResumeCardKind::Unreadable(why) => {
                let sign = Icon::new(IconName::TriangleAlert).with_size(px(15.)).mt(px(2.)).flex_shrink_0();
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(6.))
                    .child(sign.text_color(SemanticTone::Warning.foreground(cx)))
                    .child(Label::new(why.clone()).id("resume.unreadable").flex_1().min_w_0().font_body())
                    .into_any_element()
            }
            ResumeCardKind::Ready => v_flex()
                .w_full()
                .gap(px(6.))
                .children(card.headline.clone().map(|headline| {
                    let word = |id, word: &ResumeCheckWord| {
                        Chip::new(word.short.clone(), tone(word.level)).help(id, word.long.clone())
                    };
                    wrap_layout(6.)
                        .id("resume.current")
                        .test_support()
                        .role(Role::Group)
                        .child(Label::new(headline).id("headline").font_subheadline().font_semibold())
                        .children(card.fit.as_ref().map(|w| word("fit", w)))
                        .children(card.eligibility.as_ref().map(|w| word("eligibility", w)))
                        .children(card.source_text.clone().map(|text| Chip::new(text, SemanticTone::Neutral)))
                }))
                .children(
                    card.used_line.clone().map(|used| Label::new(used).id("resume.usedLine").w_full().font_callout()),
                )
                .when_some(blocked_words(&card.r#use), |this, reason| {
                    let reason = Label::new(reason).id("resume.blockedReason").w_full();
                    this.child(reason.font_caption().text_secondary(cx))
                })
                .into_any_element(),
        }
    }

    fn action_row(&self, card: &ResumeCard, cx: &mut Context<Self>) -> AnyElement {
        let job = &self.job;
        let reason = jobs(cx).read(cx).resume_build_blocker(job, cx);
        // The unreadable card already says why; the button's tooltip repeats it.
        let shown_reason = reason
            .clone()
            .filter(|_| !matches!(card.kind, ResumeCardKind::Unreadable(_)));
        let is_ready = card.kind == ResumeCardKind::Ready;
        let help = reason.clone().unwrap_or_else(|| {
            format!(
                "Ask {} to pick this posting's bullets ({}). It shows the cost first; nothing is spent until you confirm.",
                words::MODEL_NAME,
                shortcut_text(RESUME_SHORTCUT, cx)
            )
        });
        let has_studio = resume(cx).read(cx).open_studio.is_some();
        let pages = jobs(cx)
            .read(cx)
            .resume_knowledge(job)
            .summary()
            .map_or(0, |s| s.pages);
        let (started, studio) = (Rc::clone(job), Rc::clone(job));
        let row = wrap_layout(8.)
            .child(
                Button::new("resume.start")
                    .outline()
                    .small()
                    .icon(IconName::FileCog)
                    .label(if is_ready { "Build again…" } else { "Build tailored resume…" })
                    .tooltip(help)
                    .disabled(reason.is_some())
                    .on_click(move |_, _, cx| jobs(cx).update(cx, |m, cx| m.start_resume(&started, cx))),
            )
            .children(self.use_button(card, cx))
            .children(self.letter_buttons(cx))
            // A version never fitted to pages has no PDF to open.
            .when(is_ready && card.current_version > 0 && pages > 0, |this| {
                this.child(
                    Button::new("resume.preview")
                        .outline()
                        .small()
                        .label(if self.previewing { "Opening…" } else { PREVIEW })
                        .tooltip(PREVIEW_HELP)
                        .disabled(self.previewing)
                        .on_click(cx.listener(|this, _, _, cx| this.open_preview(cx))),
                )
            })
            .child(
                Button::new("resume.openStudio")
                    .outline()
                    .small()
                    .label("Open Studio")
                    .tooltip(if has_studio {
                        "Open the Resume Studio window for this job: edit its bullets and see the page."
                    } else {
                        "The Studio window cannot be opened from here."
                    })
                    .disabled(!has_studio)
                    .on_click(move |_, _, cx| jobs(cx).update(cx, |m, cx| m.open_studio(&studio, cx))),
            );
        let cover = cover(cx).read(cx);
        let status = Some(cover.status())
            .filter(|s| !s.is_empty() && cover.status_key().is_none_or(|key| key == job.key))
            .map(str::to_owned);
        let status_tone = cover
            .status_is_warning()
            .then(|| SemanticTone::Warning.foreground(cx));
        let secondary = cx.theme().muted_foreground;
        v_flex()
            .w_full()
            .gap(px(6.))
            .child(row)
            .children(self.preview_error.clone().map(|error| {
                InlineErrorBanner::message("resume.previewError", error).on_dismiss(cx.listener(
                    |this, _, _, cx| {
                        this.preview_error = None;
                        cx.notify();
                    },
                ))
            }))
            .children(shown_reason.map(|r| {
                Label::new(r)
                    .id("resume.reason")
                    .w_full()
                    .font_caption()
                    .text_color(secondary)
            }))
            .children(status.map(|s| {
                let color = status_tone.unwrap_or(secondary);
                Label::new(s)
                    .id("cover.status")
                    .w_full()
                    .font_caption()
                    .text_color(color)
            }))
            .into_any_element()
    }

    fn use_button(&self, card: &ResumeCard, cx: &App) -> Option<Button> {
        let is_blocked = resume(cx).read(cx).blocked_reason(&self.job).is_some();
        let job = Rc::clone(&self.job);
        match card.r#use {
            ResumeUseAction::Available { version } => Some(
                Button::new("resume.use")
                    .outline()
                    .small()
                    .label(format!("Use v{version} for this job"))
                    .tooltip(
                        "Check this version afresh, then save it for the browsers under this job's posting and application addresses.",
                    )
                    .disabled(is_blocked)
                    .on_click(move |_, _, cx| resume(cx).update(cx, |m, cx| m.r#use(&job, version, cx))),
            ),
            ResumeUseAction::Blocked { version, offer: ResumeOffer::Revalidate, .. } => Some(
                Button::new("resume.revalidate")
                    .outline()
                    .small()
                    .label(format!("Revalidate v{version}"))
                    .tooltip(
                        "Drop what your knowledge base no longer vouches for and rebuild the page. No model, nothing is spent. Use is offered once it passes.",
                    )
                    .disabled(is_blocked)
                    .on_click(move |_, _, cx| resume(cx).update(cx, |m, cx| m.revalidate(&job, version, cx))),
            ),
            _ => None,
        }
    }

    fn letter_buttons(&self, cx: &App) -> Vec<Button> {
        let model = cover(cx).read(cx);
        if !model.available() {
            return Vec::new();
        }
        let is_busy = model.busy();
        let button = |id: &'static str,
                      label: &'static str,
                      help: &'static str,
                      act: fn(&Rc<Job>, &mut App)| {
            let job = Rc::clone(&self.job);
            let button = Button::new(id)
                .outline()
                .small()
                .label(label)
                .tooltip(help)
                .disabled(is_busy);
            button.on_click(move |_, _, cx| act(&job, cx))
        };
        vec![
            button(
                "cover.build",
                "Build letter",
                "Write a cover letter for this posting and save a version. Nothing is attached until you use it.",
                |job, cx| cover(cx).update(cx, |m, cx| m.build(job, cx)),
            ),
            button(
                "cover.use",
                "Use letter",
                "Make the saved letter the one the browser may attach to this job.",
                |job, cx| cover(cx).update(cx, |m, cx| m.r#use(job, cx)),
            ),
            button(
                "cover.export",
                "Export letter",
                "Save the stored cover letter for this job to disk.",
                |job, cx| cover(cx).update(cx, |m, cx| m.export(job, cx)),
            ),
            button(
                "cover.delete",
                "Delete letter",
                "Delete the stored cover letter for this job.",
                ask_to_delete_letter,
            )
            .danger(),
        ]
    }

    fn open_preview(&mut self, cx: &mut Context<Self>) {
        if self.previewing {
            return;
        }
        self.previewing = true;
        self.preview_error = None;
        cx.notify();
        let job = Rc::clone(&self.job);
        let summary = jobs(cx).read(cx).resume_knowledge(&job).summary().cloned();
        let copy = resume(cx).update(cx, |m, cx| m.preview_copy(&job, summary.as_ref(), cx));
        drop(run(cx, async move |this, cx| {
            let copied = copy.await;
            let opened = this.update(cx, |this, cx| {
                this.previewing = false;
                cx.notify();
                match copied {
                    Ok(path) => external::open_file(&path, cx),
                    Err(e) => this.preview_error = Some(e.to_string()),
                }
            });
            // The view is gone: there is nowhere to say it.
            _ = opened;
        }));
    }
}

fn tone(level: ResumeCheckLevel) -> SemanticTone {
    match level {
        ResumeCheckLevel::Ok => SemanticTone::Healthy,
        ResumeCheckLevel::Caution => SemanticTone::Warning,
        ResumeCheckLevel::Bad => SemanticTone::Problem,
        ResumeCheckLevel::NotRun => SemanticTone::Neutral,
    }
}

fn blocked_words(action: &ResumeUseAction) -> Option<String> {
    match action {
        ResumeUseAction::Blocked { reason, .. } => Some(reason.clone()),
        _ => None,
    }
}

fn ask_to_delete_letter(job: &Rc<Job>, cx: &mut App) {
    let feedback = cx.global::<AppModels>().feedback.clone();
    let job = Rc::clone(job);
    feedback.update(cx, |f, cx| {
        f.confirm(
            "Delete stored cover letter?",
            "This removes the stored cover letter PDF and metadata for this job from the local store.",
            "Delete letter",
            Rc::new(move |cx| {
                cover(cx).update(cx, |m, cx| m.delete(&job, cx));
                Completion::ready(())
            }),
            cx,
        )
    });
}

/// A step is running for this posting, so its card shows only that.
fn is_working(phase: &ResumeStudioModelPhase) -> bool {
    use ResumeStudioModelPhase::*;
    matches!(
        phase,
        Estimating { .. }
            | Confirming { .. }
            | Building { .. }
            | Revalidating { .. }
            | Using { .. }
    )
}

impl Render for ResumeSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let holder = div()
            .id("resume.card")
            .test_support()
            .role(Role::Group)
            .aria_label("Tailored resume")
            .w_full();
        let (is_available, is_working, has_phase) = {
            let model = resume(cx).read(cx);
            // Another posting's state is not shown here.
            let phase = Some(model.phase()).filter(|p| p.key() == Some(&self.job.key));
            (
                model.is_available(),
                phase.is_some_and(is_working),
                phase.is_some(),
            )
        };
        if !is_available {
            return holder;
        }
        let known = jobs(cx).read(cx).resume_knowledge(&self.job);
        let body = match (&known, is_working) {
            (_, true) => Vec::new(),
            (ResumeKnowledge::Known(summary), _) => {
                let card = resume_card::card(summary.as_ref());
                vec![self.summary_view(&card, cx), self.action_row(&card, cx)]
            }
            (ResumeKnowledge::Loading, _) => {
                vec![InlineLoadingStatus::new("resume.loading", "Checking this job's resumes…").into_any_element()]
            }
            (ResumeKnowledge::Failed, _) => vec![
                warning_line(
                    "resume.unknown",
                    "This job's details could not be read, so its tailored resumes are not known. Select another role and come back to try again.",
                    cx,
                )
                .into_any_element(),
            ],
        };
        holder.child(
            AccessibleSectionCard::new("resume.section", "Tailored resume")
                .caption(format!("{}: you confirm the cost first", words::MODEL_NAME))
                .when(has_phase, |this| {
                    this.child(ResumePhaseView::new(
                        (*self.job).clone(),
                        jobs(cx).read(cx).resume.clone(),
                    ))
                })
                .children(body),
        )
    }
}

/// What the "Tailored resume" card reads and allows, shared with what drives it from outside the view.
impl JobsModel {
    /// What this app knows of the job's resumes: unknown (loading, or `jobs show` failed) is never drawn as "no
    /// resume".
    pub fn resume_knowledge(&self, job: &Job) -> ResumeKnowledge {
        let detail = self.detail().filter(|d| d.key == job.key);
        let failed = self.selection() == Some(job.key.as_str()) && self.detail_error().is_some();
        ResumeKnowledge::of(detail, job, failed)
    }

    pub fn resume_card(&self, job: &Job) -> ResumeCard {
        resume_card::card(self.resume_knowledge(job).summary())
    }

    /// Why the card offers no button at all for `job`; `None` when its row of buttons is shown.
    pub fn resume_card_hidden(&self, job: &Job, cx: &App) -> Option<&'static str> {
        let resume = self.resume.read(cx);
        if !resume.is_available() {
            return Some("Tailored resumes are not offered here.");
        }
        if resume.phase().key() == Some(&job.key) && is_working(resume.phase()) {
            return Some("A resume step is running for this job.");
        }
        match self.resume_knowledge(job) {
            ResumeKnowledge::Known(_) => None,
            ResumeKnowledge::Loading => Some("This job's resumes are still being checked."),
            ResumeKnowledge::Failed => Some("This job's details could not be read."),
        }
    }

    /// Why the card's Build button is missing or greyed out; `None` when it can be pressed.
    pub fn resume_build_blocker(&self, job: &Job, cx: &App) -> Option<String> {
        if let Some(why) = self.resume_card_hidden(job, cx) {
            return Some(why.to_owned());
        }
        if matches!(self.resume_card(job).kind, ResumeCardKind::Unreadable(_)) {
            let why = "This job's saved resumes could not be read, so a build is refused until that is fixed.";
            return Some(why.to_owned());
        }
        self.resume.read(cx).blocked_reason(job).map(str::to_owned)
    }
}

/// The cost confirmation: what it would cost, what is sent, and the only buttons that build. It is up for as long as
/// the model waits for it, unless a Studio window asked (its Redraft sheet then shows `resume_confirm_content`).
pub struct ResumeConfirmSheet {
    /// What is asked; kept while the sheet closes.
    pending: Option<(String, ResumeDryRun)>,
    focus: FocusHandle,
}

impl ResumeConfirmSheet {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let resume = resume(cx);
        cx.observe_in(&resume, window, |this, resume, window, cx| {
            this.follow(&resume, cx);
            if !resume.read(cx).confirming_in_jobs() {
                close_sheet(cx.entity_id(), window, cx);
            }
            cx.notify();
        })
        .detach();
        let mut this = Self {
            pending: None,
            focus: cx.focus_handle(),
        };
        this.follow(&resume, cx);
        this
    }

    fn follow(&mut self, resume: &Entity<ResumeStudioModel>, cx: &App) {
        let resume = resume.read(cx);
        if let Some((key, dry)) = resume.confirming().filter(|_| resume.confirming_in_jobs()) {
            self.pending = Some((key.to_owned(), dry.clone()));
        }
    }

    /// Opens the sheet when the model waits for the owner's word here and it is not up yet.
    pub fn present(sheet: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let resume = resume(cx);
        if is_sheet_open(sheet.entity_id(), cx) || !resume.read(cx).confirming_in_jobs() {
            return;
        }
        sheet.update(cx, |this, cx| this.follow(&resume, cx));
        open_sheet(sheet, window, cx);
        sheet.read(cx).focus.clone().focus(window, cx);
    }
}

impl Sheet for ResumeConfirmSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(520., 420.)
    }

    fn dismiss(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        resume(cx).update(cx, |m, cx| m.cancel(cx));
        true
    }
}

impl Render for ResumeConfirmSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((key, dry)) = self.pending.clone() else {
            return div().into_any_element();
        };
        let focus = self.focus.clone();
        resume_confirm_content(self, &key, &dry, &focus, cx).into_any_element()
    }
}

/// The confirmation as the content of `view`: the Jobs window's sheet shows it, and so does a Studio window's Redraft
/// sheet for a redraft it started (`ResumeStudioModel::confirmation_host`). The view's `Sheet::dismiss` cancels the
/// step; `focus` is the view's own, for Enter to build.
pub fn resume_confirm_content<V: Sheet>(
    view: &mut V,
    key: &str,
    dry: &ResumeDryRun,
    focus: &FocusHandle,
    cx: &Context<V>,
) -> Div {
    let model = resume(cx).read(cx);
    let redraft = model.active_redraft();
    let is_redraft = redraft.is_some() || dry.from.is_some();
    let confirmation = words::confirmation(dry, redraft);
    let subtitle = {
        let listed = jobs(cx)
            .read(cx)
            .jobs()
            .iter()
            .find(|j| j.key == key)
            .map(job_subtitle);
        listed.or_else(|| (model.candidate)(key, cx).as_ref().map(job_subtitle))
    };
    let (title, verb) = if is_redraft {
        ("Redraft this resume", "Redraft")
    } else {
        ("Build a tailored resume", "Build")
    };
    let can_confirm = confirmation.can_confirm;
    let confirm = |cx: &mut App| resume(cx).update(cx, |m, cx| m.confirm(cx));
    let quiet =
        |id: &'static str, text: String| Label::new(text).id(id).w_full().text_secondary(cx);
    let sheet = AdaptiveModalSheet::new("resume.sheet", title, view, cx)
        .when_some(subtitle, |this, subtitle| this.subtitle(subtitle))
        .dismiss_label("Cancel")
        .dismiss_id("resume.sheetCancel")
        .children(confirmation.cost_text.map(|cost| {
            let cost = Label::new(cost).id("resume.cost").w_full().font_body();
            helped("resume.costHelp", confirmation.price_source.unwrap_or_default(), cost)
        }))
        .child(quiet("resume.sent", confirmation.sent_text).font_callout())
        .children(
            confirmation.redraft_text.map(|what| Label::new(what).id("resume.redraftText").w_full().font_callout()),
        )
        .children(confirmation.made_from_text.map(|from| quiet("resume.madeFrom", from).font_callout()))
        .when(dry.opus_usable, |this| {
            let cap = "This spends from the same daily cap as drafts, re-triage and the daily run.";
            this.child(quiet("resume.cap", cap.to_owned()).font_caption())
        })
        .children(confirmation.blocked_reason.map(|why| warning_line("resume.blocked", why, cx)))
        .children(confirmation.base_note.map(|base| quiet("resume.baseNote", base).font_caption()))
        .primary_action(
            h_flex()
                .gap_2()
                .flex_wrap()
                .justify_end()
                .when(confirmation.offers_base, |this| {
                    this.child(
                        Button::new("resume.confirmBase")
                            .outline()
                            .label("Build base selection anyway")
                            .tooltip("No model and no cost: your base choice of bullets, not tailored to this posting.")
                            .on_click(|_, _, cx| resume(cx).update(cx, |m, cx| m.confirm_base(cx))),
                    )
                })
                .child(
                    Button::new("resume.confirm")
                        .primary()
                        .label(format!("{verb} with {}", words::display_model(dry.model.as_deref())))
                        .disabled(!can_confirm)
                        .on_click(move |_, _, cx| confirm(cx)),
                ),
        );
    enter_runs(focus, sheet, move |_, cx| {
        if can_confirm {
            confirm(cx);
        }
    })
}

#[cfg(test)]
mod tests;
