//! Port of `macos/Sources/VaniApplyKit/AppGroup.swift`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::bank_validator::BankError;

/// Default Apple Developer Team ID; a build for another team sets `VaniTeamID`
/// in the signed `Info.plist` (stamped by `macos/scripts/bundle.sh` from
/// `VANI_TEAM_ID`). There is no runtime (environment) override: the team ID
/// is the agent's XPC client requirement (AgentConstants.clientRequirement),
/// so it may come only from the sealed bundle.
pub const DEFAULT_TEAM_ID: &str = "HAUHVD8M37";
pub const GROUP_SUFFIX: &str = "dev.vbcr.vani";

/// The Team ID named by the Info.plist of the `.app` that holds `executable`, else the default.
/// A value that is not a 10-character alphanumeric Team ID reads as the default.
pub fn resolve_team_id(executable: Option<&Path>) -> String {
    let _ = executable;
    todo!()
}

pub(crate) fn is_valid_team_id(s: &str) -> bool {
    s.len() == 10 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Resolved once per process: helpers without their own Info.plist read the enclosing app's from disk.
pub fn team_id() -> &'static str {
    static TEAM_ID: OnceLock<String> = OnceLock::new();
    TEAM_ID.get_or_init(|| resolve_team_id(std::env::current_exe().ok().as_deref()))
}

/// Team-ID-prefixed, so macOS 15+ grants the container without a provisioning profile
/// on direct builds and App Sandbox shares it across the app, extension, and agents.
pub fn identifier() -> String {
    format!("{}.{GROUP_SUFFIX}", team_id())
}

/// `<group container>/vani`, where sandboxed Mac App Store builds store
/// Vani's default `config.json` and `state/` directory so the containing app,
/// login agents, and embedded `vani` helper share one writable location.
/// Only a Mac App Store build asks for it.
pub fn vani_directory(group_id: &str) -> PathBuf {
    let _ = group_id;
    todo!()
}

/// Where the bank and the activity log live. A demo's own store first, then the
/// VANI_APPLY_STORE_DIR environment variable, then the system's place for it:
/// - macOS: `<group container>/apply`, falling back to
///   ~/Library/Group Containers/<identifier>/apply or Application Support when the binary is not
///   signed with the App Group entitlement (e.g. dev/test builds).
/// - Linux: `$XDG_DATA_HOME/vani/apply`, else `~/.local/share/vani/apply`.
/// - Windows: `%LocalAppData%\Vani\apply`.
///
/// A folder made here is 0700.
pub fn store_directory() -> Result<PathBuf, BankError> {
    todo!()
}

/// The user's home folder (`NSHomeDirectory()`), the one the paths above and `vani`'s are under.
pub(crate) fn home_directory() -> PathBuf {
    todo!()
}
