//! The shared controls: each takes the name assistive technology reads, reaches 28 points, and shows its focus.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ObservedElement, TestSupportExt as _};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Div, ElementId, Entity, FontWeight, Global, Hsla,
    InteractiveElement, IntoElement, ParentElement, RenderOnce, Rgba, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Task, Window, div, px,
};

use crate::vani_chrome::{Chrome, SemanticTone, TextStyles, increased_contrast};

type Click = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Speaks a message through assistive technology without moving focus. `live` puts it in the window's live region
/// (`Announcements`); a test passes its own.
#[derive(Clone)]
pub struct AccessibilityAnnouncer(Rc<dyn Fn(&str, &mut App)>);

impl AccessibilityAnnouncer {
    pub fn new(post: impl Fn(&str, &mut App) + 'static) -> Self {
        Self(Rc::new(post))
    }

    pub fn live() -> Self {
        Self::new(|message, cx| cx.default_global::<Announcements>().post(message))
    }

    pub fn announce(&self, message: &str, cx: &mut App) {
        let trimmed = message.trim();
        if !trimmed.is_empty() {
            (self.0)(trimmed, cx);
        }
    }
}

impl Default for AccessibilityAnnouncer {
    fn default() -> Self {
        Self::live()
    }
}

/// The last announced message. A view that shows `region` observes this global.
#[derive(Default)]
pub struct Announcements {
    message: SharedString,
    count: u64,
}

impl Global for Announcements {}

impl Announcements {
    fn post(&mut self, message: &str) {
        self.count += 1;
        // A live region speaks when its text changes, so the same message twice is told apart by a space.
        self.message = if self.count.is_multiple_of(2) {
            format!("{message}\u{a0}")
        } else {
            message.into()
        }
        .into();
    }

    pub fn message(&self) -> &str {
        self.message.trim_end_matches('\u{a0}')
    }

    /// The unseen element that speaks the message. A window shows one.
    pub fn region(cx: &App) -> impl IntoElement + use<> {
        let message = cx
            .try_global::<Self>()
            .map(|a| a.message.clone())
            .unwrap_or_default();
        LiveRegion::new("accessibility.announcements", message)
            .assertive()
            .absolute()
            .size_0()
            .overflow_hidden()
    }
}

/// A heading for assistive technology: 1 for a pane's or a sheet's title, 2 for a section, 3 for a card in one.
pub fn heading(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    level: usize,
) -> ObservedElement<Stateful<Div>> {
    let text = text.into();
    div()
        .id(id)
        .test_support()
        .role(Role::Heading)
        .aria_level(level)
        .aria_label(text.clone())
        .child(text)
}

/// The trimmed label, or nothing when it is blank.
pub fn validated_label(label: &str) -> Option<SharedString> {
    let trimmed = label.trim();
    (!trimmed.is_empty()).then(|| SharedString::from(trimmed.to_owned()))
}

/// An icon-only button. Its label is also its tooltip, so what is read and what is shown stay the same.
#[derive(IntoElement)]
pub struct AccessibleIconButton {
    id: ElementId,
    label: SharedString,
    icon: Icon,
    help: Option<SharedString>,
    tint: Option<Hsla>,
    hit_target: f32,
    bordered: bool,
    disabled: bool,
    selected: bool,
    expanded: Option<bool>,
    on_click: Option<Click>,
}

impl AccessibleIconButton {
    pub const DEFAULT_HIT_TARGET: f32 = 28.;

    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        icon: impl Into<Icon>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: icon.into(),
            help: None,
            tint: None,
            hit_target: Self::DEFAULT_HIT_TARGET,
            bordered: false,
            disabled: false,
            selected: false,
            expanded: None,
            on_click: None,
        }
    }

    /// A tooltip that says more than the label.
    pub fn help(mut self, help: impl Into<SharedString>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn tint(mut self, tint: Hsla) -> Self {
        self.tint = Some(tint);
        self
    }

    /// Smaller than the default only in a dense row, and never under 24 (WCAG 2.2 SC 2.5.8).
    pub fn hit_target(mut self, points: f32) -> Self {
        self.hit_target = points.max(24.);
        self
    }

    pub fn bordered(mut self) -> Self {
        self.bordered = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// For a button that turns something on and off.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// For a button that opens and closes something: read as expanded or collapsed, never as selected.
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    pub fn on_click(
        mut self,
        action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(action));
        self
    }
}

impl RenderOnce for AccessibleIconButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tint = self.tint.unwrap_or(cx.theme().muted_foreground);
        Button::new(self.id)
            .map(|b| {
                if self.bordered {
                    b.outline()
                } else {
                    b.ghost()
                }
            })
            // A button draws its icon at three quarters of its size, whatever the icon's own.
            .with_size(px(16. / 0.75))
            .size(px(self.hit_target))
            .icon(self.icon.text_color(if self.disabled {
                tint.opacity(0.45)
            } else {
                tint
            }))
            .tooltip(self.help.unwrap_or_else(|| self.label.clone()))
            .accessibility_label(self.label)
            .disabled(self.disabled)
            .selected(self.selected)
            .when_some(self.expanded, |b, expanded| b.aria_expanded(expanded))
            .when_some(self.on_click, |b, f| {
                b.on_click(move |ev, window, cx| f(ev, window, cx))
            })
    }
}

/// The disclosure toggle: an icon button read as "expanded" or "collapsed".
pub fn accessible_disclosure_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    is_expanded: bool,
) -> AccessibleIconButton {
    let icon = if is_expanded {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    AccessibleIconButton::new(id, label, icon).expanded(is_expanded)
}

/// A line that opens and closes what is under it, as Swift's `DisclosureGroup`. Open or not is the caller's state.
#[derive(IntoElement)]
pub struct Disclosure {
    id: ElementId,
    label: SharedString,
    is_expanded: bool,
    on_toggle: Click,
    children: Vec<AnyElement>,
}

impl Disclosure {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        is_expanded: bool,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            is_expanded,
            on_toggle: Rc::new(on_toggle),
            children: Vec::new(),
        }
    }
}

impl ParentElement for Disclosure {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Disclosure {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let on_toggle = self.on_toggle;
        v_flex()
            .w_full()
            .child(
                h_flex().child(
                    Button::new(self.id)
                        .ghost()
                        .compact()
                        .small()
                        .icon(if self.is_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .label(self.label)
                        .aria_expanded(self.is_expanded)
                        .on_click(move |ev, window, cx| on_toggle(ev, window, cx)),
                ),
            )
            .when(self.is_expanded, |this| {
                this.child(v_flex().w_full().pt_1().children(self.children))
            })
    }
}

/// Copies text: a check for 1.5 s, and "Copied …" said without moving focus.
#[derive(IntoElement)]
pub struct AccessibleCopyButton {
    id: ElementId,
    label: SharedString,
    help: Option<SharedString>,
    announcement: SharedString,
    text: Rc<dyn Fn(&App) -> String>,
    announcer: AccessibilityAnnouncer,
}

struct CopyState {
    copied: bool,
    reset: Option<Task<()>>,
}

impl AccessibleCopyButton {
    const SHOWN: Duration = Duration::from_millis(1500);

    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        text: impl Into<String>,
    ) -> Self {
        let text = text.into();
        Self::with(id, label, move |_| text.clone())
    }

    /// For text that is costly to make: it is made when the button is pressed.
    pub fn with(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        text: impl Fn(&App) -> String + 'static,
    ) -> Self {
        let label = label.into();
        Self {
            id: id.into(),
            announcement: Self::default_announcement(&label).into(),
            label,
            help: None,
            text: Rc::new(text),
            announcer: AccessibilityAnnouncer::live(),
        }
    }

    pub fn help(mut self, help: impl Into<SharedString>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn announcement(mut self, announcement: impl Into<SharedString>) -> Self {
        self.announcement = announcement.into();
        self
    }

    pub fn announcer(mut self, announcer: AccessibilityAnnouncer) -> Self {
        self.announcer = announcer;
        self
    }

    /// "Copy the note" is announced as "Copied the note"; any other label as "Copied to clipboard".
    pub fn default_announcement(label: &str) -> String {
        let trimmed = label.trim();
        let subject = match trimmed.get(..5) {
            Some(head) if head.eq_ignore_ascii_case("copy ") => trimmed[5..].trim(),
            _ => "",
        };
        if subject.is_empty() {
            "Copied to clipboard".into()
        } else {
            format!("Copied {subject}")
        }
    }
}

/// Puts text on the clipboard and says so.
pub fn perform_copy(
    text: String,
    announcement: &str,
    announcer: &AccessibilityAnnouncer,
    cx: &mut App,
) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    announcer.announce(announcement, cx);
}

impl RenderOnce for AccessibleCopyButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| CopyState {
            copied: false,
            reset: None,
        });
        let copied = state.read(cx).copied;
        let (text, announcement, announcer) = (self.text, self.announcement, self.announcer);
        let icon = if copied {
            IconName::Check
        } else {
            IconName::Copy
        };
        let tint = if copied {
            SemanticTone::Healthy.foreground(cx)
        } else {
            cx.theme().muted_foreground
        };
        AccessibleIconButton::new(self.id, self.label.clone(), icon)
            .tint(tint)
            .help(if copied {
                "Copied".into()
            } else {
                self.help.unwrap_or(self.label)
            })
            .on_click(move |_, _, cx| {
                perform_copy(text(cx), &announcement, &announcer, cx);
                state.update(cx, |state, cx| {
                    state.copied = true;
                    state.reset = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(AccessibleCopyButton::SHOWN)
                            .await;
                        let _ = this.update(cx, |state, cx| {
                            state.copied = false;
                            cx.notify();
                        });
                    }));
                    cx.notify();
                });
            })
    }
}

/// A spinner on its own, with the name of what is loading.
#[derive(IntoElement)]
pub struct AccessibleSpinner {
    id: ElementId,
    label: SharedString,
    size: f32,
}

impl AccessibleSpinner {
    /// A blank label reads as "Loading".
    pub fn new(id: impl Into<ElementId>, label: &str) -> Self {
        Self {
            id: id.into(),
            label: validated_label(label).unwrap_or_else(|| "Loading".into()),
            size: 16.,
        }
    }

    pub fn size(mut self, points: f32) -> Self {
        self.size = points;
        self
    }
}

impl RenderOnce for AccessibleSpinner {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .id(self.id)
            .flex_shrink_0()
            .role(Role::ProgressIndicator)
            .aria_label(self.label)
            .child(
                Spinner::new()
                    .with_size(px(self.size))
                    .color(cx.theme().muted_foreground),
            )
    }
}

/// A spinner beside its text: the text is what is read, once.
#[derive(IntoElement)]
pub struct InlineLoadingStatus {
    id: ElementId,
    message: SharedString,
}

impl InlineLoadingStatus {
    pub fn new(id: impl Into<ElementId>, message: &str) -> Self {
        Self {
            id: id.into(),
            message: validated_label(message).unwrap_or_else(|| "Loading".into()),
        }
    }
}

impl RenderOnce for InlineLoadingStatus {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .id(self.id)
            .gap_2()
            .min_w_0()
            .child(
                Spinner::new()
                    .with_size(px(14.))
                    .color(cx.theme().muted_foreground),
            )
            .child(
                Label::new(self.message)
                    .min_w_0()
                    .font_callout()
                    .text_secondary(cx),
            )
    }
}

/// A button that shows a spinner while its work runs. Its name says what runs.
pub fn accessible_busy_button(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    busy_label: impl Into<SharedString>,
    icon: impl Into<Icon>,
    is_busy: bool,
) -> Button {
    let title = title.into();
    let name = if is_busy {
        busy_label.into()
    } else {
        title.clone()
    };
    Button::new(id)
        .icon(icon.into())
        .label(title)
        .loading(is_busy)
        .accessibility_label(name)
}

/// Where the label of an `AccessibleLabeledField` stands.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FieldAxis {
    #[default]
    Vertical,
    /// Beside the field, in a column this wide when given.
    Horizontal(Option<f32>),
}

/// A text field with a visible label, which is also the name it is read by.
#[derive(IntoElement)]
pub struct AccessibleLabeledField {
    label: SharedString,
    state: Entity<InputState>,
    axis: FieldAxis,
    field_identifier: Option<ElementId>,
    disabled: bool,
    trailing: Option<AnyElement>,
}

impl AccessibleLabeledField {
    pub fn new(label: impl Into<SharedString>, state: &Entity<InputState>) -> Self {
        Self {
            label: label.into(),
            state: state.clone(),
            axis: FieldAxis::Vertical,
            field_identifier: None,
            disabled: false,
            trailing: None,
        }
    }

    pub fn axis(mut self, axis: FieldAxis) -> Self {
        self.axis = axis;
        self
    }

    pub fn field_identifier(mut self, id: impl Into<ElementId>) -> Self {
        self.field_identifier = Some(id.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What stands at the end of the label's line, such as a count.
    pub fn trailing_label(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }
}

impl RenderOnce for AccessibleLabeledField {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let input = Input::new(&self.state)
            .aria_label(self.label.clone())
            .disabled(self.disabled)
            .when_some(self.field_identifier, |input, id| input.id(id));
        // The label is plain text to assistive technology: the field already says it.
        match self.axis {
            FieldAxis::Vertical => v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .justify_between()
                        .child(div().font_subheadline().font_semibold().child(self.label))
                        .children(self.trailing),
                )
                .child(input),
            FieldAxis::Horizontal(width) => h_flex()
                .w_full()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .font_caption()
                        .text_secondary(cx)
                        .when_some(width, |this, w| this.w(px(w)))
                        .child(self.label),
                )
                .child(div().flex_1().min_w_0().child(input))
                .children(self.trailing),
        }
    }
}

/// Move up and move down, off at the ends of the list.
#[derive(IntoElement)]
pub struct ReorderControlPair {
    id: SharedString,
    item_name: SharedString,
    can_move_up: bool,
    can_move_down: bool,
    enabled: bool,
    helps: Option<(SharedString, SharedString)>,
    on_move_up: Click,
    on_move_down: Click,
}

impl ReorderControlPair {
    /// `id` gets ".up" and ".down" for the two buttons.
    pub fn new(
        id: impl Into<SharedString>,
        item_name: impl Into<SharedString>,
        can_move_up: bool,
        can_move_down: bool,
        on_move_up: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_move_down: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            item_name: item_name.into(),
            can_move_up,
            can_move_down,
            enabled: true,
            helps: None,
            on_move_up: Rc::new(on_move_up),
            on_move_down: Rc::new(on_move_down),
        }
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// What the tooltips say instead of the stock words, for up and for down.
    pub fn helps(mut self, up: impl Into<SharedString>, down: impl Into<SharedString>) -> Self {
        self.helps = Some((up.into(), down.into()));
        self
    }

    pub(crate) fn move_up_help(item: &str, can: bool) -> String {
        if can {
            format!("Move {item} up.")
        } else {
            format!("{item} is already first.")
        }
    }

    pub(crate) fn move_down_help(item: &str, can: bool) -> String {
        if can {
            format!("Move {item} down.")
        } else {
            format!("{item} is already last.")
        }
    }
}

impl RenderOnce for ReorderControlPair {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let item = self.item_name;
        let (up_help, down_help) = self.helps.unwrap_or_else(|| {
            (
                Self::move_up_help(&item, self.can_move_up).into(),
                Self::move_down_help(&item, self.can_move_down).into(),
            )
        });
        let (up, down) = (self.on_move_up, self.on_move_down);
        h_flex()
            .gap_1()
            .flex_shrink_0()
            .child(
                AccessibleIconButton::new(
                    SharedString::from(format!("{}.up", self.id)),
                    format!("Move {item} up"),
                    IconName::ChevronUp,
                )
                .help(up_help)
                .disabled(!self.enabled || !self.can_move_up)
                .on_click(move |ev, window, cx| up(ev, window, cx)),
            )
            .child(
                AccessibleIconButton::new(
                    SharedString::from(format!("{}.down", self.id)),
                    format!("Move {item} down"),
                    IconName::ChevronDown,
                )
                .help(down_help)
                .disabled(!self.enabled || !self.can_move_down)
                .on_click(move |ev, window, cx| down(ev, window, cx)),
            )
    }
}

/// The shape of an `AccessibleSectionCard`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccessibleSectionCardStyle {
    /// A bordered card with the header inside.
    #[default]
    Card,
    /// The header above the bordered card.
    Panel,
    /// No border.
    Plain,
}

/// A titled section. The title is a heading; the caption, the note and the trailing controls are not.
#[derive(IntoElement)]
pub struct AccessibleSectionCard {
    id: SharedString,
    title: SharedString,
    level: usize,
    style: AccessibleSectionCardStyle,
    icon: Option<Icon>,
    title_tint: Option<Hsla>,
    caption: Option<SharedString>,
    note: Option<SharedString>,
    trailing: Option<AnyElement>,
    children: Vec<AnyElement>,
}

impl AccessibleSectionCard {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            level: 2,
            style: AccessibleSectionCardStyle::Card,
            icon: None,
            title_tint: None,
            caption: None,
            note: None,
            trailing: None,
            children: Vec::new(),
        }
    }

    pub fn heading_level(mut self, level: usize) -> Self {
        self.level = level;
        self
    }

    pub fn style(mut self, style: AccessibleSectionCardStyle) -> Self {
        self.style = style;
        self
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn title_tint(mut self, tint: Hsla) -> Self {
        self.title_tint = Some(tint);
        self
    }

    /// Quiet text at the end of the title's line.
    pub fn caption(mut self, caption: impl Into<SharedString>) -> Self {
        self.caption = Some(caption.into());
        self
    }

    /// A line under the title.
    pub fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// Controls at the end of the title's line.
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }
}

impl ParentElement for AccessibleSectionCard {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for AccessibleSectionCard {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let title_id = SharedString::from(format!("{}.title", self.id));
        // In a narrow card what follows the title goes under it, instead of squeezing it.
        let header = h_flex()
            .w_full()
            .flex_wrap()
            .gap_x_2()
            .justify_between()
            .child(
                h_flex()
                    .min_w_0()
                    .max_w_full()
                    .gap_1p5()
                    .when_some(self.title_tint, |this, tint| this.text_color(tint))
                    .children(
                        self.icon
                            .map(|icon| icon.with_size(px(16.)).flex_shrink_0()),
                    )
                    .child(
                        heading(title_id, self.title, self.level)
                            .min_w_0()
                            .font_headline(),
                    ),
            )
            .when(self.caption.is_some() || self.trailing.is_some(), |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .min_w_0()
                        .max_w_full()
                        .children(
                            self.caption
                                .map(|c| Label::new(c).font_caption().text_secondary(cx)),
                        )
                        .children(self.trailing),
                )
            });
        let note = self
            .note
            .map(|note| Label::new(note).font_caption().text_secondary(cx));
        let base = v_flex().id(self.id).w_full().min_w_0();
        match self.style {
            AccessibleSectionCardStyle::Card => base
                .gap(px(10.))
                .card_style(cx)
                .child(header)
                .children(note)
                .children(self.children),
            AccessibleSectionCardStyle::Panel => base.gap_2().child(header).children(note).child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(px(6.))
                    .card_style_with(12., 12., cx)
                    .children(self.children),
            ),
            AccessibleSectionCardStyle::Plain => base
                .gap(px(6.))
                .child(header)
                .children(note)
                .children(self.children),
        }
    }
}

/// The tones of a status badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AccessibleStatusTone {
    Neutral,
    Info,
    Success,
    Warning,
    Error,
}

impl AccessibleStatusTone {
    pub const ALL_CASES: [Self; 5] = [
        Self::Neutral,
        Self::Info,
        Self::Success,
        Self::Warning,
        Self::Error,
    ];

    /// Each tone has its own shape, so none is told by colour alone (WCAG 2.2 SC 1.4.1).
    pub fn default_symbol(self) -> IconName {
        match self {
            Self::Neutral => IconName::Circle,
            Self::Info => IconName::Info,
            Self::Success => IconName::CircleCheck,
            Self::Warning => IconName::TriangleAlert,
            Self::Error => IconName::CircleAlert,
        }
    }

    pub(crate) fn border_rgba(self, is_dark: bool) -> Option<Rgba> {
        let (r, g, b) = match (self, is_dark) {
            (Self::Neutral, _) => return None,
            (Self::Info, false) => (0.0, 0.35, 0.74),
            (Self::Info, true) => (0.42, 0.70, 1.0),
            (Self::Success, false) => (0.08, 0.47, 0.20),
            (Self::Success, true) => (0.30, 0.85, 0.48),
            (Self::Warning, false) => (0.65, 0.32, 0.0),
            (Self::Warning, true) => (1.0, 0.70, 0.25),
            (Self::Error, false) => (0.75, 0.08, 0.10),
            (Self::Error, true) => (1.0, 0.41, 0.38),
        };
        Some(Rgba { r, g, b, a: 1.0 })
    }

    pub fn border_color(self, cx: &App) -> Hsla {
        match self.border_rgba(cx.theme().is_dark()) {
            Some(rgba) => rgba.into(),
            None if increased_contrast(cx) => cx.theme().foreground,
            None => cx.theme().muted_foreground,
        }
    }

    pub fn symbol_color(self, cx: &App) -> Hsla {
        self.border_color(cx)
    }

    pub fn fill_color(self, cx: &App) -> Hsla {
        self.border_color(cx)
            .opacity(if increased_contrast(cx) { 0.22 } else { 0.14 })
    }
}

/// A selectable filter chip: a check and a heavier label when selected, not colour alone.
#[derive(IntoElement)]
pub struct AccessibleSelectionChip {
    id: ElementId,
    title: SharedString,
    is_selected: bool,
    tint: Option<Hsla>,
    disabled: bool,
    on_click: Click,
}

impl AccessibleSelectionChip {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        is_selected: bool,
        action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            is_selected,
            tint: None,
            disabled: false,
            on_click: Rc::new(action),
        }
    }

    pub fn tint(mut self, tint: Hsla) -> Self {
        self.tint = Some(tint);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for AccessibleSelectionChip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tint = self
            .tint
            .unwrap_or_else(|| SemanticTone::Accent.foreground(cx));
        let theme = cx.theme();
        let (fill, border, text, weight) = if self.is_selected {
            (
                tint.opacity(0.16),
                tint,
                theme.foreground,
                FontWeight::SEMIBOLD,
            )
        } else {
            (
                gpui_kit::transparent_black(),
                theme.muted_foreground.opacity(0.5),
                theme.muted_foreground,
                FontWeight::MEDIUM,
            )
        };
        let on_click = self.on_click;
        Button::new(self.id)
            .ghost()
            .xsmall()
            .rounded(px(999.))
            .h(px(24.))
            .px(px(10.))
            .bg(fill)
            .border_1()
            .border_color(border)
            .text_color(text)
            .font_weight(weight)
            .font_caption()
            .when(self.is_selected, |b| {
                b.icon(
                    Icon::new(IconName::Check)
                        .with_size(px(12.))
                        .text_color(tint),
                )
            })
            .label(self.title)
            .aria_selected(self.is_selected)
            .disabled(self.disabled)
            .on_click(move |ev, window, cx| on_click(ev, window, cx))
    }
}

/// A status pill: a symbol, short text, a border and a tint.
#[derive(IntoElement)]
pub struct AccessibleStatusBadge {
    id: ElementId,
    title: SharedString,
    tone: AccessibleStatusTone,
    icon: Icon,
}

impl AccessibleStatusBadge {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        tone: AccessibleStatusTone,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            tone,
            icon: Icon::new(tone.default_symbol()),
        }
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = icon.into();
        self
    }
}

impl RenderOnce for AccessibleStatusBadge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .flex_shrink_0()
            .max_w_full()
            .gap_1()
            .px_2()
            .py(px(2.))
            .rounded_full()
            .bg(self.tone.fill_color(cx))
            .border_1()
            .border_color(self.tone.border_color(cx))
            .child(
                self.icon
                    .with_size(px(12.))
                    .flex_shrink_0()
                    .text_color(self.tone.symbol_color(cx)),
            )
            .child(
                Label::new(self.title)
                    .id(self.id)
                    .min_w_0()
                    .font_caption2()
                    .font_semibold()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
    }
}

#[cfg(test)]
mod tests;
