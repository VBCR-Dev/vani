//! Ports `PipelineView.swift`: whether the daily run happened, how it ended, what it spent against each cap and how
//! the decision models are set up, all from `vani status --json`. A section vani could not read says so; it never
//! shows as zero or fine. The options of a run started by hand are in `run_now_sheet.rs`.

use std::path::Path;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement as _,
    IntoElement, Keystroke, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use time::OffsetDateTime;
use vani_kit::drafting::LOGIN_KEY_STORE;
use vani_kit::home_overview;
use vani_kit::labels;
use vani_kit::pipeline::{
    PipelineHealth, PipelineIssueSeverity, PipelineStatus, PipelineStatusBackend,
    PipelineStatusBackends, PipelineStatusConfigFacet, PipelineStatusDaemon, PipelineStatusDecide,
    PipelineStatusLastRun, PipelineStatusLastRunAdvance, PipelineStatusLastRunAdvanceStop,
    PipelineStatusLastRunBackendErrors, PipelineStatusLastRunBoards, PipelineStatusLastRunProgress,
    PipelineStatusLastRunProgressAttention, PipelineStatusLastRunState,
    PipelineStatusLastRunTrigger, PipelineStatusLedgerFacet, PipelineStatusScheduleUnkept,
    local_date_time,
};
use vani_kit::pipeline_board::PipelineBoard;
use vani_kit::run_logs::RunFiles;
use vani_kit::schedule_toggle::{ScheduleToggle, ScheduleToggleTone};

use crate::accessibility_controls::{
    AccessibleCopyButton, AccessibleSectionCard, AccessibleSectionCardStyle, AccessibleSpinner,
    AccessibleStatusBadge, AccessibleStatusTone, InlineLoadingStatus, heading,
};
use crate::doctor_views::DoctorSection;
use crate::pipeline_board_view::{PipelineBoardView, progress_bar, run_controls, symbol_icon};
use crate::pipeline_model::{PipelineModel, PipelineModelFailureCopy};
use crate::responsive_layout::{close_sheet, open_sheet, wrap_layout};
use crate::vani_chrome::{Chrome, PaneScroll, SemanticTone, TextStyles};
use crate::window_key_monitor::{WindowKeyDownMonitor, WindowKeyFocus, shortcut_text};
use crate::{AppModels, external, model_work};

mod run_now_sheet;
use run_now_sheet::RunNowSheet;

const RUN_KEYS: &str = "secondary-shift-r";
const REFRESH_KEYS: &str = "secondary-r";

/// Label column for a pipeline status row. Wide enough that "Semantic, before advance" stays one line.
const LABEL_WIDTH: f32 = 196.;

/// How long the button says "Copied".
const COPIED_FOR: Duration = Duration::from_millis(1500);

/// What the system calls the app that shows files.
#[cfg(target_os = "macos")]
const FILES: &str = "Finder";
#[cfg(target_os = "windows")]
const FILES: &str = "File Explorer";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const FILES: &str = "Files";

pub struct PipelineView {
    pipeline: Entity<PipelineModel>,
    doctor: Entity<DoctorSection>,
    sheet: Option<Entity<RunNowSheet>>,
    /// The run files on disk, and the status they were looked up for.
    files: RunFiles,
    files_read_for: Option<OffsetDateTime>,
    _keys: WindowKeyDownMonitor,
    _observing: Vec<Subscription>,
}

#[derive(Clone, Copy)]
enum PipelineKey {
    RunNow,
    Refresh,
}

impl PipelineView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let AppModels { app, pipeline, .. } = cx.global::<AppModels>().clone();
        let observing = vec![
            cx.observe_in(&pipeline, window, |this, _, window, cx| {
                this.sync(window, cx);
                cx.notify();
            }),
            cx.observe(&app, |_, _, cx| cx.notify()),
            cx.on_release_in(window, |this, window, cx| {
                if let Some(sheet) = this.sheet.take() {
                    close_sheet(sheet.entity_id(), window, cx);
                }
            }),
        ];
        let keys = {
            let pipeline = pipeline.clone();
            WindowKeyDownMonitor::new(window, cx, pipeline_key, move |key, _, cx| {
                pipeline.update(cx, |pipeline, cx| match key {
                    PipelineKey::RunNow if pipeline.run_blocker().is_none() => {
                        pipeline.open_run_now(cx)
                    }
                    PipelineKey::Refresh if !pipeline.loading() => drop(pipeline.refresh(true, cx)),
                    _ => {}
                })
            })
        };
        drop(app.update(cx, |app, cx| app.refresh_schedule(cx)));
        drop(pipeline.update(cx, |pipeline, cx| pipeline.refresh(true, cx)));
        // Another pane may have asked for the run sheet before it showed this one.
        cx.defer_in(window, |this, window, cx| this.sync(window, cx));
        Self {
            pipeline,
            doctor: cx.new(|cx| DoctorSection::new(window, cx)),
            sheet: None,
            files: RunFiles::default(),
            files_read_for: None,
            _keys: keys,
            _observing: observing,
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_sheet(window, cx);
        self.look_for_files(cx);
    }

    /// Opens the run sheet the model asks for, and closes it when the model no longer does.
    fn sync_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pipeline = self.pipeline.read(cx);
        let wanted = pipeline
            .run_sheet()
            .map(|sheet| sheet.presentation(pipeline.daemon_running()));
        match (wanted, &self.sheet) {
            (Some(presentation), None) => {
                let sheet = cx.new(|cx| RunNowSheet::new(presentation, window, cx));
                open_sheet(&sheet, window, cx);
                sheet.update(cx, |sheet, cx| sheet.focus(window, cx));
                self.sheet = Some(sheet);
            }
            (None, Some(sheet)) => {
                close_sheet(sheet.entity_id(), window, cx);
                self.sheet = None;
            }
            _ => {}
        }
    }

    /// Looks up the files of the Logs menu after each status read, off the UI thread.
    fn look_for_files(&mut self, cx: &mut Context<Self>) {
        let Some(status) = self.pipeline.read(cx).status() else {
            return;
        };
        if self.files_read_for == Some(status.generated_at) {
            return;
        }
        self.files_read_for = Some(status.generated_at);
        let state = status.state_dir.clone();
        let read_for = self.files_read_for;
        let work = model_work::blocking(cx, move || RunFiles::existing(&state));
        drop(model_work::run(cx, async move |this, cx| {
            let files = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.files_read_for == read_for {
                    this.files = files;
                    cx.notify();
                }
            });
        }));
    }

    fn banners(&self, cx: &App) -> impl Iterator<Item = AnyElement> + use<> {
        let pipeline = self.pipeline.read(cx);
        let banner = |id: &'static str, title: &'static str, message: Option<&str>, stale: bool| {
            message.map(|message| error_banner(id, title, message, stale, cx).into_any_element())
        };
        [
            banner(
                "pipeline.error",
                "Vani could not report its status",
                pipeline.error(),
                pipeline.status().is_some(),
            ),
            banner(
                "pipeline.run_error",
                "The manual run could not start",
                pipeline.run_error(),
                false,
            ),
            banner(
                "pipeline.run_unverified",
                "The manual run ended with an error and vani's record of it could not be read",
                pipeline.run_unverified(),
                false,
            ),
        ]
        .into_iter()
        .flatten()
    }

    /// The run that is going, as its board when the status has one and as the banner until then.
    fn running(&self, cx: &App) -> Option<AnyElement> {
        let pipeline = self.pipeline.read(cx);
        let run = pipeline
            .status()
            .map(|s| &s.last_run)
            .filter(|r| r.state == PipelineStatusLastRunState::Running);
        if let Some(board) = run.and_then(PipelineBoard::present) {
            return Some(
                PipelineBoardView::new(board)
                    .shows_run_controls()
                    .into_any_element(),
            );
        }
        (pipeline.starting_run() || pipeline.run_in_progress() || pipeline.waiting_for_daemon())
            .then(|| running_banner(pipeline, cx).into_any_element())
    }

    fn sections(&self, cx: &App) -> Vec<AnyElement> {
        let pipeline = self.pipeline.read(cx);
        let Some(status) = pipeline.status() else {
            return if pipeline.error().is_none() {
                let reading = InlineLoadingStatus::new("pipeline.reading", "Reading status…");
                vec![
                    h_flex()
                        .w_full()
                        .min_h(px(200.))
                        .justify_center()
                        .child(reading)
                        .into_any_element(),
                ]
            } else {
                Vec::new()
            };
        };
        vec![
            status_header(status, cx).into_any_element(),
            schedule_section(status.daemon.as_ref(), cx).into_any_element(),
            self.last_run_section(status, cx).into_any_element(),
            div()
                .id("pipeline.doctor")
                .test_support()
                .w_full()
                .flex_shrink_0()
                .child(self.doctor.clone())
                .into_any_element(),
            spend_section(&status.backends, cx).into_any_element(),
            ledger_section(&status.ledger, cx).into_any_element(),
            decide_section(&status.decide, &status.config, cx).into_any_element(),
        ]
    }

    fn last_run_section(&self, status: &PipelineStatus, cx: &App) -> impl IntoElement + use<> {
        let run = &status.last_run;
        let mut rows = last_run_rows(status, OffsetDateTime::now_utc());
        // The run's files and its failures come before the schedule, as in the Swift view.
        let schedule = rows.split_off(rows.iter().position(|r| r.schedule).unwrap_or(rows.len()));
        let board = (run.ok && !matches!(run.state, PipelineStatusLastRunState::Running))
            .then(|| PipelineBoard::present(run))
            .flatten();
        panel("pipeline.last_run", "Last run")
            .children(board.map(|board| div().pb_1().child(PipelineBoardView::new(board))))
            .children(
                rows.into_iter()
                    .map(|row| row.render("pipeline.last_run", cx)),
            )
            .children(self.run_tools(status, cx))
            .children(
                schedule
                    .into_iter()
                    .map(|row| row.render("pipeline.last_run", cx)),
            )
    }

    /// Copy failures and the run's files. The failure text is vani's (`vani runs failures`): this row asks for it and
    /// copies it, and says so when it cannot. The button is there only when the last run has something to report; the
    /// Logs menu lists only the files that exist.
    fn run_tools(&self, status: &PipelineStatus, cx: &App) -> Option<impl IntoElement + use<>> {
        let has_failures = status.last_run.has_failures();
        if !has_failures && self.files.is_empty() {
            return None;
        }
        let failed = match self.pipeline.read(cx).failure_copy() {
            PipelineModelFailureCopy::Failed(message) => Some(message.clone()),
            _ => None,
        };
        let pipeline = self.pipeline.clone();
        Some(
            v_flex()
                .w_full()
                .gap(px(6.))
                .pt_1()
                .child(
                    h_flex()
                        .gap_2()
                        .when(has_failures, |this| this.child(self.copy_button(cx)))
                        .when(!self.files.is_empty(), |this| {
                            this.child(logs_menu(self.files.clone()))
                        }),
                )
                .children(failed.map(|message| {
                    h_flex()
                        .items_start()
                        .gap(px(6.))
                        .font_callout()
                        .child(
                            Label::new(message)
                                .id("pipeline.failures.error")
                                .selectable(true)
                                .min_w_0()
                                .text_color(SemanticTone::Problem.foreground(cx)),
                        )
                        .child(
                            Button::new("pipeline.failures.dismiss")
                                .link()
                                .small()
                                .label("Dismiss")
                                .on_click(move |_, _, cx| {
                                    pipeline.update(cx, |m, cx| m.reset_failure_copy(cx))
                                }),
                        )
                })),
        )
    }

    fn copy_button(&self, cx: &App) -> Button {
        let (label, icon) = match self.pipeline.read(cx).failure_copy() {
            PipelineModelFailureCopy::Copying => ("Copying…", IconName::Copy),
            PipelineModelFailureCopy::Copied => ("Copied", IconName::Check),
            _ => ("Copy failures", IconName::Copy),
        };
        let pipeline = self.pipeline.clone();
        Button::new("pipeline.copy_failures")
            .outline()
            .small()
            .icon(icon)
            .label(label)
            .disabled(*self.pipeline.read(cx).failure_copy() == PipelineModelFailureCopy::Copying)
            .tooltip("Copy the last run's failed boards, backend errors, stage gaps, error and log paths as plain text")
            .on_click(move |_, _, cx| copy_failures(&pipeline, cx))
    }

    fn toolbar(&self, cx: &App) -> impl IntoElement + use<> {
        let (run, refresh) = (self.pipeline.clone(), self.pipeline.clone());
        let pipeline = self.pipeline.read(cx);
        let blocker = pipeline.run_blocker();
        let help = blocker.map_or_else(
            || {
                format!(
                    "Run the pipeline now, with options for this run only ({})",
                    shortcut_text(RUN_KEYS, cx)
                )
            },
            str::to_owned,
        );
        pane_toolbar("Pipeline", cx)
            .child(
                Button::new("pipeline.run_button")
                    .outline()
                    .icon(IconName::Play)
                    .label("Run Now…")
                    .tooltip(help)
                    .disabled(blocker.is_some())
                    .on_click(move |_, _, cx| run.update(cx, |m, cx| m.open_run_now(cx))),
            )
            .child(
                Button::new("pipeline.refresh")
                    .outline()
                    .icon(IconName::RotateCw)
                    .label("Refresh")
                    .tooltip(format!(
                        "Read the status again ({})",
                        shortcut_text(REFRESH_KEYS, cx)
                    ))
                    .disabled(pipeline.loading())
                    .on_click(move |_, _, cx| {
                        drop(refresh.update(cx, |m, cx| m.refresh(true, cx)))
                    }),
            )
    }
}

impl Render for PipelineView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().child(self.toolbar(cx)).child(
            div().flex_1().min_h_0().w_full().child(
                PaneScroll::new("pipeline.pane")
                    .children(self.banners(cx))
                    .children(self.running(cx))
                    .children(self.sections(cx)),
            ),
        )
    }
}

/// The bar over a pane: its name, and its buttons at the trailing end.
pub(crate) fn pane_toolbar(title: &'static str, cx: &App) -> gpui_kit::Div {
    h_flex()
        .w_full()
        .flex_shrink_0()
        .gap_2()
        .px_5()
        .py(px(10.))
        .border_b_1()
        .border_color(gpui_kit::component::ActiveTheme::theme(cx).border)
        .child(div().flex_1().min_w_0().font_headline().child(title))
}

fn pipeline_key(key: &Keystroke, focus: WindowKeyFocus) -> Option<PipelineKey> {
    let held = key.modifiers;
    let secondary = if cfg!(target_os = "macos") {
        held.platform && !held.control
    } else {
        held.control && !held.platform
    };
    if focus.sheet || !secondary || held.alt || key.key != "r" {
        return None;
    }
    Some(if held.shift {
        PipelineKey::RunNow
    } else {
        PipelineKey::Refresh
    })
}

/// Copies vani's failure report, and says "Copied" for a moment.
fn copy_failures(pipeline: &Entity<PipelineModel>, cx: &mut App) {
    let copied = pipeline.update(cx, |pipeline, cx| {
        pipeline.copy_failures(
            |text, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned())),
            cx,
        )
    });
    let pipeline = pipeline.downgrade();
    drop(model_work::run_app(cx, async move |cx| {
        copied.await;
        cx.background_executor().timer(COPIED_FOR).await;
        let _ = pipeline.update(cx, |pipeline, cx| {
            if *pipeline.failure_copy() == PipelineModelFailureCopy::Copied {
                pipeline.reset_failure_copy(cx);
            }
        });
    }));
}

fn logs_menu(files: RunFiles) -> impl IntoElement {
    Button::new("pipeline.logs")
        .outline()
        .small()
        .label("Logs")
        .dropdown_caret(true)
        .tooltip("Open or reveal the last manual run's log, the run record, and the kept history of earlier runs")
        .dropdown_menu(move |mut menu, _, _| {
            let open = |title: &str, path: &Path| {
                let path = path.to_owned();
                PopupMenuItem::new(title.to_owned()).on_click(move |_, _, cx| external::open_file(&path, cx))
            };
            let reveal = |title: &str, path: &Path| {
                let path = path.to_owned();
                PopupMenuItem::new(format!("{title} in {FILES}"))
                    .on_click(move |_, _, cx| external::reveal(std::slice::from_ref(&path), cx))
            };
            if let Some(log) = &files.manual_log {
                menu = menu.item(open("Open Log", log)).item(reveal("Show Log", log));
            }
            if let Some(record) = &files.record {
                menu = menu.item(open("Open Run Record", record)).item(reveal("Show Run Record", record));
            }
            if let Some(history) = &files.history_folder {
                menu = menu.item(open(&format!("Show Run History in {FILES}"), history));
            }
            menu
        })
}

// MARK: - Running

/// A run going now: started here (Stop sends it SIGTERM, and vani records it cancelled) or elsewhere (the daemon, a
/// shell), which this app never signals.
fn running_banner(pipeline: &PipelineModel, cx: &App) -> impl IntoElement + use<> {
    let live = live_progress(pipeline);
    let says = RunningWords::of(pipeline, live, OffsetDateTime::now_utc());
    let meter = live.filter(|p| p.ok).and_then(|p| Some((p, p.meter()?)));
    let tone = match live.map(PipelineStatusLastRunProgress::attention) {
        Some(PipelineStatusLastRunProgressAttention::Caution) => SemanticTone::Warning,
        Some(PipelineStatusLastRunProgressAttention::Problem) => SemanticTone::Problem,
        _ => SemanticTone::Info,
    };
    let portal = live.map(|p| p.portal_id()).filter(|id| !id.is_empty());
    let quiet = |id: &'static str, text: String| {
        (!text.is_empty()).then(|| Label::new(text).id(id).font_callout().text_secondary(cx))
    };
    let below = if let Some((live, meter)) = &meter {
        let facts = [
            ("pipeline.running.place", live.place_text()),
            ("pipeline.running.phase", live.phase_note()),
            ("pipeline.running.parallel", live.parallel_note()),
        ];
        v_flex()
            .w_full()
            .gap_2()
            .child(
                progress_bar("pipeline.running.progress", meter.done, meter.total)
                    .color(match tone {
                        SemanticTone::Info => SemanticTone::Accent.foreground(cx),
                        tone => tone.foreground(cx),
                    })
                    .accessibility_label(format!("Progress, {}", live.place_text())),
            )
            .child(
                wrap_layout(8.)
                    .children(facts.into_iter().filter_map(|(id, text)| quiet(id, text))),
            )
            .children(quiet("pipeline.running.counts", live.counts_text()))
            .into_any_element()
    } else {
        div()
            .children(quiet("pipeline.running.detail", says.detail))
            .into_any_element()
    };
    v_flex()
        .id("pipeline.running")
        .test_support()
        .role(Role::Group)
        .w_full()
        .gap_2()
        .p(px(10.))
        .rounded(px(8.))
        .semantic_surface(tone, false, cx)
        .child(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(10.))
                .when(meter.is_none(), |this| {
                    this.child(div().pt(px(3.)).child(AccessibleSpinner::new(
                        "pipeline.running.spinner",
                        "Running",
                    )))
                })
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            Label::new(says.title)
                                .id("pipeline.running.title")
                                .font_semibold(),
                        )
                        .children(portal.map(|id| {
                            Label::new(id)
                                .id("pipeline.running.portal")
                                .selectable(true)
                                .font_callout()
                                .monospaced(cx)
                                .text_secondary(cx)
                        })),
                )
                .child(run_controls(cx)),
        )
        .child(below)
        .children(says.footnote.map(|note| {
            let note = Label::new(note)
                .id("pipeline.running.footnote")
                .text_secondary(cx);
            if says.footnote_is_quiet {
                note.font_caption()
            } else {
                note.font_callout()
            }
        }))
}

/// The snapshot of a run that is already going. Nothing while this app is still starting one or waiting for the
/// daemon to pick it up.
fn live_progress(pipeline: &PipelineModel) -> Option<&PipelineStatusLastRunProgress> {
    if pipeline.starting_run() || pipeline.waiting_for_daemon() {
        return None;
    }
    let run = &pipeline.status()?.last_run;
    run.progress
        .as_ref()
        .filter(|_| run.state == PipelineStatusLastRunState::Running)
}

#[derive(Debug, PartialEq)]
struct RunningWords {
    title: String,
    /// The sentence under the title when there is no bar: starting, waiting, a snapshot that could not be read, or a
    /// stage with no fraction.
    detail: String,
    /// How long the run has been going, and that one started outside this app cannot be stopped from the button.
    footnote: Option<String>,
    footnote_is_quiet: bool,
}

impl RunningWords {
    fn of(
        pipeline: &PipelineModel,
        live: Option<&PipelineStatusLastRunProgress>,
        now: OffsetDateTime,
    ) -> Self {
        let before = |title: &str, detail: &str| Self {
            title: title.to_owned(),
            detail: detail.to_owned(),
            footnote: None,
            footnote_is_quiet: false,
        };
        if pipeline.starting_run() {
            let detail = if pipeline.daemon_running() {
                "Asking the daemon, which holds the ledger, to make this run."
            } else {
                "Reading the model keys and starting vani."
            };
            return before("Starting a run…", detail);
        }
        if pipeline.waiting_for_daemon() {
            let detail = if pipeline.daemon_running() {
                "The daemon checks for it every few seconds, after any run it is making now. It runs with the daemon's own keys and can be stopped only by stopping the daemon."
            } else {
                "The daemon is not running. Your request stays for up to an hour and runs when a daemon starts again."
            };
            return before("Waiting for the daemon to pick up your run", detail);
        }
        let ours = pipeline.manual_run().is_some();
        let read = live.filter(|p| p.ok);
        let headline = read.map(|p| p.headline()).filter(|h| !h.is_empty());
        let line = read.map(|p| p.line()).unwrap_or_default();
        let detail = match live {
            Some(p) if !p.ok => {
                let why = PipelineStatus::bounded(p.reason.as_deref().unwrap_or("unreadable"), 300);
                format!("Live progress could not be read: {why}.")
            }
            _ => line.clone(),
        };
        let started = pipeline
            .status()
            .filter(|s| s.last_run.state == PipelineStatusLastRunState::Running)
            .and_then(|s| s.last_run.started_at)
            .map(|at| format!("Started {} ago. ", ago(at, now)))
            .unwrap_or_default();
        let elsewhere = if ours {
            ""
        } else {
            "It was started by the daemon or a shell, so it can be stopped only there. "
        };
        let fresh = live
            .map(|p| p.updated_text(now))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "This page updates every few seconds.".to_owned());
        Self {
            title: headline.unwrap_or_else(|| {
                if ours {
                    "Your run is going"
                } else {
                    "A run is going"
                }
                .to_owned()
            }),
            detail,
            footnote: Some(format!("{started}{elsewhere}{fresh}")),
            footnote_is_quiet: read.is_some_and(|p| p.meter().is_some() || !line.is_empty()),
        }
    }
}

// MARK: - Sections

fn error_banner(
    id: &'static str,
    title: &'static str,
    message: &str,
    stale: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let part = |name: &str| SharedString::from(format!("{id}.{name}"));
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Alert)
        .w_full()
        .items_start()
        .gap_2()
        .p(px(10.))
        .rounded(px(8.))
        .semantic_surface(SemanticTone::Problem, true, cx)
        .child(
            Icon::new(IconName::OctagonAlert)
                .mt(px(3.))
                .flex_shrink_0()
                .text_color(SemanticTone::Problem.foreground(cx)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(Label::new(title).id(part("title")).font_semibold())
                .child(
                    Label::new(message.to_owned())
                        .id(part("message"))
                        .selectable(true),
                )
                .when(stale, |this| {
                    this.child(
                        Label::new("What is shown below is from the last successful read.")
                            .id(part("stale"))
                            .text_secondary(cx),
                    )
                }),
        )
        .child(
            AccessibleCopyButton::new(
                part("copy"),
                "Copy error details",
                format!("{title}\n{message}"),
            )
            .help("Copy error details to clipboard"),
        )
}

fn status_header(status: &PipelineStatus, cx: &App) -> impl IntoElement + use<> {
    let now = OffsetDateTime::now_utc();
    let health = status.health(now);
    let tone = match health {
        PipelineHealth::Healthy => SemanticTone::Healthy,
        PipelineHealth::Warning => SemanticTone::Warning,
        PipelineHealth::Problem => SemanticTone::Problem,
    };
    v_flex()
        .id("pipeline.health")
        .test_support()
        .role(Role::Group)
        .w_full()
        .gap(px(10.))
        .child(
            h_flex()
                .gap_2()
                .child(
                    Icon::new(symbol_icon(home_overview::health_symbol(health)))
                        .with_size(px(22.))
                        .flex_shrink_0()
                        .text_color(tone.foreground(cx)),
                )
                .child(
                    heading("pipeline.health.title", health_title(health), 1)
                        .font_title2()
                        .font_semibold(),
                ),
        )
        .children(
            status
                .issues(now)
                .into_iter()
                .enumerate()
                .map(|(ix, issue)| {
                    let (icon, tone) = match issue.severity {
                        PipelineIssueSeverity::Problem => {
                            (IconName::CircleX, SemanticTone::Problem)
                        }
                        PipelineIssueSeverity::Warning => {
                            (IconName::TriangleAlert, SemanticTone::Warning)
                        }
                    };
                    let detail = issue.detail.filter(|d| !d.is_empty());
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap_2()
                        .child(
                            Icon::new(icon)
                                .mt(px(3.))
                                .flex_shrink_0()
                                .text_color(tone.foreground(cx)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    Label::new(issue.title)
                                        .id(SharedString::from(format!("pipeline.issue.{ix}"))),
                                )
                                .children(detail.map(|detail| {
                                    Label::new(detail)
                                        .id(SharedString::from(format!(
                                            "pipeline.issue.{ix}.detail"
                                        )))
                                        .selectable(true)
                                        .font_callout()
                                        .text_secondary(cx)
                                })),
                        )
                }),
        )
}

fn health_title(health: PipelineHealth) -> &'static str {
    match health {
        PipelineHealth::Healthy => "Pipeline is healthy",
        PipelineHealth::Warning => "Pipeline needs a look",
        PipelineHealth::Problem => "Pipeline needs attention",
    }
}

fn panel(id: &'static str, title: impl Into<SharedString>) -> AccessibleSectionCard {
    AccessibleSectionCard::new(id, title)
        .heading_level(2)
        .style(AccessibleSectionCardStyle::Panel)
}

/// "Run on schedule": the switch that keeps `vani daemon` running, where the app has one, and otherwise what keeps
/// the schedule.
fn schedule_section(daemon: Option<&PipelineStatusDaemon>, cx: &App) -> impl IntoElement + use<> {
    let app = cx.global::<AppModels>().app.clone();
    let quiet = |id: &'static str, text: String| Label::new(text).id(id).text_secondary(cx);
    let card = panel("pipeline.schedule", "Run on schedule");
    let Some(ScheduleToggle {
        tone,
        is_on,
        is_enabled,
        headline,
        detail,
        ..
    }) = app.read(cx).schedule_toggle(daemon)
    else {
        return card
            .child(Label::new(daemon_line(daemon)).id("pipeline.schedule.daemon"))
            .child(
                quiet(
                    "pipeline.schedule.note",
                    "The daily run happens while vani daemon is running, also with this app closed. This app does not start it: run it from a terminal, or as a service that starts when you sign in."
                        .to_owned(),
                )
                .font_caption(),
            );
    };
    let tint = match tone {
        ScheduleToggleTone::Normal => None,
        ScheduleToggleTone::Warning => Some(SemanticTone::Warning),
        ScheduleToggleTone::Problem => Some(SemanticTone::Problem),
    };
    card.child(
        Switch::new("pipeline.runOnSchedule")
            .checked(is_on)
            .disabled(!is_enabled)
            .label(headline)
            .when_some(tint, |this, tone| this.text_color(tone.foreground(cx)))
            .on_change(move |on, _, cx| drop(app.update(cx, |app, cx| app.set_schedule_enabled(*on, cx)))),
    )
    .children(
        detail
            .filter(|d| !d.is_empty())
            .map(|detail| quiet("pipeline.schedule.detail", detail).selectable(true).font_callout()),
    )
    .child(
        quiet(
            "pipeline.schedule.note",
            format!(
                "Runs Vani's daemon in the background, so the daily run happens with this app closed. The decision key is read from your {LOGIN_KEY_STORE} and held only by that process; it is never written to a file."
            ),
        )
        .font_caption(),
    )
}

fn daemon_line(daemon: Option<&PipelineStatusDaemon>) -> String {
    match daemon {
        None => "Vani did not say whether its daemon is running.".to_owned(),
        Some(d) if !d.ok => {
            let why = PipelineStatus::bounded(d.reason.as_deref().unwrap_or("unreadable"), 300);
            format!("The daemon's state is unknown: {why}")
        }
        Some(d) if d.running => {
            let pid = d.pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default();
            format!("A daemon is keeping the schedule{pid}.")
        }
        Some(_) => "No daemon is running, so nothing fires the daily run.".to_owned(),
    }
}

/// One line of a section: a label and what vani said.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    label: String,
    value: String,
    secondary: bool,
    /// A line of the schedule, which stays under the run's files.
    schedule: bool,
    help: Option<&'static str>,
    /// Shown in place of the value: a backend and what it answered.
    example: Option<String>,
}

impl Row {
    fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            secondary: false,
            schedule: false,
            help: None,
            example: None,
        }
    }

    fn secondary(mut self, secondary: bool) -> Self {
        self.secondary = secondary;
        self
    }

    fn scheduled(mut self) -> Self {
        self.schedule = true;
        self
    }

    /// "<section>.<label>", or the value's own words for a line that continues the one above.
    fn id(&self, section: &str) -> SharedString {
        let name = if self.label.is_empty() {
            &self.value
        } else {
            &self.label
        };
        let name: String = name
            .chars()
            .take(60)
            .map(|c| {
                if c.is_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        format!("{section}.{name}").into()
    }

    fn render(self, section: &str, cx: &App) -> AnyElement {
        let id = self.id(section);
        let value = Label::new(self.value).id("value").selectable(true);
        let row = h_flex()
            .id(id)
            .test_support()
            .w_full()
            .items_start()
            .gap_2()
            .child(
                div()
                    .w(px(LABEL_WIDTH))
                    .flex_shrink_0()
                    .when(!self.label.is_empty(), |this| {
                        this.child(Label::new(self.label).id("label").text_secondary(cx))
                    }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(if self.example.is_some() {
                        value.font_medium()
                    } else if self.secondary {
                        value.text_secondary(cx)
                    } else {
                        value
                    })
                    .children(self.example.map(|example| {
                        div()
                            .font_callout()
                            .monospaced(cx)
                            .text_secondary(cx)
                            .line_clamp(3)
                            .child(Label::new(example).id("example").selectable(true))
                    })),
            );
        match self.help {
            Some(help) => row
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(help).build(window, cx)
                })
                .into_any_element(),
            None => row.into_any_element(),
        }
    }
}

fn unknown(reason: Option<&str>) -> String {
    format!("Unknown: {}", reason.unwrap_or("unreadable"))
}

fn ago(at: OffsetDateTime, now: OffsetDateTime) -> String {
    PipelineStatus::age((now - at).as_seconds_f64())
}

fn duration(seconds: f64) -> String {
    if seconds < 90. {
        format!("{} s", seconds.round())
    } else {
        format!("{} min", (seconds / 60.).round())
    }
}

fn last_run_rows(status: &PipelineStatus, now: OffsetDateTime) -> Vec<Row> {
    let run = &status.last_run;
    let mut rows = Vec::new();
    if !run.ok {
        rows.push(Row::new("State", unknown(run.reason.as_deref())));
    } else if run.state == PipelineStatusLastRunState::Never {
        rows.push(Row::new("State", "No run recorded yet"));
    } else {
        run_rows(run, now, &mut rows);
    }
    if let Some(skip) = status.last_skip.as_ref().filter(|s| !s.ok) {
        let why = skip.reason.as_deref().unwrap_or("unreadable");
        rows.push(Row::new(
            "Skipped slot",
            format!("Could not be read: {why}"),
        ));
    } else if let Some(skip) = status.skipped_slot() {
        rows.push(Row::new(
            "Skipped slot",
            skip.detail()
                .unwrap_or_else(|| "A daily slot was skipped".to_owned()),
        ));
    }
    if let Some(inbox) = &status.inbox {
        rows.push(
            Row::new("Inbox", PipelineStatus::bounded(&inbox.summary(), 500))
                .secondary(!inbox.needs_attention()),
        );
    }
    schedule_rows(status, &mut rows);
    rows
}

fn run_rows(run: &PipelineStatusLastRun, now: OffsetDateTime, rows: &mut Vec<Row>) {
    let bounded = PipelineStatus::bounded;
    rows.push(Row::new("State", state_text(run.state)));
    if let Some(trigger) = &run.trigger {
        let options = run
            .options
            .as_ref()
            .and_then(|o| o.summary())
            .map(|s| format!(": {s}"))
            .unwrap_or_default();
        rows.push(Row::new("Started by", trigger_text(trigger) + &options));
    }
    if let Some(started) = run.started_at {
        rows.push(Row::new(
            "Started",
            format!("{} ({} ago)", local_date_time(started), ago(started, now)),
        ));
    }
    if let Some(seconds) = run.duration_sec {
        rows.push(Row::new("Took", duration(seconds)));
    }
    if let Some(added) = run.postings_added() {
        let (before, after) = (
            run.postings_before.unwrap_or(0),
            run.postings_after.unwrap_or(0),
        );
        rows.push(Row::new(
            "Ledger",
            format!("{added:+} postings ({before} → {after})"),
        ));
    }
    let changes: Vec<String> = run
        .status_changes()
        .iter()
        .map(|(status, delta)| {
            format!(
                "{} {}{delta}",
                labels::label(status),
                if *delta > 0 { "+" } else { "" }
            )
        })
        .collect();
    if !changes.is_empty() {
        rows.push(Row::new("Status changes", changes.join(", ")).secondary(true));
    }
    if let Some(error) = run.error.as_deref().filter(|e| !e.is_empty()) {
        let label = run
            .stage
            .as_ref()
            .map_or_else(|| "Error".to_owned(), |stage| format!("Failed at {stage}"));
        rows.push(Row::new(label, error));
    }
    if let Some(boards) = &run.boards {
        if let Some(fetch) = boards.fetch_summary() {
            rows.push(
                Row::new("Board fetches", fetch_line(boards, fetch))
                    .secondary(boards.pay_failed == 0),
            );
        }
        if let Some(short) = boards.short_summary() {
            rows.push(Row::new("Listed short", bounded(&short, 500)).secondary(true));
        }
    }
    if let Some(advance) = &run.advance {
        advance_rows(advance, rows);
    }
    if let Some(errors) = &run.backend_errors {
        backend_error_rows(errors, rows);
    }
    if let Some(error) = run.impressions_error.as_deref().filter(|e| !e.is_empty()) {
        rows.push(Row::new("Impressions", bounded(error, 500)));
    }
    if run.log_dropped > 0 {
        rows.push(Row::new(
            "Run log",
            format!("{} line(s) dropped after the 1 MiB cap", run.log_dropped),
        ));
    }
    if let Some(shadow) = run.shadow.as_ref().filter(|s| s.is_failure()) {
        rows.push(Row::new("Shadow", shadow.summary()));
    }
    let mut stage = |label: &str, report: Option<(String, bool)>| {
        rows.extend(report.map(|(summary, failed)| Row::new(label, summary).secondary(!failed)));
    };
    stage(
        "Exclusions",
        run.exclusions
            .as_ref()
            .map(|r| (r.summary(), r.is_failure())),
    );
    stage(
        "Logos",
        run.logos.as_ref().map(|r| (r.summary(), r.is_failure())),
    );
    stage(
        "Near-duplicates",
        run.near_dup.as_ref().map(|r| (r.summary(), r.is_failure())),
    );
    stage(
        "Semantic, before advance",
        run.semantic_pre
            .as_ref()
            .map(|r| (r.summary(), r.is_failure())),
    );
    stage(
        "Semantic",
        run.semantic.as_ref().map(|r| (r.summary(), r.is_failure())),
    );
    stage(
        "Digest",
        run.digest_warning
            .as_deref()
            .filter(|w| !w.is_empty())
            .map(|w| (bounded(w, 500), true)),
    );
    stage(
        "Notes",
        run.explain.as_ref().map(|r| (r.summary(), r.is_failure())),
    );
}

fn state_text(state: PipelineStatusLastRunState) -> &'static str {
    match state {
        PipelineStatusLastRunState::Ok => "Succeeded",
        PipelineStatusLastRunState::Failed => "Failed",
        PipelineStatusLastRunState::Cancelled => "Cancelled",
        PipelineStatusLastRunState::Running => "Running now",
        PipelineStatusLastRunState::Interrupted => "Did not finish (its process is gone)",
        PipelineStatusLastRunState::Never => "No run recorded yet",
        PipelineStatusLastRunState::Unknown => "Unknown",
    }
}

fn trigger_text(trigger: &PipelineStatusLastRunTrigger) -> String {
    match trigger {
        PipelineStatusLastRunTrigger::Schedule => "The daily schedule".to_owned(),
        PipelineStatusLastRunTrigger::Manual => "You (Run Now or vani run-once)".to_owned(),
        PipelineStatusLastRunTrigger::Unknown(raw) => PipelineStatus::bounded(raw, 40),
    }
}

/// Pay and detail counts. The board list itself is the progress board.
fn fetch_line(boards: &PipelineStatusLastRunBoards, fetch: String) -> String {
    match boards
        .pay_error
        .as_deref()
        .filter(|e| boards.pay_failed > 0 && !e.is_empty())
    {
        Some(error) => format!("{fetch}: {}", PipelineStatus::bounded(error, 200)),
        None => fetch,
    }
}

/// What the run's advance phase got through, and what the per-run cap or an early stop left waiting for the next run.
fn advance_rows(advance: &PipelineStatusLastRunAdvance, rows: &mut Vec<Row>) {
    let mut first = Row::new("Advanced", advance.summary());
    first.help = Some(
        "Eligible postings are every one waiting for a stage (triage, score or explain), so this can be more than the Jobs tab's awaiting-triage count.",
    );
    rows.push(first);
    let mut more = |line: Option<String>, secondary: bool| {
        rows.extend(line.map(|line| Row::new("", line).secondary(secondary)));
    };
    more(advance.parallel_note(), true);
    more(advance.outcome(), true);
    more(
        advance.stop_note(),
        advance.stopped == Some(PipelineStatusLastRunAdvanceStop::Cap),
    );
    more(advance.fail_open.summary(), !advance.fail_open.is_failure());
    more(advance.notes.summary(), !advance.notes.is_failure());
}

/// Why decision backends refused calls this run. The examples are provider error text: shown as written, three lines
/// each at most.
fn backend_error_rows(errors: &PipelineStatusLastRunBackendErrors, rows: &mut Vec<Row>) {
    const SHOWN: usize = 3;
    rows.push(Row::new("Backend errors", errors.summary()));
    rows.extend(errors.lines(SHOWN).into_iter().map(|line| {
        let calls = if line.count == 1 { "call" } else { "calls" };
        let mut row = Row::new("", format!("{}: {} {calls}", line.backend, line.count));
        row.example = Some(line.example);
        row
    }));
    rows.extend(
        errors
            .more_note(SHOWN)
            .map(|more| Row::new("", more).secondary(true)),
    );
}

fn schedule_rows(status: &PipelineStatus, rows: &mut Vec<Row>) {
    let schedule = &status.schedule;
    let zone = schedule.timezone.as_deref().unwrap_or("");
    let daily = schedule
        .daily_at
        .as_ref()
        .map(|at| format!("daily at {at} {zone}").trim_end().to_owned());
    if schedule.is_unkept() {
        // Nothing fires the schedule, so no "next run" is promised.
        let at = daily.unwrap_or_else(|| "daily".to_owned());
        rows.push(
            Row::new(
                "Schedule",
                format!(
                    "Not kept: no daemon is running, so the run set {at} does not happen on its own"
                ),
            )
            .scheduled(),
        );
        if let Some(why) = schedule
            .unkept
            .as_ref()
            .and_then(|u| u.why.clone())
            .filter(|w| !w.is_empty())
        {
            rows.push(Row::new("Daemon", why).secondary(true).scheduled());
        }
        // The switch the kit's hint names is there only in a demo; elsewhere it is the daemon that has to run.
        let hint = if vani_kit::demo_mode::root().is_some() {
            PipelineStatusScheduleUnkept::APP_HINT
        } else {
            "Keep vani daemon running. Until then, use Run Now with a higher advance cap."
        };
        rows.push(Row::new("To keep it", hint).secondary(true).scheduled());
    } else if let Some(next) = schedule.next_run {
        let daily = daily.map(|at| format!(" ({at})")).unwrap_or_default();
        rows.push(
            Row::new("Next run", local_date_time(next) + &daily)
                .secondary(true)
                .scheduled(),
        );
    } else if !schedule.ok {
        rows.push(Row::new("Next run", unknown(schedule.reason.as_deref())).scheduled());
    }
}

// MARK: - Spend

/// How close a backend's spend today is to its cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpendCapStatus {
    Normal,
    NearCap,
    CapReached,
}

impl SpendCapStatus {
    pub fn of(backend: &PipelineStatusBackend) -> Self {
        if !backend.ok {
            return Self::Normal;
        }
        if backend.exhausted == Some(true) {
            return Self::CapReached;
        }
        match backend.fraction_spent() {
            Some(fraction) if fraction >= 1. => Self::CapReached,
            Some(fraction) if fraction >= 0.8 => Self::NearCap,
            _ => Self::Normal,
        }
    }

    pub fn badge(self) -> Option<(&'static str, AccessibleStatusTone, IconName)> {
        match self {
            Self::Normal => None,
            Self::NearCap => Some((
                "Near cap",
                AccessibleStatusTone::Warning,
                IconName::TriangleAlert,
            )),
            Self::CapReached => Some((
                "Cap reached",
                AccessibleStatusTone::Error,
                IconName::OctagonAlert,
            )),
        }
    }

    pub fn accessibility_value(
        backend: &PipelineStatusBackend,
        fraction: f64,
        amount: &str,
    ) -> String {
        let percent = (fraction.clamp(0., 1.) * 100.).round();
        match Self::of(backend).badge() {
            Some((title, ..)) => format!("{title}, {percent}%, {amount}"),
            None => format!("{percent}%, {amount}"),
        }
    }
}

/// "$0.25", "$1.225": two or three decimals.
fn usd(amount: f64) -> String {
    let rounded = (amount * 1000.).round() / 1000.;
    vani_kit::doctor::usd(rounded)
}

fn spend_amount(backend: &PipelineStatusBackend) -> String {
    let cap = usd(backend.cap_usd);
    match (backend.ok, backend.spent_usd, backend.remaining_usd) {
        (true, Some(spent), Some(_)) if backend.exhausted == Some(true) => {
            format!("{} of {cap}: spent", usd(spent))
        }
        (true, Some(spent), Some(left)) => format!("{} of {cap} ({} left)", usd(spent), usd(left)),
        _ => format!("unknown of {cap}"),
    }
}

/// What each paid backend spent today, against its cap.
pub fn spend_section(backends: &PipelineStatusBackends, cx: &App) -> impl IntoElement + use<> {
    let note = if !backends.ok {
        Some(unknown(backends.reason.as_deref()))
    } else {
        backends
            .items
            .is_empty()
            .then(|| "No paid backend is configured.".to_owned())
    };
    panel(
        "pipeline.spend",
        format!("Spend today (UTC {})", backends.day),
    )
    .children(note.map(|note| {
        Label::new(note)
            .id("pipeline.spend.note")
            .text_secondary(cx)
    }))
    .children(backends.items.iter().map(|backend| spend_row(backend, cx)))
}

fn spend_row(backend: &PipelineStatusBackend, cx: &App) -> impl IntoElement + use<> {
    let id = backend.id();
    let part = |name: &str| SharedString::from(format!("pipeline.spend.{name}.{id}"));
    let status = SpendCapStatus::of(backend);
    let amount = spend_amount(backend);
    let color = match status {
        SpendCapStatus::Normal => SemanticTone::Accent,
        SpendCapStatus::NearCap => SemanticTone::Warning,
        SpendCapStatus::CapReached => SemanticTone::Problem,
    };
    let bar = backend.fraction_spent().map(|fraction| {
        let value = SpendCapStatus::accessibility_value(backend, fraction, &amount);
        gpui_kit::component::progress::Progress::new(part("bar"))
            .small()
            .value((fraction.clamp(0., 1.) * 100.) as f32)
            .color(color.foreground(cx))
            .accessibility_label(format!("{} spend, {value}", backend.name))
    });
    let why = backend.reason.as_deref().filter(|_| bar.is_none());
    v_flex()
        .w_full()
        .gap_1()
        .child(
            wrap_layout(8.)
                .w_full()
                .items_center()
                .child(
                    Label::new(backend.name.clone())
                        .id(part("name"))
                        .font_medium(),
                )
                .child(
                    Label::new(backend.kind_label())
                        .id(part("kind"))
                        .font_caption()
                        .text_secondary(cx),
                )
                .child(div().flex_1())
                .children(status.badge().map(|(title, tone, icon)| {
                    AccessibleStatusBadge::new(part("badge"), title, tone).icon(icon)
                }))
                .child(
                    Label::new(amount.clone())
                        .id(part("amount"))
                        .when(!backend.ok, |this| this.text_secondary(cx)),
                ),
        )
        .children(bar)
        .children(why.map(|why| {
            Label::new(format!("Unknown: {why}"))
                .id(part("why"))
                .selectable(true)
                .font_caption()
                .text_secondary(cx)
        }))
}

fn ledger_section(ledger: &PipelineStatusLedgerFacet, cx: &App) -> impl IntoElement + use<> {
    let quiet = |text: String| {
        Label::new(text)
            .id("pipeline.ledger.note")
            .text_secondary(cx)
    };
    let card = panel("pipeline.ledger", "Ledger");
    if !ledger.ok {
        return card.child(quiet(unknown(ledger.reason.as_deref())));
    }
    if !ledger.exists {
        return card.child(quiet(
            ledger
                .reason
                .clone()
                .unwrap_or_else(|| "No ledger yet.".to_owned()),
        ));
    }
    let mut counts: Vec<_> = ledger.by_status.iter().collect();
    counts.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    card.child(Row::new("Postings", ledger.total.to_string()).render("pipeline.ledger", cx))
        .children(counts.into_iter().map(|(status, n)| {
            Row::new(labels::label(status), n.to_string())
                .secondary(true)
                .render("pipeline.ledger", cx)
        }))
        .when(ledger.torn == Some(true), |this| {
            this.child(
                quiet(
                    "A run was writing as this was read; the counts are complete up to it."
                        .to_owned(),
                )
                .font_caption(),
            )
        })
}

fn decide_section(
    decide: &PipelineStatusDecide,
    config: &PipelineStatusConfigFacet,
    cx: &App,
) -> impl IntoElement + use<> {
    panel("pipeline.config", "Configuration").children(
        config_rows(decide, config)
            .into_iter()
            .map(|row| row.render("pipeline.config", cx)),
    )
}

fn config_rows(decide: &PipelineStatusDecide, config: &PipelineStatusConfigFacet) -> Vec<Row> {
    let mut rows = Vec::new();
    if !config.ok {
        rows.push(Row::new("Config", unknown(config.reason.as_deref())));
    } else if let Some(boards) = config.boards {
        rows.push(Row::new("Boards", boards.to_string()));
    }
    if !decide.ok {
        rows.push(Row::new(
            "Decision models",
            unknown(decide.reason.as_deref()),
        ));
        return rows;
    }
    rows.push(Row::new(
        "Shadow model",
        decide
            .shadow
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("off"),
    ));
    rows.push(if decide.local_configured {
        let mode = if decide.local_mode.as_deref() == Some("server") {
            "server started for each run"
        } else {
            "external endpoint"
        };
        Row::new(
            "Local model",
            format!(
                "{}, {mode}",
                decide.local_model.as_deref().unwrap_or("unnamed")
            ),
        )
    } else {
        Row::new("Local model", "not configured").secondary(true)
    });
    let lappi = if decide.lappi_configured {
        "configured"
    } else {
        "not configured"
    };
    rows.push(Row::new("Lappi", lappi).secondary(!decide.lappi_configured));
    rows
}

#[cfg(test)]
mod tests;
