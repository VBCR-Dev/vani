//! The windows, the menus and quitting.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::sidebar::{Sidebar, SidebarCollapsible, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{GlobalState, Icon, Sizable as _, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyView, AnyWindowHandle, App, AppContext as _, Bounds, Context, Decorations, Entity, Global,
    InteractiveElement as _, IntoElement, KeyBinding, Menu, MenuItem, ParentElement as _,
    PromptLevel, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div, px,
    size,
};
#[cfg(any(target_os = "macos", test))]
use vani_kit::app_kit::TerminateReply;
use vani_kit::bridge::Bridge;
use vani_kit::pipeline::{self, PipelineHealth};
use vani_kit::{app_kit, demo_mode};

use crate::AppModels;
use crate::accessibility_controls::Disclosure;
use crate::activity_view::ActivityView;
use crate::answers_view::AnswersView;
use crate::app_model::{AppModel, AppModelOptions};
use crate::audit_view::AuditView;
use crate::browsers_view::BrowsersView;
use crate::external;
use crate::feedback_coordinator::{APP_TITLE, FeedbackHost};
use crate::home_view::HomeView;
use crate::jobs_model::JobsModel;
use crate::jobs_view::JobsView;
use crate::model_work::{Action, Completion, blocking, run_app};
use crate::notifications::announcer;
use crate::onboarding_wizard_sheet::OnboardingWizardSheet;
use crate::pipeline_model::PipelineModel;
use crate::pipeline_view::PipelineView;
use crate::responsive_layout::{close_sheet, is_sheet_open, open_sheet, window_closed};
use crate::resume_studio_views::ResumeStudioWindow;
use crate::settings_view::SettingsView;
use crate::studio_windows::StudioWindows;
use crate::vani_chrome::{self, SemanticTone, TextStyles as _, divider};
use crate::window_key_monitor::{self, bind_key};

actions!(
    vani_apply,
    [
        Quit,
        CloseWindow,
        Minimize,
        Zoom,
        Hide,
        HideOthers,
        ShowAll,
        SupportGuide,
        ReportBug,
        SecurityPolicy,
        SaveDiagnosticBundle
    ]
);

/// The app's name for the system: its notices and, on Linux, its windows.
const APP_ID: &str = "dev.vbcr.vani.apply";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pane {
    Home,
    Jobs,
    Audit,
    Pipeline,
    Answers,
    Activity,
    Browsers,
    Settings,
}

impl Pane {
    pub const ALL_CASES: [Self; 8] = [
        Self::Home,
        Self::Jobs,
        Self::Audit,
        Self::Pipeline,
        Self::Answers,
        Self::Activity,
        Self::Browsers,
        Self::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Jobs => "Jobs",
            Self::Audit => "Audit",
            Self::Pipeline => "Pipeline",
            Self::Answers => "Answers",
            Self::Activity => "Activity",
            Self::Browsers => "Browsers",
            Self::Settings => "Settings",
        }
    }

    pub fn symbol(self) -> IconName {
        match self {
            Self::Home => IconName::House,
            Self::Jobs => IconName::Briefcase,
            Self::Audit => IconName::CircleCheck,
            Self::Pipeline => IconName::Activity,
            Self::Answers => IconName::MessageSquareText,
            Self::Activity => IconName::Clock,
            Self::Browsers => IconName::Compass,
            Self::Settings => IconName::Settings,
        }
    }

    fn view(self, window: &mut Window, cx: &mut App) -> AnyView {
        match self {
            Self::Home => cx.new(|cx| HomeView::new(window, cx)).into(),
            Self::Jobs => cx.new(|cx| JobsView::new(window, cx)).into(),
            Self::Audit => cx.new(|cx| AuditView::new(window, cx)).into(),
            Self::Pipeline => cx.new(|cx| PipelineView::new(window, cx)).into(),
            Self::Answers => cx.new(|cx| AnswersView::new(window, cx)).into(),
            Self::Activity => cx.new(|cx| ActivityView::new(window, cx)).into(),
            Self::Browsers => cx.new(|cx| BrowsersView::new(window, cx)).into(),
            Self::Settings => cx.new(|cx| SettingsView::new(window, cx)).into(),
        }
    }
}

/// Shows a pane of the main window.
pub fn show_pane(pane: Pane, cx: &mut App) {
    let app = cx.global::<AppModels>().app.clone();
    app.update(cx, |app, cx| app.set_pane(pane, cx));
}

// MARK: - Launch and windows

#[derive(Default)]
struct Windows {
    main: Option<AnyWindowHandle>,
    /// One for each posting's key.
    studios: Vec<(SharedString, AnyWindowHandle)>,
    asking_to_quit: bool,
    /// The system waits for the answer of the question that is open (`should_terminate`).
    system_waits: bool,
    /// Asked, and nothing is left to save: the app is ending.
    may_end: bool,
    kept: Vec<Subscription>,
    poll: Option<Task<()>>,
}

impl Global for Windows {}

/// Makes the models, starts the poll, and opens the main window.
pub fn start(cx: &mut App) -> Task<Result<()>> {
    cx.set_app_identity(APP_ID, APP_TITLE);
    let announcer = announcer(cx);
    let models = AppModels::install(None, AppModelOptions::default(), announcer, cx);
    let opening = set_up(&models, cx);
    let poll = models.pipeline.update(cx, |pipeline, cx| pipeline.poll(cx));
    cx.default_global::<Windows>().poll = Some(poll);
    // The label table is read once at launch, before any pane shows a menu or a chart.
    drop(models.jobs.update(cx, |jobs, cx| jobs.load_labels(cx)));
    opening
}

fn set_up(models: &AppModels, cx: &mut App) -> Task<Result<()>> {
    vani_chrome::install(cx);
    window_key_monitor::install(cx);
    install_menus(cx);
    let closed = cx.on_window_closed(|cx, id| {
        window_closed(id, cx);
        let windows = cx.default_global::<Windows>();
        if windows.main.is_some_and(|w| w.window_id() == id) {
            windows.main = None;
        }
        let studios = std::mem::take(&mut windows.studios);
        let (gone, kept): (Vec<_>, Vec<_>) =
            studios.into_iter().partition(|(_, w)| w.window_id() == id);
        windows.studios = kept;
        for (key, _) in gone {
            StudioWindows::forget(&key, cx);
        }
    });
    cx.default_global::<Windows>().kept.push(closed);
    // The Tailored resume card's Open Studio: a window per job key, an open one brought forward.
    let resume = models.jobs.read(cx).resume.clone();
    resume.update(cx, |resume, _| {
        resume.open_studio = Some(Rc::new(open_studio));
    });
    open_main_window(cx)
}

fn window_options(title: &str, ask: gpui_kit::Size<gpui_kit::Pixels>, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, ask, cx))),
        window_min_size: Some(size(px(820.), px(520.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.to_owned().into()),
            ..Default::default()
        }),
        app_id: Some(APP_ID.to_owned()),
        ..Default::default()
    }
}

fn open_main_window(cx: &mut App) -> Task<Result<()>> {
    let options = window_options(APP_TITLE, size(px(1180.), px(760.)), cx);
    let opening = gpui_kit::open_window(options, cx, |window, cx| {
        cx.default_global::<Windows>().main = Some(window.window_handle());
        // Closing the window leaves a Mac app in the Dock, still announcing runs. Elsewhere nothing would show that it
        // runs, so there the window is the app and closing it quits.
        window.on_window_should_close(cx, |_, cx| {
            if cfg!(target_os = "macos") {
                return true;
            }
            quit(cx);
            false
        });
        cx.new(|cx| ContentView::new(window, cx))
    });
    cx.spawn(async move |_| opening.await.map(|_| ()))
}

/// Brings the main window forward, or opens it again when it was closed. The app keeps running without it, so a
/// notification click may find none.
pub fn reveal_main_window(cx: &mut App) {
    cx.activate(true);
    let main = cx.default_global::<Windows>().main;
    if main.is_some_and(|w| {
        w.update(cx, |_, window, _| window.activate_window())
            .is_ok()
    }) {
        return;
    }
    let opening = open_main_window(cx);
    cx.spawn(async move |_| {
        if let Err(e) = opening.await {
            eprintln!("vani: app: the window did not open: {e:#}");
        }
    })
    .detach();
}

/// The Resume Studio of the posting `key`: its window brought forward, or a new one.
pub fn open_studio(key: &str, cx: &mut App) {
    let key = SharedString::from(key.to_owned());
    let open = cx
        .default_global::<Windows>()
        .studios
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, w)| *w);
    if open.is_some_and(|w| {
        w.update(cx, |_, window, _| window.activate_window())
            .is_ok()
    }) {
        return;
    }
    let options = window_options("Resume Studio", size(px(1320.), px(840.)), cx);
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.default_global::<Windows>()
            .studios
            .push((key.clone(), window.window_handle()));
        vani_chrome::follow_system_appearance(window, cx);
        cx.new(|cx| ResumeStudioWindow::new(key, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(e) = opening.await {
            cx.update(|cx| {
                let app = cx.global::<AppModels>().app.clone();
                app.update(cx, |app, cx| {
                    app.set_action_error(format!("The Resume Studio did not open: {e:#}"), cx)
                });
            });
        }
    })
    .detach();
}

// MARK: - Quitting

/// Keeps the edits of the Resume Studio windows that were not fitted, for the next time their job is opened, and asks
/// once when any could not be kept: quitting would drop them. Then saves the open note drafts, for at most `JobsModel::QUIT_FLUSH_TIMEOUT`. A draft
/// that could not be saved is never dropped silently: the owner chooses to stay or to quit without it.
pub fn quit(cx: &mut App) {
    // A demo's edits are synthetic, and its `quit` must not wait on a question nobody is there to answer.
    if demo_mode::root().is_some() {
        cx.quit();
        return;
    }
    if std::mem::replace(&mut cx.default_global::<Windows>().asking_to_quit, true) {
        return;
    }
    cx.spawn(async move |cx| {
        let quits = may_quit(cx).await;
        cx.update(|cx| quit_answered(quits, cx));
    })
    .detach();
}

/// Ends the app, or tells the system that asked for it.
fn quit_answered(quits: bool, cx: &mut App) {
    let windows = cx.default_global::<Windows>();
    windows.asking_to_quit = false;
    windows.may_end |= quits;
    if std::mem::take(&mut windows.system_waits) {
        app_kit::reply_to_terminate(quits);
    } else if quits {
        cx.quit();
    }
}

/// The answer to a quit that does not go through `quit`: the Dock's menu, a logout or a restart of the Mac. What
/// `quit` asks and saves is asked and saved while the system waits.
#[cfg(any(target_os = "macos", test))]
pub fn should_terminate(cx: &mut App) -> TerminateReply {
    let unsaved = demo_mode::root().is_none()
        && !cx.default_global::<Windows>().may_end
        && (StudioWindows::keeps_any(cx)
            || StudioWindows::quit_prompt(cx).is_some()
            || cx
                .try_global::<AppModels>()
                .is_some_and(|models| models.jobs.read(cx).has_note_drafts()));
    if !unsaved {
        return TerminateReply::Now;
    }
    cx.default_global::<Windows>().system_waits = true;
    quit(cx);
    TerminateReply::Later
}

/// How long the notes and the resume edits have to be saved when the host asks: it ends the process 5 s after that
/// (`appQuitGrace`, cmd/vani/app_host.go).
const HOST_QUIT_FLUSH_TIMEOUT: Duration = Duration::from_secs(3);

/// Ends the app when the Go host asks for it. The host does not wait for an answer, so nothing is asked: the resume
/// edits are kept and the open note drafts saved, and what is lost is said on stderr.
pub fn quit_with_host(bridge: Arc<Bridge>, cx: &mut App) {
    cx.spawn(async move |cx| {
        bridge.quit_requested().await;
        let kept = cx.update(|cx| StudioWindows::keep_all(HOST_QUIT_FLUSH_TIMEOUT, cx));
        let flush = cx.update(|cx| {
            let jobs = cx.try_global::<AppModels>()?.jobs.clone();
            jobs.update(cx, |jobs, cx| {
                jobs.has_note_drafts().then(|| jobs.flush_note_drafts(HOST_QUIT_FLUSH_TIMEOUT, cx))
            })
        });
        let unsaved = match flush {
            Some(flush) => flush.await.len(),
            None => 0,
        };
        kept.await;
        let resumes = cx.update(|cx| StudioWindows::dirty_jobs(cx).len());
        if resumes > 0 {
            eprintln!("vani: app: quitting with resume edits that could not be kept, in {resumes} Resume Studio(s)");
        }
        if unsaved > 0 {
            eprintln!("vani: app: quitting with {unsaved} note(s) that could not be saved");
        }
        cx.update(|cx| quit_answered(true, cx));
    })
    .detach();
}

async fn may_quit(cx: &mut gpui_kit::AsyncApp) -> bool {
    cx.update(|cx| StudioWindows::keep_all(JobsModel::QUIT_FLUSH_TIMEOUT, cx))
        .await;
    if let Some(prompt) = cx.update(|cx| StudioWindows::quit_prompt(cx))
        && !ask(
            &prompt.title,
            &prompt.message,
            &prompt.stay,
            &prompt.quit,
            cx,
        )
        .await
    {
        return false;
    }
    let jobs = cx.update(|cx| cx.global::<AppModels>().jobs.clone());
    let flush = jobs.update(cx, |jobs, cx| {
        jobs.has_note_drafts()
            .then(|| jobs.flush_note_drafts(JobsModel::QUIT_FLUSH_TIMEOUT, cx))
    });
    let unsaved = match flush {
        Some(flush) => flush.await.len(),
        None => 0,
    };
    if unsaved == 0 {
        return true;
    }
    let title = if unsaved == 1 {
        "A note was not saved".to_owned()
    } else {
        format!("{unsaved} notes were not saved")
    };
    let message = "Vani could not save what you typed in the Jobs notes. Quitting now loses it.";
    ask(&title, message, "Stay", "Quit and Discard", cx).await
}

/// Whether the owner chose `leave`. No answer, or no window to ask in, is `stay`.
async fn ask(
    title: &str,
    message: &str,
    stay: &str,
    leave: &str,
    cx: &mut gpui_kit::AsyncApp,
) -> bool {
    let (title, message) = (title.to_owned(), message.to_owned());
    let answers = [stay.to_owned(), leave.to_owned()];
    if cx.update(|cx| cx.active_window().is_none() && cx.windows().is_empty()) {
        let opening = cx.update(open_main_window);
        if opening.await.is_err() {
            return false;
        }
    }
    let asked = cx.update(|cx| {
        let window = cx
            .active_window()
            .or_else(|| cx.windows().first().copied())?;
        window
            .update(cx, |_, window, cx| {
                window.activate_window();
                window.prompt(
                    PromptLevel::Warning,
                    &title,
                    Some(&message),
                    &[
                        gpui_kit::PromptButton::cancel(answers[0].clone()),
                        gpui_kit::PromptButton::new(answers[1].clone()),
                    ],
                    cx,
                )
            })
            .ok()
    });
    match asked {
        Some(answer) => answer.await == Ok(1),
        None => false,
    }
}

// MARK: - Menus

fn menus() -> Vec<Menu> {
    use gpui_kit::OsAction;
    use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
    let mac = cfg!(target_os = "macos");
    let edit = Menu::new("Edit").items([
        MenuItem::os_action("Undo", Undo, OsAction::Undo),
        MenuItem::os_action("Redo", Redo, OsAction::Redo),
        MenuItem::separator(),
        MenuItem::os_action("Cut", Cut, OsAction::Cut),
        MenuItem::os_action("Copy", Copy, OsAction::Copy),
        MenuItem::os_action("Paste", Paste, OsAction::Paste),
        MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
    ]);
    let help = Menu::new("Help").items([
        MenuItem::action("Support Guide", SupportGuide),
        MenuItem::action("Report a Bug…", ReportBug),
        MenuItem::action("Security Policy", SecurityPolicy),
        MenuItem::separator(),
        MenuItem::action("Save Diagnostic Bundle…", SaveDiagnosticBundle),
    ]);
    if mac {
        let app = Menu::new(APP_TITLE).items([
            MenuItem::action("Hide Vani Apply", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Vani Apply", Quit),
        ]);
        let window = Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::action("Close", CloseWindow),
        ]);
        vec![app, edit, window, help]
    } else {
        vec![
            Menu::new("File").items([MenuItem::action("Quit", Quit)]),
            edit,
            help,
        ]
    }
}

fn install_menus(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| quit(cx));
    cx.on_action(|_: &SupportGuide, cx| {
        let _ = external::open(pipeline::SUPPORT_GUIDE, cx);
    });
    cx.on_action(|_: &ReportBug, cx| {
        let _ = external::open(pipeline::REPORT_BUG, cx);
    });
    cx.on_action(|_: &SecurityPolicy, cx| {
        let _ = external::open(pipeline::SECURITY_POLICY, cx);
    });
    cx.on_action(|_: &SaveDiagnosticBundle, cx| drop(save_diagnostic_bundle(None, cx)));
    bind_key("secondary-q", Quit, None, cx);
    if cfg!(target_os = "macos") {
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        cx.on_action(|_: &Minimize, cx| on_active_window(cx, |window, _| window.minimize_window()));
        cx.on_action(|_: &Zoom, cx| on_active_window(cx, |window, _| window.zoom_window()));
        cx.on_action(|_: &CloseWindow, cx| {
            on_active_window(cx, |window, cx| {
                if StudioWindows::may_close(window, cx) {
                    window.remove_window();
                }
            })
        });
        cx.bind_keys([
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
        ]);
        cx.set_menus(menus());
    } else {
        // The window draws its own menu bar.
        GlobalState::global_mut(cx).set_app_menus(menus().into_iter().map(Menu::owned).collect());
    }
}

/// Runs once the action's own window is free again.
fn on_active_window(cx: &mut App, f: impl FnOnce(&mut Window, &mut App) + 'static) {
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window() {
            // A window that closed in between needs nothing.
            let _ = window.update(cx, |_, window, cx| f(window, cx));
        }
    });
}

/// Prompts for a save location and runs `vani support bundle --json --out <path>` in the background. The result ends
/// when the bundle is written or the owner cancelled; `on_start` runs once a file was chosen.
pub fn save_diagnostic_bundle(
    on_start: Option<Rc<dyn Fn(&mut App)>>,
    cx: &mut App,
) -> Completion<()> {
    let path = external::save_path("vani-support-bundle.json", cx);
    run_app(cx, async move |cx| {
        let Some(path) = path.await else { return };
        let app = cx.update(|cx| cx.global::<AppModels>().app.clone());
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let work = cx.update(|cx| {
            if let Some(on_start) = on_start {
                on_start(cx);
            }
            let client = app.read(cx).pipeline_client();
            let out: PathBuf = path.clone();
            blocking(cx, move || match out.to_str() {
                Some(out) => client.support_bundle(out),
                None => Err(anyhow::anyhow!("the file's path is not readable text")),
            })
        });
        let result = work.await;
        cx.update(|cx| match result {
            Ok(reply) => {
                let bytes = reply.bytes;
                let warnings = reply.warnings.unwrap_or_default();
                let notice = if warnings.is_empty() {
                    format!("Saved redacted diagnostic bundle to {name} ({bytes} bytes).")
                } else {
                    format!(
                        "Saved diagnostic bundle to {name} ({bytes} bytes). {}",
                        warnings.join(" ")
                    )
                };
                app.update(cx, |app, cx| app.set_notice(notice, cx));
                external::reveal(&[path], cx);
            }
            Err(e) => {
                let message = format!("Could not save diagnostic bundle: {e:#}");
                app.update(cx, |app, cx| app.set_action_error(message, cx));
            }
        });
    })
}

// MARK: - The main window

/// The main window: the sidebar, the store's error, the pane, and the feedback over them.
pub struct ContentView {
    app: Entity<AppModel>,
    pipeline: Entity<PipelineModel>,
    menu_bar: Option<Entity<AppMenuBar>>,
    feedback: Entity<FeedbackHost>,
    shown: Pane,
    /// Made anew when the pane changes: what outlives a visit is in the models.
    pane: AnyView,
    wizard: Option<Entity<OnboardingWizardSheet>>,
    store_details_open: bool,
    _subscriptions: Vec<Subscription>,
}

/// The sidebar's width, the smallest window's too.
const SIDEBAR_WIDTH: f32 = 180.;

impl ContentView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let AppModels {
            app,
            pipeline,
            feedback,
            ..
        } = cx.global::<AppModels>().clone();
        vani_chrome::follow_system_appearance(window, cx);
        let subscriptions = vec![
            cx.observe_in(&app, window, |this, _, window, cx| this.sync(window, cx)),
            cx.observe(&pipeline, |_, _, cx| cx.notify()),
            // The draft settings file is edited by hand too: read it again when the app comes forward.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.app.update(cx, |app, cx| {
                        app.refresh_draft_settings(cx);
                        // It can be switched outside this app too.
                        drop(app.refresh_schedule(cx));
                    });
                }
            }),
        ];
        let shown = app.read(cx).pane();
        let mut this = Self {
            menu_bar: (!cfg!(target_os = "macos")).then(|| AppMenuBar::new(cx)),
            feedback: cx.new(|cx| FeedbackHost::new(feedback, window, cx)),
            shown,
            pane: shown.view(window, cx),
            wizard: None,
            store_details_open: false,
            app,
            pipeline,
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        this
    }

    /// Follows the model's pane and its setup sheet.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (pane, wizard) = {
            let app = self.app.read(cx);
            (app.pane(), app.show_onboarding_wizard())
        };
        if pane != self.shown {
            self.shown = pane;
            self.pane = pane.view(window, cx);
        }
        match self.wizard.clone() {
            None if wizard => {
                let sheet = cx.new(|cx| OnboardingWizardSheet::new(window, cx));
                self.wizard = Some(sheet.clone());
                // The window is busy with this change; the sheet goes up after it.
                window.defer(cx, move |window, cx| open_sheet(&sheet, window, cx));
            }
            Some(sheet) if !wizard => {
                self.wizard = None;
                window.defer(cx, move |window, cx| {
                    if is_sheet_open(sheet.entity_id(), cx) {
                        close_sheet(sheet.entity_id(), window, cx);
                    }
                });
            }
            _ => {}
        }
        cx.notify();
    }

    /// The sidebar mark for the Pipeline row: nothing while healthy or unread.
    fn pipeline_badge(&self, cx: &App) -> Option<(IconName, SemanticTone, &'static str)> {
        match self.pipeline.read(cx).health()? {
            PipelineHealth::Problem => Some((
                IconName::CircleX,
                SemanticTone::Problem,
                "The pipeline needs attention",
            )),
            PipelineHealth::Warning => Some((
                IconName::TriangleAlert,
                SemanticTone::Warning,
                "The pipeline needs a look",
            )),
            PipelineHealth::Healthy => None,
        }
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let badge = self.pipeline_badge(cx);
        let items = Pane::ALL_CASES.map(|pane| {
            let title = pane.title();
            let id = format!("app.sidebar.{}", title.to_lowercase());
            let badge = badge.filter(|_| pane == Pane::Pipeline);
            SidebarMenuItem::new(title)
                .id(SharedString::from(id.clone()))
                .accessibility_id(id)
                .icon(Icon::new(pane.symbol()))
                .active(self.shown == pane)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.app.update(cx, |app, cx| app.set_pane(pane, cx));
                }))
                .when_some(badge, |item, (symbol, tone, help)| {
                    item.suffix(move |_, cx| {
                        div()
                            .id("app.sidebar.pipelineBadge")
                            .role(Role::Image)
                            .aria_label(help)
                            .tooltip(move |window, cx| Tooltip::new(help).build(window, cx))
                            .child(Icon::new(symbol).small().text_color(tone.foreground(cx)))
                    })
                })
        });
        Sidebar::new("app.sidebar")
            .collapsible(SidebarCollapsible::None)
            .w(px(SIDEBAR_WIDTH))
            .child(SidebarMenu::new().children(items))
    }

    fn store_error_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let app = self.app.read(cx);
        let failure = app.store_failure()?.clone();
        let has_store = app.store().is_some();
        let details = failure.technical_detail.filter(|d| !d.is_empty());
        let this = cx.entity();
        let words = v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                Label::new(failure.message)
                    .id("store.error")
                    .selectable(true),
            )
            .child(
                Label::new("Editing is paused so nothing overwrites your answers.")
                    .id("store.editingPaused")
                    .text_secondary(cx),
            )
            .children(details.map(|detail| {
                Disclosure::new(
                    "store.errorDetails",
                    "Details",
                    self.store_details_open,
                    move |_, _, cx| {
                        this.update(cx, |this, cx| {
                            this.store_details_open = !this.store_details_open;
                            cx.notify();
                        });
                    },
                )
                .child(
                    Label::new(detail)
                        .id("store.errorDetails.text")
                        .font_caption()
                        .monospaced(cx)
                        .text_secondary(cx)
                        .selectable(true),
                )
            }));
        let buttons = has_store.then(|| {
            h_flex()
                .flex_shrink_0()
                .gap_2()
                .child(Button::new("store.retry").small().label("Retry").on_click(cx.listener(|this, _, _, cx| {
                    drop(this.app.update(cx, AppModel::reload));
                })))
                .child(
                    Button::new("store.moveAside").small().label("Move Aside and Start Empty").on_click(cx.listener(
                        |this, _, _, cx| {
                            let app = this.app.clone();
                            let action: Action =
                                Rc::new(move |cx| app.update(cx, AppModel::quarantine_corrupt_bank));
                            let feedback = cx.global::<AppModels>().feedback.clone();
                            feedback.update(cx, |f, cx| {
                                f.confirm(
                                    "Move aside the answer bank and start empty?",
                                    "The unreadable bank file will be renamed in the store folder and Vani Apply will open an empty answer bank.",
                                    "Move Aside and Start Empty",
                                    action,
                                    cx,
                                )
                            });
                        },
                    )),
                )
        });
        Some(
            h_flex()
                .id("store.errorBanner")
                .test_support()
                .w_full()
                .flex_shrink_0()
                .flex_wrap()
                .items_start()
                .gap_2()
                .p(px(10.))
                .bg(SemanticTone::Warning.surface_fill(cx))
                .border_b_1()
                .border_color(SemanticTone::Warning.border(cx))
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .mt(px(2.))
                        .text_color(SemanticTone::Warning.foreground(cx)),
                )
                .child(words)
                .children(buttons),
        )
    }

    /// The menu bar where the system has none for an app, and the window's title and buttons where it draws none.
    fn top(&self, window: &Window, cx: &App) -> Option<gpui_kit::AnyElement> {
        let menu_bar = self.menu_bar.clone()?;
        if matches!(window.window_decorations(), Decorations::Client { .. }) {
            return Some(TitleBar::new().child(menu_bar).into_any_element());
        }
        Some(
            v_flex()
                .flex_shrink_0()
                .w_full()
                .child(h_flex().h(px(32.)).px_1().child(menu_bar))
                .child(divider(cx))
                .into_any_element(),
        )
    }
}

impl Render for ContentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane_id = SharedString::from(format!("{}.content", self.shown.title().to_lowercase()));
        v_flex()
            .size_full()
            .font_body()
            .relative()
            .children(self.top(window, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_stretch()
                    .child(self.sidebar(cx))
                    .child(
                        // Every pane fills the column from the top, so the layout does not jump when panes change.
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .children(self.store_error_banner(cx))
                            .child(
                                div()
                                    .id(pane_id)
                                    .test_support()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .child(self.pane.clone()),
                            ),
                    ),
            )
            .child(self.feedback.clone())
    }
}

#[cfg(test)]
mod tests;
