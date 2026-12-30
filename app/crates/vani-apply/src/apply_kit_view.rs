//! Ports `ApplyKitView.swift`.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::anyhow;
use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, ElementId, Entity, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Subscription,
    Window, div, px,
};
use vani_kit::apply_kit::{
    self, ApplyKitAnswerCounts, ApplyKitResumePresence, ApplyKitStep, ApplyKitStepState,
};
use vani_kit::bank_store::{BankStore, Source};
use vani_kit::demo_mode;
use vani_kit::home_overview::Reading;
use vani_kit::jobs::{Job, JobMark};

use vani_kit::resume_binding::{self, ResumeBoundCenter};
use vani_kit::resume_card::{self, ResumeKnowledge, ResumeSummary, ResumeUseAction};
use vani_kit::resume_store::{ResumeStore, ResumeStoreListed};
use vani_kit::user_facing_error::UserFacingError;

use crate::AppModels;
use crate::accessibility_controls::AccessibleSectionCard;
use crate::draft_sheet::DraftSheet;
use crate::external;
use crate::feedback_coordinator::InlineErrorBanner;
use crate::model_work::{Inbox, blocking, mapped, run};
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize, open_sheet};
use crate::vani_chrome::{SemanticTone, TextStyles};

/// What the resume store says about this job.
#[derive(Default)]
struct Resumes {
    /// Every resume in the store.
    listed: Vec<ResumeStoreListed>,
    matched: Option<ResumeStoreListed>,
    /// Saved by an older app under an address that several openings share.
    legacy: Vec<ResumeStoreListed>,
    loaded: bool,
    error: Option<UserFacingError>,
    /// The plain reason, for the step's own line.
    why: String,
}

/// The Apply kit card of the Jobs detail: the steps from reading a role to having applied, each backed by something
/// the app already does.
///
///  1. Draft answers   `DraftSheet`, opened with this job's company, title and description.
///  2. Attach resume   The resume saved for this job, opened in the PDF viewer. Choosing another file still happens
///     in the browser popup (`apply_kit::RESUME_NOTE`).
///  3. Open & Fill     The apply link when it differs from the posting; Fill runs in the browser.
///  4. Mark applied    `JobsModel::set_mark`.
pub struct ApplyKitView {
    job: Rc<Job>,
    /// The description the detail loaded; a row of the list may not carry one.
    description: Option<SharedString>,
    resumes: Resumes,
    marking: bool,
    opening: bool,
    reusing_legacy: bool,
    open_error: Option<UserFacingError>,
    last_opened: Option<ResumeStoreListed>,
    /// The read of the store in flight; an older one that ends late is dropped.
    generation: u64,
    _activation: Subscription,
}

const OPEN_HELP: &str = if cfg!(target_os = "macos") {
    "Open this job's resume in Preview"
} else {
    "Open this job's resume"
};
const OPEN_LEGACY_HELP: &str = if cfg!(target_os = "macos") {
    "Open this legacy resume in Preview"
} else {
    "Open this legacy resume"
};

impl ApplyKitView {
    pub fn new(
        job: Rc<Job>,
        description: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let models = cx.global::<AppModels>();
        let (app, jobs) = (models.app.clone(), models.jobs.clone());
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        cx.observe(&jobs, |_, _, cx| cx.notify()).detach();
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && !this.opening {
                this.reload(cx);
            }
        });
        Self::watch_bindings(cx);
        let mut this = Self {
            job,
            description,
            resumes: Resumes::default(),
            marking: false,
            opening: false,
            reusing_legacy: false,
            open_error: None,
            last_opened: None,
            generation: 0,
            _activation: activation,
        };
        this.reload(cx);
        this
    }

    /// A resume was bound (Resume Studio's Use, or a browser's popup in this process): the store is read again when it
    /// was for one of this job's addresses.
    fn watch_bindings(cx: &mut Context<Self>) {
        let bound: Inbox<Vec<String>> = Inbox::default();
        let said = bound.clone();
        let center = ResumeBoundCenter::default_center();
        let token = center.add_observer(Arc::new(move |keys: &[String]| said.put(keys.to_vec())));
        cx.on_release(move |_, _| center.remove_observer(token))
            .detach();
        cx.spawn(async move |this, cx| {
            loop {
                let keys = bound.next().await;
                let told = this.update(cx, |this, cx| {
                    let mine = resume_binding::targets(
                        this.job.url.as_deref(),
                        this.job.apply_url.as_deref(),
                    )
                    .keys;
                    if !this.opening && keys.iter().any(|key| mine.contains(key)) {
                        this.reload(cx);
                    }
                });
                if told.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn set_job(
        &mut self,
        job: Rc<Job>,
        description: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let moved = (&job.key, &job.url, &job.apply_url)
            != (&self.job.key, &self.job.url, &self.job.apply_url);
        self.job = job;
        self.description = description;
        if moved {
            self.reload(cx);
        }
        cx.notify();
    }

    fn answers(&self, cx: &App) -> Reading<ApplyKitAnswerCounts> {
        let app = cx.global::<AppModels>().app.read(cx);
        if let Some(why) = app.store_error() {
            return Reading::Failed(why.to_owned());
        }
        let (total, review) = app.answers().fold((0, 0), |(total, review), a| {
            (total + 1, review + i64::from(a.review))
        });
        Reading::Ready(ApplyKitAnswerCounts::new(total, review))
    }

    fn presence(&self) -> ApplyKitResumePresence {
        let resumes = &self.resumes;
        if resumes.error.is_some() {
            ApplyKitResumePresence::Unavailable(resumes.why.clone())
        } else if !resumes.loaded {
            ApplyKitResumePresence::Unknown
        } else if let Some(matched) = &resumes.matched {
            ApplyKitResumePresence::Saved(matched.name.clone())
        } else {
            ApplyKitResumePresence::None
        }
    }

    /// This job's tailored resume: the full summary once shown, the list's copy until then.
    fn tailored(&self, cx: &App) -> Option<ResumeSummary> {
        let detail = cx
            .global::<AppModels>()
            .jobs
            .read(cx)
            .detail()
            .filter(|d| d.key == self.job.key);
        ResumeKnowledge::of(detail, &self.job, false)
            .summary()
            .cloned()
    }

    fn store(cx: &App) -> Result<Arc<BankStore>, String> {
        let app = cx.global::<AppModels>().app.read(cx);
        if let Some(why) = app.store_error() {
            return Err(why.to_owned());
        }
        app.store()
            .cloned()
            .ok_or_else(|| "the answer bank is not open in this window".to_owned())
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.open_error = None;
        self.generation += 1;
        cx.notify();
        let store = match Self::store(cx) {
            Ok(store) => store,
            Err(why) => {
                let error = UserFacingError::new(
                    &format!("Saved resumes could not be read: {why}"),
                    None,
                    true,
                    None,
                );
                self.resumes = Resumes {
                    loaded: true,
                    error: Some(error),
                    why,
                    ..Resumes::default()
                };
                return;
            }
        };
        let generation = self.generation;
        let urls: Vec<String> = [&self.job.url, &self.job.apply_url]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let read = blocking(cx, move || {
            let all = resume_store(&store).catalog()?;
            let matched = ResumeStore::match_urls(&urls, &all);
            let legacy = if matched.is_none() {
                ResumeStore::ambiguous_legacy_matches(&urls, &all)
            } else {
                Vec::new()
            };
            anyhow::Ok(Resumes {
                listed: all,
                matched,
                legacy,
                loaded: true,
                ..Resumes::default()
            })
        });
        drop(run(cx, async move |this, cx| {
            let read = read.await;
            _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.resumes = read.unwrap_or_else(|e| {
                    let mapped = mapped(&e);
                    let error = UserFacingError::new(
                        &format!("Saved resumes could not be read: {}", mapped.message),
                        mapped.technical_detail.as_deref(),
                        mapped.can_retry,
                        mapped.recovery_hint.as_deref(),
                    );
                    Resumes {
                        loaded: true,
                        error: Some(error),
                        why: mapped.message,
                        ..Resumes::default()
                    }
                });
                cx.notify();
            });
        }));
    }

    fn reuse_legacy(&mut self, item: &ResumeStoreListed, cx: &mut Context<Self>) {
        if self.reusing_legacy {
            return;
        }
        let Ok(store) = Self::store(cx) else { return };
        cx.notify();
        let targets =
            resume_binding::targets(self.job.url.as_deref(), self.job.apply_url.as_deref());
        if targets.keys.is_empty() {
            let why = targets.skipped.first().map(String::as_str);
            let why = why.unwrap_or("this job has no address a browser resume can be saved under");
            self.open_error = Some(UserFacingError::new(why, None, false, None));
            return;
        }
        self.reusing_legacy = true;
        self.open_error = None;
        let key = item.key.clone();
        let bound = blocking(cx, move || {
            let resumes = resume_store(&store);
            let (entry, data) = resumes.get(&key)?.ok_or_else(no_longer_saved)?;
            let center = ResumeBoundCenter::default_center();
            resume_binding::bind(
                &data,
                &entry.name,
                &targets.keys,
                &resumes,
                Some(&store),
                Source::App,
                center,
            )?;
            anyhow::Ok(())
        });
        drop(run(cx, async move |this, cx| {
            let bound = bound.await;
            _ = this.update(cx, |this, cx| {
                this.reusing_legacy = false;
                match bound {
                    Ok(()) => this.reload(cx),
                    Err(e) => {
                        this.open_error =
                            Some(UserFacingError::new(&e.to_string(), None, false, None))
                    }
                }
                cx.notify();
            });
        }));
    }

    fn open_listed(&mut self, item: ResumeStoreListed, cx: &mut Context<Self>) {
        if self.opening {
            return;
        }
        let Ok(store) = Self::store(cx) else { return };
        self.opening = true;
        self.open_error = None;
        cx.notify();
        let key = item.key.clone();
        self.last_opened = Some(item);
        let copied = blocking(cx, move || -> anyhow::Result<PathBuf> {
            let (entry, data) = resume_store(&store)
                .get(&key)?
                .ok_or_else(no_longer_saved)?;
            // The name just read with the bytes, not the one the list was showing.
            Ok(ResumeStore::preview_copy(
                &entry.name,
                &data,
                None,
                demo_mode::root(),
            )?)
        });
        drop(run(cx, async move |this, cx| {
            let copied = copied.await;
            _ = this.update(cx, |this, cx| {
                this.opening = false;
                match copied {
                    Ok(path) => external::open_file(&path, cx),
                    Err(e) => this.open_error = Some(mapped(&e)),
                }
                cx.notify();
            });
        }));
    }

    fn mark(&mut self, cx: &mut Context<Self>) {
        if self.marking {
            return;
        }
        self.marking = true;
        cx.notify();
        let jobs = cx.global::<AppModels>().jobs.clone();
        let marked = jobs.update(cx, |m, cx| {
            m.set_mark(&self.job.key, Some(JobMark::Applied), cx)
        });
        drop(run(cx, async move |this, cx| {
            marked.await;
            _ = this.update(cx, |this, cx| {
                this.marking = false;
                cx.notify();
            });
        }));
    }

    fn draft(&self, window: &mut Window, cx: &mut App) {
        let prefill = apply_kit::draft_prefill(&self.job, self.description.as_deref());
        let sheet = cx.new(|cx| DraftSheet::for_job(prefill, window, cx));
        open_sheet(&sheet, window, cx);
    }

    fn row(&self, step: &ApplyKitStep, cx: &mut Context<Self>) -> AnyElement {
        let details = match step.number {
            1 => self.answers_step(step, cx),
            2 => self.resume_step(cx),
            3 => self.fill_step(cx),
            _ => self.applied_step(step, cx),
        };
        h_flex()
            .id(ElementId::from(("applykit.step", step.number as usize)))
            .test_support()
            .role(Role::Group)
            .aria_label(format!("Step {}: {}", step.number, step.title))
            .w_full()
            .items_start()
            .gap_2()
            .child(marker(step, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .items_start()
                    .gap_1()
                    .child(
                        Label::new(step.title.clone())
                            .id("title")
                            .font_subheadline()
                            .font_medium(),
                    )
                    .children(details),
            )
            .into_any_element()
    }

    fn answers_step(&self, step: &ApplyKitStep, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let line = match (&step.state, self.answers(cx)) {
            (ApplyKitStepState::Unavailable(why), _) => Some(
                caption(
                    "applykit.answers",
                    format!("The saved answers could not be read: {why}"),
                )
                .semantic_foreground(SemanticTone::Warning, cx),
            ),
            (_, Reading::Ready(counts)) => {
                Some(caption("applykit.answers", counts.line()).text_secondary(cx))
            }
            _ => None,
        };
        let is_closed = Self::store(cx).is_err();
        let button = small_button("applykit.draft", "Draft an answer…")
            .tooltip("Draft a long free-text answer from this posting, then save it as a review-flagged answer")
            .disabled(is_closed)
            .on_click(cx.listener(|this, _, window, cx| this.draft(window, cx)));
        line.map(IntoElement::into_any_element)
            .into_iter()
            .chain([button.into_any_element()])
            .collect()
    }

    fn resume_step(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let resumes = &self.resumes;
        let mut out = vec![
            caption("applykit.resumeNote", apply_kit::RESUME_NOTE)
                .text_secondary(cx)
                .into_any_element(),
        ];
        if let Some(error) = &resumes.error {
            out.push(
                InlineErrorBanner::new("applykit.resumeError", error.clone())
                    .on_retry(cx.listener(|this, _, _, cx| this.reload(cx)))
                    .on_dismiss(cx.listener(|this, _, _, cx| {
                        this.resumes.error = None;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        } else if !resumes.loaded {
            out.push(
                caption("applykit.resume", "Checking saved resumes…")
                    .text_secondary(cx)
                    .into_any_element(),
            );
        } else if let Some(matched) = resumes.matched.clone() {
            out.push(caption("applykit.resume", detail_of(&matched)).into_any_element());
            let label = if self.opening {
                "Opening…"
            } else {
                "View resume"
            };
            out.push(
                small_button("applykit.view", label)
                    .tooltip(OPEN_HELP)
                    .disabled(self.opening)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_listed(matched.clone(), cx)),
                    )
                    .into_any_element(),
            );
        } else {
            let none = if resumes.listed.is_empty() {
                "No resume is saved yet."
            } else {
                "No resume is saved for this posting."
            };
            out.push(
                caption("applykit.resume", none)
                    .text_secondary(cx)
                    .into_any_element(),
            );
            if !resumes.legacy.is_empty() {
                out.push(self.legacy(cx));
            }
        }
        // The tailored resume (Resume Studio): the version in use is the one attached, one built but not in use is
        // offered, and a used version the browsers have no copy of is said, not shown as attached.
        let tailored = self.tailored(cx);
        let has_copy = resumes.matched.is_some();
        if let Some(line) = resume_card::apply_kit_line(tailored.as_ref(), has_copy) {
            let is_lost = !has_copy && tailored.as_ref().is_some_and(|s| s.used > 0);
            let line = caption("applykit.tailored", line);
            out.push(
                if is_lost {
                    line.semantic_foreground(SemanticTone::Warning, cx)
                } else {
                    line
                }
                .into_any_element(),
            );
        }
        let resume = cx.global::<AppModels>().jobs.read(cx).resume.clone();
        if resume.read(cx).is_available()
            && let ResumeUseAction::Available { version } =
                resume_card::card(tailored.as_ref()).r#use
        {
            let is_blocked = resume.read(cx).blocked_reason(&self.job).is_some();
            let job = Rc::clone(&self.job);
            out.push(
                small_button("applykit.useTailored", format!("Use v{version} for this job"))
                    .tooltip(
                        "Check this tailored version afresh, then save it for the browsers under this job's addresses.",
                    )
                    .disabled(is_blocked)
                    .on_click(move |_, _, cx| resume.update(cx, |m, cx| m.r#use(&job, version, cx)))
                    .into_any_element(),
            );
        }
        if !resumes.listed.is_empty() {
            let count = resumes.listed.len();
            out.push(
                small_button("applykit.saved", format!("Saved resumes ({count})"))
                    .tooltip(
                        "Every resume saved for a job, including ones this posting did not match",
                    )
                    .on_click(cx.listener(|_, _, window, cx| {
                        let kit = cx.entity();
                        let sheet = cx.new(|cx| SavedResumesSheet::new(kit, cx));
                        // The sheet reads this view, which is being changed now.
                        window.defer(cx, move |window, cx| open_sheet(&sheet, window, cx));
                    }))
                    .into_any_element(),
            );
        }
        out.extend(self.open_error_banner("applykit.openError", cx));
        out
    }

    fn legacy(&self, cx: &mut Context<Self>) -> AnyElement {
        let is_busy = self.reusing_legacy || self.opening;
        v_flex()
            .id("applykit.legacyResumes")
            .test_support()
            .w_full()
            .items_start()
            .gap_1()
            .child(
                caption(
                    "note",
                    "Earlier shared Workday resume (not auto-matched — may belong to another same-title opening):",
                )
                .text_secondary(cx),
            )
            .children(self.resumes.legacy.iter().enumerate().map(|(i, item)| {
                let (copied, opened) = (item.clone(), item.clone());
                v_flex()
                    .id(("applykit.legacy", i))
                    .w_full()
                    .items_start()
                    .gap_1()
                    .child(caption("name", detail_of(item)))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                small_button(
                                    ("applykit.legacy.use", i),
                                    if self.reusing_legacy { "Copying…" } else { "Use for this job" },
                                )
                                .tooltip(
                                    "Copy this legacy resume onto this job's posting key without altering the older shared binding",
                                )
                                .disabled(is_busy)
                                .on_click(cx.listener(move |this, _, _, cx| this.reuse_legacy(&copied, cx))),
                            )
                            .child(
                                small_button(
                                    ("applykit.legacy.view", i),
                                    if self.opening { "Opening…" } else { "View" },
                                )
                                .tooltip(OPEN_LEGACY_HELP)
                                .disabled(is_busy)
                                .on_click(cx.listener(move |this, _, _, cx| this.open_listed(opened.clone(), cx))),
                            ),
                    )
            }))
            .into_any_element()
    }

    fn open_error_banner(&self, id: &'static str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let error = self.open_error.clone()?;
        let retried = self.last_opened.clone().filter(|_| error.can_retry);
        let banner = InlineErrorBanner::new(id, error)
            .when_some(retried, |b, item| {
                b.on_retry(cx.listener(move |this, _, _, cx| this.open_listed(item.clone(), cx)))
            })
            .on_dismiss(cx.listener(|this, _, _, cx| {
                this.open_error = None;
                cx.notify();
            }));
        Some(banner.into_any_element())
    }

    fn fill_step(&self, cx: &App) -> Vec<AnyElement> {
        vec![match apply_kit::distinct_apply_link(&self.job) {
            Some(link) => small_button("applykit.open", "Open application page")
                .tooltip("Open the application form in your browser, then press Fill in the Vani Apply extension")
                .on_click(move |_, _, cx| _ = external::open(&link, cx))
                .into_any_element(),
            None => caption(
                "applykit.fillNote",
                "Open the posting above, go to its application form, then press Fill in the Vani Apply extension.",
            )
            .text_secondary(cx)
            .into_any_element(),
        }]
    }

    fn applied_step(&self, step: &ApplyKitStep, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![if step.state == ApplyKitStepState::Done {
            caption("applykit.applied", "Marked applied")
                .text_secondary(cx)
                .into_any_element()
        } else {
            small_button(
                "applykit.mark",
                if self.marking {
                    "Marking…"
                } else {
                    "Mark applied"
                },
            )
            .tooltip("Record that you applied to this job")
            .disabled(self.marking)
            .on_click(cx.listener(|this, _, _, cx| this.mark(cx)))
            .into_any_element()
        }]
    }
}

fn resume_store(store: &BankStore) -> ResumeStore {
    ResumeStore::new(
        store.directory.join("resumes"),
        ResumeStore::DEFAULT_LOCK_WAIT,
    )
}

/// A resume the list still names, whose file the store no longer has.
fn no_longer_saved() -> anyhow::Error {
    anyhow!("that resume is no longer saved")
}

fn detail_of(item: &ResumeStoreListed) -> String {
    apply_kit::resume_detail(&item.name, item.bytes, &item.picked_at)
}

fn caption(id: &'static str, text: impl Into<SharedString>) -> Label {
    Label::new(text).id(id).w_full().font_caption()
}

fn small_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).outline().small().label(label)
}

/// The step's number, or the sign that it is done or could not be checked.
fn marker(step: &ApplyKitStep, cx: &App) -> AnyElement {
    let n = step.number;
    let (icon, tone, said) = match step.state {
        ApplyKitStepState::Done => (
            IconName::CircleCheck,
            SemanticTone::Healthy,
            format!("Step {n}, done"),
        ),
        ApplyKitStepState::Unavailable(_) => (
            IconName::TriangleAlert,
            SemanticTone::Warning,
            format!("Step {n}, could not be checked"),
        ),
        ApplyKitStepState::Todo | ApplyKitStepState::Manual => {
            return div()
                .id("marker")
                .test_support()
                .role(Role::Image)
                .aria_label(format!("Step {n}"))
                .flex_shrink_0()
                .size(px(18.))
                .rounded_full()
                .border_1()
                .border_color(cx.theme().muted_foreground)
                .flex()
                .items_center()
                .justify_center()
                .font_caption2()
                .text_secondary(cx)
                .child(n.to_string())
                .into_any_element();
        }
    };
    div()
        .id("marker")
        .test_support()
        .role(Role::Image)
        .aria_label(said)
        .flex_shrink_0()
        .size(px(18.))
        .child(
            Icon::new(icon)
                .with_size(px(18.))
                .text_color(tone.foreground(cx)),
        )
        .into_any_element()
}

impl Render for ApplyKitView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let steps = apply_kit::steps(&self.job, &self.answers(cx), &self.presence());
        div()
            .id("applykit")
            .test_support()
            .role(Role::Group)
            .aria_label(format!("Apply kit for {}", self.job.share_subject()))
            .w_full()
            .child(
                AccessibleSectionCard::new("applykit.card", "Apply kit")
                    .icon(IconName::Send)
                    .children(steps.iter().map(|step| self.row(step, cx))),
            )
    }
}

/// Every resume in the store, so one saved under an address this job does not have is still in reach.
pub struct SavedResumesSheet {
    kit: Entity<ApplyKitView>,
}

impl SavedResumesSheet {
    fn new(kit: Entity<ApplyKitView>, cx: &mut Context<Self>) -> Self {
        cx.observe(&kit, |_, _, cx| cx.notify()).detach();
        Self { kit }
    }
}

// No error slot: the app's own errors are the main window's, not this list's.
impl Sheet for SavedResumesSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(520., 400.)
    }
}

impl Render for SavedResumesSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (items, opening, error) = {
            let kit = self.kit.read(cx);
            (
                kit.resumes.listed.clone(),
                kit.opening,
                kit.open_error.clone(),
            )
        };
        let subtitle = if cfg!(target_os = "macos") {
            "Each file is the resume chosen for one job. Open it in Preview and check it before you submit."
        } else {
            "Each file is the resume chosen for one job. Open it and check it before you submit."
        };
        let dismissed = self.kit.clone();
        AdaptiveModalSheet::new("jobs.resumes", "Saved resumes", self, cx)
            .subtitle(subtitle)
            .dismiss_label("Done")
            .footer_leading(
                Label::new("Esc to close")
                    .id("jobs.resumes.esc")
                    .font_caption()
                    .text_secondary(cx),
            )
            .children(error.map(|error| {
                InlineErrorBanner::message("jobs.resumes.openError", error.message).on_dismiss(
                    move |_, _, cx| {
                        dismissed.update(cx, |kit, cx| {
                            kit.open_error = None;
                            cx.notify();
                        })
                    },
                )
            }))
            .children(items.into_iter().enumerate().map(|(i, item)| {
                let kit = self.kit.clone();
                h_flex()
                    .id(("jobs.resumes.row", i))
                    .w_full()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(detail_of(&item))
                                .id("name")
                                .font_callout()
                                .line_clamp(2),
                        ),
                    )
                    .child(
                        small_button(("jobs.resumes.view", i), "View")
                            .disabled(opening)
                            .on_click(move |_, _, cx| {
                                kit.update(cx, |kit, cx| kit.open_listed(item.clone(), cx))
                            }),
                    )
            }))
    }
}

#[cfg(test)]
mod tests;
