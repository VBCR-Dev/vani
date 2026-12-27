//! Ports `ScheduleToggle.swift`.

use std::fmt;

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
        let _ = (registration, error, daemon, left_alone, copy);
        todo!()
    }

    pub fn order(on: bool, repair: bool, status: ScheduleToggleRegistration) -> ScheduleToggleOrder {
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
        ScheduleToggleFault::Message(crate::agent::sentence(description))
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
