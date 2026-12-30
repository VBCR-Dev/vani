//! Ports `ScheduleToggle.swift`.

use std::fmt;

use crate::agent::sentence;
use crate::agent_launch::AgentLaunch;
use crate::drafting::{KEY_STORE, LOGIN_KEY_STORE, OPEN_ROUTER_SERVICE};
use crate::pipeline::PipelineStatusDaemon;
use crate::schedule_agent::ScheduleAgentBundleCopy;

/// What the Pipeline tab's "Run on schedule" switch says, as a function of three facts: what
/// the system says about the schedule agent's registration (SMAppService's status), the last failed
/// register or unregister, and the daemon as `vani status --json` reports it. Pure, so every
/// combination is tested without registering anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleToggle {
    /// Where the switch sits: on when the agent is registered or waiting for approval.
    pub is_on: bool,
    /// The switch can be flipped.
    pub is_enabled: bool,
    pub headline: String,
    pub detail: Option<String>,
    pub tone: ScheduleToggleTone,
    /// Offer System Settings > Login Items (an approval is waiting, or it can be turned off there).
    pub offers_login_items: bool,
    /// Offer to register again: registered, but no daemon has announced itself, which is what a
    /// replaced app bundle (launchd's copy of the job went stale) looks like.
    pub offers_repair: bool,
}

/// SMAppService's status, named here so a caller does not have to pass that type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleToggleRegistration {
    NotRegistered,
    Enabled,
    RequiresApproval,
    /// ServiceManagement has no record of the agent. That is also what it reports
    /// before the first registration. `copy` on `make` says whether this bundle can
    /// register it: only a missing plist means this copy has no schedule agent.
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleToggleTone {
    Normal,
    Warning,
    Problem,
}

impl ScheduleToggle {
    /// - `daemon`: the status read's daemon facet; `None` before the first read or from a vani that
    ///   does not report one.
    /// - `left_alone`: this copy was launched with -VaniApplyNoAgent YES.
    /// - `copy`: what `schedule_agent::inspect` said about this bundle (`Absent` when it was not asked).
    ///   ServiceManagement's `.notFound` describes the installed service, not the file, so an agent that has
    ///   never been registered reports it too. `Ready` is the same as `NotRegistered`
    ///   and the switch can register it. `Unusable` stays off and says why.
    pub fn make(
        registration: ScheduleToggleRegistration,
        error: Option<&str>,
        daemon: Option<&PipelineStatusDaemon>,
        left_alone: bool,
        copy: &ScheduleAgentBundleCopy,
    ) -> ScheduleToggle {
        use ScheduleToggleRegistration::*;
        let is_on = matches!(registration, Enabled | RequiresApproval);
        let plain = |on: bool, headline: &str, detail: Option<String>| ScheduleToggle {
            is_on: on,
            is_enabled: true,
            headline: headline.to_owned(),
            detail,
            tone: ScheduleToggleTone::Normal,
            offers_login_items: false,
            offers_repair: false,
        };
        if left_alone {
            let detail = format!(
                "This copy was launched with {} YES, so it never registers the schedule agent. Relaunch it without that argument.",
                AgentLaunch::ARGUMENT
            );
            return ScheduleToggle {
                is_enabled: false,
                ..plain(is_on, "Left alone on purpose", Some(detail))
            };
        }
        if let Some(error) = error.filter(|e| !e.is_empty()) {
            return ScheduleToggle {
                tone: ScheduleToggleTone::Problem,
                offers_login_items: true,
                ..plain(
                    is_on,
                    "Could not change the schedule agent",
                    Some(sentence(error)),
                )
            };
        }
        // A file that must not be registered disables the switch only while the agent is off.
        // An agent that is already on can still be turned off.
        if let (ScheduleAgentBundleCopy::Unusable(why), NotFound | NotRegistered) =
            (copy, registration)
        {
            return ScheduleToggle {
                is_enabled: false,
                tone: ScheduleToggleTone::Problem,
                ..plain(
                    false,
                    "This copy of the app cannot register the schedule agent",
                    Some(why.clone()),
                )
            };
        }
        // A never-registered agent and a bundle with no plist both come back `NotFound`.
        // The inspected bundle is what tells them apart; the system record is not.
        let registration = match (registration, copy) {
            (NotFound, ScheduleAgentBundleCopy::Ready) => NotRegistered,
            _ => registration,
        };
        match registration {
            NotFound => ScheduleToggle {
                is_enabled: false,
                tone: ScheduleToggleTone::Problem,
                ..plain(
                    false,
                    "This copy of the app has no schedule agent",
                    Some("Rebuild it with macos/scripts/bundle.sh.".to_owned()),
                )
            },
            RequiresApproval => ScheduleToggle {
                tone: ScheduleToggleTone::Warning,
                offers_login_items: true,
                ..plain(
                    true,
                    "Waiting for your approval",
                    Some("Allow Vani Apply in System Settings > General > Login Items & Extensions. Until then nothing fires the daily run.".to_owned()),
                )
            },
            NotRegistered if daemon.is_some_and(|d| d.running) => plain(
                false,
                "Off here, but a daemon is running",
                Some(format!("A daemon started elsewhere (a shell, a {} of your own) is keeping the schedule. Turning this on would start a second one, which the ledger lock refuses.", if cfg!(target_os = "macos") { "launchd agent" } else { "service" })),
            ),
            NotRegistered => plain(false, "Off", Some("Nothing fires the daily run unless you start it.".to_owned())),
            Enabled => {
                let Some(daemon) = daemon else {
                    return plain(true, "On", Some("Checking whether the daemon is running…".to_owned()));
                };
                if !daemon.ok {
                    return ScheduleToggle {
                        tone: ScheduleToggleTone::Warning,
                        ..plain(true, "On, but the daemon's state is unknown", daemon.reason.clone())
                    };
                }
                if !daemon.running {
                    let again = if cfg!(target_os = "macos") { "register again" } else { "turn this off and on" };
                    let next = format!("If this app was just replaced, {again}. Otherwise the daemon's log is logs/vani.err.log in Vani's state folder.");
                    let detail = match &daemon.reason {
                        Some(reason) => format!("{reason} {next}"),
                        None => next,
                    };
                    return ScheduleToggle {
                        tone: ScheduleToggleTone::Warning,
                        offers_login_items: true,
                        offers_repair: true,
                        ..plain(true, "On, but no daemon has started yet", Some(detail))
                    };
                }
                let pid = daemon.pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
                if let Some(model) = daemon.model.as_ref().filter(|m| !m.enabled) {
                    let detail = format!(
                        "{} Add it to the {LOGIN_KEY_STORE} (service {}); Settings can paste it there. A key that was missing is picked up by a restart the agent makes by itself; after a refused or unanswered {KEY_STORE} read, turn this off and on.",
                        model.reason.as_deref().unwrap_or("The decision key did not reach the daemon."),
                        model.service.as_deref().unwrap_or(OPEN_ROUTER_SERVICE)
                    );
                    return ScheduleToggle {
                        tone: ScheduleToggleTone::Warning,
                        ..plain(true, &format!("Keeping the schedule, with the decision model off{pid}"), Some(detail))
                    };
                }
                plain(true, &format!("Keeping the schedule{pid}"), None)
            }
        }
    }

    pub fn order(
        on: bool,
        repair: bool,
        status: ScheduleToggleRegistration,
    ) -> ScheduleToggleOrder {
        use ScheduleToggleRegistration::*;
        if !on {
            return match status {
                Enabled | RequiresApproval => ScheduleToggleOrder::Unregister,
                NotRegistered | NotFound => ScheduleToggleOrder::Leave,
            };
        }
        if repair {
            return ScheduleToggleOrder::Replace;
        }
        match status {
            NotRegistered | NotFound => ScheduleToggleOrder::Register,
            Enabled | RequiresApproval => ScheduleToggleOrder::Leave,
        }
    }
}

/// What to ask ServiceManagement. A service it has no record of (`NotFound`, which is
/// also never-registered) is not unregistered: that call fails with job-not-found and
/// used to stop the register that should have followed. Turning on an agent that is
/// already on does not register again (`already registered`). Repair replaces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleToggleOrder {
    Leave,
    Register,
    Unregister,
    Replace,
}

/// A ServiceManagement error, classified so a missing job and an already-registered
/// agent can be handled instead of shown as a failure. Any other domain is a message,
/// bounded, and is never treated as one of those two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleToggleFault {
    JobMissing,
    AlreadyRegistered,
    Message(String),
}

impl ScheduleToggleFault {
    /// SMAppServiceErrorDomain, which is macOS 15. On the macOS 14 deployment target
    /// the same error is reported as a message, not as job-missing.
    pub(crate) const SM_APP_SERVICE_ERROR_DOMAIN: &'static str = "SMAppServiceErrorDomain";
    /// kSMErrorJobNotFound.
    pub(crate) const SM_ERROR_JOB_NOT_FOUND: i64 = 6;
    /// kSMErrorAlreadyRegistered.
    pub(crate) const SM_ERROR_ALREADY_REGISTERED: i64 = 12;

    /// From an NSError's domain, code and localized description.
    pub fn classify(domain: &str, code: i64, description: &str) -> ScheduleToggleFault {
        if domain == Self::SM_APP_SERVICE_ERROR_DOMAIN {
            match code {
                Self::SM_ERROR_JOB_NOT_FOUND => return ScheduleToggleFault::JobMissing,
                Self::SM_ERROR_ALREADY_REGISTERED => return ScheduleToggleFault::AlreadyRegistered,
                _ => {}
            }
        }
        ScheduleToggleFault::Message(sentence(description))
    }

    pub fn text(&self) -> &str {
        match self {
            ScheduleToggleFault::JobMissing => "The schedule agent is not registered.",
            ScheduleToggleFault::AlreadyRegistered => "The schedule agent is already registered.",
            ScheduleToggleFault::Message(text) => text,
        }
    }
}

impl fmt::Display for ScheduleToggleFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl std::error::Error for ScheduleToggleFault {}

/// Bumps when a register or unregister starts and again just before it publishes.
/// A status read captures `current` and publishes only while `is_current` and the
/// toggle is not busy, so a read that started before the change cannot overwrite it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScheduleToggleEpoch {
    current: i64,
}

impl ScheduleToggleEpoch {
    pub fn new() -> ScheduleToggleEpoch {
        ScheduleToggleEpoch::default()
    }

    pub fn current(&self) -> i64 {
        self.current
    }

    pub fn begin(&mut self) -> i64 {
        self.current = self.current.wrapping_add(1);
        self.current
    }

    pub fn is_current(&self, token: i64) -> bool {
        token == self.current
    }
}

#[cfg(test)]
mod tests;
