//! What the models share: work that outlives the caller that started it, blocking calls, values handed over from
//! another thread, and the feedback they give.
//!
//! A Swift model method is `async` and runs to its end whoever stops waiting. GPUI's `Task` is cancelled when it
//! is dropped, which would leave a half-done save marked as running for good. So a model method starts its work
//! detached and returns a `Completion`: await it, or drop it and the work still ends.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::io::Write as _;
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context as TaskContext, Poll, Waker};

use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, Task, WeakEntity};
use serde_json::Value;
use vani_kit::blocking_work;
use vani_kit::preferences::Preferences;
use vani_kit::user_facing_error::{self, UserFacingError};

use crate::feedback_coordinator::FeedbackCoordinator;

/// The end of work a model started. Dropping it does not stop the work.
pub struct Completion<R>(Rc<RefCell<CompletionState<R>>>);

struct CompletionState<R> {
    result: Option<R>,
    waker: Option<Waker>,
}

impl<R> Completion<R> {
    /// A completion and the end that finishes it.
    pub fn pending() -> (Self, Ending<R>) {
        let state = Rc::new(RefCell::new(CompletionState {
            result: None,
            waker: None,
        }));
        (Self(Rc::clone(&state)), Ending(state))
    }

    /// Work that is already over.
    pub fn ready(result: R) -> Self {
        Self(Rc::new(RefCell::new(CompletionState {
            result: Some(result),
            waker: None,
        })))
    }
}

/// Finishes the `Completion` it was made with. One dropped unused leaves it waiting.
pub struct Ending<R>(Rc<RefCell<CompletionState<R>>>);

impl<R> Ending<R> {
    pub fn finish(self, result: R) {
        let waker = {
            let mut state = self.0.borrow_mut();
            state.result = Some(result);
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<R> Future for Completion<R> {
    type Output = R;

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<R> {
        let mut state = self.0.borrow_mut();
        match state.result.take() {
            Some(result) => Poll::Ready(result),
            None => {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// Runs `work` to its end on the foreground, whatever happens to the `Completion`.
pub fn run<T: 'static, R: 'static>(
    cx: &Context<T>,
    work: impl AsyncFnOnce(WeakEntity<T>, &mut AsyncApp) -> R + 'static,
) -> Completion<R> {
    let (done, end) = Completion::pending();
    cx.spawn(async move |this, cx| end.finish(work(this, cx).await))
        .detach();
    done
}

/// The same for work that belongs to no model.
pub fn run_app<R: 'static>(
    cx: &App,
    work: impl AsyncFnOnce(&mut AsyncApp) -> R + 'static,
) -> Completion<R> {
    let (done, end) = Completion::pending();
    cx.spawn(async move |cx| end.finish(work(cx).await))
        .detach();
    done
}

/// Starts `work` (a `vani` call, a file, a lock) on a thread that may block. It starts now, not when first
/// awaited, so several started together run together.
pub fn blocking<R: Send + 'static>(cx: &App, work: impl FnOnce() -> R + Send + 'static) -> Task<R> {
    cx.background_spawn(blocking_work::value(work))
}

/// Values put in on any thread and taken out in order on the foreground.
pub struct Inbox<V>(Arc<Mutex<InboxState<V>>>);

struct InboxState<V> {
    values: VecDeque<V>,
    waker: Option<Waker>,
}

impl<V> Clone for Inbox<V> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<V> Default for Inbox<V> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(InboxState {
            values: VecDeque::new(),
            waker: None,
        })))
    }
}

impl<V> Inbox<V> {
    fn state(&self) -> MutexGuard<'_, InboxState<V>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn put(&self, value: V) {
        let mut state = self.state();
        state.values.push_back(value);
        let waker = state.waker.take();
        drop(state);
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// What is in now, or nothing.
    pub fn take(&self) -> Option<V> {
        self.state().values.pop_front()
    }

    /// The next value, once there is one. One reader at a time.
    pub async fn next(&self) -> V {
        std::future::poll_fn(|cx| {
            let mut state = self.state();
            match state.values.pop_front() {
                Some(value) => Poll::Ready(value),
                None => {
                    state.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}

/// Settings written off the UI thread, in the order they were set (`Preferences` waits for a lock and the disk).
pub struct SettingsWriter {
    preferences: Preferences,
    waiting: Arc<Mutex<SettingsQueue>>,
}

#[derive(Default)]
struct SettingsQueue {
    values: VecDeque<(String, Option<Value>)>,
    writing: bool,
}

impl SettingsWriter {
    pub fn new(preferences: Preferences) -> Self {
        Self {
            preferences,
            waiting: Arc::default(),
        }
    }

    pub fn set(&self, key: &str, value: Option<Value>, cx: &App) {
        let lock = |queue: &Arc<Mutex<SettingsQueue>>| -> Option<(String, Option<Value>)> {
            let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
            let next = queue.values.pop_front();
            queue.writing = next.is_some();
            next
        };
        {
            let mut queue = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            queue.values.push_back((key.to_owned(), value));
            if queue.writing {
                return;
            }
            queue.writing = true;
        }
        let (preferences, waiting) = (self.preferences.clone(), Arc::clone(&self.waiting));
        blocking(cx, move || {
            while let Some((key, value)) = lock(&waiting) {
                if let Err(e) = preferences.set(&key, value) {
                    // As `UserDefaults`, a setting that cannot be kept is not an error the owner is stopped with.
                    let _ = writeln!(
                        std::io::stderr(),
                        "vani: app: the setting {key} was not saved: {e}"
                    );
                }
            }
        })
        .detach();
    }
}

/// `error` in words for the owner.
pub fn mapped(error: &anyhow::Error) -> UserFacingError {
    user_facing_error::map(error.as_ref(), user_facing_error::DEFAULT_FALLBACK)
}

/// Asks where to save a file, suggesting its name: a save panel, or a demo's own folder. Nothing when the owner
/// cancelled.
pub type SavePanel = Rc<dyn Fn(&str, &mut App) -> Completion<Option<PathBuf>>>;

/// What Retry, Undo and the like run.
pub type Action = Rc<dyn Fn(&mut App) -> Completion<()>>;

/// Says `message` to assistive technology, when there is a coordinator to say it.
pub fn announce(feedback: Option<&Entity<FeedbackCoordinator>>, message: &str, cx: &mut App) {
    if let Some(feedback) = feedback {
        feedback.update(cx, |f, cx| f.announce_status(message, cx));
    }
}

/// Shows `error` in the window's one alert queue. `on_dismiss` runs once the coordinator is done with its own
/// change, so it may use any model.
pub fn present_error(
    feedback: &Entity<FeedbackCoordinator>,
    error: &UserFacingError,
    title: &str,
    on_retry: Option<Action>,
    on_dismiss: Rc<dyn Fn(&mut App)>,
    cx: &mut App,
) {
    let on_dismiss: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
        let on_dismiss = Rc::clone(&on_dismiss);
        cx.defer(move |cx| on_dismiss(cx));
    });
    feedback.update(cx, |f, cx| {
        f.present_error(error.clone(), title, on_retry, Some(on_dismiss), cx)
    });
}

/// Offers to undo what was just done.
pub fn show_undo(
    feedback: &Entity<FeedbackCoordinator>,
    message: &str,
    undo: Action,
    cx: &mut App,
) {
    feedback.update(cx, |f, cx| f.show_undo(message, undo, cx));
}

#[cfg(test)]
mod tests;
