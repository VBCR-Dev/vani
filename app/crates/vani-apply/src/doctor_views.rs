//! Ports `DoctorViews.swift`: the Pipeline tab's doctor. Every string from a report but the counts came from a board,
//! a posting or the model: it is shown as it is, never as Markdown.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    InputEvent, InputState, NumberInput, NumberInputEvent, NumberStep, StepAction,
};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, RenderOnce, SharedString, Styled, Subscription,
    Window, div, px, rems,
};
use vani_kit::doctor::{
    self, DoctorBoardFinding, DoctorClient, DoctorDropFinding, DoctorPart, DoctorPattern,
    DoctorPresentationTone, DoctorReply, DoctorReport, DoctorSampledDrop, DoctorSignal,
};
use vani_kit::pipeline::local_date_time;

use crate::accessibility_controls::{
    AccessibleSectionCard, AccessibleSectionCardStyle, Disclosure, InlineLoadingStatus, heading,
};
use crate::doctor_model::{DoctorModel, DoctorModelFailureStage, DoctorModelPhase};
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize, close_sheet, open_sheet};
use crate::vani_chrome::{Chrome as _, SemanticTone, TextStyles as _};
use crate::{AppModels, external};

/// The doctor's panel: what it does, the newest report's headline, and the review's progress.
pub struct DoctorSection {
    doctor: Entity<DoctorModel>,
    /// The confirmation, while the doctor waits for one.
    confirming: Option<Entity<DoctorConfirmSheet>>,
    _doctor: Subscription,
}

impl DoctorSection {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let doctor = cx.global::<AppModels>().doctor.clone();
        // The read goes on whether or not its completion is kept.
        drop(doctor.update(cx, |doctor, cx| doctor.load_last(cx)));
        Self {
            _doctor: cx.observe_in(&doctor, window, Self::follow),
            confirming: None,
            doctor,
        }
    }

    /// Shows the confirmation while the doctor waits for one, and closes it when it no longer does.
    fn follow(&mut self, doctor: Entity<DoctorModel>, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let plan = doctor.read(cx).confirming().cloned();
        match (plan, &self.confirming) {
            (Some(plan), None) => {
                let sheet = cx.new(|cx| DoctorConfirmSheet::new(doctor, plan, window, cx));
                open_sheet(&sheet, window, cx);
                self.confirming = Some(sheet);
            }
            (None, Some(sheet)) => {
                close_sheet(sheet.entity_id(), window, cx);
                self.confirming = None;
            }
            _ => {}
        }
    }

    /// Opens the whole report. Only once there is one: the sheet would otherwise open empty.
    pub fn show_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let doctor = self.doctor.read(cx);
        let Some((report, path)) = doctor
            .report()
            .map(|(r, p)| (r.clone(), p.map(PathBuf::from)))
        else {
            return;
        };
        let sheet = cx.new(|_| DoctorReportSheet::new(report, path));
        open_sheet(&sheet, window, cx);
    }

    /// Runs one of the model's steps from a control.
    fn step(
        cx: &mut Context<Self>,
        step: fn(&mut DoctorModel, &mut Context<DoctorModel>),
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, _, cx| this.doctor.update(cx, step))
    }

    fn phase(&self, cx: &mut Context<Self>) -> AnyElement {
        let doctor = self.doctor.read(cx);
        let button =
            |id: &'static str, label: &'static str| Button::new(id).outline().small().label(label);
        let working = |id: &'static str, words: &str, button: Button| {
            h_flex()
                .w_full()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(InlineLoadingStatus::new(id, words)),
                )
                .child(button)
                .into_any_element()
        };
        match doctor.phase().clone() {
            DoctorModelPhase::Idle | DoctorModelPhase::Confirming(_) => {
                let is_blocked = doctor.estimate_blocked_reason().is_some();
                h_flex()
                    .child(
                        Button::new("pipeline.doctor.check")
                            .outline()
                            .label("Check the Pipeline…")
                            .disabled(is_blocked)
                            .tooltip("Price a review first; nothing is sent until you confirm a budget")
                            .on_click(Self::step(cx, DoctorModel::estimate)),
                    )
                    .into_any_element()
            }
            DoctorModelPhase::Estimating => working(
                "pipeline.doctor.pricing",
                "Reading the run history and pricing a review…",
                button("pipeline.doctor.cancelEstimate", "Cancel").on_click(Self::step(cx, DoctorModel::cancel)),
            ),
            DoctorModelPhase::Running { cancelling } => working(
                "pipeline.doctor.running",
                if cancelling {
                    "Stopping…"
                } else {
                    "The language model is reading the boards and drops. This can take up to 20 minutes."
                },
                button("pipeline.doctor.stop", "Stop")
                    .danger()
                    .disabled(cancelling)
                    .on_click(Self::step(cx, DoctorModel::cancel)),
            ),
            DoctorModelPhase::Finished(reply) => {
                let (tone, title, message) = match &reply.result {
                    None => (
                        DoctorPresentationTone::Fine,
                        "Nothing to ask",
                        "No board tripped a signal and no dropped posting was sampled, so nothing was sent or spent."
                            .to_owned(),
                    ),
                    Some(result) => (
                        if result.complete() { DoctorPresentationTone::Fine } else { DoctorPresentationTone::Problem },
                        "Review finished",
                        format!("Written to {}.", reply.report.as_deref().unwrap_or("the state folder")),
                    ),
                };
                self.note(tone, title, message, None, false, cx)
            }
            DoctorModelPhase::Failed(f) => {
                let detail = if f.may_have_spent() {
                    "A request may have been sent and paid for; Spend today shows what was."
                } else {
                    "Nothing was sent."
                };
                let can_price = f.wants_new_estimate() || f.stage == DoctorModelFailureStage::Estimate;
                let tone = DoctorPresentationTone::Problem;
                self.note(tone, f.title(), f.failure.message.clone(), Some(detail), can_price, cx)
            }
            DoctorModelPhase::Stopped => self.note(
                DoctorPresentationTone::Watch,
                "Review stopped",
                "A request already sent was paid for; Spend today shows what was. Any report it wrote is shown below."
                    .to_owned(),
                None,
                false,
                cx,
            ),
        }
    }

    /// A result line under the doctor's controls, with Dismiss.
    fn note(
        &self,
        tone: DoctorPresentationTone,
        title: &'static str,
        message: String,
        detail: Option<&'static str>,
        can_price_again: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let icon = match tone {
            DoctorPresentationTone::Problem => IconName::OctagonAlert,
            DoctorPresentationTone::Watch => IconName::CirclePause,
            DoctorPresentationTone::Fine => IconName::CircleCheck,
        };
        let tone = doctor_tone(tone);
        h_flex()
            .id("pipeline.doctor.note")
            .w_full()
            .items_start()
            .gap_2()
            .p(px(10.))
            .rounded(px(8.))
            .semantic_surface(tone, false, cx)
            .child(
                Icon::new(icon)
                    .small()
                    .mt(px(3.))
                    .flex_shrink_0()
                    .text_color(tone.foreground(cx)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(Label::new(title).font_semibold())
                    .child(
                        Label::new(message)
                            .id("pipeline.doctor.noteMessage")
                            .selectable(true),
                    )
                    .children(detail.map(|d| Label::new(d).font_callout().text_secondary(cx))),
            )
            .when(can_price_again, |this| {
                this.child(
                    Button::new("pipeline.doctor.priceAgain")
                        .outline()
                        .small()
                        .label("Price Again")
                        .on_click(Self::step(cx, DoctorModel::estimate)),
                )
            })
            .child(
                Button::new("pipeline.doctor.dismiss")
                    .ghost()
                    .small()
                    .label("Dismiss")
                    .on_click(Self::step(cx, DoctorModel::dismiss)),
            )
            .into_any_element()
    }

    /// The shown report's one-line summary, its gaps, and the ways to read it.
    fn headline(
        &self,
        report: &DoctorReport,
        path: Option<&str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (icon, tint) = if report.complete() {
            (IconName::Stethoscope, cx.theme().muted_foreground)
        } else {
            (
                IconName::TriangleAlert,
                SemanticTone::Warning.foreground(cx),
            )
        };
        v_flex()
            .w_full()
            .gap_1p5()
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(icon)
                            .small()
                            .mt(px(3.))
                            .flex_shrink_0()
                            .text_color(tint),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                Label::new(doctor::headline(report))
                                    .id("pipeline.doctor.headline")
                                    .font_medium(),
                            )
                            .child(
                                Label::new(format!(
                                    "Report of {} by {}",
                                    local_date_time(report.at),
                                    report.model
                                ))
                                .font_caption()
                                .text_secondary(cx),
                            ),
                    )
                    .child(
                        Button::new("pipeline.doctor.show")
                            .outline()
                            .small()
                            .label("Show Report…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.show_report(window, cx)),
                            ),
                    )
                    .children(path.map(|path| {
                        let path = PathBuf::from(path);
                        Button::new("pipeline.doctor.more")
                            .ghost()
                            .small()
                            .icon(IconName::Ellipsis)
                            .accessibility_label("More report actions")
                            .tooltip("More report actions")
                            .dropdown_menu(move |menu, _, _| {
                                let (opened, revealed) = (path.clone(), path.clone());
                                menu.item(
                                    PopupMenuItem::new("Open as Markdown")
                                        .on_click(move |_, _, cx| external::open_file(&opened, cx)),
                                )
                                .item(
                                    PopupMenuItem::new(reveal_label()).on_click(move |_, _, cx| {
                                        external::reveal(std::slice::from_ref(&revealed), cx)
                                    }),
                                )
                            })
                    })),
            )
            .children(
                doctor::gaps(report)
                    .into_iter()
                    .enumerate()
                    .map(|(i, gap)| {
                        Label::new(gap)
                            .id(("pipeline.doctor.gap", i))
                            .selectable(true)
                            .font_callout()
                            .semantic_foreground(SemanticTone::Problem, cx)
                    }),
            )
    }
}

fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Show in Finder"
    } else if cfg!(windows) {
        "Show in Explorer"
    } else {
        "Show in Files"
    }
}

impl Render for DoctorSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let phase = self.phase(cx);
        let doctor = self.doctor.read(cx);
        let error = doctor.last_error().map(|err| {
            if doctor.report_is_stale() {
                format!("The newest report could not be read, so the one below may be out of date: {err}")
            } else {
                format!("The newest report could not be read: {err}")
            }
        });
        let shown = doctor
            .report()
            .map(|(report, path)| (report.clone(), path.map(str::to_owned)));
        let has_none = shown.is_none() && error.is_none() && doctor.last_loaded();
        let says_none = has_none && matches!(doctor.phase(), DoctorModelPhase::Idle);
        AccessibleSectionCard::new("pipeline.doctor", "Pipeline doctor")
            .style(AccessibleSectionCardStyle::Panel)
            .child(
                Label::new("The language model reads the last 30 runs' records and logs for boards that read nothing without failing, and a sample of 40 dropped postings for drops made for the wrong reason. It only reports: no posting, rule or board changes.")
                    .font_callout()
                    .text_secondary(cx),
            )
            .child(phase)
            .children(error.map(|error| {
                let text = Label::new(error).id("pipeline.doctor.error").selectable(true).font_callout();
                icon_line(IconName::TriangleAlert, SemanticTone::Warning, text, cx)
            }))
            .children(shown.map(|(report, path)| self.headline(&report, path.as_deref(), cx)))
            .when(says_none, |card| {
                card.child(
                    Label::new("No review has been run yet.")
                        .id("pipeline.doctor.none")
                        .font_callout()
                        .text_secondary(cx),
                )
            })
    }
}

impl DoctorModel {
    /// Why no review can be priced now; `None` when "Check the Pipeline…" (or "Price Again") is there to press.
    pub fn estimate_blocked_reason(&self) -> Option<&'static str> {
        if !self.is_available() {
            return Some("There is no vani to ask.");
        }
        if self.is_busy() {
            return Some("A review is already being priced or run.");
        }
        match self.phase() {
            DoctorModelPhase::Finished(_) | DoctorModelPhase::Stopped => {
                Some("Dismiss the last review's result first.")
            }
            DoctorModelPhase::Failed(f)
                if !(f.wants_new_estimate() || f.stage == DoctorModelFailureStage::Estimate) =>
            {
                Some("Dismiss the last review's result first.")
            }
            _ => None,
        }
    }
}

fn icon_line(icon: IconName, tone: SemanticTone, text: Label, cx: &App) -> Div {
    h_flex()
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

const BUDGET_STEP: f64 = 0.25;

/// The amount typed, with or without its "$". Nothing for text that is no amount.
fn parse_budget(text: &str) -> Option<f64> {
    let text = text.trim().trim_start_matches('$').replace(',', "");
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.)
}

/// The estimate and the budget: nothing is sent until Run Review.
pub struct DoctorConfirmSheet {
    doctor: Entity<DoctorModel>,
    plan: DoctorReply,
    budget: Entity<InputState>,
    _subscriptions: [Subscription; 3],
}

impl DoctorConfirmSheet {
    fn new(
        doctor: Entity<DoctorModel>,
        plan: DoctorReply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let amount = format!("{:.2}", doctor.read(cx).budget());
        let budget = cx.new(|cx| {
            let mut budget = InputState::new(window, cx).default_value(amount);
            // The input would step by a whole dollar itself; without a step of its own it asks (`budget_stepped`).
            budget.set_step(None::<NumberStep>, window, cx);
            budget
        });
        Self {
            _subscriptions: [
                cx.observe(&doctor, |_, _, cx| cx.notify()),
                cx.subscribe_in(&budget, window, Self::budget_changed),
                cx.subscribe_in(&budget, window, Self::budget_stepped),
            ],
            doctor,
            plan,
            budget,
        }
    }

    fn budget_changed(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // What is no amount covers nothing, so the review cannot run on the budget of before.
            InputEvent::Change => {
                let usd = parse_budget(&self.budget.read(cx).value()).unwrap_or(0.);
                self.doctor
                    .update(cx, |doctor, cx| doctor.set_budget(usd, cx));
            }
            InputEvent::Blur if parse_budget(&self.budget.read(cx).value()).is_some() => {
                self.show_budget(window, cx)
            }
            _ => {}
        }
    }

    fn budget_stepped(
        &mut self,
        _: &Entity<InputState>,
        event: &NumberInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let NumberInputEvent::Step(action) = event;
        let by = match action {
            StepAction::Increment => BUDGET_STEP,
            StepAction::Decrement => -BUDGET_STEP,
        };
        self.doctor.update(cx, |doctor, cx| {
            doctor.set_budget(
                (doctor.budget() + by).clamp(BUDGET_STEP, DoctorClient::MAX_BUDGET_USD),
                cx,
            );
        });
        self.show_budget(window, cx);
    }

    fn show_budget(&self, window: &mut Window, cx: &mut Context<Self>) {
        let amount = format!("{:.2}", self.doctor.read(cx).budget());
        self.budget
            .update(cx, |budget, cx| budget.set_value(amount, window, cx));
    }

    fn rows(&self) -> Vec<(String, String)> {
        let plan = &self.plan;
        let mut rows = vec![("Run records read".to_owned(), plan.runs_read.to_string())];
        if plan.recovered_from_logs > 0 {
            let n = plan.recovered_from_logs;
            rows.push((
                "Board reads from logs".to_owned(),
                format!("{n} the records left unnamed"),
            ));
        }
        rows.push((
            "Boards to judge".to_owned(),
            format!("{} tripped a signal", plan.boards_signaled),
        ));
        let seed = plan
            .seed
            .as_ref()
            .map(|s| format!(" (seed {s})"))
            .unwrap_or_default();
        rows.push((
            "Drops to judge".to_owned(),
            format!(
                "{} sampled from {} drop classes{seed}",
                plan.drops_sampled,
                plan.strata.len()
            ),
        ));
        rows.extend(
            plan.requests
                .iter()
                .map(|(part, size)| (format!("{} request", capitalized(part)), size.clone())),
        );
        rows
    }
}

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

impl Sheet for DoctorConfirmSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(520., 440.)
    }

    fn dismiss(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        self.doctor
            .update(cx, |doctor, cx| doctor.dismiss_confirmation(cx));
        true
    }

    fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.doctor.update(cx, |doctor, cx| {
            if doctor.run_blocker(&self.plan).is_none() {
                doctor.confirm(cx);
            }
        });
    }
}

impl Render for DoctorConfirmSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_waiting = self.doctor.read(cx).confirming().is_some();
        let blocker = self.doctor.read(cx).run_blocker(&self.plan);
        let is_blocked = blocker.is_some() || !is_waiting;
        let nothing_to_ask = self.plan.nothing_to_ask();
        let has_budget =
            !nothing_to_ask && doctor::suggested_budget(self.plan.worst_case_usd).is_some();
        let row = |label: String, value: Label| {
            h_flex()
                .w_full()
                .items_start()
                .gap_4()
                .child(
                    Label::new(label)
                        .w(rems(10.))
                        .flex_shrink_0()
                        .text_secondary(cx),
                )
                .child(value.flex_1().min_w_0())
        };
        let title = format!("Review the pipeline with {}?", self.plan.model);
        let sheet = AdaptiveModalSheet::new("doctor.confirm", title, self, cx);
        sheet
            .dismiss_label("Cancel")
            .children(
                doctor::warnings(&self.plan)
                    .into_iter()
                    .map(|w| icon_line(IconName::TriangleAlert, SemanticTone::Warning, Label::new(w), cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .children(self.rows().into_iter().map(|(label, value)| row(label, Label::new(value))))
                    .child(row(
                        "Worst case".to_owned(),
                        Label::new(doctor::usd(self.plan.worst_case_usd)).id("doctor.worstCase").font_semibold(),
                    )),
            )
            .when(has_budget, |sheet| {
                sheet
                    .child(
                        h_flex().w_full().gap_2().child(Label::new("Spend at most")).child(
                            div().w(rems(11.)).child(
                                NumberInput::new(&self.budget)
                                    .prefix(div().pl_1().text_secondary(cx).child("$"))
                                    .accessibility_label("Budget")
                                    .accessibility_id("pipeline.doctor.budget"),
                            ),
                        ),
                    )
                    .child(
                        Label::new("Vani refuses before sending anything when the worst case is over this or over what is left of today's LLM cap. It sends board ids, counts and log lines with secrets, your home folder and identifying words removed, and the sampled postings' titles and descriptions. Nothing about sponsorship is sent.")
                            .font_caption()
                            .text_secondary(cx),
                    )
            })
            .children(blocker.map(|blocker| {
                let text = Label::new(blocker).id("doctor.blocker");
                if nothing_to_ask {
                    text.text_secondary(cx)
                } else {
                    text.semantic_foreground(SemanticTone::Problem, cx)
                }
            }))
            .primary_action(
                Button::new("pipeline.doctor.run")
                    .primary()
                    .label("Run Review")
                    .disabled(is_blocked)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
    }
}

/// The whole report: boards, drops, patterns, and what the logs held back.
pub struct DoctorReportSheet {
    report: DoctorReport,
    path: Option<PathBuf>,
    /// Whether the unread replies of the boards and of the drops are unfolded.
    shows_raw: [bool; 2],
}

const BOARDS: usize = 0;
const DROPS: usize = 1;

impl DoctorReportSheet {
    pub fn new(report: DoctorReport, path: Option<PathBuf>) -> Self {
        Self {
            report,
            path,
            shows_raw: [false; 2],
        }
    }

    fn boards(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let report = &self.report;
        let rows: Vec<_> = doctor::ordered_boards(report)
            .into_iter()
            .enumerate()
            .map(|(i, f)| {
                let signal = report.signal(&f.board).cloned();
                board_row(i, &f, signal.as_ref(), cx)
            })
            .collect();
        let missing = &report.boards_not_examined;
        v_flex()
            .w_full()
            .gap_2()
            .child(heading("doctor.report.boards", "Boards", 2).font_headline())
            .child(quiet(
                format!(
                    "{} of {} boards that tripped a signal were judged.",
                    report.boards.answered, report.boards.asked
                ),
                cx,
            ))
            .children(rows)
            .when(!missing.is_empty(), |this| {
                this.child(
                    Label::new(format!("Not examined: {}", missing.join(", ")))
                        .id("doctor.report.boardsNotExamined")
                        .selectable(true)
                        .font_callout()
                        .semantic_foreground(SemanticTone::Problem, cx),
                )
            })
            .child(DoctorPatterns {
                id: "doctor.report.boardPatterns",
                patterns: report.boards.patterns.clone(),
            })
            .children(self.raw(BOARDS, &report.boards, cx))
    }

    fn drops(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let report = &self.report;
        let rows: Vec<_> = doctor::ordered_drops(report)
            .into_iter()
            .enumerate()
            .map(|(i, f)| drop_row(i, &f, report.sampled(&f.key), cx))
            .collect();
        let unread = report.drops_not_examined.len() as i64;
        let missing = report.drops_sent.iter().filter(|d| d.body_missing).count() as i64;
        v_flex()
            .w_full()
            .gap_2()
            .child(heading("doctor.report.drops", "Dropped postings", 2).font_headline())
            .child(quiet(format!("{} of {} sampled drops were judged.", report.drops.answered, report.drops.asked), cx))
            .children(rows)
            .when(unread > 0, |this| {
                this.child(
                    Label::new(format!("Not examined: {}.", count(unread, "sampled drop")))
                        .font_callout()
                        .semantic_foreground(SemanticTone::Problem, cx),
                )
            })
            .when(missing > 0, |this| {
                this.child(quiet(
                    format!(
                        "{} {} sent without their description; their verdicts rest on the title and readings.",
                        count(missing, "sampled drop"),
                        were(missing)
                    ),
                    cx,
                ))
            })
            .child(DoctorPatterns { id: "doctor.report.dropPatterns", patterns: report.drops.patterns.clone() })
            .children(self.raw(DROPS, &report.drops, cx))
    }

    /// A reply that was paid for but could not be read, kept as received.
    fn raw(
        &self,
        part: usize,
        of: &DoctorPart,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let raw = of.raw_reply.clone()?;
        let is_open = self.shows_raw[part];
        let toggle = cx.listener(move |this, _, _, cx| {
            this.shows_raw[part] ^= true;
            cx.notify();
        });
        Some(
            Disclosure::new(
                ("doctor.report.raw", part),
                "The reply as received (it could not be read)",
                is_open,
                toggle,
            )
            .child(
                div()
                    .id(("doctor.report.rawText", part))
                    .w_full()
                    .max_h(px(200.))
                    .overflow_y_scrollbar()
                    .child(
                        Label::new(raw)
                            .id(("doctor.report.rawLabel", part))
                            .selectable(true)
                            .font_caption()
                            .monospaced(cx)
                            .pr_3(),
                    ),
            ),
        )
    }

    fn logs(&self, cx: &App) -> impl IntoElement + use<> {
        let report = &self.report;
        let l = &report.logs;
        let left_out = if l.left_out > 0 {
            format!(", {} left out past the cap", l.left_out)
        } else {
            String::new()
        };
        let mut lines = vec![(
            format!(
                "{} run logs; {} trouble lines, {} distinct, {} sent{left_out}.",
                l.logs_read,
                l.lines_seen,
                l.distinct,
                l.lines.len()
            ),
            false,
        )];
        let counted = |n: i64, noun: &str, rest: &str| {
            (n > 0).then(|| (format!("{} {rest}", count(n, noun)), false))
        };
        let recovered = report.recovered_from_logs;
        lines.extend(counted(
            recovered,
            "board read",
            &format!(
                "the run records left unnamed {} read back from the logs.",
                were(recovered)
            ),
        ));
        lines.extend(counted(
            l.withheld,
            "trouble line",
            &format!(
                "{} withheld for an identifying word (not sent).",
                were(l.withheld)
            ),
        ));
        lines.extend(counted(
            l.too_long,
            "log line",
            &format!("{} too long to read.", were(l.too_long)),
        ));
        if !l.unreadable.is_empty() {
            lines.push((
                format!("Unreadable logs: {}", l.unreadable.join(", ")),
                true,
            ));
        }
        let tail_only = l.tail_only_for.len() as i64;
        lines.extend(counted(
            tail_only,
            "log",
            &format!("{} read from their end only.", were(tail_only)),
        ));
        if !report.run_problems.is_empty() {
            lines.push((
                format!("Unreadable run records: {}", report.run_problems.join("; ")),
                true,
            ));
        }
        v_flex()
            .w_full()
            .gap_1()
            .child(heading("doctor.report.logs", "What was read", 2).font_headline())
            .children(
                lines
                    .into_iter()
                    .enumerate()
                    .map(|(i, (line, is_warning))| {
                        let text = Label::new(line)
                            .id(("doctor.report.log", i))
                            .selectable(true)
                            .font_callout();
                        if is_warning {
                            text.semantic_foreground(SemanticTone::Warning, cx)
                        } else {
                            text.text_secondary(cx)
                        }
                    }),
            )
    }
}

fn quiet(text: String, cx: &App) -> Label {
    Label::new(text).font_callout().text_secondary(cx)
}

impl Sheet for DoctorReportSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(860., 720.)
    }
}

impl Render for DoctorReportSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let report = &self.report;
        let seed = report
            .seed
            .as_ref()
            .map(|s| format!(" · seed {s}"))
            .unwrap_or_default();
        let subtitle = format!("{} · {}{seed}", local_date_time(report.at), report.model);
        let gaps = doctor::gaps(report);
        let open = self.path.clone().map(|path| {
            Button::new("doctor.report.open")
                .outline()
                .label("Open as Markdown")
                .on_click(move |_, _, cx| external::open_file(Path::new(&path), cx))
        });
        let sheet = AdaptiveModalSheet::new("doctor.report", "Pipeline doctor", self, cx);
        sheet
            .subtitle(subtitle)
            .dismiss_label("Done")
            .when_some(open, |sheet, open| {
                sheet.footer_leading(h_flex().child(open))
            })
            .child(
                v_flex()
                    .w_full()
                    .gap(px(18.))
                    .children(gaps.into_iter().enumerate().map(|(i, gap)| {
                        let text = Label::new(gap)
                            .id(("doctor.report.gap", i))
                            .selectable(true);
                        icon_line(IconName::OctagonAlert, SemanticTone::Problem, text, cx)
                    }))
                    .child(self.boards(cx))
                    .child(self.drops(cx))
                    .child(self.logs(cx)),
            )
    }
}

fn finding_card(cx: &App) -> Div {
    v_flex()
        .w_full()
        .gap_1()
        .p(px(10.))
        .rounded(px(8.))
        .bg(cx.theme().muted.opacity(0.5))
}

/// The first line of a finding: the verdict, what it is of, and a quiet note at the end.
fn finding_line(
    (label, tone): (&str, DoctorPresentationTone),
    name: Label,
    company: Option<&str>,
    note: Option<String>,
    cx: &App,
) -> Div {
    let tone = doctor_tone(tone);
    h_flex()
        .w_full()
        .flex_wrap()
        .gap_x_2()
        .gap_y_1()
        .child(
            div()
                .flex_shrink_0()
                .px(px(6.))
                .py(px(2.))
                .rounded_full()
                .semantic_surface(tone, true, cx)
                .font_caption()
                .font_semibold()
                .semantic_foreground(tone, cx)
                .child(label.to_owned()),
        )
        .child(name.min_w_0().font_medium())
        .children(company.map(|c| Label::new(c.to_owned()).min_w_0().text_secondary(cx)))
        .child(div().flex_1())
        .children(note.map(|note| {
            Label::new(note)
                .flex_shrink_0()
                .font_caption()
                .text_secondary(cx)
        }))
}

fn board_row(
    i: usize,
    finding: &DoctorBoardFinding,
    signal: Option<&DoctorSignal>,
    cx: &App,
) -> impl IntoElement + use<> {
    let id = |part: &str| SharedString::from(format!("doctor.report.board.{i}.{part}"));
    finding_card(cx)
        .child(finding_line(
            doctor::board_verdict(&finding.verdict),
            Label::new(finding.board.clone())
                .id(id("name"))
                .selectable(true),
            signal.and_then(|s| s.company.as_deref()),
            Some(format!("{} confidence", finding.confidence)),
            cx,
        ))
        .children(signal.map(|s| {
            Label::new(signal_line(s))
                .id(id("signal"))
                .selectable(true)
                .font_caption()
                .text_secondary(cx)
        }))
        .child(
            Label::new(finding.evidence.clone())
                .id(id("evidence"))
                .selectable(true),
        )
        .when(!finding.next_step.is_empty(), |this| {
            this.child(
                Label::new(format!("Next: {}", finding.next_step))
                    .id(id("next"))
                    .selectable(true)
                    .font_callout(),
            )
        })
}

fn signal_line(s: &DoctorSignal) -> String {
    let signals: Vec<&str> = s.signals.iter().map(|name| doctor::signal(name)).collect();
    let series: Vec<String> = s
        .listed_series
        .iter()
        .map(|n| {
            if *n < 0 {
                "–".to_owned()
            } else {
                n.to_string()
            }
        })
        .collect();
    let mut parts = vec![signals.join(", ")];
    if !series.is_empty() {
        parts.push(format!("listed, oldest first: {}", series.join(" ")));
    }
    if s.failures > 0 {
        parts.push(format!("{} failed runs", s.failures));
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" · ")
}

fn drop_row(
    i: usize,
    finding: &DoctorDropFinding,
    sampled: Option<&DoctorSampledDrop>,
    cx: &App,
) -> impl IntoElement + use<> {
    let id = |part: &str| SharedString::from(format!("doctor.report.drop.{i}.{part}"));
    let name = sampled.map_or(&finding.key, |s| &s.title).clone();
    let from = match sampled {
        Some(s) => format!("{} · {}", finding.key, s.stratum),
        None => finding.key.clone(),
    };
    finding_card(cx)
        .child(finding_line(
            doctor::drop_verdict(&finding.verdict),
            Label::new(name),
            sampled.map(|s| s.company.as_str()),
            doctor::cause(&finding.cause).map(|cause| format!("Cause: {cause}")),
            cx,
        ))
        .child(
            Label::new(finding.why.clone())
                .id(id("why"))
                .selectable(true),
        )
        .child(
            Label::new(from)
                .id(id("from"))
                .selectable(true)
                .font_caption()
                .text_secondary(cx),
        )
}

#[derive(IntoElement)]
struct DoctorPatterns {
    id: &'static str,
    patterns: Vec<DoctorPattern>,
}

impl RenderOnce for DoctorPatterns {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.patterns.is_empty() {
            return div().into_any_element();
        }
        let id = |i: usize, part: &str| SharedString::from(format!("{}.{i}.{part}", self.id));
        v_flex()
            .w_full()
            .gap_1p5()
            .child(
                heading(self.id, "Patterns", 3)
                    .font_subheadline()
                    .font_semibold(),
            )
            .children(self.patterns.iter().enumerate().map(|(i, p)| {
                let text =
                    |part: &str, words: String| Label::new(words).id(id(i, part)).selectable(true);
                v_flex()
                    .w_full()
                    .gap(px(2.))
                    .child(text("title", p.title.clone()).font_medium())
                    .when(!p.detail.is_empty(), |this| {
                        this.child(text("detail", p.detail.clone()))
                    })
                    .when(!p.fix.is_empty(), |this| {
                        this.child(text("fix", format!("Fix: {}", p.fix)).font_callout())
                    })
                    .when(!p.refs.is_empty(), |this| {
                        this.child(
                            text("refs", p.refs.join(", "))
                                .font_caption()
                                .text_secondary(cx),
                        )
                    })
            }))
            .into_any_element()
    }
}

fn doctor_tone(tone: DoctorPresentationTone) -> SemanticTone {
    match tone {
        DoctorPresentationTone::Problem => SemanticTone::Problem,
        DoctorPresentationTone::Watch => SemanticTone::Warning,
        DoctorPresentationTone::Fine => SemanticTone::Healthy,
    }
}

/// "1 log", "2 logs".
fn count(n: i64, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn were(n: i64) -> &'static str {
    if n == 1 { "was" } else { "were" }
}

#[cfg(test)]
mod tests;
