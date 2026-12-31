//! Ports the detail side of `JobsView.swift`: the selected job in full, what can be done with it, and its private
//! note.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme, Disableable, ElementExt as _, Icon, Selectable as _, Sizable, StyledExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, ElementId, Entity, FontWeight,
    InteractiveElement, IntoElement, Keystroke, ParentElement, Pixels, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use vani_kit::audit::{AuditReason, AuditVerdict};
use vani_kit::job_list_presentation::{self, JobScore};
use vani_kit::jobs::{
    Job, JobFreshSource, JobKeyword, JobMark, JobReasonKind, RankingBreakdown, SameCompanyNoteKind,
    ScoreFactor,
};
use vani_kit::pipeline::local_date_time;

use crate::AppModels;
use crate::accessibility_controls::{
    AccessibleCopyButton, AccessibleSectionCard, AccessibleSpinner, heading,
};
use crate::apply_kit_view::ApplyKitView;
use crate::external;
use crate::job_stage_views::JobStageRow;
use crate::jobs_model::{JobsModel, JobsModelWouldApplyState};
use crate::jobs_pieces::{
    BackToTopButton, Chip, CompanyAvatar, JobBadge, ScoreBar, copy_job_details_to_pasteboard,
    fit_tone, grade_tint, helped,
};
use crate::responsive_layout::wrap_layout;
use crate::resume_views::{ResumeConfirmSheet, ResumeSection};
use crate::retriage_batch_views::SelectionPane;
use crate::retriage_views::{RetriageConfirmSheet, RetriageSection, value_row};
use crate::source_attribution_view::{SourceAttributionBadge, SourceAttributionBadgeStyle};
use crate::vani_chrome::{Chrome, SemanticTone, TextStyles, divider};
use crate::window_key_monitor::{WindowKeyDownMonitor, WindowKeyFocus, shortcut_text};

mod note_section;
use note_section::JobDetailNoteSection;

fn jobs(cx: &App) -> Entity<JobsModel> {
    cx.global::<AppModels>().jobs.clone()
}

// MARK: - The pane

/// The detail side of the Jobs pane: the selected job, what can be done to several at once, or a word on what to do
/// with none.
///
/// It also shows the two confirmations of a cost, because a step that needs one always selects its job.
pub struct JobDetail {
    content: Option<Entity<JobDetailContent>>,
    selection: Option<Entity<SelectionPane>>,
    retriage_sheet: Entity<RetriageConfirmSheet>,
    resume_sheet: Entity<ResumeConfirmSheet>,
}

impl JobDetail {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The changes of its retriage, resume and cover letter models arrive through it.
        cx.observe_in(&jobs(cx), window, |this, _, window, cx| {
            this.sync(window, cx)
        })
        .detach();
        let mut this = Self {
            content: None,
            selection: None,
            retriage_sheet: cx.new(|cx| RetriageConfirmSheet::new(window, cx)),
            resume_sheet: cx.new(|cx| ResumeConfirmSheet::new(window, cx)),
        };
        this.sync(window, cx);
        this
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = jobs(cx);
        let (is_multi, job) = {
            let model = model.read(cx);
            let is_multi = model.is_multi_selection();
            (is_multi, model.selected().filter(|_| !is_multi).cloned())
        };
        if !is_multi {
            self.selection = None;
        } else if self.selection.is_none() {
            self.selection = Some(cx.new(|cx| SelectionPane::new(window, cx)));
        }
        match job {
            None => self.content = None,
            Some(job) => {
                let same = self
                    .content
                    .clone()
                    .filter(|content| content.read(cx).job.key == job.key);
                match same {
                    Some(content) => content.update(cx, |content, cx| content.set_job(job, cx)),
                    // Another job starts at the top, with its own note.
                    None => {
                        self.content =
                            Some(cx.new(|cx| JobDetailContent::new(Rc::new(job), window, cx)))
                    }
                }
            }
        }
        // The model tells of its change from inside it: the sheets go up once it is over.
        let (retriage, resume) = (self.retriage_sheet.clone(), self.resume_sheet.clone());
        window.defer(cx, move |window, cx| {
            RetriageConfirmSheet::present(&retriage, window, cx);
            ResumeConfirmSheet::present(&resume, window, cx);
        });
        cx.notify();
    }
}

impl Render for JobDetail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = div().id("jobs.detail").test_support().size_full().min_w_0();
        if let Some(selection) = &self.selection {
            return pane.child(selection.clone());
        }
        if let Some(content) = &self.content {
            return pane.child(content.clone());
        }
        pane.child(
            v_flex()
                .id("jobs.detail.empty")
                .test_support()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .child(
                    Icon::new(IconName::Briefcase)
                        .with_size(px(40.))
                        .text_color(cx.theme().muted_foreground),
                )
                .child(
                    heading("jobs.detail.empty.title", "Select a role", 2)
                        .font_title2()
                        .font_bold(),
                )
                .child(
                    Label::new("Save it, mark it applied, hide it, or keep a private note.")
                        .id("jobs.detail.empty.text")
                        .text_center()
                        .font_callout()
                        .text_secondary(cx),
                ),
        )
    }
}

// MARK: - Keys

/// What the keys of the detail do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobDetailKey {
    OpenPosting,
    Save,
    SaveNote,
    Applied,
    Hide,
    CopyDetails,
    BuildResume,
    Retriage,
}

const OPEN_KEYS: &str = "secondary-o";
const SAVE_KEYS: &str = "secondary-s";
const APPLIED_KEYS: &str = "secondary-shift-a";
const HIDE_KEYS: &str = "secondary-backspace";
const COPY_KEYS: &str = "secondary-shift-c";

impl JobDetailKey {
    /// What `key` does, or nothing: under a sheet the keys are the sheet's, and while the note is typed in Save is the
    /// note's and the marks and the steps that cost are off. In any other text field Delete deletes text.
    pub(crate) fn of(
        key: &Keystroke,
        focus: WindowKeyFocus,
        note_focused: bool,
        is_mac: bool,
    ) -> Option<Self> {
        let modifiers = key.modifiers;
        let secondary = if is_mac {
            modifiers.platform
        } else {
            modifiers.control
        };
        if focus.sheet || !secondary || modifiers.function || (is_mac && modifiers.control) {
            return None;
        }
        if !is_mac && modifiers.platform {
            return None;
        }
        let action = match (key.key.as_str(), modifiers.shift, modifiers.alt) {
            ("o", false, false) => Self::OpenPosting,
            ("c", true, false) => Self::CopyDetails,
            ("s", false, false) if note_focused => Self::SaveNote,
            ("s", false, false) => Self::Save,
            ("a", true, false) => Self::Applied,
            ("backspace", false, false) if !focus.text_editing => Self::Hide,
            ("b", false, true) => Self::BuildResume,
            ("r", false, true) => Self::Retriage,
            _ => return None,
        };
        let is_offered = !note_focused
            || matches!(
                action,
                Self::OpenPosting | Self::CopyDetails | Self::SaveNote
            );
        is_offered.then_some(action)
    }
}

// MARK: - One job

/// How long a copy is said to have worked.
const COPIED: Duration = Duration::from_millis(1500);
/// The widest the column of cards gets.
const MAX_WIDTH: f32 = 760.;
/// A card narrower than this puts what does not fit beside a name under it.
const NARROW: f32 = 430.;

struct JobDetailContent {
    job: Rc<Job>,
    apply_kit: Entity<ApplyKitView>,
    resume: Entity<ResumeSection>,
    note: Entity<JobDetailNoteSection>,
    /// Posting text, a paragraph at a time, and how many words; `None` until it is known.
    description: Option<Description>,
    shows_description: bool,
    copied_details: bool,
    copied_description: bool,
    scroll: ScrollHandle,
    /// The header card's height and the cards' width, as last laid out.
    header_height: Rc<Cell<Pixels>>,
    width: Rc<Cell<Pixels>>,
    _keys: WindowKeyDownMonitor,
}

struct Description {
    text: SharedString,
    paragraphs: Vec<SharedString>,
    words: usize,
}

impl Description {
    fn of(text: &str) -> Self {
        Self {
            text: text.to_owned().into(),
            paragraphs: job_list_presentation::paragraphs(text)
                .into_iter()
                .map(SharedString::from)
                .collect(),
            words: text.split_whitespace().count(),
        }
    }
}

/// The posting's text, or `None` while it is not known. vani leaves an empty one out of the details, so details
/// without a text mean the board gave none; the app this ports spins for ever there.
fn current_description(job: &Job, cx: &App) -> Option<String> {
    match jobs(cx).read(cx).detail().filter(|d| d.key == job.key) {
        Some(detail) => Some(detail.description.clone().unwrap_or_default()),
        None => job.description.clone(),
    }
}

impl JobDetailContent {
    fn new(job: Rc<Job>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&jobs(cx), |_, _, cx| cx.notify()).detach();
        let description = current_description(&job, cx);
        let shown = description.clone().map(SharedString::from);
        let note = cx.new(|cx| JobDetailNoteSection::new(&job, window, cx));
        let note_focused = note.read(cx).focused();
        let is_mac = cx.platform_info().is_mac();
        let this = cx.weak_entity();
        let keys = WindowKeyDownMonitor::new(
            window,
            cx,
            move |key, focus| JobDetailKey::of(key, focus, note_focused.get(), is_mac),
            move |action, _, cx| _ = this.update(cx, |this, cx| this.perform(action, cx)),
        );
        Self {
            apply_kit: cx.new(|cx| ApplyKitView::new(Rc::clone(&job), shown, window, cx)),
            resume: cx.new(|cx| ResumeSection::new(Rc::clone(&job), window, cx)),
            note,
            description: description.as_deref().map(Description::of),
            job,
            shows_description: true,
            copied_details: false,
            copied_description: false,
            scroll: ScrollHandle::new(),
            header_height: Rc::default(),
            width: Rc::default(),
            _keys: keys,
        }
    }

    fn set_job(&mut self, job: Job, cx: &mut Context<Self>) {
        let description = current_description(&job, cx);
        let is_same_text =
            self.description.as_ref().map(|d| d.text.as_ref()) == description.as_deref();
        if *self.job == job && is_same_text {
            return;
        }
        if !is_same_text {
            self.description = description.as_deref().map(Description::of);
        }
        self.job = Rc::new(job);
        let text = self.description.as_ref().map(|d| d.text.clone());
        self.apply_kit
            .update(cx, |kit, cx| kit.set_job(Rc::clone(&self.job), text, cx));
        self.resume
            .update(cx, |resume, cx| resume.set_job(Rc::clone(&self.job), cx));
        self.note.update(cx, |note, cx| note.set_job(&self.job, cx));
        cx.notify();
    }

    fn perform(&mut self, action: JobDetailKey, cx: &mut Context<Self>) {
        let job = Rc::clone(&self.job);
        match action {
            JobDetailKey::OpenPosting => {
                if let Some(link) = job.posting_link() {
                    external::open(&link, cx);
                }
            }
            JobDetailKey::Save => toggle(&job, JobMark::Saved, cx),
            JobDetailKey::Applied => toggle(&job, JobMark::Applied, cx),
            JobDetailKey::Hide => toggle(&job, JobMark::Hidden, cx),
            JobDetailKey::SaveNote => self.note.update(cx, |note, cx| note.save_if_changed(cx)),
            JobDetailKey::CopyDetails => self.copy_details(cx),
            JobDetailKey::BuildResume => {
                let model = jobs(cx);
                if model.read(cx).resume_build_blocker(&job, cx).is_none() {
                    model.update(cx, |m, cx| m.start_resume(&job, cx));
                }
            }
            JobDetailKey::Retriage => {
                if RetriageSection::can_start(&job, cx) {
                    RetriageSection::start(&job, cx);
                }
            }
        }
    }

    fn description_text(&self) -> Option<&SharedString> {
        self.description
            .as_ref()
            .map(|d| &d.text)
            .filter(|text| !text.is_empty())
    }

    fn copy_details(&mut self, cx: &mut Context<Self>) {
        copy_job_details_to_pasteboard(
            &self.job,
            self.description.as_ref().map(|d| d.text.as_ref()),
            cx,
        );
        self.copied_details = true;
        Self::later(|this| this.copied_details = false, cx);
        cx.notify();
    }

    fn copy_description(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.description_text() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        self.copied_description = true;
        Self::later(|this| this.copied_description = false, cx);
        cx.notify();
    }

    fn later(change: fn(&mut Self), cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            _ = this.update(cx, |this, cx| {
                change(this);
                cx.notify();
            });
        })
        .detach();
    }

    fn is_narrow(&self) -> bool {
        let width = self.width.get();
        width > px(0.) && width < px(NARROW)
    }

    // MARK: Header

    /// The header card: who and what, the three metrics across the card, then the actions.
    fn header_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let job = &self.job;
        let height = Rc::clone(&self.header_height);
        let notes = job.same_company_notes();
        v_flex()
            .id("jobs.detail.header")
            .test_support()
            .w_full()
            .min_w_0()
            .gap(px(14.))
            .card_style_with(16., 12., cx)
            .on_prepaint(move |bounds, _, _| height.set(bounds.size.height))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(14.))
                    .child(CompanyAvatar::new(
                        job.company.clone(),
                        job.logo_path(),
                        52.,
                    ))
                    .child(self.header(cx)),
            )
            .when(job.is_untriaged(), |this| {
                this.child(divider(cx)).child(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(note_line(
                            "jobs.detail.untriaged",
                            IconName::Hourglass,
                            Job::UNTRIAGED_NOTE,
                            false,
                            cx,
                        ))
                        .children(job.prefilter_note().map(|drop| {
                            Label::new(drop)
                                .id("jobs.detail.prefilter")
                                .w_full()
                                .font_caption()
                                .text_secondary(cx)
                        })),
                )
            })
            .when(!notes.is_empty(), |this| {
                this.child(divider(cx))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .children(notes.into_iter().map(|note| {
                                let (id, icon) = match note.kind {
                                    SameCompanyNoteKind::RepeatApply => {
                                        ("jobs.detail.repeat_apply", IconName::TriangleAlert)
                                    }
                                    SameCompanyNoteKind::Repost => {
                                        ("jobs.detail.repost", IconName::Repeat2)
                                    }
                                };
                                note_line(id, icon, note.text, true, cx)
                            })),
                    )
            })
            .when(job.relevance.is_some() || job.age_days.is_some(), |this| {
                this.child(divider(cx)).child(self.scores(cx))
            })
            .child(divider(cx))
            .child(self.actions(cx))
            .child(self.would_apply_row(cx))
            .when(job.mark() == Some(JobMark::Applied), |this| {
                this.child(JobStageRow::new(job))
            })
            .into_any_element()
    }

    fn header(&self, cx: &App) -> impl IntoElement {
        let job = &self.job;
        let place = job.where_label().unwrap_or_default();
        let parts = [
            job.company.as_str(),
            place.as_str(),
            job.department.as_deref().unwrap_or_default(),
        ];
        let line = parts
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(6.))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_start()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("jobs.detail.title")
                            .test_support()
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label(job.title.clone())
                            .min_w_0()
                            .font_title2()
                            .font_bold()
                            .child(
                                Label::new(job.title.clone())
                                    .id("text")
                                    .selectable(true)
                                    .line_height(relative(1.25)),
                            ),
                    )
                    .child(AccessibleCopyButton::new(
                        "jobs.detail.copy_title",
                        "Copy job title",
                        job.title.clone(),
                    )),
            )
            .child(
                Label::new(line)
                    .id("jobs.detail.company")
                    .selectable(true)
                    .w_full()
                    .font_body()
                    .text_secondary(cx),
            )
            .children(job.pay.as_ref().filter(|pay| !pay.is_empty()).map(|pay| {
                wrap_layout(12.).children(pay.iter().enumerate().map(|(i, pay)| {
                    let help = pay
                        .text
                        .as_ref()
                        .map(|t| format!("Read from the posting: “{t}”"));
                    let label = h_flex()
                        .gap(px(6.))
                        .child(
                            Icon::new(IconName::Banknote)
                                .with_size(px(15.))
                                .flex_shrink_0(),
                        )
                        .child(Label::new(pay.label()).id("label").font_callout());
                    helped(("jobs.detail.pay", i), help.unwrap_or_default(), label)
                }))
            }))
            .child(wrap_layout(4.).children(chips(job)))
            .when(
                job.source().is_some() || job.source_note().is_some(),
                |this| {
                    let style = SourceAttributionBadgeStyle::Detail;
                    this.child(SourceAttributionBadge::new(
                        job.source(),
                        job.source_note(),
                        style,
                    ))
                },
            )
    }

    // MARK: Actions

    /// Full labels when they fit, icons (with their names in a tooltip) when the pane is narrow.
    fn actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let job = &self.job;
        let (posting, apply) = (job.posting_link(), job.apply_link());
        let apply = apply.filter(|apply| Some(apply) != posting.as_ref());
        let mark = job.mark();
        let (saved, applied) = (mark == Some(JobMark::Saved), mark == Some(JobMark::Applied));
        let labels = [
            posting.as_ref().map(|_| "Open Posting"),
            apply.as_ref().map(|_| "Apply"),
            Some(if saved { "Saved" } else { "Save" }),
            Some(if applied { "Applied" } else { "Mark Applied" }),
        ];
        // As drawn: a letter is about 7.6 points, and an icon and the padding take 46. The menu takes 44.
        let wanted: f32 = labels
            .iter()
            .flatten()
            .map(|label| label.len() as f32 * 7.6 + 46. + 8.)
            .sum::<f32>()
            + 44.;
        let room = f32::from(self.width.get()) - 34.;
        let icons_only = room > 0. && wanted > room;
        let button = |id: &'static str, icon: IconName, label: &'static str, help: String| {
            Button::new(id)
                .icon(icon)
                .accessibility_label(label)
                .when(!icons_only, |b| b.label(label))
                .tooltip(if icons_only {
                    format!("{label}. {help}")
                } else {
                    help
                })
        };
        let mark_button = |id, mark: JobMark, label, is_active: bool, help: String| {
            let job = Rc::clone(job);
            button(id, JobBadge::symbol_for_mark(mark), label, help)
                .outline()
                .selected(is_active)
                .aria_selected(is_active)
                .when(is_active, |b| {
                    // The word changes with it; the tint is not what tells it.
                    let tint = JobBadge::tint(mark, cx);
                    b.text_color(tint)
                        .border_color(tint)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .on_click(move |_, _, cx| toggle(&job, mark, cx))
        };
        let has_posting = posting.is_some();
        h_flex()
            .id("jobs.detail.actions")
            .test_support()
            .w_full()
            .gap_2()
            .children(posting.map(|link| {
                // One prominent action: the posting. With no posting link the application form takes its place.
                let help = format!(
                    "Open the posting in your browser ({})",
                    shortcut_text(OPEN_KEYS, cx)
                );
                button("jobs.detail.open", IconName::Compass, "Open Posting", help)
                    .primary()
                    .on_click(move |_, _, cx| _ = external::open(&link, cx))
            }))
            .children(apply.map(|link| {
                let help = "Open the application form; Vani Apply fills it from your answers";
                let button = button(
                    "jobs.detail.apply_form",
                    IconName::Send,
                    "Apply",
                    help.to_owned(),
                );
                let button = if has_posting {
                    button.outline()
                } else {
                    button.primary()
                };
                button.on_click(move |_, _, cx| _ = external::open(&link, cx))
            }))
            .child(mark_button(
                "jobs.detail.save",
                JobMark::Saved,
                if saved { "Saved" } else { "Save" },
                saved,
                format!("Save to come back to it ({})", shortcut_text(SAVE_KEYS, cx)),
            ))
            .child(mark_button(
                "jobs.detail.applied",
                JobMark::Applied,
                if applied { "Applied" } else { "Mark Applied" },
                applied,
                format!(
                    "Record that you applied, with the date ({})",
                    shortcut_text(APPLIED_KEYS, cx)
                ),
            ))
            .child(div().flex_1())
            .child(self.more_menu(cx))
            .into_any_element()
    }

    fn more_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let copied = self.copied_details;
        let icon = if copied {
            IconName::CircleCheck
        } else {
            IconName::CircleEllipsis
        };
        let tint = if copied {
            SemanticTone::Healthy.foreground(cx)
        } else {
            cx.theme().foreground
        };
        let help = format!(
            "More: Hide ({}), Copy Details ({}), Copy Title, Description or Link",
            shortcut_text(HIDE_KEYS, cx),
            shortcut_text(COPY_KEYS, cx)
        );
        let this = cx.entity();
        Button::new("jobs.detail.more")
            .ghost()
            .icon(Icon::new(icon).text_color(tint))
            .accessibility_label(if copied {
                "More actions, copied details"
            } else {
                "More actions"
            })
            .tooltip(help)
            .dropdown_menu(move |menu, _, cx| this.read(cx).more_items(menu, &this))
    }

    fn more_items(&self, menu: PopupMenu, this: &Entity<Self>) -> PopupMenu {
        let job = &self.job;
        let copy = |label: &'static str, icon: IconName, text: String| {
            PopupMenuItem::new(label)
                .icon(icon)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                })
        };
        let (hidden, this) = (Rc::clone(job), this.clone());
        menu.item(
            PopupMenuItem::new(if job.mark() == Some(JobMark::Hidden) {
                "Unhide"
            } else {
                "Hide"
            })
            .icon(IconName::EyeOff)
            .on_click(move |_, _, cx| toggle(&hidden, JobMark::Hidden, cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new("Copy Job Details")
                .icon(IconName::Copy)
                .on_click(move |_, _, cx| this.update(cx, |this, cx| this.copy_details(cx))),
        )
        .item(copy("Copy Title", IconName::TextCursor, job.title.clone()))
        .when_some(self.description_text(), |menu, text| {
            menu.item(copy(
                "Copy Description",
                IconName::TextAlignStart,
                text.to_string(),
            ))
        })
        .when_some(
            job.share_link().or_else(|| job.posting_link()),
            |menu, link| menu.item(copy("Copy Link", IconName::Link, link)),
        )
    }

    /// "Would you apply?" with Yes, Maybe and No. One answer per posting: after it the buttons are off and the reply
    /// (or that it was already answered) shows beside them. A Maybe or a No first asks what kept it from a yes, as the
    /// Audit tab does; "No reason" writes it bare.
    fn would_apply_row(&self, cx: &App) -> AnyElement {
        let key = &self.job.key;
        let (state, busy, pending) = {
            let model = jobs(cx).read(cx);
            let state = model.would_apply().get(key).cloned();
            (
                state,
                model.would_apply_in_flight().contains(key),
                model.would_apply_pending().get(key).copied(),
            )
        };
        let quiet = |id: &'static str, text: String| {
            Label::new(text).id(id).font_callout().text_secondary(cx)
        };
        let button = |id: String, label: &'static str| {
            Button::new(SharedString::from(id))
                .outline()
                .small()
                .label(label)
        };
        let answered = |id: &'static str, icon: IconName, text: String, tint| {
            h_flex()
                .gap(px(5.))
                .text_color(tint)
                .child(Icon::new(icon).with_size(px(14.)).flex_shrink_0())
                .child(Label::new(text).id(id).font_callout().text_color(tint))
        };
        let row = wrap_layout(8.)
            .child(quiet(
                "jobs.detail.would_apply.title",
                "Would you apply?".to_owned(),
            ))
            .children(
                [AuditVerdict::Yes, AuditVerdict::Maybe, AuditVerdict::No].map(|verdict| {
                    let key = key.clone();
                    button(
                        format!("jobs.detail.would_apply.{}", verdict.raw_value()),
                        verdict.title(),
                    )
                    .disabled(state.is_some() || busy || pending.is_some())
                    .tooltip("Record whether you would apply to this posting, for the weekly audit")
                    .on_click(move |_, _, cx| {
                        drop(jobs(cx).update(cx, |m, cx| m.choose_would_apply(&key, verdict, cx)));
                    })
                }),
            )
            .children(state.as_ref().map(|state| match state {
                JobsModelWouldApplyState::Answered(verdict) => answered(
                    "jobs.detail.would_apply.state",
                    IconName::CircleCheck,
                    format!("Answered: {}", verdict.raw_value()),
                    SemanticTone::Healthy.foreground(cx),
                ),
                JobsModelWouldApplyState::AlreadyAnswered => answered(
                    "jobs.detail.would_apply.state",
                    IconName::Info,
                    "Already answered".to_owned(),
                    cx.theme().muted_foreground,
                ),
            }));
        let Some(verdict) = pending.filter(|_| state.is_none()) else {
            return row.into_any_element();
        };
        // No key for the reasons: a bare digit would act while the search field is typed in.
        let reasons = AuditReason::ALL_CASES
            .into_iter()
            .map(Some)
            .chain([None])
            .map(|reason| {
                let key = key.clone();
                let (id, title) =
                    reason.map_or(("none", "No reason"), |r| (r.raw_value(), r.title()));
                button(format!("jobs.detail.would_apply.reason.{id}"), title)
                    .disabled(busy)
                    .on_click(move |_, _, cx| {
                        drop(
                            jobs(cx)
                                .update(cx, |m, cx| m.give_would_apply_reason(&key, reason, cx)),
                        );
                    })
            });
        let cancelled = key.clone();
        v_flex()
            .w_full()
            .gap(px(14.))
            .child(row)
            .child(
                wrap_layout(6.)
                    .child(quiet(
                        "jobs.detail.would_apply.question",
                        format!("{}: what kept it from a yes?", verdict.title()),
                    ))
                    .children(reasons)
                    .child(
                        Button::new("jobs.detail.would_apply.cancel")
                            .ghost()
                            .small()
                            .label("Cancel")
                            .disabled(busy)
                            .on_click(move |_, _, cx| {
                                jobs(cx).update(cx, |m, cx| {
                                    m.cancel_would_apply_reason(&cancelled, cx)
                                });
                            }),
                    ),
            )
            .into_any_element()
    }

    // MARK: Scores

    /// Relevance, priority and freshness, with what each rests on. They share the card's width equally.
    fn scores(&self, cx: &App) -> AnyElement {
        let job = &self.job;
        let basis = match job.relevance_basis.as_deref() {
            Some("rank") => "from DevPrism rank and target keywords",
            Some("fit") => "from triage fit and target keywords",
            _ => "no rank or fit reading: keywords only",
        };
        let small = |id: &'static str, text: &'static str| {
            Label::new(text)
                .id(id)
                .w_full()
                .font_caption2()
                .text_secondary(cx)
        };
        h_flex()
            .id("jobs.detail.scores")
            .test_support()
            .w_full()
            .items_start()
            .gap_3()
            .children(job.relevance.map(|r| score("Relevance", r, basis, cx)))
            // As Swift: shown only when vani sent it, whatever else it sent.
            .children(
                job.priority
                    .map(|p| score("Priority", p, "relevance, at most halved by age", cx)),
            )
            .children(job.age_days.map(|age| {
                let text = match age {
                    0 => "today".to_owned(),
                    1 => "1 day".to_owned(),
                    n => format!("{n} days"),
                };
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        Label::new("Age")
                            .id("age.title")
                            .font_caption()
                            .text_secondary(cx),
                    )
                    .child(Label::new(text).id("age").font_title3())
                    .child(if job.fresh_source() == Some(JobFreshSource::Seen) {
                        small("age.detail", "since first seen (no board date)")
                    } else {
                        small("age.detail", "since the board posted it")
                    })
            }))
            .into_any_element()
    }

    // MARK: Cards

    fn reasons(&self, cx: &App) -> Option<AnyElement> {
        let reasons = self.job.reasons();
        if reasons.is_empty() {
            return None;
        }
        // The percentage is jdreasons' decision-model probability for the pick, in percent.
        let has_percent = reasons.iter().any(|r| r.pct.is_some());
        let card = section("jobs.detail.reasons", "Why this role")
            .when(has_percent, |this| this.caption("% = how sure the model is of each pick"))
            .child(v_flex().w_full().gap_2().children(reasons.into_iter().enumerate().map(|(i, reason)| {
                h_flex()
                    .id(("reason", i))
                    .w_full()
                    .min_w_0()
                    .items_start()
                    .gap_2()
                    .when(reason.kind != JobReasonKind::Other, |this| {
                        let tint = reason_tone(reason.kind).foreground(cx);
                        this.child(
                            Label::new(reason.kind.label())
                                .id("kind")
                                .w(px(44.))
                                .flex_shrink_0()
                                .mt(px(1.))
                                .font_caption()
                                .font_bold()
                                .text_color(tint),
                        )
                    })
                    .child(Label::new(reason.text).id("text").selectable(true).flex_1().min_w_0().font_body())
                    .children(reason.pct.map(|pct| {
                        let label = Label::new(format!("{}%", pct.clamp(0, 100)));
                        let bar = h_flex()
                            .gap(px(5.))
                            .child(div().w(px(34.)).h(px(4.)).child(ScoreBar { value: pct as f64 }))
                            .child(label.id("percent").font_caption().text_secondary(cx));
                        let help = "How sure the decision model is of this pick: its probability, in percent";
                        helped("sure", help, bar)
                    }))
            })));
        Some(card.into_any_element())
    }

    /// Why the role sits where it does: each component of the priority, then the posting lines that matched your roles
    /// best. Display only.
    fn ranking(&self, ranking: &RankingBreakdown, cx: &App) -> AnyElement {
        let is_narrow = self.is_narrow();
        let factors = ranking.ordered().into_iter().map(|f| {
            let title = Label::new(f.title())
                .id("title")
                .w(px(130.))
                .flex_shrink_0()
                .font_callout();
            let value = div().w(px(84.)).flex_shrink_0().child(factor_value(&f, cx));
            let note = Label::new(factor_note(&f, ranking.age_known))
                .id("note")
                .font_caption()
                .text_secondary(cx);
            let row = if is_narrow {
                v_flex()
                    .w_full()
                    .child(h_flex().gap_3().child(title).child(value))
                    .child(note.w_full())
            } else {
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_3()
                    .child(title)
                    .child(value)
                    .child(note.flex_1().min_w_0())
            };
            helped(SharedString::from(f.name.clone()), f.explanation(), row).into_any_element()
        });
        let factors: Vec<AnyElement> = factors.collect();
        section("jobs.detail.ranking", "Why it ranks here")
            .caption("display only: orders roles, never drops one")
            .when(!factors.is_empty(), |this| this.child(v_flex().w_full().gap(px(6.)).children(factors)))
            .when(!ranking.evidence.is_empty(), |this| {
                let percent =
                    ranking.semantic_score.filter(|s| s.is_finite()).map(|s| (s.clamp(0., 1.) * 100.).round());
                this.child(
                    v_flex()
                        .w_full()
                        .gap(px(6.))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Label::new("Closest to your résumé")
                                        .id("evidence.title")
                                        .font_subheadline()
                                        .font_semibold(),
                                )
                                .children(percent.map(|percent| {
                                    let text = format!("match {percent}%");
                                    Label::new(text).id("evidence.match").font_caption().text_secondary(cx)
                                })),
                        )
                        .children(ranking.evidence.iter().enumerate().map(|(i, e)| {
                            let label = if e.label.is_empty() { "your résumé" } else { &e.label };
                            h_flex()
                                .id(("evidence", i))
                                .w_full()
                                .min_w_0()
                                .items_start()
                                .gap(px(6.))
                                .font_callout()
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            Label::new(format!("“{}”", e.snippet))
                                                .id("snippet")
                                                .selectable(true)
                                                .w_full(),
                                        )
                                        .child(
                                            h_flex()
                                                .gap(px(6.))
                                                .child(div().text_secondary(cx).child("↔"))
                                                .child(Label::new(label.to_owned()).id("label").font_medium()),
                                        ),
                                )
                                .child(helped(
                                    "cosine",
                                    "Cosine similarity of the posting line and that part of your résumé",
                                    Label::new(format!("{:.2}", e.cosine))
                                        .id("value")
                                        .font_caption()
                                        .text_secondary(cx),
                                ))
                        })),
                )
            })
            .into_any_element()
    }

    fn keywords(&self, cx: &App) -> Option<AnyElement> {
        let keywords = self.job.keyword_list();
        if keywords.is_empty() {
            return None;
        }
        let chips = keywords.iter().enumerate().map(|(i, k)| {
            let text = if k.n > 1 {
                format!("{} ×{}", k.term, k.n)
            } else {
                k.term.clone()
            };
            Chip::new(text, keyword_tone(k)).help(("keyword", i), keyword_help(k))
        });
        let card = section("jobs.detail.keywords", "Keywords")
            .child(wrap_layout(4.).children(chips))
            // The legend shows the chips' own colours.
            .child(
                wrap_layout(4.)
                    .child(
                        Label::new("Key")
                            .id("key")
                            .font_caption2()
                            .text_secondary(cx),
                    )
                    .child(Chip::new("in your target summary", SemanticTone::Healthy))
                    .child(Chip::new(
                        "DevPrism: missing or weak",
                        SemanticTone::Warning,
                    ))
                    .child(Chip::new("mentioned", SemanticTone::Neutral)),
            );
        Some(card.into_any_element())
    }

    /// Other postings in the list of the same company and title.
    fn other_postings(&self, cx: &App) -> Option<AnyElement> {
        let others = jobs(cx)
            .read(cx)
            .page_index()
            .posting_groups
            .others_of_job(&self.job);
        if others.is_empty() {
            return None;
        }
        let card = section("jobs.detail.postings", "Also posted")
            .caption("same company and title")
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .children(others.into_iter().map(|other| {
                        let age = other
                            .age_label()
                            .unwrap_or_else(|| "age unknown".to_owned());
                        let place = other
                            .where_label()
                            .unwrap_or_else(|| "no location listed".to_owned());
                        let key = other.key.clone();
                        Button::new(SharedString::from(format!("jobs.detail.posting.{key}")))
                            .ghost()
                            .small()
                            .w_full()
                            .px(px(4.))
                            .accessibility_label(format!("Open this posting: {age}, {place}"))
                            .tooltip("Open this posting")
                            .on_click(move |_, _, cx| {
                                jobs(cx).update(cx, |m, cx| m.set_selection(Some(key.clone()), cx));
                            })
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .gap_2()
                                    .font_callout()
                                    .child(
                                        div().min_w(px(56.)).flex_shrink_0().text_left().child(age),
                                    )
                                    .child(
                                        div().min_w_0().truncate().text_secondary(cx).child(place),
                                    )
                                    .when(other.mark().is_some(), |this| {
                                        this.child(JobBadge { mark: other.mark() })
                                    })
                                    .child(div().flex_1())
                                    .child(
                                        Icon::new(IconName::ChevronRight)
                                            .with_size(px(13.))
                                            .flex_shrink_0()
                                            .text_color(cx.theme().muted_foreground),
                                    ),
                            )
                    })),
            );
        Some(card.into_any_element())
    }

    fn facts(&self, cx: &App) -> Option<AnyElement> {
        let job = &self.job;
        let filled = |text: &Option<String>| text.clone().filter(|t| !t.is_empty());
        let date = |at| {
            let text = local_date_time(at);
            text.split_once(" at ")
                .map_or(text.clone(), |(day, _)| day.to_owned())
        };
        let before = [
            ("Category folder", job.category_label()),
            ("Missing", filled(&job.missing)),
            ("Unsure", filled(&job.unsure)),
            (
                "Coverage",
                job.coverage
                    .map(|c| format!("{}% of must-haves", c.round())),
            ),
            ("Sponsorship history", filled(&job.lca)),
        ];
        let after = [
            (
                "Employer",
                filled(&job.employer).filter(|e| e != "no employer-list match"),
            ),
            ("Posted", job.posted_at.map(date)),
            ("First seen", job.first_seen.map(local_date_time)),
            (
                match job.mark() {
                    Some(JobMark::Saved) => "Saved",
                    Some(JobMark::Applied) => "Applied",
                    _ => "Hidden",
                },
                job.marked_at
                    .filter(|_| job.mark().is_some())
                    .map(local_date_time),
            ),
        ];
        let is_narrow = self.is_narrow();
        let row = |(title, value): (&'static str, Option<String>)| {
            let value = Label::new(value?).id(title).selectable(true);
            Some(if is_narrow {
                let title = div().text_secondary(cx).font_caption().child(title);
                v_flex()
                    .w_full()
                    .font_callout()
                    .child(title)
                    .child(value.w_full())
                    .into_any_element()
            } else {
                value_row(title, 130., cx)
                    .child(value.flex_1().min_w_0())
                    .into_any_element()
            })
        };
        let form = job.apply_form_note().filter(|f| !f.is_empty()).map(|form| {
            Label::new(form)
                .id("jobs.detail.apply_form_note")
                .selectable(true)
                .w_full()
                .font_callout()
                .into_any_element()
        });
        let rows: Vec<_> = before
            .into_iter()
            .filter_map(row)
            .chain(form)
            .chain(after.into_iter().filter_map(row))
            .collect();
        (!rows.is_empty()).then(|| {
            v_flex()
                .id("jobs.detail.facts")
                .test_support()
                .w_full()
                .gap(px(6.))
                .children(rows)
                .into_any_element()
        })
    }

    fn description_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let secondary = cx.theme().muted_foreground;
        let is_open = self.shows_description;
        let has_text = self.description_text().is_some();
        let (label, icon) = if self.copied_description {
            ("Copied", IconName::Check)
        } else {
            ("Copy", IconName::Copy)
        };
        let body = match &self.description {
            Some(d) if d.paragraphs.is_empty() => {
                let none =
                    Label::new("The board gave no description.").id("jobs.detail.description.none");
                none.font_body().text_color(secondary).into_any_element()
            }
            // Posting text is shown as it is, a paragraph at a time.
            Some(d) => v_flex()
                .w_full()
                .gap(px(10.))
                .children(d.paragraphs.iter().enumerate().map(|(i, p)| {
                    let id = ("jobs.detail.description.paragraph", i);
                    Label::new(p.clone())
                        .id(id)
                        .selectable(true)
                        .w_full()
                        .font_body()
                }))
                .into_any_element(),
            None => match jobs(cx).read(cx).detail_error() {
                Some(error) => Label::new(error.to_owned())
                    .id("jobs.detail.description.error")
                    .w_full()
                    .font_body()
                    .semantic_foreground(SemanticTone::Problem, cx)
                    .into_any_element(),
                None => AccessibleSpinner::new(
                    "jobs.detail.description.loading",
                    "Loading job description",
                )
                .into_any_element(),
            },
        };
        v_flex()
            .id("jobs.detail.description")
            .test_support()
            .w_full()
            .gap_2()
            .card_style(cx)
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_x_2()
                    .child(
                        Button::new("jobs.detail.description.toggle")
                            .ghost()
                            .compact()
                            .small()
                            .icon(if is_open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label("Job description")
                            .aria_expanded(is_open)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.shows_description = !this.shows_description;
                                cx.notify();
                            })),
                    )
                    .children(self.description.as_ref().filter(|_| has_text).map(|d| {
                        let words = Label::new(format!("· {} words", d.words))
                            .id("jobs.detail.description.words");
                        words.font_caption().text_color(secondary)
                    }))
                    .when(has_text, |this| {
                        this.child(
                            Button::new("jobs.detail.description.copy")
                                .ml_auto()
                                .ghost()
                                .small()
                                .icon(icon)
                                .label(label)
                                .tooltip("Copy job description to clipboard")
                                .on_click(cx.listener(|this, _, _, cx| this.copy_description(cx))),
                        )
                    }),
            )
            .when(is_open, |this| this.child(body))
            .into_any_element()
    }
}

impl Render for JobDetailContent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = self.header_height.get();
        let is_header_gone = height > px(0.) && -self.scroll.offset().y > height + px(20.);
        let (width, this) = (Rc::clone(&self.width), cx.entity().downgrade());
        let ranking = self.job.ranking_breakdown();
        let cards = v_flex()
            .w_full()
            .min_w_0()
            .gap_4()
            .on_prepaint(move |bounds, _, cx| {
                // Known only once laid out; a new width draws again with what then fits.
                if width.get() != bounds.size.width {
                    width.set(bounds.size.width);
                    _ = this.update(cx, |_, cx| cx.notify());
                }
            })
            .child(self.header_card(cx))
            .child(part("jobs.detail.apply", self.apply_kit.clone()))
            .child(part("jobs.detail.resume", self.resume.clone()))
            .children(self.reasons(cx))
            .when(RetriageSection::is_shown(&self.job, cx), |this| {
                this.child(part(
                    "jobs.detail.retriage",
                    RetriageSection {
                        job: Rc::clone(&self.job),
                    },
                ))
            })
            .children(ranking.map(|ranking| self.ranking(&ranking, cx)))
            .children(self.keywords(cx))
            .children(self.other_postings(cx))
            .children(self.facts(cx))
            .child(part("jobs.detail.note", self.note.clone()))
            .child(self.description_card(cx));
        let scroll = self.scroll.clone();
        div()
            .size_full()
            .min_w_0()
            .relative()
            .child(
                div()
                    .id("jobs.detail.content")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(MAX_WIDTH))
                            .p(px(20.))
                            .child(cards),
                    ),
            )
            .vertical_scrollbar(&self.scroll)
            .child(BackToTopButton::new(
                "jobs.detail.back_to_top",
                is_header_gone,
                move |window, _| {
                    scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
                    window.refresh();
                },
            ))
    }
}

// MARK: - Pieces

fn toggle(job: &Job, mark: JobMark, cx: &mut App) {
    drop(jobs(cx).update(cx, |m, cx| m.toggle(job, mark, cx)));
}

/// A named place in the detail.
fn part(id: &'static str, content: impl IntoElement) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .w_full()
        .min_w_0()
        .child(content)
}

/// A titled card in the Home style.
fn section(id: &'static str, title: &'static str) -> AccessibleSectionCard {
    AccessibleSectionCard::new(id, title)
}

/// A warning about the job, with its sign.
fn note_line(
    id: &'static str,
    icon: IconName,
    text: impl Into<SharedString>,
    selectable: bool,
    cx: &App,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_start()
        .gap(px(6.))
        .semantic_foreground(SemanticTone::Warning, cx)
        .child(
            Icon::new(icon)
                .with_size(px(15.))
                .mt(px(1.))
                .flex_shrink_0(),
        )
        .child(
            Label::new(text)
                .id(id)
                .selectable(selectable)
                .flex_1()
                .min_w_0()
                .font_callout()
                .semantic_foreground(SemanticTone::Warning, cx),
        )
}

/// Hidden, category, fit, what triage read, where the board says it is, rank, and whether it is still listed.
fn chips(job: &Job) -> Vec<Chip> {
    let has_work_mode = job
        .triage
        .as_ref()
        .is_some_and(|t| t.contains_key("work_mode"));
    let chips = [
        (job.mark() == Some(JobMark::Hidden)).then(|| Chip::new("Hidden", SemanticTone::Neutral)),
        job.category_label()
            .map(|label| Chip::new(label, SemanticTone::Accent)),
        job.fit_label().map(|label| Chip::new(label, fit_tone(job))),
    ];
    let rest = [
        // The board's remote listing only when triage read no work mode, so the two never contradict each other.
        job.remote_label()
            .filter(|_| !has_work_mode)
            .map(|label| Chip::new(label, SemanticTone::Neutral)),
        job.rank
            .map(|rank| Chip::new(format!("Rank {}", rank.round()), SemanticTone::Info)),
        (job.closed == Some(true))
            .then(|| Chip::new("Closed: no longer listed", SemanticTone::Problem)),
    ];
    let triage = job
        .triage_labels()
        .into_iter()
        .map(|label| Chip::new(label, SemanticTone::Neutral));
    chips
        .into_iter()
        .flatten()
        .chain(triage)
        .chain(rest.into_iter().flatten())
        .collect()
}

fn score(title: &'static str, value: f64, detail: &'static str, cx: &App) -> AnyElement {
    let shown = JobScore::display(Some(value));
    let said = shown.map_or_else(|| "unavailable".to_owned(), |v| v.to_string());
    let help = format!(
        "{title} {said} of 100, {detail}. Display only: it sorts and plots, never drops a role."
    );
    let content = v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .child(
            Label::new(title)
                .id("title")
                .font_caption()
                .text_secondary(cx),
        )
        .child(match shown {
            Some(shown) => h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Label::new(shown.to_string())
                        .id("value")
                        .font_title2()
                        .font_semibold()
                        .text_color(grade_tint(JobScore::grade(shown), cx)),
                )
                .child(div().w(px(60.)).h(px(5.)).child(ScoreBar { value })),
            None => h_flex().child(
                Label::new("not available")
                    .id("value")
                    .font_body()
                    .text_secondary(cx),
            ),
        })
        .child(
            Label::new(detail)
                .id("detail")
                .w_full()
                .font_caption2()
                .text_secondary(cx),
        );
    div()
        .id(ElementId::from(SharedString::from(format!(
            "jobs.detail.score.{title}"
        ))))
        .test_support()
        .flex_1()
        .min_w_0()
        .child(helped("help", help, content))
        .into_any_element()
}

fn factor_value(f: &ScoreFactor, cx: &App) -> AnyElement {
    if !f.known {
        return Label::new("not known")
            .id("value")
            .font_callout()
            .text_secondary(cx)
            .into_any_element();
    }
    h_flex()
        .gap(px(6.))
        .child(Label::new(f.value_label()).id("value").font_callout())
        .when(!f.is_multiplier(), |this| {
            this.child(div().w(px(44.)).h(px(4.)).child(ScoreBar {
                value: f.fraction() * 100.,
            }))
        })
        .into_any_element()
}

/// The factor's note, and for a fit that rests on another model's reading, whose it is ("read by Manual triage",
/// "read by the escalation model").
fn factor_note(f: &ScoreFactor, age_known: bool) -> String {
    let notes = [
        factor_base_note(f, age_known),
        f.source_note().unwrap_or_default(),
    ];
    notes
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The factor's share of the blend, or what a multiplier did to it.
fn factor_base_note(f: &ScoreFactor, age_known: bool) -> String {
    let fraction = f.fraction();
    // An undated posting is taken to be as old as Vani's first sighting plus a prior (the value shown is that); a vani
    // from before that reports the floor as known.
    if f.name == "fresh" && !age_known {
        if f.note.as_deref() == Some("age_neutral") {
            return format!(
                "age unknown: ×{fraction:.2} held flat; this employer closes postings by application cap, not by age"
            );
        }
        return if f.known {
            "age unknown: held at the floor".to_owned()
        } else {
            format!("age unknown: ×{fraction:.2} assumed from when Vani first saw it")
        };
    }
    // Score counts an unknown component at a neutral prior, so say that, not "left out".
    if !f.known {
        return f
            .weight_label()
            .into_iter()
            .chain([f.unknown_note().to_owned()])
            .collect::<Vec<_>>()
            .join(", ");
    }
    match f.weight_label() {
        Some(weight) => weight,
        None if !f.is_multiplier() => String::new(),
        None if fraction >= 0.995 => "no effect".to_owned(),
        None => "lowers the score".to_owned(),
    }
}

fn keyword_tone(k: &JobKeyword) -> SemanticTone {
    if k.gap == Some(true) {
        SemanticTone::Warning
    } else if k.target == Some(true) {
        SemanticTone::Healthy
    } else {
        SemanticTone::Neutral
    }
}

fn keyword_help(k: &JobKeyword) -> String {
    let mut parts = vec![format!(
        "{}: mentioned {} {}",
        k.cat,
        k.n,
        if k.n == 1 { "time" } else { "times" }
    )];
    if k.target == Some(true) {
        parts.push("your target summary names it".to_owned());
    }
    if k.gap == Some(true) {
        parts.push("DevPrism found it missing or weak in your knowledge base".to_owned());
    }
    parts.join("; ")
}

fn reason_tone(kind: JobReasonKind) -> SemanticTone {
    match kind {
        JobReasonKind::Fits => SemanticTone::Healthy,
        JobReasonKind::Gap => SemanticTone::Warning,
        JobReasonKind::Check => SemanticTone::Info,
        JobReasonKind::Other => SemanticTone::Neutral,
    }
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
