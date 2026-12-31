//! Ports `AgentLaunch.swift`.

use unicode_segmentation::UnicodeSegmentation;

use crate::agent::is_newline;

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
        let args = arguments.get(1..).unwrap_or_default();
        let cut = |text: &str, max: usize| {
            let mut graphemes = text.grapheme_indices(true);
            match graphemes.nth(max) {
                Some((end, _)) => format!("{}…", &text[..end]),
                None => text.to_owned(),
            }
        };
        let argument = Self::ARGUMENT;
        let Some(i) = args.iter().rposition(|a| a == argument) else {
            // A near miss (-VaniApplyNoAgent=YES, -vaniapplynoagent) is a rig that meant it.
            let miss = args
                .iter()
                .find(|a| a.to_lowercase().starts_with(&argument.to_lowercase()));
            let problem = miss.map(|miss| {
                format!(
                    "\"{}\" is not {argument} YES. Registering the login agent.",
                    cut(miss, 60)
                )
            });
            return (AgentLaunch::Register, problem);
        };
        let Some(value) = args.get(i + 1).filter(|v| !v.starts_with('-')) else {
            let problem = format!(
                "{argument} has no value; give YES to leave the login agent alone. Registering it."
            );
            return (AgentLaunch::Register, Some(problem));
        };
        // Spaces and tabs only: a value with a line break in it is not one this app was given on purpose.
        let trimmed =
            value.trim_matches(|c: char| c == '\t' || (c.is_whitespace() && !is_newline(c)));
        match trimmed.to_lowercase().as_str() {
            "yes" | "true" | "1" => (AgentLaunch::LeaveAlone, None),
            "no" | "false" | "0" => (AgentLaunch::Register, None),
            _ => {
                let problem = format!(
                    "{argument} \"{}\" is not YES or NO. Registering the login agent.",
                    cut(value, 40)
                );
                (AgentLaunch::Register, Some(problem))
            }
        }
    }
}

#[cfg(test)]
mod tests;
