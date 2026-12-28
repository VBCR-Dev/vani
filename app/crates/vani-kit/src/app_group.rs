//! Port of `macos/Sources/VaniApplyKit/AppGroup.swift`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::bank_validator::BankError;
use crate::demo_mode::DemoMode;
use crate::distribution_channel::DistributionChannel;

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
    DistributionChannel::info_value(DistributionChannel::TEAM_ID_INFO_PLIST_KEY, executable)
        .filter(|id| is_valid_team_id(id))
        .unwrap_or_else(|| DEFAULT_TEAM_ID.to_owned())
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
    group_container(group_id)
        .unwrap_or_else(|| home_group_container(group_id))
        .join("vani")
}

/// `~/Library/Group Containers/<group_id>`, where the container is when the system does not say.
fn home_group_container(group_id: &str) -> PathBuf {
    home_directory()
        .join("Library/Group Containers")
        .join(group_id)
}

/// The App Group container the system grants this process; None off the Mac.
fn group_container(group_id: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSFileManager, NSString};
        NSFileManager::defaultManager()
            .containerURLForSecurityApplicationGroupIdentifier(&NSString::from_str(group_id))?
            .to_file_path()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = group_id;
        None
    }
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
    if let Some(demo) = DemoMode::root() {
        return Ok(demo.store());
    }
    store_directory_for(
        &|name| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        },
        &home_directory(),
        group_container(&identifier()),
    )
}

/// `store_directory` outside a demo, for a process whose set, non-empty variables `var` reads and which the system grants `container`.
fn store_directory_for(
    var: &dyn Fn(&str) -> Option<PathBuf>,
    home: &Path,
    container: Option<PathBuf>,
) -> Result<PathBuf, BankError> {
    if let Some(dir) = var("VANI_APPLY_STORE_DIR") {
        // One folder, whatever this process's working directory becomes.
        return Ok(std::path::absolute(&dir).unwrap_or(dir));
    }
    let candidates = system_store_directories(var, home, container);
    candidates
        .iter()
        .find(|dir| is_usable_directory(dir) || make_private_directory(dir).is_ok())
        .cloned()
        .ok_or_else(|| {
            BankError::new(
                if cfg!(target_os = "macos") {
                    format!(
                        "App Group container {} is unavailable and no writable store directory could be resolved",
                        identifier()
                    )
                } else {
                    "no writable store directory could be resolved".to_owned()
                },
                None,
            )
        })
}

/// Where the store may be on this system, the first choice first.
fn system_store_directories(
    var: &dyn Fn(&str) -> Option<PathBuf>,
    home: &Path,
    container: Option<PathBuf>,
) -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        let mut dirs: Vec<PathBuf> = container
            .into_iter()
            .map(|c| c.join("apply"))
            .collect();
        dirs.push(
            home.join("Library/Group Containers")
                .join(identifier())
                .join("apply"),
        );
        dirs.push(home.join("Library/Application Support/Vani/apply"));
        dirs
    } else if cfg!(windows) {
        let local = var("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
        vec![local.join("Vani").join("apply")]
    } else {
        // The XDG spec says a relative value is invalid and must be ignored.
        let data = var("XDG_DATA_HOME")
            .filter(|d| d.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"));
        vec![data.join("vani/apply")]
    }
}

fn is_usable_directory(path: &Path) -> bool {
    path.is_dir() && is_writable(path)
}

#[cfg(unix)]
fn is_writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        // SAFETY: the pointer is to a NUL-terminated string that outlives the call.
        .is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::W_OK) } == 0)
}

/// The read-only attribute says nothing about a folder on Windows; its access list is asked by the first write.
#[cfg(not(unix))]
fn is_writable(_path: &Path) -> bool {
    true
}

/// `path` and its missing parents, each made 0700 where the system has modes.
pub(crate) fn make_private_directory(path: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// The user's home folder (`NSHomeDirectory()`), the one the paths above and `vani`'s are under.
pub fn home_directory() -> PathBuf {
    // Not $HOME on the Mac: a sandboxed app's home is its container.
    #[cfg(target_os = "macos")]
    {
        PathBuf::from(objc2_foundation::NSHomeDirectory().to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::env::home_dir()
            .filter(|h| !h.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("/"))
    }
}

#[cfg(test)]
mod tests;
