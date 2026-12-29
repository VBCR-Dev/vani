//! What AppKit tells an app and GPUI does not pass on: that the system wants the app to end, and whether a key press is
//! a held key repeating. Elsewhere than on a Mac there is nothing to ask, and each function says so.

/// The answer to `applicationShouldTerminate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminateReply {
    Now,
    /// The app goes on until [`reply_to_terminate`].
    Later,
}

#[cfg(target_os = "macos")]
pub use mac::{answer_terminate, key_is_repeat, prepare, reply_to_terminate};

/// Whether the key press being handled is a held key repeating; `None` where the system does not say.
#[cfg(not(target_os = "macos"))]
pub fn key_is_repeat() -> Option<bool> {
    None
}

/// Lets the quit that waits after [`TerminateReply::Later`] go on, or calls it off.
#[cfg(not(target_os = "macos"))]
pub fn reply_to_terminate(_: bool) {}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::rc::Rc;

    use objc2::ffi::class_addMethod;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::{MainThreadMarker, msg_send, sel};

    use super::TerminateReply;

    type Ask = Rc<dyn Fn() -> TerminateReply>;

    thread_local! {
        static ASK: RefCell<Option<Ask>> = const { RefCell::new(None) };
    }

    /// GPUI's class of the application's delegate. It has no `applicationShouldTerminate:`, so AppKit ends the app
    /// without a question when the quit comes from the Dock, a logout or a restart.
    const DELEGATE: &std::ffi::CStr = c"GPUIApplicationDelegate";

    /// Adds the question to the delegate's class; until [`answer_terminate`] the answer is `Now`. Call before the app
    /// runs, as AppKit may look the delegate's methods up only once. False when it could not be added.
    pub fn prepare() -> bool {
        let Some(class) = AnyClass::get(DELEGATE) else {
            return false;
        };
        let method: extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize =
            should_terminate;
        // SAFETY: the method has the signature the encoding gives: NSUInteger, self, _cmd, one object. A class that
        // has the method already is left as it is.
        unsafe {
            let imp = std::mem::transmute::<
                extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize,
                Imp,
            >(method);
            class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                sel!(applicationShouldTerminate:),
                imp,
                c"Q@:@".as_ptr(),
            )
            .as_bool()
        }
    }

    /// `ask` answers each `applicationShouldTerminate`, on the main thread. Call it there.
    pub fn answer_terminate(ask: impl Fn() -> TerminateReply + 'static) {
        ASK.with(|a| *a.borrow_mut() = Some(Rc::new(ask)));
    }

    extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> usize {
        let ask = ASK.with(|a| a.borrow().clone());
        match ask.map_or(TerminateReply::Now, |ask| ask()) {
            TerminateReply::Now => 1,   // NSTerminateNow
            TerminateReply::Later => 2, // NSTerminateLater
        }
    }

    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    /// Lets the quit that waits after [`TerminateReply::Later`] go on, or calls it off. In a turn of its own: going on
    /// ends the app from inside the call, and the caller may be holding the app's state.
    pub fn reply_to_terminate(quits: bool) {
        extern "C" fn reply(quits: *mut c_void) {
            let Some(app) = running_app() else { return };
            // SAFETY: NSApplication's method, on the main queue.
            unsafe {
                msg_send![app, replyToApplicationShouldTerminate: Bool::new(!quits.is_null())]
            }
        }
        let context = if quits {
            std::ptr::dangling_mut::<u8>().cast()
        } else {
            std::ptr::null_mut()
        };
        // SAFETY: the main queue lives as long as the process, and `reply` only compares its context with null.
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, context, reply) }
    }

    /// Whether the key press being handled is a held key repeating; `None` outside of one.
    pub fn key_is_repeat() -> Option<bool> {
        const KEY_DOWN: usize = 10; // NSEventTypeKeyDown
        let app = running_app()?;
        // SAFETY: NSApplication's and NSEvent's methods, on the main thread. `isARepeat` is for key events only.
        unsafe {
            let event: *mut AnyObject = msg_send![app, currentEvent];
            let event = event.as_ref()?;
            let kind: usize = msg_send![event, type];
            if kind != KEY_DOWN {
                return None;
            }
            let repeats: Bool = msg_send![event, isARepeat];
            Some(repeats.as_bool())
        }
    }

    /// The application, on its main thread; a test has none.
    fn running_app() -> Option<&'static AnyObject> {
        MainThreadMarker::new()?;
        let class = AnyClass::get(c"NSApplication")?;
        // SAFETY: a class method that gives the one application, which is never freed.
        unsafe {
            let app: *mut AnyObject = msg_send![class, sharedApplication];
            app.as_ref()
        }
    }
}
