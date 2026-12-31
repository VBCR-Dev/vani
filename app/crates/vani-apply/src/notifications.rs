//! Making the app's models, and the notices of finished runs. The pipeline poll starts with the app and not with a
//! view, so a run is announced while the window is closed too.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::{App, AppContext as _, SystemNotification};
use vani_kit::bank_store::BankStore;
use vani_kit::demo_mode;
use vani_kit::distribution_channel::DistributionChannel;
use vani_kit::notifier_lock::NotifierLock;
use vani_kit::run_notice::{
    DefaultsAnnouncedRuns, NoticePoster, RunAnnouncer, RunNotice, handoff_grace,
};

use crate::AppModels;
use crate::app_model::{AppModel, AppModelOptions};
use crate::audit_model::AuditModel;
use crate::doctor_model::DoctorModel;
use crate::exclusions_model::ExclusionsModel;
use crate::external;
use crate::feedback_coordinator::FeedbackCoordinator;
use crate::jobs_model::{JobsModel, JobsModelOptions};
use crate::model_work::Inbox;
use crate::pipeline_model::{PipelineModel, PipelineModelOptions};
use crate::vani_apply_app::{Pane, reveal_main_window};

impl AppModels {
    /// The models of the app over `store` (else the shared one), each with its `vani` client from the app model, and
    /// set as the global.
    pub fn install(
        store: Option<Arc<BankStore>>,
        app: AppModelOptions,
        announcer: Option<RunAnnouncer>,
        cx: &mut App,
    ) -> Self {
        let feedback = app
            .feedback
            .clone()
            .unwrap_or_else(|| cx.new(|_| FeedbackCoordinator::new()));
        let options = AppModelOptions {
            feedback: Some(feedback.clone()),
            ..app
        };
        let app = cx.new(|cx| match store {
            Some(store) => AppModel::with_store(Some(store), options, cx),
            None => AppModel::new(options, cx),
        });
        let preferences = app.read(cx).preferences().clone();
        // The models ask for a client on every call, so a change in Settings counts from the next one.
        macro_rules! client {
            ($make:ident) => {{
                let app = app.clone();
                Rc::new(move |cx: &App| app.read(cx).$make())
            }};
        }
        let bank_store = {
            let app = app.clone();
            Rc::new(move |cx: &App| app.read(cx).store().cloned())
        };
        let options = JobsModelOptions {
            retriage: Some(client!(retriage_client)),
            resume: Some(client!(resume_studio_client)),
            cover: Some(client!(cover_client)),
            bank_store,
            save_panel: external::save_panel(),
        };
        let jobs = cx.new(|cx| {
            let mut jobs = JobsModel::new(client!(jobs_client), options, cx);
            jobs.set_feedback(Some(feedback.clone()), cx);
            jobs
        });
        let exclusions = cx.new(|cx| {
            let client = {
                let app = app.clone();
                Rc::new(move |cx: &App| {
                    let app = app.read(cx);
                    app.draft_settings().exclusions_client(app.vani_binary())
                })
            };
            // A saved exclusion re-lists Jobs, which hides the roles it matches.
            let jobs = jobs.clone();
            let on_saved = Rc::new(move |cx: &mut App| jobs.update(cx, |jobs, cx| jobs.reload(cx)));
            ExclusionsModel::new(client, on_saved, Some(feedback.clone()), cx)
        });
        let audit = cx.new(|_| {
            let mut audit = AuditModel::new(client!(audit_client), preferences.clone());
            audit.feedback = Some(feedback.clone());
            audit
        });
        let launcher = {
            let app = app.clone();
            Rc::new(move |cx: &App| Some(app.read(cx).manual_run_launcher()))
        };
        let options = PipelineModelOptions {
            launcher,
            announcer,
            feedback: Some(feedback.clone()),
        };
        let pipeline =
            cx.new(|_| PipelineModel::new(client!(pipeline_client), preferences, options));
        let doctor = cx.new(|_| DoctorModel::new(Some(client!(doctor_client))));
        let models = Self {
            app,
            jobs,
            audit,
            pipeline,
            doctor,
            exclusions,
            feedback,
        };
        cx.set_global(models.clone());
        models
    }
}

/// Not in a demo, which asks and posts nothing, and on a Mac not without a bundle, which has no notification center.
/// The app then leaves the notifier lock, and with it the run notices, to the daemon.
fn uses_notifications() -> bool {
    let has_center = !cfg!(target_os = "macos") || {
        let this = std::env::current_exe().ok();
        DistributionChannel::info_value("CFBundleIdentifier", this.as_deref()).is_some()
    };
    has_center && demo_mode::root().is_none()
}

/// What announces finished runs, or nothing where that is the daemon's. A click opens the Jobs pane, where the
/// digest's roles are.
pub(crate) fn announcer(cx: &mut App) -> Option<RunAnnouncer> {
    if !uses_notifications() {
        return None;
    }
    let folder = vani_kit::app_group::store_directory().ok()?;
    cx.on_system_notification_response(|_, cx| show_jobs(cx));
    // Now and not with the first notice, which macOS drops while the owner has not answered.
    vani_kit::run_notice::request_permission();
    let poster = SystemNotificationPoster::new(cx);
    // A launch by the daemon to announce a run also announces the run that just finished.
    let arguments: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let preferences = vani_kit::preferences::Preferences::in_store(&folder);
    Some(RunAnnouncer::new(
        Arc::new(DefaultsAnnouncedRuns::in_preferences(preferences)),
        Arc::new(poster),
        Arc::new(Mutex::new(NotifierLock::new())),
        handoff_grace(&arguments),
    ))
}

pub fn show_jobs(cx: &mut App) {
    let app = cx.global::<AppModels>().app.clone();
    app.update(cx, |app, cx| app.set_pane(Pane::Jobs, cx));
    reveal_main_window(cx);
}

/// Posts through the system. The announcer posts from the thread that read the status, and the system's
/// notifications are the main thread's.
struct SystemNotificationPoster(Inbox<RunNotice>);

impl SystemNotificationPoster {
    fn new(cx: &App) -> Self {
        let notices: Inbox<RunNotice> = Inbox::default();
        let from = notices.clone();
        cx.spawn(async move |cx| {
            loop {
                let notice = from.next().await;
                cx.update(|cx| {
                    cx.show_system_notification(SystemNotification {
                        tag: notice.key.into(),
                        title: notice.title.into(),
                        body: body_text(&notice.body).into(),
                        actions: Vec::new(),
                    });
                });
            }
        })
        .detach();
        Self(notices)
    }
}

/// The desktop notification service of Linux may read a body as markup, so what would be markup is escaped: a notice is
/// plain text everywhere.
fn body_text(body: &str) -> String {
    if cfg!(any(target_os = "macos", windows)) {
        return body.to_owned();
    }
    body.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl NoticePoster for SystemNotificationPoster {
    fn post(&self, notice: &RunNotice) {
        self.0.put(notice.clone());
    }
}

#[cfg(test)]
mod tests;
