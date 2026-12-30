//! Connecting the browsers' extension: Safari's state on a Mac, and Chrome's native messaging host.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    px,
};
use vani_kit::chrome_connector::{ChromeConnector, ChromeConnectorBrowser, ChromeConnectorStatus};
use vani_kit::distribution_channel::DistributionChannel;

use crate::AppModels;
use crate::accessibility_controls::{AccessibleSectionCard, heading};
use crate::app_model::AppModel;
use crate::external;
use crate::responsive_layout::wrap_layout;
use crate::vani_chrome::{PaneScroll, SemanticTone, TextStyles as _, divider};

pub struct BrowsersView {
    app: Entity<AppModel>,
    id_draft: Entity<InputState>,
    /// The id the field was last filled with, to follow the model when it changes and leave typing alone otherwise.
    shown_id: String,
    /// Looked up when the pane opens and on Refresh, not on every frame.
    extension_folder: Option<PathBuf>,
    /// Off in a build that cannot write the browser's manifest.
    is_supported: bool,
    _subscriptions: Vec<Subscription>,
}

impl BrowsersView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = cx.global::<AppModels>().app.clone();
        let shown_id = app.read(cx).extension_id().to_owned();
        let id_draft = cx.new(|cx| InputState::new(window, cx).default_value(shown_id.clone()));
        let subscriptions = vec![
            cx.observe_in(&app, window, |this, _, window, cx| {
                this.follow_id(window, cx)
            }),
            cx.subscribe(&id_draft, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.use_id(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
        ];
        let mut this = Self {
            app,
            id_draft,
            shown_id,
            extension_folder: None,
            is_supported: ChromeConnector::is_supported(DistributionChannel::current()),
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.app.update(cx, |app, cx| app.refresh_chrome(cx));
        self.extension_folder = self.app.read(cx).chrome_extension_folder();
        cx.notify();
    }

    fn follow_id(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.app.read(cx).extension_id().to_owned();
        if id != self.shown_id {
            self.shown_id.clone_from(&id);
            self.id_draft
                .update(cx, |draft, cx| draft.set_value(id, window, cx));
        }
        cx.notify();
    }

    fn can_use(&self, cx: &App) -> bool {
        let draft = self.id_draft.read(cx).value();
        ChromeConnector::is_valid_extension_id(&draft) && draft != self.app.read(cx).extension_id()
    }

    fn use_id(&mut self, cx: &mut Context<Self>) {
        if self.can_use(cx) {
            let id = self.id_draft.read(cx).value().to_string();
            self.app.update(cx, |app, cx| app.set_extension_id(id, cx));
        }
    }

    fn use_default_id(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The model may have the default already while the field holds something else.
        let id = ChromeConnector::DEFAULT_EXTENSION_ID;
        self.id_draft
            .update(cx, |draft, cx| draft.set_value(id, window, cx));
        self.app.update(cx, |app, cx| app.set_extension_id(id, cx));
    }

    // MARK: Safari

    fn safari_card(&self, cx: &App) -> impl IntoElement + use<> {
        let app = self.app.read(cx);
        let status = match app.safari_enabled() {
            Some(true) => status(
                "browsers.safari.status",
                "On",
                Some(SemanticTone::Healthy),
                cx,
            ),
            Some(false) => status("browsers.safari.status", "Off", None, cx),
            None => {
                let why = app.safari_state_error().unwrap_or("Unknown");
                status("browsers.safari.status", why, None, cx)
            }
        };
        AccessibleSectionCard::new("browsers.safari", "Safari")
            .icon(IconName::Compass)
            .child(row("Extension", status))
            .child(note(
                "browsers.safari.help",
                "Turn on Vani Apply in Safari > Settings > Extensions and allow it on job sites. A \
                     development-signed build may also need Safari > Settings > Developer > “Allow unsigned \
                     extensions”, which Safari resets when it quits.",
                cx,
            ))
    }

    // MARK: Chrome

    fn chrome_card(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let card =
            AccessibleSectionCard::new("browsers.chrome_section", "Chrome").icon(IconName::Globe);
        if !self.is_supported {
            let text = if cfg!(windows) {
                "Connecting Chrome is not available on Windows yet. Until it is, the extension keeps answers inside \
                 Chrome."
            } else {
                "The Mac App Store edition runs inside macOS App Sandbox and cannot write Chrome's \
                 NativeMessagingHosts manifest. Use Safari here, or install the notarized direct-download release \
                 from GitHub (bharathvbcr/vani) for Chrome native messaging and standalone CLI workflows."
            };
            let status_text = if cfg!(windows) {
                "Not available on Windows yet"
            } else {
                "Direct-download release required"
            };
            return card
                .child(row(
                    "Status",
                    status("browsers.chrome.unsupported", status_text, None, cx),
                ))
                .child(note("browsers.chrome.help", text, cx));
        }
        let app = self.app.read(cx);
        let id = app.extension_id().to_owned();
        let is_default = id == ChromeConnector::DEFAULT_EXTENSION_ID;
        let allows_unpacked = app.allow_unpacked_chrome_extension();
        let not_read = ChromeConnectorStatus::NotConnected;
        let states = ChromeConnectorBrowser::ALL_CASES.map(|browser| {
            (
                browser,
                app.chrome_status()
                    .get(&browser)
                    .unwrap_or(&not_read)
                    .clone(),
            )
        });
        card.children(states.map(|(browser, status)| self.browser_row(browser, status, cx)))
            .child(divider(cx))
            .child(self.id_row(is_default, cx))
            .children((!is_default).then(|| {
                Switch::new("browsers.chrome.allow_unpacked")
                    .label(format!("Also allow the local unpacked build ({})", ChromeConnector::DEFAULT_EXTENSION_ID))
                    .checked(allows_unpacked)
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.app.update(cx, |app, cx| app.set_allow_unpacked_chrome_extension(on, cx));
                    }))
            }))
            .child(note(
                "browsers.chrome.help",
                format!(
                    "1. In chrome://extensions turn on Developer mode, choose Load unpacked and pick the extension \
                     folder. 2. Check that the ID Chrome shows matches the one above. 3. Click Connect. Connecting \
                     writes one file, {}.json, in Chrome's NativeMessagingHosts folder; Disconnect removes it. \
                     Until then the extension keeps answers inside Chrome. With a different ID above (a copy \
                     installed another way), the toggle also lets the unpacked build connect; reconnect after \
                     changing it.",
                    ChromeConnector::HOST_NAME
                ),
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("browsers.chrome.show_folder")
                            .outline()
                            .small()
                            .icon(IconName::FolderOpen)
                            .label("Show Extension Folder")
                            .disabled(self.extension_folder.is_none())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(folder) = this.extension_folder.clone() {
                                    external::reveal(&[folder], cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("browsers.chrome.refresh")
                            .outline()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
    }

    fn browser_row(
        &self,
        browser: ChromeConnectorBrowser,
        state: ChromeConnectorStatus,
        cx: &App,
    ) -> AnyElement {
        let id = browser_id(browser);
        let name = browser.raw_value();
        let connect = |title: &'static str| {
            let app = self.app.clone();
            Button::new(SharedString::from(format!("{id}.connect")))
                .outline()
                .small()
                .label(title)
                .accessibility_label(format!("{title} {name}"))
                .on_click(move |_, _, cx| app.update(cx, |app, cx| app.connect(browser, cx)))
        };
        let disconnect = || {
            let app = self.app.clone();
            Button::new(SharedString::from(format!("{id}.disconnect")))
                .outline()
                .small()
                .label("Disconnect")
                .accessibility_label(format!("Disconnect {name}"))
                .on_click(move |_, _, cx| app.update(cx, |app, cx| app.disconnect(browser, cx)))
        };
        let line = |text: &str, tone| {
            status(
                SharedString::from(format!("{id}.status")),
                text.to_owned(),
                tone,
                cx,
            )
        };
        let content = match state {
            ChromeConnectorStatus::BrowserNotFound => line("Not installed", None),
            ChromeConnectorStatus::NotConnected => {
                line("Not connected", None).child(connect("Connect"))
            }
            ChromeConnectorStatus::Connected => {
                line("Connected", Some(SemanticTone::Healthy)).child(disconnect())
            }
            ChromeConnectorStatus::Stale(why) => line(
                &format!("Needs reconnecting: {why}"),
                Some(SemanticTone::Warning),
            )
            .child(connect("Reconnect"))
            .child(disconnect()),
            ChromeConnectorStatus::UnsupportedInSandbox => {
                line("Unavailable in Mac App Store build", None)
            }
            ChromeConnectorStatus::UnsupportedOnThisSystem => {
                line("Not available on this system yet", None)
            }
        };
        div()
            .id(id)
            .w_full()
            .child(row(name, content))
            .into_any_element()
    }

    fn id_row(&self, is_default: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let field = wrap_layout(8.)
            .w_auto()
            .flex_1()
            .child(
                div()
                    .flex_1()
                    .min_w(px(200.))
                    .max_w(px(360.))
                    .monospaced(cx)
                    .child(
                        Input::new(&self.id_draft)
                            .small()
                            .id("browsers.chrome.id")
                            .aria_label("Chrome Extension ID"),
                    ),
            )
            .child(
                Button::new("browsers.chrome.use_id")
                    .outline()
                    .small()
                    .label("Use")
                    .accessibility_label("Use this extension ID")
                    .disabled(!self.can_use(cx))
                    .on_click(cx.listener(|this, _, _, cx| this.use_id(cx))),
            )
            .child(
                Button::new("browsers.chrome.default_id")
                    .outline()
                    .small()
                    .label("Default")
                    .accessibility_label("Use the default extension ID")
                    .disabled(is_default)
                    .on_click(cx.listener(|this, _, window, cx| this.use_default_id(window, cx))),
            );
        row("Extension ID", field)
    }
}

impl Render for BrowsersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        PaneScroll::new("browsers")
            .child(
                heading("browsers.title", "Browsers", 1)
                    .font_title2()
                    .font_semibold(),
            )
            .when(AppModel::SAFARI_IS_OFFERED, |this| {
                this.child(self.safari_card(cx))
            })
            .child(self.chrome_card(cx))
    }
}

fn browser_id(browser: ChromeConnectorBrowser) -> &'static str {
    match browser {
        ChromeConnectorBrowser::Chrome => "browsers.chrome",
        ChromeConnectorBrowser::Chromium => "browsers.chromium",
    }
}

/// A form row: its name in one column, what it holds in the other.
fn row(name: &'static str, content: impl IntoElement) -> Div {
    h_flex()
        .w_full()
        .min_h(px(30.))
        .gap_3()
        .child(div().w(px(120.)).flex_shrink_0().font_medium().child(name))
        .child(h_flex().flex_1().min_w_0().child(content))
}

/// A state in words, with a shape beside it when it is good or needs something.
fn status(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    tone: Option<SemanticTone>,
    cx: &App,
) -> Div {
    let color: Hsla = tone.map_or(cx.theme().muted_foreground, |tone| tone.foreground(cx));
    let icon = match tone {
        Some(SemanticTone::Healthy) => Some(IconName::CircleCheck),
        Some(_) => Some(IconName::TriangleAlert),
        None => None,
    };
    wrap_layout(8.).child(
        h_flex()
            .min_w_0()
            .gap(px(6.))
            .children(icon.map(|icon| {
                Icon::new(icon)
                    .with_size(px(15.))
                    .flex_shrink_0()
                    .text_color(color)
            }))
            .child(Label::new(text).id(id.into()).min_w_0().text_color(color)),
    )
}

fn note(id: &'static str, text: impl Into<SharedString>, cx: &App) -> Label {
    Label::new(text).id(id).font_caption().text_secondary(cx)
}

#[cfg(test)]
mod tests;
