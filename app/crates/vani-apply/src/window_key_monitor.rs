//! The app's own keys in one window. They yield to a text input, which has its own Select All, Undo and Escape,
//! and to a sheet.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::component::WindowExt;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::{
    Action, App, Context, Div, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding,
    KeyBindingContextPredicate, Keystroke, Render, Stateful, Subscription, Window, div,
};
use vani_kit::app_kit;

/// Binds `keys` to `action`, everywhere or in elements with this key context. `secondary-` is Cmd on a Mac and Ctrl
/// elsewhere (`KeyBinding::new` does not take it).
pub fn bind_key(keys: &str, action: impl Action, context: Option<&str>, cx: &mut App) {
    let predicate = match context.map(KeyBindingContextPredicate::parse).transpose() {
        Ok(predicate) => predicate.map(Rc::new),
        Err(e) => return eprintln!("vani: app: the shortcut {keys} was not bound: {e:#}"),
    };
    match KeyBinding::load(keys, Box::new(action), predicate, false, None, cx) {
        Ok(binding) => cx.bind_keys([binding]),
        Err(e) => eprintln!("vani: app: the shortcut {keys} was not bound: {e}"),
    }
}

/// `keys` as the system writes them, for a label or a tooltip: "⌘Q" on a Mac, "Ctrl+Q" elsewhere.
pub fn shortcut_text(keys: &str, cx: &App) -> String {
    Keystroke::parse_with_os(keys, cx.platform_info().os)
        .map_or_else(|_| keys.to_owned(), |key| Kbd::format(&key))
}

/// Where the keyboard focus sits in a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowKeyFocus {
    pub text_editing: bool,
    pub sheet: bool,
}

impl WindowKeyFocus {
    pub fn of(window: &mut Window, cx: &mut App) -> Self {
        Self {
            text_editing: window.has_focused_input(cx),
            sheet: window.has_active_dialog(cx),
        }
    }
}

/// Watches the keys of one window for as long as it is kept. `matches` names the action of a key; a matched key
/// goes no further and `perform` runs. Any other key passes through.
pub struct WindowKeyDownMonitor {
    _keys: Subscription,
}

/// Where the system does not say that a press is a held key repeating, the same key counts once until it went up or
/// this long has passed without it.
const REPEAT_GAP: Duration = Duration::from_millis(600);

impl WindowKeyDownMonitor {
    pub fn new<A: 'static>(
        window: &Window,
        cx: &mut App,
        matches: impl Fn(&Keystroke, WindowKeyFocus) -> Option<A> + 'static,
        perform: impl Fn(A, &mut Window, &mut App) + 'static,
    ) -> Self {
        let own = window.window_handle();
        Self {
            _keys: cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() != own {
                    return;
                }
                let focus = WindowKeyFocus::of(window, cx);
                let Some(action) = matches(&event.keystroke, focus) else {
                    return;
                };
                cx.stop_propagation();
                if window.focused(cx).is_none() {
                    KeyReleases::listen(window, cx);
                }
                if !is_repeat(&event.keystroke, app_kit::key_is_repeat(), cx) {
                    perform(action, window, cx);
                }
            }),
        }
    }
}

type LastKey = Rc<RefCell<Option<(Keystroke, Instant)>>>;

#[derive(Default)]
struct LastMatched(LastKey);
impl gpui_kit::Global for LastMatched {}

/// Kept for the whole app: the undo of one toast ends its monitor, and the next toast's must know the key is
/// still held. `told` is what the system says; a Mac tells no one that a key went up while Cmd is down, so there only
/// that tells a held key from one pressed again.
fn is_repeat(key: &Keystroke, told: Option<bool>, cx: &mut App) -> bool {
    if let Some(told) = told {
        return told;
    }
    let now = cx.background_executor().now();
    let last = Rc::clone(&cx.default_global::<LastMatched>().0);
    let mut last = last.borrow_mut();
    let repeat = last.as_ref().is_some_and(|(k, at)| {
        k.key == key.key
            && k.modifiers == key.modifiers
            && now.saturating_duration_since(*at) < REPEAT_GAP
    });
    *last = Some((key.clone(), now));
    repeat
}

/// The key went up: the next press is a new one.
pub fn key_released(cx: &mut App) {
    if cx.has_global::<LastMatched>() {
        cx.default_global::<LastMatched>().0.borrow_mut().take();
    }
}

/// Makes every window opened from now on hear its keys go up.
pub fn install(cx: &mut App) {
    Root::register_plugin(cx, KeyReleases::new);
}

/// Hears each key of its window go up. GPUI tells that only along the path to the focused element, and to no element of
/// ours when nothing has the focus, so a matched key then puts the focus on an element with no size.
struct KeyReleases {
    focus: FocusHandle,
    _focus_lost: Subscription,
}

impl KeyReleases {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The key that is down may have removed what had the focus. An open dialog keeps the focus itself.
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            let is_down = cx
                .try_global::<LastMatched>()
                .is_some_and(|last| last.0.borrow().is_some());
            if is_down && !window.has_active_dialog(cx) {
                window.focus(&this.focus, cx);
            }
        });
        Self {
            focus: cx.focus_handle(),
            _focus_lost: focus_lost,
        }
    }

    fn listen(window: &mut Window, cx: &mut App) {
        let root = window.root::<Root>().flatten();
        if let Some(this) = root.and_then(|root| root.read(cx).plugin::<Self>()) {
            let focus = this.read(cx).focus.clone();
            window.focus(&focus, cx);
        }
    }
}

impl RootPlugin for KeyReleases {
    fn style(&self, surface: &mut Stateful<Div>, _: &mut Window, _: &mut App) {
        surface
            .interactivity()
            .capture_key_up(|_, _, cx| key_released(cx));
    }

    fn has_open_layers(&self, _: &App) -> bool {
        false
    }
}

impl Render for KeyReleases {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().track_focus(&self.focus)
    }
}

#[cfg(test)]
mod tests;
