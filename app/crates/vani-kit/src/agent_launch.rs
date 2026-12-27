//! Ports `AgentLaunch.swift`.

/// Whether this launch of the app registers the shared login agent.
///
/// The agent's launchd job is one per user, and the last copy of Vani Apply to
/// register owns it: Safari and Chrome then run that copy's `vani`. A screenshot
/// or fixture rig is built with the real bundle id and agent plist, so launching
/// it would take the agent over. A rig launches with `-VaniApplyNoAgent YES`
/// (`open -n "Vani Apply.app" --args -VaniApplyNoAgent YES`) and leaves the agent
/// to whichever copy registered it.
///
/// It is read from the launch arguments only, never from saved settings: a rig has
/// the owner's bundle id, so a persisted default would stop the owner's own app
/// from registering, with nothing on screen to say why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentLaunch {
    /// Register the agent, and repair or take back a stale registration.
    Register,
    /// Leave the agent alone on purpose.
    LeaveAlone,
}

impl AgentLaunch {
    pub const ARGUMENT: &'static str = "-VaniApplyNoAgent";

    /// Read the switch from `arguments` (the process's, executable first): the mode, and the problem to report.
    /// Only YES, TRUE or 1 (any case) leaves the agent alone; NO, FALSE or 0
    /// registers. The last occurrence wins, as in UserDefaults' argument domain.
    /// Anything else (no value, an empty or unknown one) registers, and the problem
    /// says why, so a mistyped rig launch is reported rather than looking like the
    /// owner's app.
    pub fn from(arguments: &[String]) -> (AgentLaunch, Option<String>) {
        let _ = arguments;
        todo!()
    }
}
