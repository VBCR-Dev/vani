//! Vani Apply: the desktop app.
//!
//! One module for each file of `macos/Sources/VaniApply`, plus the parts a Swift file is split into. `vani_apply_app`
//! opens the windows; app/PORTING.md, "The window", says how a pane is built.

// Callbacks are written out where they are kept: most have one user, and an alias would hide their arguments.
#![allow(clippy::type_complexity)]

pub mod accessibility_controls;
pub mod activity_view;
pub mod answers_view;
pub mod app_model;
pub mod apply_kit_view;
pub mod audit_model;
pub mod audit_view;
pub mod browsers_view;
pub mod cover_letter_model;
pub mod demo_capture;
pub mod demo_dispatcher;
pub mod demo_external;
pub mod demo_overlay;
pub mod demo_recorder;
pub mod demo_recorder_capture;
pub mod demo_recorder_layers;
pub mod demo_recorder_screen_capture;
pub mod demo_recorder_writer;
pub mod demo_registry;
pub mod demo_seam;
pub mod demo_stage;
pub mod demo_wiring;
pub mod doctor_model;
pub mod doctor_views;
pub mod draft_sheet;
pub mod duplicates_sheet;
pub mod exclusions_model;
pub mod external;
pub mod feedback_coordinator;
pub mod home_view;
pub mod insights_view;
pub mod job_detail;
pub mod job_stage_views;
#[cfg(test)]
mod jobs_fixture;
pub mod jobs_model;
pub mod jobs_pieces;
pub mod jobs_view;
pub mod model_catalog_sheet;
pub mod model_id_field;
pub mod model_settings_view;
pub mod model_work;
pub mod notifications;
pub mod onboarding_wizard_sheet;
pub mod pipeline_board_view;
pub mod pipeline_model;
pub mod pipeline_view;
pub mod provider_editor_sheet;
pub mod responsive_layout;
pub mod resume_page;
pub mod resume_phase_view;
pub mod resume_studio_editor;
pub mod resume_studio_model;
pub mod resume_studio_panels;
pub mod resume_studio_views;
pub mod resume_studio_web;
pub mod resume_views;
pub mod retriage_batch_model;
pub mod retriage_batch_views;
pub mod retriage_model;
pub mod retriage_views;
pub mod settings_view;
pub mod skills_to_build_view;
pub mod source_attribution_view;
pub mod studio_windows;
#[cfg(test)]
mod test_app;
pub mod vani_apply_app;
pub mod vani_chrome;
pub mod window_key_monitor;

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use gpui_kit::component::label::Label;
use gpui_kit::{App, Entity, Global, IntoElement, ParentElement as _, Styled as _, application, assets, div, init};
#[cfg(target_os = "macos")]
use vani_kit::app_kit;
use vani_kit::bridge;
use vani_kit::demo_mode::{self, DemoMode};
use vani_kit::preferences::Preferences;

use crate::app_model::AppModel;
use crate::audit_model::AuditModel;
use crate::doctor_model::DoctorModel;
use crate::exclusions_model::ExclusionsModel;
use crate::feedback_coordinator::FeedbackCoordinator;
use crate::jobs_model::JobsModel;
use crate::pipeline_model::PipelineModel;
use crate::vani_chrome::TextStyles as _;

/// The app-wide models, reached with `cx.global::<AppModels>()`. `vani_apply_app::start` makes them.
#[derive(Clone)]
pub struct AppModels {
    pub app: Entity<AppModel>,
    pub jobs: Entity<JobsModel>,
    pub audit: Entity<AuditModel>,
    pub pipeline: Entity<PipelineModel>,
    pub doctor: Entity<DoctorModel>,
    pub exclusions: Entity<ExclusionsModel>,
    pub feedback: Entity<FeedbackCoordinator>,
}

impl Global for AppModels {}

/// What a view shows until it is ported.
pub(crate) fn not_ported(name: &str, cx: &App) -> impl IntoElement + use<> {
    let id = gpui_kit::SharedString::from(format!("notPorted.{name}"));
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p_4()
        .child(Label::new(format!("Not ported yet: {name}")).id(id).text_secondary(cx))
}

/// Runs the app on this thread, which must be the process's main one, and gives the process's exit code.
///
/// Both hosts call it: `main` in this crate, and `vani app` through `app/engine`. Under the second the app must
/// quit when `bridge::installed()` asks (`quit_requested`): that is how SIGTERM reaches the window. On macOS
/// quitting ends the process inside AppKit and this never returns, so nothing may depend on code after it.
pub fn run() -> i32 {
    // A demo build without a usable demo root ends here, before any store is opened.
    DemoMode::exit_if_refused();
    if let Some(demo) = demo_mode::root() {
        DemoMode::start_fresh(Some(demo), Preferences::in_store(&demo.store()).file());
    }
    // GPUI would go on without a display, as a process with no window and no end.
    #[cfg(target_os = "linux")]
    if ["WAYLAND_DISPLAY", "DISPLAY"].iter().all(|v| std::env::var_os(v).is_none_or(|v| v.is_empty())) {
        eprintln!("vani: app: no display: neither WAYLAND_DISPLAY nor DISPLAY is set");
        return 1;
    }
    let code = Arc::new(AtomicI32::new(0));
    let failed = Arc::clone(&code);
    let app = application().with_assets(assets::AllAssets);
    // The Dock icon reopens a closed window.
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            vani_apply_app::reveal_main_window(cx);
        }
    });
    #[cfg(target_os = "macos")]
    if !app_kit::prepare() {
        eprintln!("vani: app: a quit from the Dock or a logout will not ask about unsaved work");
    }
    app.run(move |cx| {
        init(cx);
        #[cfg(target_os = "macos")]
        {
            let app = cx.to_async();
            app_kit::answer_terminate(move || app.update(vani_apply_app::should_terminate));
        }
        if let Some(bridge) = bridge::installed() {
            vani_apply_app::quit_with_host(bridge, cx);
        }
        let opening = vani_apply_app::start(cx);
        cx.spawn(async move |cx| {
            if let Err(e) = opening.await {
                eprintln!("vani: app: the window did not open: {e:#}");
                failed.store(1, Ordering::SeqCst);
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    code.load(Ordering::SeqCst)
}
