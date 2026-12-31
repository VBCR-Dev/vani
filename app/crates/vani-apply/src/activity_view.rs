//! The activity log: what the browsers and this app did, newest first, with its export and its clearing.

use std::path::Path;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Subscription, UniformListScrollHandle, Window, div, px,
    uniform_list,
};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use vani_kit::bank_store::{ActivityEntry, ActivityEntryEvent, Source, atomic_write};
use vani_kit::home_overview::one_line;
use vani_kit::pipeline::local_date_time;

use crate::AppModels;
use crate::accessibility_controls::heading;
use crate::app_model::AppModel;
use crate::external;
use crate::feedback_coordinator::FeedbackCoordinator;
use crate::model_work::{Action, SavePanel, blocking, run};
use crate::vani_chrome::{TextStyles as _, divider};

const EXPORT_NAME: &str = "vani-activity.jsonl";

/// A page's host, or a browser's count, is not the app's own text: no longer than this on its line.
const MAX_LINE: usize = 200;

pub struct ActivityView {
    app: Entity<AppModel>,
    feedback: Entity<FeedbackCoordinator>,
    scroll: UniformListScrollHandle,
    save_panel: SavePanel,
    _subscription: Subscription,
}

impl ActivityView {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let AppModels { app, feedback, .. } = cx.global::<AppModels>().clone();
        let subscription = cx.observe(&app, |_, _, cx| cx.notify());
        let scroll = UniformListScrollHandle::new();
        Self {
            app,
            feedback,
            scroll,
            save_panel: external::save_panel(),
            _subscription: subscription,
        }
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let save_panel = Rc::clone(&self.save_panel);
        let data = app.update(cx, |app, cx| app.export_activity_data(cx));
        drop(run(cx, async move |_, cx| {
            let Some(data) = data.await else { return };
            let Some(path) = cx.update(|cx| save_panel(EXPORT_NAME, cx)).await else {
                return;
            };
            let name = file_name(&path);
            let written = cx
                .update(|cx| blocking(cx, move || atomic_write(&data, &path, "the activity log")))
                .await;
            app.update(cx, |app, cx| match written {
                Ok(()) => app.set_notice(format!("Exported activity log to {name}."), cx),
                Err(e) => app.set_action_error(format!("Could not save activity log: {e}"), cx),
            });
        }));
    }

    fn ask_to_clear(&mut self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let action: Action = Rc::new(move |cx| app.update(cx, AppModel::clear_activity));
        let place = if cfg!(target_os = "macos") {
            "App Group folder"
        } else {
            "store folder"
        };
        let message = format!(
            "This permanently deletes activity.jsonl and any rotated activity log in Vani Apply's {place}."
        );
        self.feedback.update(cx, |f, cx| {
            f.confirm("Clear activity log?", message, "Clear Activity", action, cx)
        });
    }

    fn list(&self, count: usize) -> impl IntoElement + use<> {
        let app = self.app.clone();
        let rows = uniform_list("activity.rows", count, move |range, _, cx| {
            let app = app.read(cx);
            range
                .filter_map(|i| Some(row(i, app.activity().get(i)?, cx)))
                .collect::<Vec<_>>()
        });
        div()
            .size_full()
            .child(rows.track_scroll(&self.scroll).size_full().px(px(12.)))
            .vertical_scrollbar(&self.scroll)
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

impl Render for ActivityView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let app = self.app.read(cx);
        let count = app.activity().len();
        let is_unreadable = app.store_error().is_some();
        let is_off = count == 0 || is_unreadable;
        let toolbar = h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_2()
            .px(px(20.))
            .py_3()
            .child(
                heading("activity.title", "Activity", 1)
                    .flex_1()
                    .min_w_0()
                    .font_title3()
                    .font_semibold(),
            )
            .child(
                Button::new("activity.export")
                    .outline()
                    .small()
                    .icon(IconName::Upload)
                    .label("Export Activity…")
                    .disabled(is_off)
                    .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
            )
            .child(
                Button::new("activity.clear")
                    .outline()
                    .danger()
                    .small()
                    .icon(IconName::Trash)
                    .label("Clear Activity…")
                    .disabled(is_off)
                    .on_click(cx.listener(|this, _, _, cx| this.ask_to_clear(cx))),
            );
        v_flex()
            .id("activity")
            .size_full()
            .child(toolbar)
            .child(divider(cx))
            .child(
                div()
                    .id("activity.list")
                    .test_support()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .map(|this| match count {
                        0 => this.child(empty(is_unreadable, cx)),
                        _ => this.child(self.list(count)),
                    }),
            )
    }
}

fn empty(is_unreadable: bool, cx: &App) -> AnyElement {
    let (icon, title, text) = if is_unreadable {
        (
            IconName::TriangleAlert,
            "Activity unavailable",
            "The activity log is unavailable: the answer bank could not be read.",
        )
    } else {
        let text = if AppModel::SAFARI_IS_OFFERED {
            "Saves, fills and edits from Chrome, Safari and this app appear here. Answer text is never logged."
        } else {
            "Saves, fills and edits from Chrome and this app appear here. Answer text is never logged."
        };
        (IconName::Clock, "No activity yet", text)
    };
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_8()
        .child(
            Icon::new(icon)
                .with_size(px(36.))
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            heading("activity.empty", title, 2)
                .font_title3()
                .font_semibold(),
        )
        .child(
            Label::new(text)
                .id("activity.empty.text")
                .max_w(px(420.))
                .text_center()
                .font_callout()
                .text_secondary(cx),
        )
        .into_any_element()
}

fn row(i: usize, entry: &ActivityEntry, cx: &App) -> AnyElement {
    v_flex()
        .id(SharedString::from(format!("activity.{i}")))
        .test_support()
        .w_full()
        .px(px(8.))
        .child(
            h_flex()
                .w_full()
                .gap(px(10.))
                .py(px(7.))
                .child(
                    Icon::new(icon(entry.source))
                        .with_size(px(16.))
                        .flex_shrink_0()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            Label::new(title(entry))
                                .id("title")
                                .font_body()
                                .line_clamp(1),
                        )
                        .child(
                            Label::new(detail(entry))
                                .id("detail")
                                .font_caption()
                                .text_secondary(cx)
                                .line_clamp(1),
                        ),
                )
                .child(
                    Label::new(when(&entry.at))
                        .id("when")
                        .flex_shrink_0()
                        .font_caption()
                        .text_secondary(cx),
                ),
        )
        .child(divider(cx))
        .into_any_element()
}

fn icon(source: Source) -> IconName {
    match source {
        Source::Chrome => IconName::Globe,
        Source::Safari => IconName::Compass,
        Source::App => IconName::AppWindow,
    }
}

fn title(e: &ActivityEntry) -> String {
    let verb = match e.event {
        ActivityEntryEvent::Capture => "Saved answers",
        ActivityEntryEvent::Fill => "Filled a form",
        ActivityEntryEvent::Edit => "Edited answers",
        ActivityEntryEvent::Delete => "Deleted answers",
        ActivityEntryEvent::Import => "Imported a bank",
        ActivityEntryEvent::Export => "Exported the bank",
        ActivityEntryEvent::Settings => "Changed settings",
        ActivityEntryEvent::Draft => "Drafted an answer",
        ActivityEntryEvent::Resume => "Chose a resume for a job",
        ActivityEntryEvent::Cover => "Chose a cover letter for a job",
    };
    match e
        .host
        .as_deref()
        .map(|host| one_line(host, MAX_LINE))
        .filter(|host| !host.is_empty())
    {
        Some(host) => format!("{verb} on {host}"),
        None => verb.to_owned(),
    }
}

fn detail(e: &ActivityEntry) -> String {
    let source = match e.source {
        Source::Chrome => "Chrome",
        Source::Safari => "Safari",
        Source::App => "App",
    };
    let counts = e
        .counts
        .iter()
        .flatten()
        .map(|(name, n)| format!("{name} {n}"));
    let parts: Vec<String> = std::iter::once(source.to_owned()).chain(counts).collect();
    one_line(&parts.join(" · "), MAX_LINE)
}

/// The local date and time, or the log's own text when it is not a time.
fn when(at: &str) -> String {
    OffsetDateTime::parse(at, &Rfc3339).map_or_else(|_| one_line(at, 40), local_date_time)
}

#[cfg(test)]
mod tests;
