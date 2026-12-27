//! The app's own keys in one window. They yield to a text input, which has its own Select All, Undo and Escape,
//! and to a sheet.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::WindowExt;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, Subscription, Window};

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
    Keystroke::parse_with_os(keys, cx.platform_info().os).map_or_else(|_| keys.to_owned(), |key| Kbd::format(&key))
}

/// Where the keyboard focus sits in a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowKeyFocus {
    pub text_editing: bool,
    pub sheet: bool,
}

impl WindowKeyFocus {
    pub fn of(window: &mut Window, cx: &mut App) -> Self {
        Self { text_editing: window.has_focused_input(cx), sheet: window.has_active_dialog(cx) }
    }
}

/// Watches the keys of one window for as long as it is kept. `matches` names the action of a key; a matched key
/// goes no further and `perform` runs. Any other key passes through.
pub struct WindowKeyDownMonitor {
    _keys: Subscription,
}

/// A held key arrives again and again with nothing to tell it apart, so the same key counts once until this long
/// has passed without it.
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
                let Some(action) = matches(&event.keystroke, focus) else { return };
                cx.stop_propagation();
                if !is_repeat(&event.keystroke, cx) {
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
/// still held.
fn is_repeat(key: &Keystroke, cx: &mut App) -> bool {
    let now = cx.background_executor().now();
    let last = Rc::clone(&cx.default_global::<LastMatched>().0);
    let mut last = last.borrow_mut();
    let repeat = last.as_ref().is_some_and(|(k, at)| {
        k.key == key.key && k.modifiers == key.modifiers && now.saturating_duration_since(*at) < REPEAT_GAP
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

#[cfg(test)]
mod tests;
