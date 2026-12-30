//! Ports `RetriageBatchViews.swift`: re-triaging several roles at once.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, Keystroke, ParentElement as _, Render, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, div, px,
};
use time::OffsetDateTime;
use vani_kit::jobs::{Job, JobsExportScope};
use vani_kit::retriage::{self, RetriageFailure};
use vani_kit::retriage_batch::{self, RetriageBatchPlan, RetriageBatchSummary, RetriageRowState};

use crate::AppModels;
use crate::accessibility_controls::{
    AccessibilityAnnouncer, AccessibleSectionCard, InlineLoadingStatus, perform_copy,
};
use crate::jobs_model::JobsModel;
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize, close_sheet, open_sheet};
use crate::retriage_batch_model::{RetriageBatchModel, RetriageBatchModelPhase};
use crate::vani_chrome::{Chrome as _, PaneScroll, SemanticTone, TextStyles as _, divider};
use crate::window_key_monitor::{WindowKeyDownMonitor, WindowKeyFocus, shortcut_text};

/// The re-triage shortcut (Swift's `RetriageShortcut`), here for the selection.
const RETRIAGE_KEYS: &str = "secondary-alt-r";

fn is_retriage_key(key: &Keystroke, focus: WindowKeyFocus) -> bool {
    let m = key.modifiers;
    let secondary = if cfg!(target_os = "macos") {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    };
    key.key == "r" && secondary && m.alt && !m.shift && !m.function && !focus.sheet
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

/// The detail pane while several roles are selected: what the selection holds, the batch
/// re-triage, and the roles themselves (each opens on click). Logic is `RetriageBatchModel` and
/// the kit's `retriage_batch`; this only draws it.
pub struct SelectionPane {
    jobs: Entity<JobsModel>,
    _observed: [Subscription; 2],
    _shortcut: WindowKeyDownMonitor,
}

impl SelectionPane {
    /// Rows listed before "and N more".
    const SHOWN_ROLES: usize = 100;

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let jobs = cx.global::<AppModels>().jobs.clone();
        let batch = jobs.read(cx).batch.clone();
        // One role's shortcut is its detail pane's.
        let has_several = Rc::new(Cell::new(jobs.read(cx).selected_keys().len() > 1));
        let shortcut = {
            let (jobs, has_several) = (jobs.downgrade(), has_several.clone());
            WindowKeyDownMonitor::new(
                window,
                cx,
                move |key, focus| (has_several.get() && is_retriage_key(key, focus)).then_some(()),
                move |(), _, cx| {
                    let _ = jobs.update(cx, |jobs, cx| jobs.start_batch_retriage(cx));
                },
            )
        };
        Self {
            _observed: [
                cx.observe(&jobs, move |_, jobs, cx| {
                    has_several.set(jobs.read(cx).selected_keys().len() > 1);
                    cx.notify();
                }),
                cx.observe(&batch, |_, _, cx| cx.notify()),
            ],
            _shortcut: shortcut,
            jobs,
        }
    }

    fn batch_card(&self, picked: &[Job], cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let batch = self.jobs.read(cx).batch.read(cx);
        let reason = batch.blocked_reason(picked, cx);
        let is_running = matches!(batch.phase(), RetriageBatchModelPhase::Running { .. });
        let help = reason.clone().unwrap_or_else(|| {
            format!(
                "Ask the triage model to read the selected roles again ({}). The cost is shown first.",
                shortcut_text(RETRIAGE_KEYS, cx)
            )
        });
        AccessibleSectionCard::new("selection.batch", "Manual re-triage")
            .caption("manual: you confirm the cost first")
            .child(
                Label::new("The triage model reads each role with the same four questions triage asks, a few at a time. You see the total cost first; nothing is spent until you confirm, and you can stop at any point and keep what was read.")
                    .font_callout()
                    .text_secondary(cx),
            )
            .map(|card| {
                if is_running {
                    return card.child(RetriageBatchProgress);
                }
                let title = retriage_batch::action_title(&retriage_batch::selection(picked), None);
                card.child(
                    h_flex().child(
                        Button::new("batch.start")
                            .primary()
                            .icon(IconName::Sparkles)
                            .label(title)
                            .disabled(reason.is_some())
                            .tooltip(help)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.jobs.update(cx, |jobs, cx| jobs.start_batch_retriage(cx));
                            })),
                    ),
                )
                .children(reason.map(|r| Label::new(r).id("batch.reason").font_caption().text_secondary(cx)))
            })
            .child(Label::new(retriage::RULE_SEVEN).font_caption().text_secondary(cx))
    }

    fn roles_card(&self, picked: &[Job], cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let batch = self.jobs.read(cx).batch.read(cx);
        let rows: Vec<_> = picked
            .iter()
            .take(Self::SHOWN_ROLES)
            .map(|job| role_row(job, batch.rows().get(&job.key), &self.jobs, cx))
            .collect();
        AccessibleSectionCard::new("selection.roles", "Selected roles")
            .child(v_flex().w_full().gap(px(2.)).children(rows))
            .when(picked.len() > Self::SHOWN_ROLES, |card| {
                let more = format!("and {} more", picked.len() - Self::SHOWN_ROLES);
                card.child(
                    Label::new(more)
                        .id("selection.more")
                        .font_caption()
                        .text_secondary(cx),
                )
            })
    }
}

impl Render for SelectionPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let jobs = self.jobs.read(cx);
        let picked = jobs.selected_jobs();
        let is_available = jobs.batch.read(cx).is_available();
        let all = shortcut_text("secondary-a", cx);
        let (toggle, range) = (shortcut_text("secondary", cx), shortcut_text("shift", cx));
        PaneScroll::new("selection.pane")
            .column(div().flex().flex_col().w_full().p_4().gap_4())
            .child(
                AccessibleSectionCard::new("selection.card", retriage_batch::selection_line(&retriage_batch::selection(&picked)))
                    .heading_level(1)
                    .note(format!(
                        "{all} asks how many of the top roles to re-triage. {toggle}-click or {range}-click rows to change the selection."
                    ))
                    .child(
                        h_flex().child(Button::new("selection.clear").outline().label("Clear Selection").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.jobs.update(cx, |jobs, cx| jobs.set_selected_keys(Default::default(), cx));
                            }),
                        )),
                    ),
            )
            .when(is_available, |pane| pane.child(self.batch_card(&picked, cx)))
            .child(self.roles_card(&picked, cx))
    }
}

/// One selected role. A click opens it alone.
fn role_row(
    job: &Job,
    state: Option<&RetriageRowState>,
    jobs: &Entity<JobsModel>,
    cx: &App,
) -> impl IntoElement + use<> {
    let chip = if let Some(state) = state {
        let (text, help) = retriage_batch::row_label(state);
        Some((text, Some(help), batch_tone(state)))
    } else if job.is_untriaged() {
        Some(("Not triaged yet".to_owned(), None, SemanticTone::Warning))
    } else {
        let manual = job.manual_triage().filter(|m| m.current);
        manual.map(|m| {
            let help = retriage::header(m.at, m.model.as_deref(), OffsetDateTime::now_utc());
            ("Manual".to_owned(), Some(help), SemanticTone::Accent)
        })
    };
    let mut name = vec![job.title.clone(), job.company.clone()];
    name.extend(chip.as_ref().map(|(text, ..)| text.clone()));
    let (key, jobs) = (job.key.clone(), jobs.clone());
    let line = |text: &str| {
        div()
            .w_full()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(text.to_owned())
    };
    Button::new(SharedString::from(format!("selection.role.{}", job.key)))
        .ghost()
        .w_full()
        .h_auto()
        .py_1()
        .px_1p5()
        .accessibility_label(name.join(", "))
        .tooltip("Open this role alone")
        .on_click(move |_, _, cx| {
            jobs.update(cx, |jobs, cx| jobs.set_selection(Some(key.clone()), cx))
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .items_start()
                .child(line(&job.title).font_body())
                .child(line(&job.company).font_caption().text_secondary(cx)),
        )
        .children(chip.map(|(text, help, tone)| {
            div()
                .id("state")
                .flex_shrink_0()
                .px(px(6.))
                .py(px(2.))
                .rounded_full()
                .semantic_surface(tone, false, cx)
                .font_caption()
                .semantic_foreground(tone, cx)
                .when_some(help, |this, help| {
                    this.tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
                })
                .child(text)
        }))
        .child(
            Icon::new(IconName::ChevronRight)
                .small()
                .flex_shrink_0()
                .text_secondary(cx),
        )
}

/// How a batch's reading of a role stands, as a tone: never a colour alone, `row_label` says it.
fn batch_tone(state: &RetriageRowState) -> SemanticTone {
    match state {
        RetriageRowState::Queued | RetriageRowState::NotAsked => SemanticTone::Neutral,
        RetriageRowState::Done { changed: true } => SemanticTone::Info,
        RetriageRowState::Done { changed: false } => SemanticTone::Accent,
        RetriageRowState::Failed { .. } => SemanticTone::Warning,
    }
}

/// The right-click menu over several selected rows (Swift's `SelectionMenu`). `export` asks what `export_jobs` asks
/// and writes the workbook: the Jobs pane has its panels.
pub fn selection_menu(
    menu: PopupMenu,
    picked: Vec<Job>,
    export: impl Fn(JobsExportScope, &mut Window, &mut App) + 'static,
    cx: &App,
) -> PopupMenu {
    let jobs = cx.global::<AppModels>().jobs.clone();
    let model = jobs.read(cx);
    let count = picked.len();
    let keys: Vec<String> = picked.iter().map(|j| j.key.clone()).collect();
    let titles: Vec<String> = picked
        .iter()
        .map(|j| format!("{} · {}", j.title, j.company))
        .collect();
    let links: Vec<String> = picked.iter().filter_map(Job::share_link).collect();
    let is_exporting = model.exporting();
    let batch = model.batch.read(cx);
    let menu = if batch.is_available() {
        let title = retriage_batch::action_title(&retriage_batch::selection(&picked), None);
        let is_blocked = batch.blocked_reason(&picked, cx).is_some();
        let (jobs, keys) = (jobs.clone(), keys.clone());
        menu.item(
            PopupMenuItem::new(title)
                .icon(IconName::Sparkles)
                .disabled(is_blocked)
                .on_click(move |_, _, cx| {
                    let batch = jobs.update(cx, |jobs, cx| {
                        jobs.set_selected_keys(keys.iter().cloned().collect(), cx);
                        jobs.batch.clone()
                    });
                    batch.update(cx, |batch, cx| batch.start(&picked, cx));
                }),
        )
        .separator()
    } else {
        menu
    };
    menu.item(copy_item(
        format!("Copy {count} Titles"),
        IconName::Type,
        titles,
    ))
    .when(!links.is_empty(), |menu| {
        menu.item(copy_item(
            format!("Copy {} Links", links.len()),
            IconName::Link,
            links,
        ))
    })
    .item(
        PopupMenuItem::new(format!("Export {count} to Excel…"))
            .icon(IconName::Table)
            .disabled(is_exporting)
            .on_click(move |_, window, cx| export(JobsExportScope::Keys(keys.clone()), window, cx)),
    )
}

fn copy_item(title: String, icon: IconName, lines: Vec<String>) -> PopupMenuItem {
    let said = title.replacen("Copy", "Copied", 1);
    let text = lines.join("\n");
    PopupMenuItem::new(title)
        .icon(icon)
        .on_click(move |_, _, cx| {
            perform_copy(text.clone(), &said, &AccessibilityAnnouncer::live(), cx)
        })
}

/// A batch's progress bar, counts and Stop. Nothing while none runs.
#[derive(IntoElement)]
pub struct RetriageBatchProgress;

impl RenderOnce for RetriageBatchProgress {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let model = cx.global::<AppModels>().jobs.read(cx).batch.clone();
        let b = model.read(cx);
        let RetriageBatchModelPhase::Running { total, cancelling } = *b.phase() else {
            return div().into_any_element();
        };
        let (kept, failed) = (b.kept(), b.failed_count());
        let line = retriage_batch::progress_line(kept, failed, total, b.usd());
        let share = (kept + failed).min(total) as f32 / total.max(1) as f32;
        v_flex()
            .id("batch.progress")
            .role(Role::Group)
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(
                        Progress::new("batch.bar").value(share * 100.).accessibility_label("Manual re-triage progress"),
                    ))
                    .child(if cancelling {
                        Label::new("Stopping…")
                            .id("batch.stopping")
                            .font_caption()
                            .text_secondary(cx)
                            .into_any_element()
                    } else {
                        Button::new("batch.stop")
                            .outline()
                            .small()
                            .label("Stop")
                            .tooltip("Stop asking. Readings already made are kept; nothing more is spent.")
                            .on_click(move |_, _, cx| model.update(cx, |b, cx| b.cancel(cx)))
                            .into_any_element()
                    }),
            )
            .child(Label::new(line).id("batch.progressLine").font_caption().text_secondary(cx))
            .into_any_element()
    }
}

/// Above the list, whatever is selected: a batch being estimated, running, finished or failed.
pub struct RetriageBatchBanner {
    jobs: Entity<JobsModel>,
    _batch: Subscription,
}

impl RetriageBatchBanner {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let jobs = cx.global::<AppModels>().jobs.clone();
        let batch = jobs.read(cx).batch.clone();
        Self {
            _batch: cx.observe(&batch, |_, _, cx| cx.notify()),
            jobs,
        }
    }

    fn batch(&self, cx: &App) -> Entity<RetriageBatchModel> {
        self.jobs.read(cx).batch.clone()
    }

    fn finished(&self, summary: &RetriageBatchSummary, cx: &mut Context<Self>) -> Div {
        let batch = self.batch(cx);
        let (changed, retryable) = (
            batch.read(cx).changed_keys().len(),
            batch.read(cx).retryable().len(),
        );
        let is_whole = is_whole(summary);
        let (icon, tone) = if is_whole {
            (IconName::CircleCheck, SemanticTone::Healthy)
        } else {
            (IconName::CircleAlert, SemanticTone::Warning)
        };
        let details = retriage_batch::summary_details(summary);
        v_flex()
            .w_full()
            .gap_1p5()
            .child(icon_line(
                "batch.summary",
                icon,
                tone,
                Label::new(retriage_batch::summary_line(summary, None)).font_subheadline().font_semibold(),
                cx,
            ))
            .children(details.into_iter().map(|line| Label::new(line).font_caption().text_secondary(cx)))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_2()
                    .when(changed > 0, |this| {
                        this.child(
                            Button::new("batch.selectChanged")
                                .outline()
                                .small()
                                .label(format!("Select {changed} Changed"))
                                .tooltip("Select the roles whose fit changed, to look them over")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.jobs.update(cx, |jobs, cx| jobs.select_changed(cx));
                                })),
                        )
                    })
                    .when(retryable > 0, |this| {
                        this.child(
                            Button::new("batch.retry")
                                .outline()
                                .small()
                                .label(format!("Retry {retryable}…"))
                                .tooltip(
                                    "Ask again about the roles that failed or were not asked. The cost is shown first.",
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.jobs.update(cx, |jobs, cx| jobs.retry_batch(cx));
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(self.dismiss_button("batch.done", "Done", cx)),
            )
    }

    fn failed(&self, failure: &RetriageFailure, cx: &mut Context<Self>) -> Div {
        let kept = self.batch(cx).read(cx).kept();
        let text = retriage::error_text(failure, None);
        let message = text
            .as_ref()
            .map_or_else(|| failure.message.clone(), |t| t.message.clone());
        v_flex()
            .w_full()
            .gap_1p5()
            .child(icon_line(
                "batch.error",
                IconName::TriangleAlert,
                SemanticTone::Warning,
                Label::new(message).id("batch.errorText").selectable(true),
                cx,
            ))
            .children(
                text.and_then(|t| t.cost_note)
                    .map(|cost| Label::new(cost).font_caption()),
            )
            .when(kept > 0, |this| {
                let words = plural(kept, "reading was", "readings were");
                this.child(
                    Label::new(format!("{kept} {words} kept before it failed."))
                        .font_caption()
                        .text_secondary(cx),
                )
            })
            .child(h_flex().w_full().justify_end().child(self.dismiss_button(
                "batch.dismiss",
                "Dismiss",
                cx,
            )))
    }

    fn dismiss_button(
        &self,
        id: &'static str,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .outline()
            .small()
            .label(label)
            .on_click(cx.listener(|this, _, _, cx| {
                this.batch(cx).update(cx, |b, cx| b.dismiss(cx));
            }))
    }
}

fn is_whole(summary: &RetriageBatchSummary) -> bool {
    summary.stopped.is_none() && summary.failed == 0
}

impl Render for RetriageBatchBanner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let phase = self.batch(cx).read(cx).phase().clone();
        let (tone, content) = match &phase {
            RetriageBatchModelPhase::Idle | RetriageBatchModelPhase::Confirming(_) => {
                return div().into_any_element();
            }
            RetriageBatchModelPhase::Estimating { count } => {
                let words = format!(
                    "Asking Vani what reading {count} {} would cost… Nothing is spent yet.",
                    plural(*count, "role", "roles")
                );
                let row = h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(InlineLoadingStatus::new("batch.estimating", &words)),
                    )
                    .child(
                        Button::new("batch.cancelEstimate")
                            .outline()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.batch(cx).update(cx, |b, cx| b.cancel(cx))
                            })),
                    );
                (SemanticTone::Neutral, row)
            }
            RetriageBatchModelPhase::Running { .. } => {
                let column = v_flex()
                    .w_full()
                    .gap_1()
                    .child(icon_line(
                        "batch.running",
                        IconName::Sparkles,
                        SemanticTone::Accent,
                        Label::new("Manual re-triage").font_subheadline().font_semibold(),
                        cx,
                    ))
                    .child(RetriageBatchProgress)
                    .child(
                        Label::new("The list re-sorts when the batch ends, so rows stay put while you look.")
                            .font_caption()
                            .text_secondary(cx),
                    );
                (SemanticTone::Accent, column)
            }
            RetriageBatchModelPhase::Finished(summary) => {
                let tone = if is_whole(summary) {
                    SemanticTone::Healthy
                } else {
                    SemanticTone::Warning
                };
                (tone, self.finished(summary, cx))
            }
            RetriageBatchModelPhase::Failed(failure) => {
                (SemanticTone::Warning, self.failed(failure, cx))
            }
        };
        v_flex()
            .id("batch.banner")
            .role(Role::Group)
            .w_full()
            .child(content.px_3().py_2().semantic_surface(tone, false, cx))
            .child(divider(cx))
            .into_any_element()
    }
}

/// A line of text after a tinted icon that stays at its first line.
fn icon_line(
    id: &'static str,
    icon: IconName,
    tone: SemanticTone,
    text: Label,
    cx: &App,
) -> impl IntoElement + use<> {
    h_flex()
        .id(id)
        .w_full()
        .items_start()
        .gap_1p5()
        .child(
            Icon::new(icon)
                .small()
                .mt(px(2.))
                .flex_shrink_0()
                .text_color(tone.foreground(cx)),
        )
        .child(text.flex_1().min_w_0())
}

/// The batch's cost confirmation: the total, what the cap allows, what is skipped, and the only button
/// that spends.
pub struct RetriageBatchConfirmSheet {
    batch: Entity<RetriageBatchModel>,
    /// Kept for the moment the sheet still shows after its answer.
    plan: RetriageBatchPlan,
    ask_focus: FocusHandle,
    _batch: Subscription,
}

impl RetriageBatchConfirmSheet {
    /// Shows the sheet while the batch waits for an answer. The Jobs pane keeps what this returns.
    pub fn present<V: 'static>(window: &mut Window, cx: &mut Context<V>) -> Subscription {
        let batch = cx.global::<AppModels>().jobs.read(cx).batch.clone();
        let shown = Rc::new(RefCell::new(None::<Entity<Self>>));
        cx.observe_in(&batch, window, move |_, batch, window, cx| {
            let plan = batch.read(cx).confirming().cloned();
            let Some(plan) = plan else {
                if let Some(sheet) = shown.take() {
                    close_sheet(sheet.entity_id(), window, cx);
                }
                return;
            };
            if shown.borrow().is_none() {
                let sheet = cx.new(|cx| Self::new(batch.clone(), plan, cx));
                open_sheet(&sheet, window, cx);
                // Enter asks, as the default action: the sheet would give its first button, Cancel, the focus.
                let ask = sheet.read(cx).ask_focus.clone();
                window.focus(&ask, cx);
                *shown.borrow_mut() = Some(sheet);
            }
        })
    }

    fn new(
        batch: Entity<RetriageBatchModel>,
        plan: RetriageBatchPlan,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _batch: cx.observe(&batch, |_, _, cx| cx.notify()),
            ask_focus: cx.focus_handle(),
            batch,
            plan,
        }
    }
}

impl Sheet for RetriageBatchConfirmSheet {
    fn size(&self) -> SheetSize {
        // Swift's 400 plus what lets a blocker be seen without scrolling.
        SheetSize::new(480., 480.)
    }

    fn dismiss(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        self.batch.update(cx, |b, cx| b.dismiss_confirmation(cx));
        true
    }

    fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.batch.update(cx, |b, cx| b.confirm(cx));
    }
}

impl Render for RetriageBatchConfirmSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let skip_read = self.batch.read(cx).skip_read();
        let c = retriage_batch::confirmation(&self.plan, skip_read);
        let ask = format!(
            "Ask {}",
            retriage::display_model(self.plan.model.as_deref())
        );
        let price = c.price_source.filter(|s| !s.is_empty());
        let sheet = AdaptiveModalSheet::new("batch.sheet", c.title, self, cx);
        sheet
            .dismiss_label("Cancel")
            .dismiss_id("batch.sheetCancel")
            .child(
                div()
                    .id("batch.costHelp")
                    .when_some(price, |this, price| {
                        this.tooltip(move |window, cx| Tooltip::new(price.clone()).build(window, cx))
                    })
                    .child(Label::new(c.cost_text).id("batch.cost")),
            )
            .children(c.cap_warning.map(|warning| {
                let tone = SemanticTone::Warning;
                let text = Label::new(warning).font_callout().semantic_foreground(tone, cx);
                icon_line("batch.capWarning", IconName::Gauge, tone, text, cx)
            }))
            .children(c.already_read_text.map(|read| {
                let then = if skip_read { " They are left out." } else { " Asking again replaces their readings." };
                v_flex()
                    .gap(px(2.))
                    .child(
                        Checkbox::new("batch.readAgain").label("Read them again").checked(!skip_read).on_click(
                            cx.listener(|this, again: &bool, _, cx| {
                                this.batch.update(cx, |b, cx| b.set_skip_read(!again, cx));
                            }),
                        ),
                    )
                    .child(Label::new(read + then).id("batch.alreadyRead").font_caption().text_secondary(cx))
            }))
            .children(c.skipped_lines.into_iter().map(|line| {
                let text = Label::new(line).font_callout().text_secondary(cx);
                icon_line("batch.skipped", IconName::CircleMinus, SemanticTone::Neutral, text, cx)
            }))
            .child(Label::new(c.sent_text).font_callout().text_secondary(cx))
            .child(
                Label::new(format!(
                    "This spends from the same daily cap as drafts and the daily run. You can stop at any point and keep what was read. {}",
                    retriage::RULE_SEVEN
                ))
                .font_caption()
                .text_secondary(cx),
            )
            .children(c.blocked_reason.map(|blocked| -> AnyElement {
                let tone = SemanticTone::Warning;
                let text = Label::new(blocked).id("batch.blocked").semantic_foreground(tone, cx);
                icon_line("batch.blockedLine", IconName::TriangleAlert, tone, text, cx).into_any_element()
            }))
            .primary_action(
                Button::new("batch.confirm")
                    .primary()
                    .label(ask)
                    .track_focus(&self.ask_focus)
                    .disabled(!c.can_confirm)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
    }
}

#[cfg(test)]
mod tests;
