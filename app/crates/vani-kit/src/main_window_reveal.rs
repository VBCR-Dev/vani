//! Port of `macos/Sources/VaniApplyKit/MainWindowReveal.swift`.

use std::rc::Rc;

/// How a notification click brings the main window up. The app keeps running
/// after its window is closed, so it can announce runs, and a click must then
/// reopen the window rather than look for one to bring forward.
/// Used on the UI thread only, so its closures may hold window handles.
#[derive(Clone)]
pub struct MainWindowReveal {
    /// Opens the main window, or brings it forward when it is open; captured once the app can open one.
    pub open: Option<Rc<dyn Fn()>>,
    /// Brings an already open window forward; false when there is none.
    pub bring_forward: Rc<dyn Fn() -> bool>,
}

/// What the reveal did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainWindowRevealOutcome {
    /// The window was opened, or brought forward if it was open.
    Opened,
    /// No opener was captured yet; an open window was brought forward.
    BroughtForward,
    /// No opener, and no open window to bring forward.
    NoWindow,
}

impl MainWindowReveal {
    pub fn new(open: Option<Rc<dyn Fn()>>, bring_forward: Rc<dyn Fn() -> bool>) -> Self {
        Self {
            open,
            bring_forward,
        }
    }

    /// Prefers the opener, which works whether or not the window is open.
    /// Without one (a click that launched the app, before any view appeared)
    /// it falls back to the window being opened at launch.
    pub fn reveal(&self) -> MainWindowRevealOutcome {
        if let Some(open) = &self.open {
            open();
            return MainWindowRevealOutcome::Opened;
        }
        if (self.bring_forward)() {
            MainWindowRevealOutcome::BroughtForward
        } else {
            MainWindowRevealOutcome::NoWindow
        }
    }
}

#[cfg(test)]
mod tests;
