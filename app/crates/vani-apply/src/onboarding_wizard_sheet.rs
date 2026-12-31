//! Guided first-run setup, four steps:
//! 1. the boards to watch (starter picks and a custom board);
//! 2. the target summary and the `identifying-words.txt` guard;
//! 3. the models' readiness (it opens Settings; this sheet takes no API key);
//! 4. a zero-spend verification fetch (`vani run-once --list-only`).
//!
//! It can always be closed and resumed: the step is kept on `AppModel`. Identifying terms are written by `vani`,
//! merged into the list and never echoed back, and leave this sheet's field as soon as they are saved.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IndexPath, Sizable as _, StyledExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, actions, div, px,
};
use time::OffsetDateTime;
use vani_kit::demo_mode::{self, DemoMode};
use vani_kit::home_overview;
use vani_kit::jobs::JobsClient;
use vani_kit::manual_run::ManualRunOptions;
use vani_kit::model_switch::{KeychainModelKeyStore, ModelChoices, ModelKeyStore};
use vani_kit::pipeline::PipelineStatusLastRunState;
use vani_kit::target_summary::{TargetSummary, TargetSummaryClient};
use vani_kit::watchlist::WatchlistEntry;

use crate::AppModels;
use crate::accessibility_controls::{AccessibleSpinner, heading};
use crate::feedback_coordinator::InlineErrorBanner;
use crate::model_work::{blocking, mapped, run};
use crate::responsive_layout::{
    AdaptiveMetricGrid, AdaptiveModalSheet, Sheet, SheetSize, wrap_layout,
};
use crate::vani_apply_app::Pane;
use crate::vani_chrome::{Chrome as _, SemanticTone, TextStyles as _};
use crate::window_key_monitor::bind_key;

mod readiness;
use readiness::{Badge, ReadinessCard, Readings};

actions!(onboarding_wizard, [TakePrimaryAction]);

const KEY_CONTEXT: &str = "OnboardingWizardStep";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Watchlist,
    TargetSummary,
    ModelSettings,
    VerifyFetch,
}

impl Step {
    const ALL: [Self; 4] = [
        Self::Watchlist,
        Self::TargetSummary,
        Self::ModelSettings,
        Self::VerifyFetch,
    ];

    /// The step of this number, or the first when there is none.
    fn at(index: i64) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i))
            .copied()
            .unwrap_or(Self::Watchlist)
    }

    fn title(self) -> &'static str {
        match self {
            Self::Watchlist => "Boards",
            Self::TargetSummary => "Target summary",
            Self::ModelSettings => "Model",
            Self::VerifyFetch => "Verify",
        }
    }
}

/// The starter boards: ATS, token, company.
const STARTER_BOARDS: [(&str, &str, &str); 4] = [
    ("gh", "stripe", "Stripe"),
    ("gh", "anthropic", "Anthropic"),
    ("gh", "cloudflare", "Cloudflare"),
    ("lv", "netflix", "Netflix"),
];

#[derive(Clone)]
struct Ats(&'static str, &'static str);

const ATS_PLATFORMS: [Ats; 6] = [
    Ats("gh", "Greenhouse (gh)"),
    Ats("lv", "Lever (lv)"),
    Ats("ab", "Ashby (ab)"),
    Ats("sr", "SmartRecruiters (sr)"),
    Ats("rp", "Rippling (rp)"),
    Ats("wk", "Workable (wk)"),
];

impl SearchableListItem for Ats {
    type Value = &'static str;

    fn title(&self) -> SharedString {
        self.1.into()
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}

pub struct OnboardingWizardSheet {
    models: AppModels,
    problem: Option<String>,
    notice: Option<SharedString>,
    /// The step's content takes the focus when the step changes, so it is what is read next, and Enter goes on.
    focus: FocusHandle,
    step: Step,

    /// Nothing until they were read; a read that failed leaves what was read before.
    boards: Option<Vec<WatchlistEntry>>,
    boards_loads: u64,
    boards_loading: bool,
    board_busy: bool,
    ats: Entity<SelectState<Vec<Ats>>>,
    token: Entity<InputState>,
    company: Entity<InputState>,

    saved_summary: Option<TargetSummary>,
    summary: Entity<TextareaState>,
    identifying_words: Entity<TextareaState>,
    summary_busy: bool,

    choices: Option<ModelChoices>,
    /// The services the key store has a key for.
    stored_keys: BTreeSet<String>,
    models_loads: u64,
    models_loading: bool,
    models_error: Option<String>,
    key_store: Arc<dyn ModelKeyStore>,

    verification_started: bool,
    _subscriptions: Vec<Subscription>,
}

struct KeysBound;
impl Global for KeysBound {}

impl OnboardingWizardSheet {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_key_store(Arc::new(KeychainModelKeyStore::new()), window, cx)
    }

    fn with_key_store(
        key_store: Arc<dyn ModelKeyStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if !cx.has_global::<KeysBound>() {
            cx.set_global(KeysBound);
            bind_key("enter", TakePrimaryAction, Some(KEY_CONTEXT), cx);
        }
        let models = cx.global::<AppModels>().clone();
        let token =
            cx.new(|cx| InputState::new(window, cx).placeholder("Board token (e.g. stripe)"));
        let company =
            cx.new(|cx| InputState::new(window, cx).placeholder("Company name (optional)"));
        let summary = cx.new(|cx| TextareaState::new(window, cx));
        let identifying_words = cx.new(|cx| TextareaState::new(window, cx));
        let on_board_field = |this: &mut Self,
                              _: &Entity<InputState>,
                              event: &InputEvent,
                              window: &mut Window,
                              cx: &mut Context<Self>| {
            match event {
                InputEvent::PressEnter { .. } => this.add_custom_board(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        };
        let on_text =
            |_: &mut Self, _: Entity<TextareaState>, event: &InputEvent, cx: &mut Context<Self>| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            };
        let subscriptions = vec![
            cx.observe_in(&models.app, window, |this, _, window, cx| {
                this.follow_step(window, cx)
            }),
            cx.observe(&models.pipeline, |_, _, cx| cx.notify()),
            cx.subscribe_in(&token, window, on_board_field),
            cx.subscribe_in(&company, window, on_board_field),
            cx.subscribe(&summary, on_text),
            cx.subscribe(&identifying_words, on_text),
        ];
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            problem: None,
            notice: None,
            focus,
            step: Step::at(models.app.read(cx).onboarding_step()),
            boards: None,
            boards_loads: 0,
            boards_loading: false,
            board_busy: false,
            ats: cx.new(|cx| {
                SelectState::new(ATS_PLATFORMS.to_vec(), Some(IndexPath::new(0)), window, cx)
            }),
            token,
            company,
            saved_summary: None,
            summary,
            identifying_words,
            summary_busy: false,
            choices: None,
            stored_keys: BTreeSet::new(),
            models_loads: 0,
            models_loading: false,
            models_error: None,
            key_store,
            verification_started: false,
            models,
            _subscriptions: subscriptions,
        };
        this.load_boards(cx);
        this.load_summary(window, cx);
        this.load_models(cx);
        this.refresh_pipeline(cx);
        this
    }

    // MARK: Steps

    fn go(&mut self, step: Step, cx: &mut Context<Self>) {
        self.problem = None;
        self.notice = None;
        self.models
            .app
            .update(cx, |app, cx| app.set_onboarding_step(step as i64, cx));
        cx.notify();
    }

    /// The step is the model's: a change of it from anywhere is shown and said.
    fn follow_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let step = Step::at(self.models.app.read(cx).onboarding_step());
        if step == self.step {
            return;
        }
        self.step = step;
        let said = format!(
            "Step {} of {}: {}",
            step as usize + 1,
            Step::ALL.len(),
            step.title()
        );
        self.announce(&said, cx);
        self.focus.focus(window, cx);
        if step == Step::ModelSettings {
            self.load_models(cx);
        }
    }

    fn neighbour(&self, by: i64) -> Option<Step> {
        let index = usize::try_from(self.step as i64 + by).ok()?;
        Step::ALL.get(index).copied()
    }

    fn take_primary_action(&mut self, cx: &mut Context<Self>) {
        match self.neighbour(1) {
            Some(next) => self.go(next, cx),
            None => self.finish(cx),
        }
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        self.models.jobs.update(cx, |jobs, cx| jobs.reload(cx));
        drop(
            self.models
                .pipeline
                .update(cx, |pipeline, cx| pipeline.refresh(true, cx)),
        );
        self.close(cx);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.models
            .app
            .update(cx, |app, cx| app.close_onboarding_wizard(cx));
    }

    fn announce(&self, message: &str, cx: &mut App) {
        self.models
            .feedback
            .update(cx, |f, cx| f.announce_status(message, cx));
    }

    fn succeed(&mut self, message: &'static str, cx: &mut Context<Self>) {
        self.notice = Some(message.into());
        self.announce(message, cx);
    }

    fn fail(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        self.problem = Some(mapped(error).message);
        cx.notify();
    }

    fn refresh_pipeline(&self, cx: &mut Context<Self>) {
        drop(
            self.models
                .pipeline
                .update(cx, |pipeline, cx| pipeline.refresh(false, cx)),
        );
    }

    // MARK: Boards

    fn load_boards(&mut self, cx: &mut Context<Self>) {
        self.boards_loads += 1;
        let load = self.boards_loads;
        self.boards_loading = true;
        cx.notify();
        let client = self.models.app.read(cx).jobs_client();
        let work = blocking(cx, move || client.watchlist());
        drop(run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if load != this.boards_loads {
                    return; // a newer read has the answer
                }
                this.boards_loading = false;
                match result {
                    Ok(boards) => this.boards = Some(boards),
                    Err(e) => this.fail(&e, cx),
                }
                cx.notify();
            });
        }));
    }

    /// Changes the boards through `vani`, then reads them again.
    fn write_boards(
        &mut self,
        write: impl FnOnce(&JobsClient) -> anyhow::Result<WatchlistEntry> + Send + 'static,
        clears_fields: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.board_busy {
            return;
        }
        self.problem = None;
        cx.notify();
        let client = match self.models.app.read(cx).board_write_client() {
            Ok(client) => client,
            Err(e) => return self.fail(&e, cx),
        };
        self.board_busy = true;
        let work = blocking(cx, move || write(&client));
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.board_busy = false;
                cx.notify();
                match result {
                    Ok(_) => {
                        if clears_fields {
                            this.token
                                .update(cx, |field, cx| field.set_value("", window, cx));
                            this.company
                                .update(cx, |field, cx| field.set_value("", window, cx));
                        }
                        this.load_boards(cx);
                        this.refresh_pipeline(cx);
                    }
                    Err(e) => this.fail(&e, cx),
                }
            });
        })
        .detach();
    }

    fn add_board(
        &mut self,
        ats: &'static str,
        token: String,
        company: String,
        clears_fields: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.write_boards(
            move |c| c.add_board(ats, &token, &company, true),
            clears_fields,
            window,
            cx,
        );
    }

    fn can_add_custom_board(&self, cx: &App) -> bool {
        !self.board_busy && !self.token.read(cx).value().trim().is_empty()
    }

    fn add_custom_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add_custom_board(cx) {
            return;
        }
        let ats = self
            .ats
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or(ATS_PLATFORMS[0].0);
        let token = self.token.read(cx).value().trim().to_owned();
        let company =
            Some(self.company.read(cx).value().trim().to_owned()).filter(|c| !c.is_empty());
        let company = company.unwrap_or_else(|| token.clone());
        self.add_board(ats, token, company, true, window, cx);
    }

    fn remove_board(
        &mut self,
        board: &WatchlistEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (ats, token) = (board.ats.clone(), board.token.clone());
        self.write_boards(move |c| c.remove_board(&ats, &token), false, window, cx);
    }

    // MARK: Target summary

    fn load_summary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.summary_busy = true;
        let client = self.models.app.read(cx).target_summary_client();
        let work = blocking(cx, move || client.load());
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.summary_busy = false;
                match result {
                    Ok(saved) => {
                        // What the owner has typed while it loaded stays.
                        if this.summary.read(cx).value().is_empty() {
                            let text = saved.text.clone();
                            this.summary
                                .update(cx, |field, cx| field.set_value(text, window, cx));
                        }
                        this.saved_summary = Some(saved);
                    }
                    Err(e) => this.fail(&e, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Sends the text of `field` with `write`. Once saved, the field takes `after` of the reply, unless it was edited
    /// in the meantime.
    #[expect(clippy::too_many_arguments, reason = "the two saves differ in each")]
    fn write_summary(
        &mut self,
        field: Entity<TextareaState>,
        write: impl FnOnce(&TargetSummaryClient, &str) -> anyhow::Result<TargetSummary> + Send + 'static,
        after: fn(&TargetSummary) -> String,
        message: &'static str,
        changes_config: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.summary_busy = true;
        self.problem = None;
        self.notice = None;
        cx.notify();
        let sent = field.read(cx).value();
        let client = self.models.app.read(cx).target_summary_client();
        let text = sent.to_string();
        let work = blocking(cx, move || write(&client, &text));
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.summary_busy = false;
                match result {
                    Ok(saved) => {
                        if field.read(cx).value() == sent {
                            field
                                .update(cx, |field, cx| field.set_value(after(&saved), window, cx));
                        }
                        this.saved_summary = Some(saved);
                        this.succeed(message, cx);
                        if changes_config {
                            this.refresh_pipeline(cx);
                        }
                    }
                    Err(e) => this.fail(&e, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_identifying_words(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.write_summary(
            self.identifying_words.clone(),
            |client, lines| client.save_identifying_words(lines),
            |_| String::new(),
            "Added to identifying-words.txt.",
            false,
            window,
            cx,
        );
    }

    fn save_target_summary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.write_summary(
            self.summary.clone(),
            |client, text| client.save(text),
            |saved| saved.text.clone(),
            "Saved target_summary.",
            true,
            window,
            cx,
        );
    }

    // MARK: Models

    fn load_models(&mut self, cx: &mut Context<Self>) {
        self.models_loads += 1;
        let load = self.models_loads;
        self.models_loading = true;
        self.models_error = None;
        cx.notify();
        let app = self.models.app.read(cx);
        let client = app.draft_settings().model_switch_client(app.vani_binary());
        let store = Arc::clone(&self.key_store);
        let work = blocking(cx, move || {
            let choices = client.load()?;
            let services = choices.key_items().into_iter().map(|item| item.service);
            // A store that cannot say has not said there is a key.
            let stored: BTreeSet<String> =
                services.filter(|s| store.exists(s) == Some(true)).collect();
            anyhow::Ok((choices, stored))
        });
        drop(run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if load != this.models_loads {
                    return;
                }
                this.models_loading = false;
                match result {
                    Ok((choices, stored)) => {
                        this.choices = Some(choices);
                        this.stored_keys = stored;
                    }
                    Err(e) => this.models_error = Some(mapped(&e).message),
                }
                cx.notify();
            });
        }));
    }

    fn open_model_settings(&mut self, cx: &mut Context<Self>) {
        self.models.app.update(cx, |app, cx| {
            app.set_pane(Pane::Settings, cx);
            app.close_onboarding_wizard(cx);
        });
    }

    // MARK: Verify

    fn has_boards(&self) -> bool {
        self.boards.as_ref().is_some_and(|b| !b.is_empty())
    }

    fn test_fetch(&mut self, cx: &mut Context<Self>) {
        self.verification_started = true;
        let options = ManualRunOptions {
            list_only: true,
            no_digest: true,
            ..ManualRunOptions::default()
        };
        drop(
            self.models
                .pipeline
                .update(cx, |pipeline, cx| pipeline.start_run(options, false, cx)),
        );
        cx.notify();
    }
}

impl Sheet for OnboardingWizardSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(680., 560.)
    }

    /// The main window shows this sheet while `AppModel::show_onboarding_wizard` says so; saying no here lets it
    /// close the sheet once the model has changed.
    fn dismiss(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        self.close(cx);
        false
    }

    fn error_slot(&mut self) -> Option<&mut Option<String>> {
        Some(&mut self.problem)
    }
}

// MARK: - The sheet

impl Render for OnboardingWizardSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.step {
            Step::Watchlist => self.watchlist_step(cx),
            Step::TargetSummary => self.target_summary_step(cx),
            Step::ModelSettings => self.model_settings_step(cx),
            Step::VerifyFetch => self.verify_fetch_step(cx),
        };
        let content = v_flex()
            .id("setup.content")
            .test_support()
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &TakePrimaryAction, window, cx| {
                // Enter on a control of the step is that control's.
                if this.focus.is_focused(window) {
                    this.take_primary_action(cx)
                } else {
                    cx.propagate()
                }
            }))
            .w_full()
            .gap(px(14.))
            .child(content);
        let notice = self.notice.clone().map(|notice| {
            icon_text(
                "setup.notice",
                IconName::CircleCheck,
                notice,
                Some(SemanticTone::Healthy),
                cx,
            )
            .font_caption()
        });
        let back = self.neighbour(-1).map(|step| {
            h_flex().child(
                Button::new("setup.back")
                    .outline()
                    .label("Back")
                    .on_click(cx.listener(move |this, _, _, cx| this.go(step, cx))),
            )
        });
        let (id, label) = match self.neighbour(1) {
            Some(_) => ("setup.next", "Next"),
            None => ("setup.finish", "Done"),
        };
        let primary = Button::new(id)
            .primary()
            .label(label)
            .on_click(cx.listener(|this, _, _, cx| this.take_primary_action(cx)));
        let steps = self.step_bar(cx);
        let sheet = AdaptiveModalSheet::new("setup", "Set up Vani", self, cx)
            .subtitle(
                "Go from an empty config to your first verified listing fetch in four steps. Close this sheet and \
                 resume any time.",
            )
            .dismiss_label("Close")
            .header_accessory(steps)
            .primary_action(primary)
            .child(content)
            .children(notice);
        match back {
            Some(back) => sheet.footer_leading(back),
            None => sheet,
        }
    }
}

impl OnboardingWizardSheet {
    fn step_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chips = Step::ALL.map(|step| {
            let is_active = step == self.step;
            let accent = SemanticTone::Accent;
            Button::new(SharedString::from(format!(
                "setup.steps.{}",
                step as usize + 1
            )))
            .ghost()
            .small()
            .rounded(px(999.))
            .px(px(10.))
            .map(|b| {
                if is_active {
                    b.bg(accent.surface_fill(cx))
                        .text_color(accent.foreground(cx))
                        .font_semibold()
                } else {
                    b.bg(cx.theme().muted)
                }
            })
            .aria_selected(is_active)
            .label(format!("{}. {}", step as usize + 1, step.title()))
            .on_click(cx.listener(move |this, _, _, cx| this.go(step, cx)))
        });
        wrap_layout(8.)
            .id("setup.steps")
            .test_support()
            .children(chips)
    }

    // MARK: Step 1

    fn watchlist_step(&self, cx: &mut Context<Self>) -> AnyElement {
        let starters = STARTER_BOARDS.map(|(ats, token, company)| {
            let is_there = self
                .boards
                .iter()
                .flatten()
                .any(|b| b.ats == ats && b.token == token);
            Button::new(SharedString::from(format!("setup.starter.{token}")))
                .outline()
                .small()
                .icon(if is_there {
                    IconName::CircleCheck
                } else {
                    IconName::CirclePlus
                })
                .label(company)
                .accessibility_label(if is_there {
                    format!("{company}, added")
                } else {
                    format!("Add {company}")
                })
                .disabled(self.board_busy || is_there)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.add_board(ats, token.to_owned(), company.to_owned(), false, window, cx);
                }))
        });
        let custom = AdaptiveMetricGrid::new("setup.custom")
            .min_item_width(180.)
            .max_columns(2)
            .spacing(8.)
            .child(
                Select::new(&self.ats)
                    .id("setup.ats")
                    .accessibility_label("ATS platform"),
            )
            .child(
                Input::new(&self.token)
                    .id("setup.token")
                    .aria_label("Board token"),
            )
            .child(
                Input::new(&self.company)
                    .id("setup.company")
                    .aria_label("Company name"),
            );
        v_flex()
            .w_full()
            .gap(px(14.))
            .child(intro(
                "Add at least one company board. Vani adds each board's API host to allowed_hosts.",
                cx,
            ))
            .child(
                section("setup.starter_boards", "Starter boards")
                    .child(wrap_layout(8.).children(starters)),
            )
            .child(
                section("setup.custom_board", "A custom board")
                    .child(custom)
                    .child(
                        h_flex().w_full().justify_end().child(
                            Button::new("setup.add_board")
                                .outline()
                                .label("Add")
                                .accessibility_label("Add the custom board")
                                .disabled(!self.can_add_custom_board(cx))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_custom_board(window, cx)
                                })),
                        ),
                    ),
            )
            .child(self.configured_boards(cx))
            .into_any_element()
    }

    fn configured_boards(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let title = match &self.boards {
            Some(boards) => format!("Configured boards ({})", boards.len()),
            None => "Configured boards".to_owned(),
        };
        let header = h_flex()
            .gap_2()
            .child(
                heading("setup.configured_boards", title, 2)
                    .font_subheadline()
                    .font_semibold(),
            )
            .when(self.boards_loading, |this| {
                this.child(
                    AccessibleSpinner::new("setup.boards_loading", "Loading configured boards")
                        .size(14.),
                )
            });
        let empty = match &self.boards {
            Some(boards) if boards.is_empty() => Some("No boards configured yet."),
            // Not "none yet": they could not be read, and the sheet's error says why.
            None if !self.boards_loading => Some("The configured boards could not be read."),
            _ => None,
        };
        let rows = self.boards.iter().flatten().enumerate().map(|(i, board)| {
            // A careers-page board is identified by its URL, which this sheet does not edit.
            let remove =
                (!board.is_page()).then(|| {
                    let entry = board.clone();
                    Button::new("remove")
                        .outline()
                        .small()
                        .label("Remove")
                        .accessibility_label(format!("Remove {}", board.title()))
                        .disabled(self.board_busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_board(&entry, window, cx)
                        }))
                });
            h_flex()
                .id(SharedString::from(format!("setup.board.{i}")))
                .test_support()
                .w_full()
                .min_h(px(28.))
                .gap_2()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(
                            Label::new(home_overview::one_line(board.title(), 80))
                                .id("title")
                                .min_w_0()
                                .font_medium()
                                .line_clamp(1),
                        )
                        .child(
                            Label::new(home_overview::one_line(
                                &format!("{} · {}", board.kind(), board.token),
                                120,
                            ))
                            .id("kind")
                            .min_w_0()
                            .font_caption()
                            .text_secondary(cx)
                            .line_clamp(1),
                        ),
                )
                .children(remove)
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .w_full()
            .gap(px(6.))
            .child(header)
            .children(empty.map(|text| {
                Label::new(text)
                    .id("setup.no_boards")
                    .font_callout()
                    .text_secondary(cx)
            }))
            .children(rows)
    }

    // MARK: Step 2

    fn target_summary_step(&self, cx: &mut Context<Self>) -> AnyElement {
        let guard = self.saved_summary.as_ref().map(|s| {
            let (icon, text, tone) = if s.identifying_words_ok {
                (IconName::CircleCheck, "Ready", SemanticTone::Healthy)
            } else {
                (
                    IconName::TriangleAlert,
                    "Needs terms",
                    SemanticTone::Warning,
                )
            };
            h_flex()
                .flex_shrink_0()
                .child(icon_text("setup.guard", icon, text, Some(tone), cx).font_caption())
        });
        let path = self
            .saved_summary
            .as_ref()
            .map(|s| &s.identifying_words_path)
            .filter(|p| !p.is_empty());
        let path = path.map(|path| {
            let home = std::env::home_dir().unwrap_or_default();
            Label::new(DemoMode::shown(
                path,
                demo_mode::root(),
                &home.to_string_lossy(),
            ))
            .id("setup.words_path")
            .font_caption()
            .monospaced(cx)
            .text_secondary(cx)
            .selectable(true)
        });
        let has_words = !self.identifying_words.read(cx).value().trim().is_empty();
        let words = v_flex()
            .w_full()
            .gap(px(6.))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .child(
                        heading("setup.identifying_words.title", "Identifying-words guard", 2)
                            .font_subheadline()
                            .font_semibold(),
                    )
                    .children(guard),
            )
            .children(path)
            .child(
                Label::new(
                    "One identifying term per line (a name, an email, a handle, an employer). New terms are added to \
                     the list that is there; Vani keeps the file private (0600) and never shows or sends the terms.",
                )
                .id("setup.identifying_words.help")
                .font_caption()
                .text_secondary(cx),
            )
            .child(text_editor("setup.identifying_words", "Identifying terms to add", &self.identifying_words, 72.))
            .child(
                h_flex().w_full().justify_end().child(
                    Button::new("setup.save_words")
                        .outline()
                        .label("Add identifying words")
                        .disabled(self.summary_busy || !has_words)
                        .on_click(cx.listener(|this, _, window, cx| this.save_identifying_words(window, cx))),
                ),
            );

        let bytes = self.summary.read(cx).value().len();
        let max = self
            .saved_summary
            .as_ref()
            .map(|s| usize::try_from(s.max_bytes).unwrap_or(0));
        let over = max.map_or(0, |max| bytes.saturating_sub(max));
        let counter = max.map(|max| {
            if over > 0 {
                let text =
                    format!("{bytes} of {max} bytes: over limit by {over} bytes. Shorten to save.");
                icon_text(
                    "setup.bytes",
                    IconName::TriangleAlert,
                    text,
                    Some(SemanticTone::Problem),
                    cx,
                )
                .font_caption()
                .into_any_element()
            } else {
                let text = format!("{bytes} of {max} bytes");
                Label::new(text)
                    .id("setup.bytes")
                    .font_caption()
                    .text_secondary(cx)
                    .into_any_element()
            }
        });
        let summary = section("setup.target_summary.title", "Target summary")
            .child(text_editor(
                "setup.target_summary",
                "Target summary",
                &self.summary,
                96.,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_1().min_w_0().children(counter))
                    .child(
                        Button::new("setup.save_summary")
                            .outline()
                            .label("Save target summary")
                            .disabled(self.summary_busy || over > 0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_target_summary(window, cx)
                            })),
                    ),
            );
        v_flex()
            .w_full()
            .gap(px(14.))
            .child(intro(
                "Describe the roles you are looking for without identifying details. Vani checks the text against \
                 identifying-words.txt before it goes to any model, and refuses it when a term matches.",
                cx,
            ))
            .child(words)
            .child(summary)
            .into_any_element()
    }

    // MARK: Step 3

    fn model_settings_step(&self, cx: &mut Context<Self>) -> AnyElement {
        let readings = Readings {
            choices: self.choices.as_ref(),
            is_loading: self.models_loading,
            stored: &self.stored_keys,
        };
        let schedule = self
            .models
            .pipeline
            .read(cx)
            .status()
            .map(|s| &s.schedule)
            .filter(|s| s.ok)
            .map(|s| {
                let daily = format!("Daily at {}", s.daily_at.as_deref().unwrap_or("08:30"));
                let text = match &s.timezone {
                    Some(zone) => format!("{daily} · timezone {zone}"),
                    None => daily,
                };
                icon_text("setup.schedule", IconName::Clock, text, None, cx).font_caption()
            });
        v_flex()
            .w_full()
            .gap(px(14.))
            .child(intro(
                format!(
                    "Review your configured AI models and {} status. API keys are managed in Settings and never \
                     entered here. A zero-spend test fetch in the next step needs no key.",
                    readiness::KEY_STORE
                ),
                cx,
            ))
            .children(self.models_error.clone().map(|e| {
                icon_text("setup.models_error", IconName::TriangleAlert, e, Some(SemanticTone::Warning), cx)
                    .font_caption()
            }))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(readiness_card("setup.ready.decision", readiness::decision(&readings), cx))
                    .child(readiness_card("setup.ready.language", readiness::language(&readings), cx))
                    .child(readiness_card("setup.ready.autofill", readiness::autofill(&readings), cx)),
            )
            .child(
                h_flex()
                    .gap(px(10.))
                    .child(
                        Button::new("setup.open_model_settings")
                            .outline()
                            .label("Open model settings")
                            .on_click(cx.listener(|this, _, _, cx| this.open_model_settings(cx))),
                    )
                    .child(
                        Button::new("setup.refresh_models")
                            .outline()
                            .icon(IconName::RefreshCw)
                            .label("Refresh status")
                            .disabled(self.models_loading)
                            .on_click(cx.listener(|this, _, _, cx| this.load_models(cx))),
                    )
                    .when(self.models_loading, |this| {
                        this.child(AccessibleSpinner::new("setup.models_loading", "Checking model status"))
                    }),
            )
            .children(schedule)
            .into_any_element()
    }

    // MARK: Step 4

    fn verify_fetch_step(&self, cx: &mut Context<Self>) -> AnyElement {
        let pipeline = self.models.pipeline.read(cx);
        let blocker = pipeline.run_blocker();
        let is_running = pipeline.run_in_progress();
        let is_busy = is_running || pipeline.starting_run();
        let run_error = pipeline.run_error().map(str::to_owned);
        let latest = pipeline
            .status()
            .filter(|s| {
                self.verification_started || s.last_run.state != PipelineStatusLastRunState::Never
            })
            .map(|s| {
                let headline = home_overview::run_headline(&s.last_run, OffsetDateTime::now_utc());
                let total = (s.ledger.ok && s.ledger.total > 0).then(|| {
                    format!(
                        "{} postings in the ledger",
                        home_overview::count(s.ledger.total)
                    )
                });
                section("setup.latest_run", "Latest run")
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(cx.theme().group_box)
                    .child(
                        Label::new(headline)
                            .id("setup.latest_run.headline")
                            .font_callout(),
                    )
                    .children(total.map(|t| {
                        Label::new(t)
                            .id("setup.latest_run.ledger")
                            .font_caption()
                            .text_secondary(cx)
                    }))
            });
        let why_not = match &self.boards {
            Some(boards) if boards.is_empty() => Some((
                "Add at least one board in step 1 before running a verification fetch.",
                true,
            )),
            None if self.boards_loading => Some(("Reading the configured boards…", false)),
            None => Some((
                "The configured boards could not be read, so there is nothing to fetch yet.",
                true,
            )),
            Some(_) => blocker.map(|b| (b, false)),
        };
        v_flex()
            .w_full()
            .gap(px(14.))
            .child(intro(
                "Run a zero-spend verification fetch (`vani run-once --list-only`): it lists postings from your \
                 boards and calls no model.",
                cx,
            ))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("setup.fetch")
                            .outline()
                            .icon(IconName::Play)
                            .label(if is_running { "Fetching…" } else { "Run zero-spend test fetch" })
                            .disabled(!self.has_boards() || blocker.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.test_fetch(cx))),
                    )
                    .when(is_busy, |this| this.child(AccessibleSpinner::new("setup.fetching", "Running test fetch"))),
            )
            .children(why_not.map(|(why, needs_doing)| {
                let label = Label::new(why).id("setup.fetch_blocker").font_caption();
                if needs_doing {
                    label.text_color(SemanticTone::Warning.foreground(cx))
                } else {
                    label.text_secondary(cx)
                }
            }))
            // The pipeline model has said it already.
            .children(run_error.map(|e| InlineErrorBanner::message("setup.run_error", e).silent()))
            .children(latest)
            .into_any_element()
    }
}

// MARK: - Pieces

fn intro(text: impl Into<SharedString>, cx: &App) -> Label {
    Label::new(text)
        .id("setup.intro")
        .font_callout()
        .text_secondary(cx)
}

fn section(id: &'static str, title: &'static str) -> gpui_kit::Div {
    v_flex()
        .w_full()
        .gap(px(6.))
        .child(heading(id, title, 2).font_subheadline().font_semibold())
}

fn text_editor(
    id: &'static str,
    label: &'static str,
    state: &Entity<TextareaState>,
    height: f32,
) -> impl IntoElement + use<> {
    div().id(id).test_support().w_full().child(
        Textarea::new(state)
            .h(px(height))
            .accessibility_id(id)
            .aria_label(label),
    )
}

fn icon_text(
    id: &'static str,
    icon: IconName,
    text: impl Into<SharedString>,
    tone: Option<SemanticTone>,
    cx: &App,
) -> gpui_kit::Div {
    let color = tone.map_or(cx.theme().muted_foreground, |tone| tone.foreground(cx));
    h_flex()
        .w_full()
        .items_start()
        .gap(px(6.))
        .child(
            Icon::new(icon)
                .with_size(px(14.))
                .flex_shrink_0()
                .mt(px(3.))
                .text_color(color),
        )
        .child(Label::new(text).id(id).flex_1().min_w_0().text_color(color))
}

fn readiness_card(id: &'static str, card: ReadinessCard, cx: &App) -> impl IntoElement + use<> {
    let (tone, icon) = match card.badge {
        Badge::Ready => (SemanticTone::Healthy, Some(IconName::CircleCheck)),
        Badge::KeyMissing => (SemanticTone::Warning, Some(IconName::TriangleAlert)),
        Badge::Unknown => (SemanticTone::Warning, Some(IconName::CircleQuestionMark)),
        Badge::Optional | Badge::Checking => (SemanticTone::Neutral, None),
    };
    let badge = h_flex()
        .flex_shrink_0()
        .gap_1()
        .px_2()
        .py(px(2.))
        .rounded_full()
        .semantic_surface(tone, false, cx)
        .text_color(tone.foreground(cx))
        .children(icon.map(|icon| Icon::new(icon).with_size(px(12.))))
        .child(
            Label::new(card.badge.title())
                .id("badge")
                .font_caption()
                .font_medium()
                .text_color(tone.foreground(cx)),
        );
    v_flex()
        .id(id)
        .test_support()
        .w_full()
        .gap(px(6.))
        .card_style_with(12., 10., cx)
        .child(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(10.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            Label::new(card.title)
                                .id("title")
                                .font_subheadline()
                                .font_semibold(),
                        )
                        .child(
                            Label::new(card.subtitle)
                                .id("subtitle")
                                .font_callout()
                                .text_secondary(cx),
                        ),
                )
                .child(badge),
        )
        .child(
            Label::new(card.detail)
                .id("detail")
                .font_caption()
                .text_secondary(cx),
        )
}

#[cfg(test)]
mod tests;
