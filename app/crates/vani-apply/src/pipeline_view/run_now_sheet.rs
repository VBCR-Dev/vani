//! The options for one run started by hand: `vani run-once`'s flags. They change this run only; the config, and the
//! daily run, stay as they are.

use std::collections::HashSet;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput, StepAction};
use gpui_kit::component::label::Label;
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString, Styled as _, Subscription,
    Window, div, px, uniform_list,
};
use vani_kit::manual_run::{self, ManualRunOptions, RunSheetPresentation};
use vani_kit::user_facing_error::UserFacingError;
use vani_kit::watchlist::WatchlistEntry;

use crate::accessibility_controls::{
    AccessibleSectionCard, AccessibleSectionCardStyle, InlineLoadingStatus,
};
use crate::feedback_coordinator::InlineErrorBanner;
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize, close_sheet, wrap_layout};
use crate::vani_chrome::{SemanticTone, TextStyles, one_line};
use crate::{AppModels, model_work};

const ROW_HEIGHT: f32 = 30.;

pub(super) struct RunNowSheet {
    presentation: RunSheetPresentation,
    all_boards: bool,
    chosen: HashSet<String>,
    advance: bool,
    cap_on: bool,
    cap: Entity<InputState>,
    workers_on: bool,
    workers: Entity<InputState>,
    digest: bool,
    us_first: bool,
    boards: Vec<WatchlistEntry>,
    boards_error: Option<UserFacingError>,
    loading_boards: bool,
    filter: Entity<InputState>,
    focus: FocusHandle,
    _typing: Vec<Subscription>,
}

impl RunNowSheet {
    pub fn new(
        presentation: RunSheetPresentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial = &presentation.options;
        let or = |value: i64, otherwise: i64| if value > 0 { value } else { otherwise };
        let cap = count_field(
            or(initial.advance, 50),
            ManualRunOptions::MAX_ADVANCE,
            cap_step,
            window,
            cx,
        );
        let workers = count_field(
            or(initial.workers, 4),
            ManualRunOptions::MAX_WORKERS,
            |_| 1.,
            window,
            cx,
        );
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Company or token"));
        let typing = [&cap, &workers, &filter].map(|field| {
            cx.subscribe(field, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
        });
        let mut sheet = Self {
            all_boards: initial.boards.is_empty(),
            chosen: initial.boards.iter().cloned().collect(),
            advance: !initial.list_only,
            cap_on: initial.advance > 0,
            cap,
            workers_on: initial.workers > 0,
            workers,
            digest: !initial.no_digest,
            us_first: initial.us_first && !initial.list_only,
            boards: Vec::new(),
            boards_error: None,
            loading_boards: false,
            filter,
            focus: cx.focus_handle(),
            _typing: typing.into(),
            presentation,
        };
        sheet.load_boards(cx);
        sheet
    }

    /// Puts the keyboard in the sheet, so Return starts the run.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let focus = self.focus.clone();
        window.defer(cx, move |window, cx| focus.focus(window, cx));
    }

    fn load_boards(&mut self, cx: &mut Context<Self>) {
        if self.loading_boards {
            return;
        }
        self.loading_boards = true;
        self.boards_error = None;
        cx.notify();
        let client = cx.global::<AppModels>().app.read(cx).jobs_client();
        let work = model_work::blocking(cx, move || client.watchlist());
        drop(model_work::run(cx, async move |this, cx| {
            let list = work.await;
            let _ = this.update(cx, |this, cx| {
                this.loading_boards = false;
                match list {
                    Ok(list) => this.set_boards(list),
                    Err(e) => this.boards_error = Some(model_work::mapped(&e)),
                }
                cx.notify();
            });
        }));
    }

    fn set_boards(&mut self, list: Vec<WatchlistEntry>) {
        // One row per board as run-once names it (ats:token, case aside).
        let mut seen = HashSet::new();
        self.boards = list
            .into_iter()
            .filter(|b| seen.insert(board_ref(b).to_lowercase()))
            .collect();
        // A board saved last time and since removed is dropped, not sent.
        let known: HashSet<String> = self.boards.iter().map(board_ref).collect();
        self.chosen.retain(|board| known.contains(board));
    }

    fn cap(&self, cx: &App) -> Option<i64> {
        count(&self.cap, ManualRunOptions::MAX_ADVANCE, cx)
    }

    fn workers(&self, cx: &App) -> Option<i64> {
        count(&self.workers, ManualRunOptions::MAX_WORKERS, cx)
    }

    fn options(&self, cx: &App) -> ManualRunOptions {
        ManualRunOptions {
            advance: if self.advance && self.cap_on {
                self.cap(cx).unwrap_or(0)
            } else {
                0
            },
            workers: if self.advance && self.workers_on {
                self.workers(cx).unwrap_or(0)
            } else {
                0
            },
            boards: if self.all_boards {
                Vec::new()
            } else {
                self.boards
                    .iter()
                    .map(board_ref)
                    .filter(|b| self.chosen.contains(b))
                    .collect()
            },
            list_only: !self.advance,
            no_digest: !self.digest,
            us_first: self.advance && self.us_first,
            ..ManualRunOptions::default()
        }
    }

    /// Why Start Run is off: what run-once would refuse. A number that cannot be read is one: without it the run would
    /// have no cap at all.
    fn problem(&self, cx: &App) -> Option<String> {
        let options = self.options(cx);
        if !self.all_boards {
            if self.loading_boards {
                return Some("Reading the watchlist…".to_owned());
            }
            if self.boards_error.is_some() {
                return Some(
                    "The watchlist could not be read, so boards cannot be chosen.".to_owned(),
                );
            }
            if options.boards.is_empty() {
                return Some("Choose at least one board, or run every board.".to_owned());
            }
        }
        if self.advance && self.cap_on && self.cap(cx).is_none() {
            return Some(format!(
                "{} must be a number from 1 to 5,000.",
                manual_run::CAP_LABEL
            ));
        }
        if self.advance && self.workers_on && self.workers(cx).is_none() {
            return Some(format!(
                "{} must be a number from 1 to 16.",
                manual_run::WORKERS_LABEL
            ));
        }
        options
            .arguments("run-once")
            .err()
            .map(|e| model_work::mapped(&e.into()).message)
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.problem(cx).is_some() {
            return;
        }
        let (options, remember) = (self.options(cx), self.presentation.remembers);
        let pipeline = cx.global::<AppModels>().pipeline.clone();
        drop(pipeline.update(cx, |pipeline, cx| pipeline.start_run(options, remember, cx)));
        self.close(window, cx);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pipeline = cx.global::<AppModels>().pipeline.clone();
        pipeline.update(cx, |pipeline, cx| pipeline.dismiss_run_sheet(cx));
        close_sheet(cx.entity_id(), window, cx);
    }

    fn toggle(
        &self,
        id: &'static str,
        title: &'static str,
        on: bool,
        set: impl Fn(&mut Self, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> Switch {
        Switch::new(id)
            .checked(on)
            .label(title)
            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                set(this, *on);
                cx.notify();
            }))
    }

    fn boards_section(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        section("pipeline.run.boards", "Boards")
            .child(
                RadioGroup::vertical("pipeline.run.all_boards")
                    .selected_index(Some(usize::from(!self.all_boards)))
                    .on_change(cx.listener(|this, ix: &usize, _, cx| {
                        this.all_boards = *ix == 0;
                        cx.notify();
                    }))
                    .child(
                        Radio::new("pipeline.run.every_board")
                            .label("Every board on the watchlist"),
                    )
                    .child(
                        Radio::new("pipeline.run.chosen_boards").label("Only the boards I choose"),
                    ),
            )
            .child(note(
                "pipeline.run.boards.note",
                if self.all_boards {
                    manual_run::EVERY_BOARD_DETAIL
                } else {
                    manual_run::CHOSEN_BOARD_DETAIL
                },
                cx,
            ))
            .when(!self.all_boards, |this| this.child(self.board_picker(cx)))
    }

    fn board_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.loading_boards {
            return InlineLoadingStatus::new("pipeline.run.boards.loading", "Loading boards")
                .into_any_element();
        }
        if let Some(error) = &self.boards_error {
            return InlineErrorBanner::new("pipeline.run.boards.error", error.clone())
                .on_retry(cx.listener(|this, _, _, cx| this.load_boards(cx)))
                .into_any_element();
        }
        if self.boards.is_empty() {
            return h_flex()
                .w_full()
                .gap_2()
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new("The watchlist has no boards.")
                            .id("pipeline.run.boards.none")
                            .text_secondary(cx),
                    ),
                )
                .child(
                    Button::new("pipeline.run.setup")
                        .outline()
                        .small()
                        .label("Start guided setup")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close(window, cx);
                            let app = cx.global::<AppModels>().app.clone();
                            app.update(cx, |app, cx| app.open_onboarding_wizard(Some(0), cx));
                        })),
                )
                .into_any_element();
        }
        let shown = self.shown_boards(cx);
        let refs: Vec<String> = shown
            .iter()
            .map(|&ix| board_ref(&self.boards[ix]))
            .collect();
        let chosen = self
            .boards
            .iter()
            .filter(|b| self.chosen.contains(&board_ref(b)))
            .count();
        let count = shown.len();
        let list = uniform_list(
            "pipeline.run.board_list",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|row| Some(this.board_row(*shown.get(row)?, cx)))
                    .collect::<Vec<_>>()
            }),
        );
        v_flex()
            .w_full()
            .gap_2()
            .child(
                Input::new(&self.filter)
                    .id("pipeline.run.board_search")
                    .aria_label("Filter"),
            )
            .child(
                div()
                    .w_full()
                    .h(px(200.))
                    .p_1()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .map(|this| {
                        if count == 0 {
                            this.child(
                                Label::new("No board matches the filter.")
                                    .id("pipeline.run.boards.no_match")
                                    .p_2()
                                    .text_secondary(cx),
                            )
                        } else {
                            this.child(list.size_full())
                        }
                    }),
            )
            .child(
                wrap_layout(8.)
                    .w_full()
                    .items_center()
                    .child(
                        Label::new(format!("{chosen} of {} chosen", self.boards.len()))
                            .id("pipeline.run.chosen")
                            .flex_1()
                            .font_caption()
                            .text_secondary(cx),
                    )
                    .child(
                        Button::new("pipeline.run.choose_shown")
                            .outline()
                            .small()
                            .label("Choose Shown")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.chosen.extend(refs.iter().cloned());
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("pipeline.run.clear")
                            .outline()
                            .small()
                            .label("Clear")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.chosen.clear();
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The rows whose company or token has the filter's text, case aside.
    fn shown_boards(&self, cx: &App) -> Vec<usize> {
        let filter = self.filter.read(cx).value().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&filter);
        (0..self.boards.len())
            .filter(|&ix| {
                filter.is_empty() || has(self.boards[ix].title()) || has(&self.boards[ix].token)
            })
            .collect()
    }

    fn board_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let board = &self.boards[ix];
        let name = board_ref(board);
        let place = format!("{} · {}", board.kind(), board.token);
        h_flex()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_1()
            .gap_2()
            .overflow_hidden()
            .child(
                Checkbox::new(SharedString::from(format!("pipeline.run.board.{name}")))
                    .checked(self.chosen.contains(&name))
                    .label(board.title().to_owned())
                    .accessibility_label(format!("{}, {place}", board.title()))
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        if *on {
                            this.chosen.insert(name.clone());
                        } else {
                            this.chosen.remove(&name);
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .min_w_0()
                    .font_caption()
                    .text_secondary(cx)
                    .child(one_line("place", place)),
            )
            .into_any_element()
    }

    fn advance_section(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use manual_run as copy;
        let mut rows: Vec<AnyElement> = vec![
            self.toggle(
                "pipeline.run.advance",
                copy::ADVANCE_TITLE,
                self.advance,
                |s, on| s.advance = on,
                cx,
            )
            .into_any_element(),
            note("pipeline.run.advance.note", copy::ADVANCE_DETAIL, cx).into_any_element(),
        ];
        if self.advance {
            rows.push(
                self.toggle(
                    "pipeline.run.cap_on",
                    copy::CAP_TITLE,
                    self.cap_on,
                    |s, on| s.cap_on = on,
                    cx,
                )
                .into_any_element(),
            );
            rows.push(note("pipeline.run.cap.note", copy::CAP_DETAIL, cx).into_any_element());
            if self.cap_on {
                rows.push(
                    count_row("pipeline.run.cap", copy::CAP_LABEL, &self.cap).into_any_element(),
                );
            }
            let set = |s: &mut Self, on| s.workers_on = on;
            rows.push(
                self.toggle(
                    "pipeline.run.workers_on",
                    copy::WORKERS_TITLE,
                    self.workers_on,
                    set,
                    cx,
                )
                .into_any_element(),
            );
            rows.push(
                note("pipeline.run.workers.note", copy::WORKERS_DETAIL, cx).into_any_element(),
            );
            if self.workers_on {
                rows.push(
                    count_row("pipeline.run.workers", copy::WORKERS_LABEL, &self.workers)
                        .into_any_element(),
                );
            }
            rows.push(
                self.toggle(
                    "pipeline.run.us_first",
                    copy::US_TITLE,
                    self.us_first,
                    |s, on| s.us_first = on,
                    cx,
                )
                .into_any_element(),
            );
            rows.push(note("pipeline.run.us.note", copy::US_DETAIL, cx).into_any_element());
        }
        section("pipeline.run.triage", "Triage, scoring and explaining").children(rows)
    }

    fn digest_section(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let title = "Write a digest when the run ends";
        let said = if self.digest {
            "The roles it lists are marked digested, so the next daily digest will not list them again."
        } else {
            "The run's roles stay pending and the next digest lists them."
        };
        section("pipeline.run.digest_section", "Digest")
            .child(self.toggle(
                "pipeline.run.digest",
                title,
                self.digest,
                |s, on| s.digest = on,
                cx,
            ))
            .child(note("pipeline.run.digest.note", said, cx))
    }
}

impl Sheet for RunNowSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(580., 500.)
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.close(window, cx);
        false
    }
}

impl Render for RunNowSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = self.problem(cx);
        let blocked = problem.is_some();
        let banner = self.presentation.banner.clone().map(|banner| {
            Label::new(banner)
                .id("pipeline.run.banner")
                .font_callout()
                .text_secondary(cx)
        });
        let footer = v_flex()
            .gap_1()
            .children(problem.map(|problem| {
                Label::new(problem)
                    .id("pipeline.run.problem")
                    .font_callout()
                    .text_color(SemanticTone::Problem.foreground(cx))
            }))
            .child(note(
                "pipeline.run.footnote",
                self.presentation.footnote.clone(),
                cx,
            ));
        let sheet = AdaptiveModalSheet::new("pipeline.run", "Run the pipeline now", self, cx)
            .subtitle("These choices apply to this run only. Your config and the daily run stay as they are.")
            .footer_leading(footer)
            .primary_action(
                Button::new("pipeline.run.start")
                    .primary()
                    .label("Start Run")
                    .disabled(blocked)
                    .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
            )
            .child(self.boards_section(cx))
            .child(self.advance_section(cx))
            .child(self.digest_section(cx));
        div()
            .size_full()
            .track_focus(&self.focus)
            // Return is Start Run's, from a text field (Confirm) and from anything that does not act on it itself.
            .on_action(
                cx.listener(|this, _: &gpui_kit::base::actions::Confirm, window, cx| {
                    this.start(window, cx)
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.key == "enter" && !key.modifiers.modified() && !window.default_prevented() {
                    cx.stop_propagation();
                    this.start(window, cx);
                }
            }))
            .child(match banner {
                Some(banner) => sheet.header_accessory(banner),
                None => sheet,
            })
    }
}

fn board_ref(board: &WatchlistEntry) -> String {
    ManualRunOptions::r#ref(&board.ats, &board.token)
}

fn cap_step(cap: f64) -> f64 {
    if cap < 50. { 5. } else { 25. }
}

fn count_field(
    value: i64,
    max: i64,
    step: impl Fn(f64) -> f64 + 'static,
    window: &mut Window,
    cx: &mut Context<RunNowSheet>,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(value.to_string())
            .min(1.)
            .max(max as f64)
            .step_by(move |value, action, _| match action {
                StepAction::Increment => value + step(value),
                StepAction::Decrement => value - step(value),
            })
            .validate(|text, _| text.len() <= 6 && text.chars().all(|c| c.is_ascii_digit()))
    })
}

/// What was typed, when it is a count from 1 to `max`.
fn count(field: &Entity<InputState>, max: i64, cx: &App) -> Option<i64> {
    field
        .read(cx)
        .value()
        .trim()
        .parse()
        .ok()
        .filter(|n| (1..=max).contains(n))
}

fn count_row(
    id: &'static str,
    label: &'static str,
    field: &Entity<InputState>,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .gap_2()
        .child(div().flex_1().min_w_0().child(label))
        .child(
            div().id(id).test_support().w(px(130.)).child(
                NumberInput::new(field)
                    .accessibility_label(label)
                    .accessibility_id(id),
            ),
        )
}

fn section(id: &'static str, title: &'static str) -> AccessibleSectionCard {
    AccessibleSectionCard::new(id, title)
        .heading_level(2)
        .style(AccessibleSectionCardStyle::Panel)
}

/// One line under a choice. The sheet uses this and not a tooltip, so the choice says what it changes without a hover.
fn note(id: &'static str, text: impl Into<SharedString>, cx: &App) -> Label {
    Label::new(text).id(id).font_caption().text_secondary(cx)
}
