//! The main window's alerts, confirmations and undo notices, and the errors shown inside a sheet.

use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, ClickEvent, Context, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement,
    Keystroke, ParentElement, Render, RenderOnce, Role, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, div, px,
};
use vani_kit::user_facing_error::UserFacingError;

use crate::AppModels;
use crate::accessibility_controls::{
    AccessibilityAnnouncer, AccessibleCopyButton, AccessibleIconButton, Announcements, Disclosure,
    heading,
};
use crate::model_work::{Action, Completion, run};
use crate::vani_chrome::{Chrome, SemanticTone, TextStyles};
use crate::window_key_monitor::{WindowKeyDownMonitor, WindowKeyFocus};

/// The title of an alert that gives none.
pub const APP_TITLE: &str = "Vani Apply";

type Dismissed = Rc<dyn Fn(&mut App)>;

/// The app's one coordinator, or nothing in a test that has none.
pub fn shared(cx: &App) -> Option<Entity<FeedbackCoordinator>> {
    cx.try_global::<AppModels>().map(|m| m.feedback.clone())
}

/// An alert or a notice in the window's one queue.
#[derive(Clone)]
pub struct FeedbackAlertItem {
    id: u64,
    pub title: String,
    pub error: Option<UserFacingError>,
    pub message: String,
    pub retry_label: String,
    pub on_retry: Option<Action>,
    pub on_dismiss: Option<Dismissed>,
}

impl FeedbackAlertItem {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            id: 0,
            title: APP_TITLE.into(),
            error: None,
            message: message.into(),
            retry_label: "Retry".into(),
            on_retry: None,
            on_dismiss: None,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Whether `other` would show the user the same alert.
    pub fn is_same_alert(&self, other: &Self) -> bool {
        self.title == other.title && self.message == other.message
    }

    pub fn alert_message(&self) -> String {
        match self.error.as_ref().and_then(|e| e.recovery_hint.as_deref()) {
            Some(hint) if !hint.is_empty() => format!("{}\n\n{hint}", self.message),
            _ => self.message.clone(),
        }
    }
}

/// Something that cannot be taken back, waiting for the owner to confirm it.
#[derive(Clone)]
pub struct DestructiveActionRequest {
    id: u64,
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub action: Action,
}

/// Something done that can be undone, offered at the bottom of the main window.
#[derive(Clone)]
pub struct UndoToastItem {
    id: u64,
    pub message: String,
    pub undo_label: String,
    pub undo: Action,
}

struct ErrorScope {
    id: u64,
    /// Whether it took the message: a sheet that is gone does not.
    sink: Rc<dyn Fn(&str, &mut App) -> bool>,
}

/// Alerts, confirmations, undo notices and the routing of an error into the sheet that is up.
pub struct FeedbackCoordinator {
    pending_confirmation: Option<DestructiveActionRequest>,
    current_toast: Option<UndoToastItem>,
    pending_toasts: VecDeque<UndoToastItem>,
    current_alert: Option<FeedbackAlertItem>,
    pending_alerts: VecDeque<FeedbackAlertItem>,
    is_toast_kept_open: bool,

    undo_timeout: Duration,
    announcer: AccessibilityAnnouncer,
    /// A screen reader is connected: reading takes longer than any timer, so notices then wait.
    is_assistive_technology_on: bool,
    is_toast_hovered: bool,
    is_toast_focused: bool,
    toast_remaining: Option<Duration>,
    toast_timer: Option<(std::time::Instant, Task<()>)>,
    last_executed_confirmation: Option<u64>,
    last_retried_alert: Option<u64>,
    last_status_announcement: Option<String>,
    error_scopes: Vec<ErrorScope>,
    next_id: u64,
}

impl Default for FeedbackCoordinator {
    fn default() -> Self {
        Self::with(Self::DEFAULT_UNDO_TIMEOUT, AccessibilityAnnouncer::live())
    }
}

impl FeedbackCoordinator {
    pub const DEFAULT_UNDO_TIMEOUT: Duration = Duration::from_secs(8);

    /// The most alerts that wait behind the one on screen. A burst past it drops the oldest waiting alerts (never
    /// the one on screen), running their `on_dismiss` so their owners clear their state: the newest failure is the
    /// one that describes the app as it is now.
    pub const MAX_PENDING_ALERTS: usize = 8;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(undo_timeout: Duration, announcer: AccessibilityAnnouncer) -> Self {
        Self {
            pending_confirmation: None,
            current_toast: None,
            pending_toasts: VecDeque::new(),
            current_alert: None,
            pending_alerts: VecDeque::new(),
            is_toast_kept_open: false,
            undo_timeout,
            announcer,
            is_assistive_technology_on: false,
            is_toast_hovered: false,
            is_toast_focused: false,
            toast_remaining: None,
            toast_timer: None,
            last_executed_confirmation: None,
            last_retried_alert: None,
            last_status_announcement: None,
            error_scopes: Vec::new(),
            next_id: 1,
        }
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn pending_confirmation(&self) -> Option<&DestructiveActionRequest> {
        self.pending_confirmation.as_ref()
    }

    pub fn current_toast(&self) -> Option<&UndoToastItem> {
        self.current_toast.as_ref()
    }

    pub fn pending_toasts(&self) -> &VecDeque<UndoToastItem> {
        &self.pending_toasts
    }

    pub fn current_alert(&self) -> Option<&FeedbackAlertItem> {
        self.current_alert.as_ref()
    }

    pub fn pending_alerts(&self) -> &VecDeque<FeedbackAlertItem> {
        &self.pending_alerts
    }

    pub fn is_toast_kept_open(&self) -> bool {
        self.is_toast_kept_open
    }

    // MARK: Destructive confirmations

    /// Asks before something that cannot be taken back. `action` runs once, and only if the owner confirms.
    pub fn confirm(
        &mut self,
        title: impl Into<String>,
        message: impl Into<String>,
        confirm_label: impl Into<String>,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        let id = self.id();
        self.pending_confirmation = Some(DestructiveActionRequest {
            id,
            title: title.into(),
            message: message.into(),
            confirm_label: confirm_label.into(),
            action,
        });
        cx.notify();
    }

    /// Takes the request and starts its action, once. The answer to a dialog that is already closed still counts.
    pub fn perform_confirmed(
        &mut self,
        request: &DestructiveActionRequest,
        cx: &mut Context<Self>,
    ) -> Option<Completion<()>> {
        if self.last_executed_confirmation == Some(request.id) {
            return None;
        }
        self.last_executed_confirmation = Some(request.id);
        if self
            .pending_confirmation
            .as_ref()
            .is_some_and(|p| p.id == request.id)
        {
            self.pending_confirmation = None;
            cx.notify();
        }
        Some(start(&request.action, cx))
    }

    /// Confirms what is asked now.
    pub fn confirm_pending(&mut self, cx: &mut Context<Self>) -> Option<Completion<()>> {
        let request = self.pending_confirmation.clone()?;
        self.perform_confirmed(&request, cx)
    }

    /// Closes the question without running its action.
    pub fn cancel_pending(&mut self, cx: &mut Context<Self>) {
        if self.pending_confirmation.take().is_some() {
            cx.notify();
        }
    }

    // MARK: Undo toast queue

    pub fn show_undo(&mut self, message: impl Into<String>, undo: Action, cx: &mut Context<Self>) {
        self.show_undo_labelled(message, "Undo", undo, cx);
    }

    pub fn show_undo_labelled(
        &mut self,
        message: impl Into<String>,
        undo_label: impl Into<String>,
        undo: Action,
        cx: &mut Context<Self>,
    ) {
        let item = UndoToastItem {
            id: self.id(),
            message: message.into(),
            undo_label: undo_label.into(),
            undo,
        };
        if self.current_toast.is_none() {
            self.present_toast(item, cx);
        } else {
            self.pending_toasts.push_back(item);
        }
    }

    /// Whether the current toast is not on its way out.
    pub fn is_toast_timer_paused(&self) -> bool {
        self.is_toast_hovered
            || self.is_toast_focused
            || self.is_toast_kept_open
            || self.is_assistive_technology_on
    }

    /// What is read when a toast appears.
    pub fn toast_announcement(item: &UndoToastItem) -> String {
        let shortcut = undo_shortcut_spoken();
        let message = item.message.trim();
        if message.is_empty() {
            return format!("{} available ({shortcut}).", item.undo_label);
        }
        format!(
            "{message}{}{} available ({shortcut}).",
            sentence_gap(message),
            item.undo_label
        )
    }

    /// Dismisses the toast and starts its undo; the next toast shows once the undo is done.
    pub fn perform_undo(&mut self, cx: &mut Context<Self>) -> Option<Completion<()>> {
        let item = self.current_toast.clone()?;
        self.clear_current_toast(cx);
        let undone = start(&item.undo, cx);
        Some(run(cx, async move |this, cx| {
            undone.await;
            let _ = this.update(cx, |this, cx| this.advance_toast_queue(cx));
        }))
    }

    pub fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        self.clear_current_toast(cx);
        self.advance_toast_queue(cx);
    }

    /// The pointer is over the banner: its time stands still, and goes on when the pointer leaves.
    pub fn set_toast_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.is_toast_hovered != hovered {
            self.is_toast_hovered = hovered;
            self.update_toast_timer(cx);
        }
    }

    /// The same for a control in the banner that has the focus.
    pub fn set_toast_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.is_toast_focused != focused {
            self.is_toast_focused = focused;
            self.update_toast_timer(cx);
        }
    }

    /// A screen reader connected or left: a toast shown under it has no timer, and one is started when it goes.
    pub fn set_assistive_technology_on(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.is_assistive_technology_on != on {
            self.is_assistive_technology_on = on;
            self.update_toast_timer(cx);
        }
    }

    /// The current toast stays until Undo or Dismiss.
    pub fn keep_current_toast_open(&mut self, cx: &mut Context<Self>) {
        if self.current_toast.is_some() {
            self.is_toast_kept_open = true;
            self.update_toast_timer(cx);
            cx.notify();
        }
    }

    /// Hover and focus are left as the banner last reported them: the banner stays when the next toast replaces
    /// this one, so no new event arrives while the pointer or the focus stays on it. It reports both as over when
    /// it goes.
    fn clear_current_toast(&mut self, cx: &mut Context<Self>) {
        self.toast_timer = None;
        self.current_toast = None;
        self.is_toast_kept_open = false;
        self.toast_remaining = None;
        cx.notify();
    }

    fn present_toast(&mut self, item: UndoToastItem, cx: &mut Context<Self>) {
        let announcement = Self::toast_announcement(&item);
        self.current_toast = Some(item);
        self.is_toast_kept_open = false;
        self.toast_remaining = Some(self.undo_timeout);
        self.toast_timer = None;
        self.announcer.clone().announce(&announcement, cx);
        self.update_toast_timer(cx);
        cx.notify();
    }

    fn advance_toast_queue(&mut self, cx: &mut Context<Self>) {
        if self.current_toast.is_none()
            && let Some(next) = self.pending_toasts.pop_front()
        {
            self.present_toast(next, cx);
        }
    }

    fn update_toast_timer(&mut self, cx: &mut Context<Self>) {
        let Some(toast) = &self.current_toast else {
            self.toast_timer = None;
            self.toast_remaining = None;
            return;
        };
        let id = toast.id;
        let now = cx.background_executor().now();
        if self.is_toast_timer_paused() {
            if let Some((started, _)) = self.toast_timer.take() {
                let spent = now.saturating_duration_since(started);
                self.toast_remaining = self.toast_remaining.map(|left| left.saturating_sub(spent));
            }
            return;
        }
        if self.toast_timer.is_some() {
            return;
        }
        let remaining = self.toast_remaining.unwrap_or(self.undo_timeout);
        self.toast_remaining = Some(remaining);
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(remaining).await;
            let _ = this.update(cx, |this, cx| {
                if this.current_toast.as_ref().is_some_and(|t| t.id == id)
                    && !this.is_toast_timer_paused()
                {
                    this.clear_current_toast(cx);
                    this.advance_toast_queue(cx);
                }
            });
        });
        self.toast_timer = Some((now, timer));
    }

    // MARK: Sheet error scopes

    pub fn has_active_error_scope(&self) -> bool {
        !self.error_scopes.is_empty()
    }

    /// Sends the errors of the app to `sink` until `pop_error_scope`. The newest scope is asked first; a sink that
    /// returns false did not take the message. `responsive_layout::open_sheet` does this for a sheet.
    pub fn push_error_scope(&mut self, sink: impl Fn(&str, &mut App) -> bool + 'static) -> u64 {
        let id = self.id();
        self.error_scopes.push(ErrorScope {
            id,
            sink: Rc::new(sink),
        });
        id
    }

    pub fn pop_error_scope(&mut self, id: u64) {
        self.error_scopes.retain(|scope| scope.id != id);
    }

    /// Gives `message` to the sheet that is up. False when none took it: the caller then shows it in the main
    /// window.
    pub fn report_error(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        self.error_scopes
            .iter()
            .rev()
            .map(|s| Rc::clone(&s.sink))
            .any(|sink| sink(message, cx))
    }

    // MARK: Status announcements

    /// Says `message` to a screen reader. The same message twice in a row is said once, so a refresh does not
    /// repeat it.
    pub fn announce_status(&mut self, message: &str, cx: &mut App) {
        let trimmed = message.trim();
        if trimmed.is_empty() || self.last_status_announcement.as_deref() == Some(trimmed) {
            return;
        }
        self.last_status_announcement = Some(trimmed.to_owned());
        self.announcer.clone().announce(trimmed, cx);
    }

    // MARK: Alerts and notices

    /// Puts an alert in the queue. One with the title and message of the one on screen, or of one that waits, is
    /// not added: a failure that repeats shows once.
    pub fn present_alert(&mut self, mut item: FeedbackAlertItem, cx: &mut Context<Self>) {
        if self
            .current_alert
            .iter()
            .chain(&self.pending_alerts)
            .any(|a| a.is_same_alert(&item))
        {
            return;
        }
        item.id = self.id();
        if self.current_alert.is_none() {
            self.current_alert = Some(item);
            cx.notify();
            return;
        }
        self.pending_alerts.push_back(item);
        while self.pending_alerts.len() > Self::MAX_PENDING_ALERTS {
            if let Some(dropped) = self.pending_alerts.pop_front() {
                dismissed(dropped.on_dismiss, cx);
            }
        }
    }

    pub fn present_error(
        &mut self,
        error: UserFacingError,
        title: &str,
        on_retry: Option<Action>,
        on_dismiss: Option<Dismissed>,
        cx: &mut Context<Self>,
    ) {
        let item = FeedbackAlertItem {
            title: title.to_owned(),
            on_retry,
            on_dismiss,
            ..FeedbackAlertItem::new(error.message.clone())
        };
        self.present_alert(
            FeedbackAlertItem {
                error: Some(error),
                ..item
            },
            cx,
        );
    }

    /// Something to know that is not an error, in the same queue, so neither hides the other.
    pub fn present_notice(
        &mut self,
        message: impl Into<String>,
        title: &str,
        on_dismiss: Option<Dismissed>,
        cx: &mut Context<Self>,
    ) {
        let item = FeedbackAlertItem {
            title: title.to_owned(),
            on_dismiss,
            ..FeedbackAlertItem::new(message)
        };
        self.present_alert(item, cx);
    }

    /// Closes the alert, shows the next, and starts the retry, at most once for each alert.
    pub fn retry_alert(
        &mut self,
        item: &FeedbackAlertItem,
        cx: &mut Context<Self>,
    ) -> Option<Completion<()>> {
        let on_retry = item.on_retry.clone()?;
        if self.last_retried_alert == Some(item.id) {
            return None;
        }
        self.last_retried_alert = Some(item.id);
        if self.current_alert.as_ref().is_some_and(|a| a.id == item.id) {
            self.current_alert = None;
            self.advance_alert_queue(cx);
        }
        dismissed(item.on_dismiss.clone(), cx);
        Some(start(&on_retry, cx))
    }

    /// Closes the alert on screen and shows the next. With an `id`, only if that alert is still the one on screen.
    pub fn dismiss_alert(&mut self, id: Option<u64>, cx: &mut Context<Self>) {
        if id.is_some() && self.current_alert.as_ref().map(|a| a.id) != id {
            return;
        }
        if let Some(item) = self.current_alert.take() {
            dismissed(item.on_dismiss, cx);
        }
        self.advance_alert_queue(cx);
    }

    fn advance_alert_queue(&mut self, cx: &mut Context<Self>) {
        if self.current_alert.is_none() {
            self.current_alert = self.pending_alerts.pop_front();
        }
        cx.notify();
    }
}

/// Runs an action once the coordinator is free again, so it may use the coordinator and any model.
fn start(action: &Action, cx: &Context<FeedbackCoordinator>) -> Completion<()> {
    let action = Rc::clone(action);
    run(cx, async move |_, cx| {
        let done = cx.update(|cx| action(cx));
        done.await;
    })
}

fn dismissed(on_dismiss: Option<Dismissed>, cx: &mut App) {
    if let Some(on_dismiss) = on_dismiss {
        cx.defer(move |cx| on_dismiss(cx));
    }
}

fn sentence_gap(message: &str) -> &'static str {
    if message.ends_with(['.', '!', '?']) {
        " "
    } else {
        ". "
    }
}

/// Command on a Mac, Control elsewhere.
fn secondary(m: &gpui_kit::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.platform
    } else {
        m.control
    }
}

fn undo_shortcut_spoken() -> &'static str {
    if cfg!(target_os = "macos") {
        "Command Z"
    } else {
        "Control Z"
    }
}

fn undo_shortcut_shown() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘Z"
    } else {
        "Ctrl+Z"
    }
}

// MARK: - Shared pieces

/// An error in the place it belongs to: the message, how to recover, Retry, Dismiss, and the technical details
/// folded away.
#[derive(IntoElement)]
pub struct InlineErrorBanner {
    id: ElementId,
    error: UserFacingError,
    tone: SemanticTone,
    announcer: Option<AccessibilityAnnouncer>,
    on_retry: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
    on_dismiss: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
}

#[derive(Default)]
struct BannerState {
    show_details: bool,
    announced: Option<String>,
}

impl InlineErrorBanner {
    pub fn new(id: impl Into<ElementId>, error: UserFacingError) -> Self {
        Self {
            id: id.into(),
            error,
            tone: SemanticTone::Problem,
            announcer: Some(AccessibilityAnnouncer::live()),
            on_retry: None,
            on_dismiss: None,
        }
    }

    /// For an error that is only a sentence.
    pub fn message(id: impl Into<ElementId>, message: impl Into<SharedString>) -> Self {
        Self::new(id, UserFacingError::new(&message.into(), None, false, None))
    }

    pub fn tone(mut self, tone: SemanticTone) -> Self {
        self.tone = tone;
        self
    }

    /// For a message that something else already says.
    pub fn silent(mut self) -> Self {
        self.announcer = None;
        self
    }

    pub fn announcer(mut self, announcer: AccessibilityAnnouncer) -> Self {
        self.announcer = Some(announcer);
        self
    }

    pub fn on_retry(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_retry = Some(Rc::new(f));
        self
    }

    pub fn on_dismiss(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(f));
        self
    }

    pub fn announcement_text(error: &UserFacingError) -> String {
        let message = error.message.trim();
        let hint = error.recovery_hint.as_deref().unwrap_or_default().trim();
        match (message.is_empty(), hint.is_empty()) {
            (true, _) => hint.to_owned(),
            (_, true) => message.to_owned(),
            _ => format!("{message}{}{hint}", sentence_gap(message)),
        }
    }
}

impl RenderOnce for InlineErrorBanner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| BannerState::default());
        let announcement = Self::announcement_text(&self.error);
        if let Some(announcer) = self.announcer
            && state.read(cx).announced.as_deref() != Some(announcement.as_str())
        {
            state.update(cx, |s, _| s.announced = Some(announcement.clone()));
            cx.defer(move |cx| announcer.announce(&announcement, cx));
        }
        let show_details = state.read(cx).show_details;
        let foreground = self.tone.foreground(cx);
        let details = self
            .error
            .technical_detail
            .filter(|d| !d.is_empty())
            .map(|detail| {
                let detail = SharedString::from(detail);
                Disclosure::new(
                    "feedback.inlineErrorDetails",
                    "Details",
                    show_details,
                    move |_, _, cx| {
                        state.update(cx, |s, cx| {
                            s.show_details = !s.show_details;
                            cx.notify();
                        })
                    },
                )
                .child(
                    h_flex()
                        .items_start()
                        .gap_2()
                        .child(
                            div().flex_1().min_w_0().child(
                                Label::new(detail.clone())
                                    .id("detail")
                                    .selectable(true)
                                    .font_caption()
                                    .monospaced(cx)
                                    .text_secondary(cx),
                            ),
                        )
                        .child(AccessibleCopyButton::new(
                            "feedback.inlineErrorCopy",
                            "Copy technical details",
                            detail.to_string(),
                        )),
                )
            });
        v_flex()
            .id(self.id)
            .test_support()
            .role(Role::Group)
            .w_full()
            .min_w_0()
            .gap_1p5()
            .p(px(10.))
            .rounded(px(8.))
            .semantic_surface(self.tone, true, cx)
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .with_size(px(16.))
                            .mt(px(2.))
                            .flex_shrink_0()
                            .text_color(foreground),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                Label::new(self.error.message)
                                    .id("message")
                                    .selectable(true)
                                    .font_callout()
                                    .text_color(foreground),
                            )
                            .children(self.error.recovery_hint.map(|hint| {
                                Label::new(hint)
                                    .id("hint")
                                    .font_caption()
                                    .text_secondary(cx)
                            })),
                    )
                    .children(self.on_retry.map(|f| {
                        Button::new("feedback.inlineErrorRetry")
                            .outline()
                            .small()
                            .label("Retry")
                            .on_click(move |ev, window, cx| f(ev, window, cx))
                    }))
                    .children(self.on_dismiss.map(|f| {
                        AccessibleIconButton::new(
                            "feedback.inlineErrorDismiss",
                            "Dismiss error",
                            IconName::X,
                        )
                        .hit_target(24.)
                        .on_click(move |ev, window, cx| f(ev, window, cx))
                    })),
            )
            .children(details)
    }
}

/// What a key does to the toast on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoToastKey {
    Undo,
    Dismiss,
}

impl UndoToastKey {
    /// Undo and Escape act on the toast only when no text is being edited and no sheet is up: both have their own
    /// meaning there.
    pub fn action(key: &Keystroke, focus: WindowKeyFocus) -> Option<Self> {
        if focus.text_editing || focus.sheet {
            return None;
        }
        let m = key.modifiers;
        if secondary(&m) && m.number_of_modifiers() == 1 && key.key.eq_ignore_ascii_case("z") {
            return Some(Self::Undo);
        }
        (m.number_of_modifiers() == 0 && key.key == "escape").then_some(Self::Dismiss)
    }
}

/// Shows the coordinator's alert, confirmation and toast over the main window. The window makes one and puts it
/// last in its content.
pub struct FeedbackHost {
    coordinator: Entity<FeedbackCoordinator>,
    alert: Option<(u64, DialogId)>,
    confirmation: Option<(u64, DialogId)>,
    toast_focus: FocusHandle,
    toast_keys: Option<WindowKeyDownMonitor>,
    _subscriptions: Vec<Subscription>,
}

impl FeedbackHost {
    pub fn new(
        coordinator: Entity<FeedbackCoordinator>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let toast_focus = cx.focus_handle();
        let subscriptions = vec![
            cx.observe_in(&coordinator, window, |this, _, window, cx| {
                this.sync(window, cx)
            }),
            cx.observe_global::<Announcements>(|_, cx| cx.notify()),
            cx.on_focus_in(&toast_focus, window, |this, _, cx| {
                this.toast_focused(true, cx)
            }),
            cx.on_focus_out(&toast_focus, window, |this, _, _, cx| {
                this.toast_focused(false, cx)
            }),
        ];
        let mut this = Self {
            coordinator,
            alert: None,
            confirmation: None,
            toast_focus,
            toast_keys: None,
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        this
    }

    fn toast_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        self.coordinator
            .update(cx, |c, cx| c.set_toast_focused(focused, cx));
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (alert, confirmation, has_toast) = {
            let c = self.coordinator.read(cx);
            (
                c.current_alert.clone(),
                c.pending_confirmation.clone(),
                c.current_toast.is_some(),
            )
        };
        if self.alert.map(|(id, _)| id) != alert.as_ref().map(|a| a.id) {
            if let Some((_, dialog)) = self.alert.take() {
                window.close_dialog_by_id(dialog, cx);
            }
            self.alert = alert.map(|item| (item.id, self.open_alert(item, window, cx)));
        }
        if self.confirmation.map(|(id, _)| id) != confirmation.as_ref().map(|c| c.id) {
            if let Some((_, dialog)) = self.confirmation.take() {
                window.close_dialog_by_id(dialog, cx);
            }
            self.confirmation = confirmation
                .map(|request| (request.id, self.open_confirmation(request, window, cx)));
        }
        if has_toast != self.toast_keys.is_some() {
            self.toast_keys = has_toast.then(|| self.watch_keys(window, cx));
            if !has_toast {
                self.coordinator.update(cx, |c, cx| {
                    c.set_toast_hovered(false, cx);
                    c.set_toast_focused(false, cx);
                });
            }
        }
        cx.notify();
    }

    fn watch_keys(&self, window: &mut Window, cx: &mut Context<Self>) -> WindowKeyDownMonitor {
        let coordinator = self.coordinator.clone();
        WindowKeyDownMonitor::new(window, cx, UndoToastKey::action, move |action, _, cx| {
            coordinator.update(cx, |c, cx| match action {
                UndoToastKey::Undo => drop(c.perform_undo(cx)),
                UndoToastKey::Dismiss => c.dismiss_toast(cx),
            })
        })
    }

    fn open_alert(
        &self,
        item: FeedbackAlertItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DialogId {
        let coordinator = self.coordinator.clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let id = item.id;
            let close = {
                let coordinator = coordinator.clone();
                move |cx: &mut App| coordinator.update(cx, |c, cx| c.dismiss_alert(Some(id), cx))
            };
            let (escaped, entered, pressed) = (close.clone(), close.clone(), close);
            let has_retry = item.on_retry.is_some();
            let footer = h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("feedback.alertDismiss")
                        .map(|b| if has_retry { b.outline() } else { b.primary() })
                        .label(if has_retry { "Dismiss" } else { "OK" })
                        .on_click(move |_, _, cx| pressed(cx)),
                )
                .when(has_retry, |this| {
                    let (coordinator, item) = (coordinator.clone(), item.clone());
                    this.child(
                        Button::new("feedback.alertRetry")
                            .primary()
                            .label(item.retry_label.clone())
                            .on_click(move |_, _, cx| {
                                drop(coordinator.update(cx, |c, cx| c.retry_alert(&item, cx)))
                            }),
                    )
                });
            question(dialog, &item.title, &item.alert_message(), footer, cx)
                .on_cancel(move |_, _, cx| {
                    escaped(cx);
                    false
                })
                .on_ok(move |_, _, cx| {
                    if !has_retry {
                        entered(cx);
                    }
                    false
                })
        })
    }

    fn open_confirmation(
        &self,
        request: DestructiveActionRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DialogId {
        let coordinator = self.coordinator.clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let cancel = {
                let coordinator = coordinator.clone();
                move |cx: &mut App| coordinator.update(cx, |c, cx| c.cancel_pending(cx))
            };
            let escaped = cancel.clone();
            let (coordinator, confirmed) = (coordinator.clone(), request.clone());
            let footer = h_flex()
                .justify_end()
                .gap_2()
                // First, so it has the focus: Enter does not run what cannot be taken back.
                .child(
                    Button::new("feedback.confirmCancel")
                        .outline()
                        .label("Cancel")
                        .on_click(move |_, _, cx| cancel(cx)),
                )
                .child(
                    Button::new("feedback.confirm")
                        .danger()
                        .label(request.confirm_label.clone())
                        .on_click(move |_, _, cx| {
                            drop(
                                coordinator.update(cx, |c, cx| c.perform_confirmed(&confirmed, cx)),
                            )
                        }),
                );
            question(dialog, &request.title, &request.message, footer, cx)
                .on_cancel(move |_, _, cx| {
                    escaped(cx);
                    false
                })
                .on_ok(|_, _, _| false)
        })
    }

    fn toast(
        &self,
        item: &UndoToastItem,
        is_kept_open: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let act = |f: fn(&mut FeedbackCoordinator, &mut Context<FeedbackCoordinator>)| {
            let coordinator = self.coordinator.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| coordinator.update(cx, f)
        };
        let hovered = self.coordinator.clone();
        h_flex()
            .id("feedback.undoToast")
            .test_support()
            .role(Role::Group)
            .track_focus(&self.toast_focus)
            .occlude()
            .max_w(px(720.))
            .min_w_0()
            .gap(px(10.))
            .px(px(14.))
            .py_2()
            .rounded(px(10.))
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_lg()
            .on_hover(move |is, _, cx| hovered.update(cx, |c, cx| c.set_toast_hovered(*is, cx)))
            .child(
                Label::new(item.message.clone())
                    .id("feedback.undoMessage")
                    .min_w_0()
                    .font_callout()
                    .line_clamp(2),
            )
            .child(
                Button::new("feedback.undoButton")
                    .primary()
                    .small()
                    .label(item.undo_label.clone())
                    .tooltip(format!(
                        "{} ({}). Press Escape to dismiss.",
                        item.undo_label,
                        undo_shortcut_shown()
                    ))
                    .on_click(act(|c, cx| drop(c.perform_undo(cx)))),
            )
            .child(
                Button::new("feedback.undoKeepOpen")
                    .outline()
                    .small()
                    .label(if is_kept_open {
                        "Kept Open"
                    } else {
                        "Keep Open"
                    })
                    .tooltip(if is_kept_open {
                        "Auto-dismiss is disabled for this notice."
                    } else {
                        "Keep this undo notice open until you dismiss it."
                    })
                    .disabled(is_kept_open)
                    .on_click(act(FeedbackCoordinator::keep_current_toast_open)),
            )
            .child(
                AccessibleIconButton::new("feedback.undoDismiss", "Dismiss", IconName::X)
                    .help("Dismiss (Escape)")
                    .hit_target(24.)
                    .on_click(act(FeedbackCoordinator::dismiss_toast)),
            )
    }
}

/// The shape both questions share: a heading, plain text that scrolls when it is long, and the buttons.
fn question(
    dialog: gpui_kit::component::dialog::Dialog,
    title: &str,
    message: &str,
    footer: impl IntoElement,
    cx: &App,
) -> gpui_kit::component::dialog::Dialog {
    use gpui_kit::component::scroll::ScrollableElement;
    dialog
        .w(px(420.))
        .centered()
        .close_button(false)
        .overlay_closable(false)
        .child(
            v_flex()
                .gap_2()
                .child(heading("feedback.title", title.to_owned(), 1).font_headline())
                .child(
                    div()
                        .id("feedback.messageScroll")
                        .max_h(px(280.))
                        .overflow_y_scrollbar()
                        .child(
                            Label::new(message.to_owned())
                                .id("feedback.message")
                                .selectable(true)
                                .font_body()
                                .text_color(cx.theme().foreground),
                        ),
                ),
        )
        .footer(footer)
}

impl Render for FeedbackHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let assistive = window.is_a11y_active();
        if self.coordinator.read(cx).is_assistive_technology_on != assistive {
            let coordinator = self.coordinator.clone();
            cx.defer(move |cx| {
                coordinator.update(cx, |c, cx| c.set_assistive_technology_on(assistive, cx))
            });
        }
        let toast = self.coordinator.read(cx).current_toast.clone();
        let is_kept_open = self.coordinator.read(cx).is_toast_kept_open;
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .child(Announcements::region(cx))
            .children(toast.map(|item| {
                h_flex()
                    .w_full()
                    .justify_center()
                    .px_5()
                    .pb_4()
                    .child(self.toast(&item, is_kept_open, cx))
            }))
    }
}

#[cfg(test)]
mod tests;
