//! The rows of a grouped form: sections, a label beside its control, a picker, and text fields that report edits.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, ElementId, Entity, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement, RenderOnce, SharedString,
    Styled as _, Window, div, px, relative,
};

use vani_kit::user_facing_error::{self, UserFacingError};

use crate::accessibility_controls::{AccessibleSectionCard, AccessibleSectionCardStyle};
use crate::model_work::Completion;
use crate::responsive_layout::{Sheet, close_sheet};
use crate::vani_chrome::{SemanticTone, TextStyles as _};

/// What the words call the computer the app runs on.
pub(crate) const THIS_COMPUTER: &str = if cfg!(target_os = "macos") {
    "this Mac"
} else {
    "this computer"
};

/// A titled group of a settings form, with an optional caption under its rows.
#[derive(IntoElement)]
pub(crate) struct FormSection {
    id: SharedString,
    title: SharedString,
    footer: Option<SharedString>,
    children: Vec<AnyElement>,
}

impl FormSection {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            footer: None,
            children: Vec::new(),
        }
    }

    pub fn footer(mut self, text: impl Into<SharedString>) -> Self {
        self.footer = Some(text.into());
        self
    }
}

impl ParentElement for FormSection {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for FormSection {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let footer = self
            .footer
            .map(|text| caption(SharedString::from(format!("{}.footer", self.id)), text, cx));
        AccessibleSectionCard::new(self.id, self.title)
            .style(AccessibleSectionCardStyle::Panel)
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_3()
                    .children(self.children)
                    .children(footer),
            )
    }
}

/// Quiet explaining text. Every one on a screen has its own id.
pub(crate) fn caption(id: impl Into<ElementId>, text: impl Into<SharedString>, cx: &App) -> Label {
    Label::new(text).id(id).font_caption().text_secondary(cx)
}

/// An icon and a line of text, in a tone or quiet.
pub(crate) fn icon_line(
    id: impl Into<ElementId>,
    icon: IconName,
    text: impl Into<SharedString>,
    tone: Option<SemanticTone>,
    cx: &App,
) -> gpui_kit::Div {
    let color = tone.map_or(cx.theme().muted_foreground, |t| t.foreground(cx));
    h_flex()
        .min_w_0()
        .items_start()
        .gap_1p5()
        .text_color(color)
        .child(
            Icon::new(icon)
                .with_size(px(14.))
                .mt(px(2.))
                .flex_shrink_0(),
        )
        .child(
            Label::new(text)
                .id(id)
                .min_w_0()
                .font_caption()
                .text_color(color),
        )
}

/// The label column of a form; beside it the control has the rest.
const LABEL_WIDTH: f32 = 170.;

/// A label and its control on one line, the label's column the same in every row.
pub(crate) fn labeled_row(
    label: impl Into<SharedString>,
    control: impl IntoElement,
) -> gpui_kit::Div {
    // The label is plain text to assistive technology: the control already says it.
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_3()
        .child(
            div()
                .w(px(LABEL_WIDTH))
                .flex_shrink_0()
                .pt(px(6.))
                .line_height(relative(1.3))
                .child(label.into()),
        )
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .min_h(px(32.))
                .gap_2()
                .child(control),
        )
}

/// A value that is only read, beside its label.
pub(crate) fn value_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
) -> gpui_kit::Div {
    labeled_row(label, Label::new(value).id(id).min_w_0())
}

/// What a pane or a list shows when it has nothing.
pub(crate) fn empty_state(
    id: impl Into<SharedString>,
    icon: IconName,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    cx: &App,
) -> gpui_kit::Div {
    let id = id.into();
    v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(
            Icon::new(icon)
                .with_size(px(36.))
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            Label::new(title)
                .id(SharedString::from(format!("{id}.title")))
                .font_title3()
                .font_semibold(),
        )
        .child(
            Label::new(description)
                .id(SharedString::from(format!("{id}.description")))
                .max_w(px(420.))
                .text_center()
                .text_secondary(cx),
        )
}

type Pick = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// A menu that picks one of a few values (Swift's `Picker` in the menu style). It holds nothing: the caller has the
/// value, and `on_pick` says what was chosen.
#[derive(IntoElement)]
pub(crate) struct Picker {
    id: ElementId,
    label: SharedString,
    selected: SharedString,
    /// The value and the words shown for it.
    options: Vec<(SharedString, SharedString)>,
    on_pick: Pick,
}

impl Picker {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: impl Into<SharedString>,
        options: Vec<(SharedString, SharedString)>,
        on_pick: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            selected: selected.into(),
            options,
            on_pick: Rc::new(on_pick),
        }
    }
}

impl RenderOnce for Picker {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            id,
            label,
            selected,
            options,
            on_pick,
        } = self;
        // A value with no words of its own is shown as it is, never as another choice.
        let shown = options
            .iter()
            .find(|(value, _)| *value == selected)
            .map_or_else(|| selected.clone(), |o| o.1.clone());
        let menu = Button::new(id)
            .outline()
            // The menu's own box does not shrink with the row, so a long choice is cut here.
            .max_w(px(380.))
            .label(shown.clone())
            .accessibility_label(format!("{label}: {shown}"))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                options.iter().fold(
                    menu.scrollable(true).max_h(px(320.)).max_w(px(640.)),
                    |menu, (value, words)| {
                        let (value, on_pick) = (value.clone(), Rc::clone(&on_pick));
                        menu.item(
                            PopupMenuItem::new(words.clone())
                                .checked(value == selected)
                                .on_click(move |_, window, cx| on_pick(&value, window, cx)),
                        )
                    },
                )
            });
        div().min_w_0().child(menu)
    }
}

/// A one-line field whose edits go to `on_change`. What the program sets with `set_value` is not an edit.
pub(crate) fn text_input<V: 'static>(
    value: &str,
    placeholder: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut Context<V>,
    on_change: impl Fn(&mut V, String, &mut Context<V>) + 'static,
) -> Entity<InputState> {
    let (value, placeholder) = (value.to_owned(), placeholder.into());
    let state = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(value)
    });
    // Lives as long as the view and the field do.
    cx.subscribe(&state, move |view, state, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            let text = state.read(cx).value().to_string();
            on_change(view, text, cx);
        }
    })
    .detach();
    state
}

/// The same for text of several lines.
pub(crate) fn text_area<V: 'static>(
    value: &str,
    rows: usize,
    window: &mut Window,
    cx: &mut Context<V>,
    on_change: impl Fn(&mut V, String, &mut Context<V>) + 'static,
) -> Entity<TextareaState> {
    let value = value.to_owned();
    let state = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(rows)
            .default_value(value)
    });
    cx.subscribe(&state, move |view, state, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            let text = state.read(cx).value().to_string();
            on_change(view, text, cx);
        }
    })
    .detach();
    state
}

/// Puts what the program chose in a field, which keeps its cursor and undo when it already says that.
pub(crate) fn set_text(state: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    if state.read(cx).value() != value {
        let value = value.to_owned();
        state.update(cx, |state, cx| state.set_value(value, window, cx));
    }
}

/// Puts the cursor in a sheet's first field, once the sheet that is being opened has taken the focus. Enter in it is
/// then the sheet's primary action.
pub(crate) fn focus_first(field: &impl Focusable, window: &mut Window, cx: &mut App) {
    let handle = field.focus_handle(cx);
    window.defer(cx, move |window, cx| handle.focus(window, cx));
}

/// The root of a sheet whose primary action is `confirm`: Enter runs it from a field, and from anywhere else that has no
/// use for the key. (The dialog around the sheet tells only itself of the second.)
pub(crate) fn confirming<V: 'static>(
    cx: &Context<V>,
    confirm: fn(&mut V, &mut Window, &mut Context<V>),
) -> Div {
    div()
        .size_full()
        .on_action(cx.listener(move |this, _: &Confirm, window, cx| confirm(this, window, cx)))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let is_enter = event.keystroke.key == "enter" && !event.keystroke.modifiers.modified();
            // A focused button or checkbox has claimed it.
            if is_enter && !window.default_prevented() {
                confirm(this, window, cx);
                cx.stop_propagation();
            }
        }))
}

/// Closes the sheet once its change is saved. One that was refused stays, with the reason in its error slot.
pub(crate) fn close_when_saved<V: Sheet>(
    saving: Completion<bool>,
    window: &Window,
    cx: &Context<V>,
) {
    cx.spawn_in(window, async move |this, cx| {
        if saving.await {
            // A sheet closed meanwhile has nothing left to close.
            let _ = this.update_in(cx, |_, window, cx| close_sheet(cx.entity_id(), window, cx));
        }
    })
    .detach();
}

/// `error` in words for the owner.
pub(crate) fn in_words(error: &(dyn std::error::Error + 'static)) -> UserFacingError {
    user_facing_error::map(error, user_facing_error::DEFAULT_FALLBACK)
}

/// "1 answer", "2 answers".
pub(crate) fn counted(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}
