//! Port of `macos/Sources/VaniApplyKit/DistributionChannel.swift`.

use std::collections::BTreeMap;
use std::path::Path;

/// Whether this is the Mac App Store build (Swift's `MAC_APP_STORE` compilation condition): set by
/// building with the `MAC_APP_STORE` environment variable, so it is fixed in the binary.
pub(crate) const MAC_APP_STORE: bool = option_env!("MAC_APP_STORE").is_some();

/// How this copy of Vani Apply is distributed.
///
/// - `Direct`: Developer ID or local development build, and every build off the Mac. Unsandboxed;
///   writes Chrome's NativeMessagingHosts manifest and defaults Vani config/state to vani's own
///   default folders.
/// - `MacAppStore`: App Sandbox build for the Mac App Store. Defaults Vani
///   config/state to the shared App Group container, uses security-scoped
///   bookmarks for user-selected external paths, and gates Chrome native
///   messaging writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DistributionChannel {
    Direct,
    MacAppStore,
}

impl DistributionChannel {
    pub const INFO_PLIST_KEY: &'static str = "VaniDistributionChannel";
    pub const TEAM_ID_INFO_PLIST_KEY: &'static str = "VaniTeamID";

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::MacAppStore => "mas",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<Self> {
        [Self::Direct, Self::MacAppStore]
            .into_iter()
            .find(|c| c.raw_value() == raw)
    }

    /// The distribution channel of this build.
    pub fn current() -> Self {
        if MAC_APP_STORE {
            Self::MacAppStore
        } else {
            Self::resolve(std::env::current_exe().ok().as_deref())
        }
    }

    /// Resolves the distribution channel from the `Info.plist` of the `.app` that holds
    /// `executable`, defaulting to `Direct`.
    pub fn resolve(executable: Option<&Path>) -> Self {
        Self::info_value(Self::INFO_PLIST_KEY, executable)
            .and_then(|raw| Self::from_raw_value(&raw.to_lowercase()))
            .unwrap_or(Self::Direct)
    }

    /// True when the current process is actually executing inside macOS App Sandbox.
    /// `environment` is this process's, unless a test passes its own.
    pub fn is_sandboxed(environment: &BTreeMap<String, String>) -> bool {
        environment
            .get("APP_SANDBOX_CONTAINER_ID")
            .is_some_and(|id| !id.is_empty())
    }

    /// Reads a non-empty string value, trimmed, from the `Contents/Info.plist` of the `.app` that
    /// holds `executable` (the app's own program, or a bare helper in `Contents/Helpers/` or
    /// `Contents/MacOS/`). None on a system without application bundles.
    pub fn info_value(key: &str, executable: Option<&Path>) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            let app = enclosing_app(executable?)?;
            let info = plist::Value::from_file(app.join("Contents/Info.plist")).ok()?;
            let value = info.as_dictionary()?.get(key)?.as_string()?.trim();
            (!value.is_empty()).then(|| value.to_owned())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (key, executable);
            None
        }
    }
}

/// The `.app` folder that holds `executable`, links resolved, at most eight levels up.
#[cfg(any(target_os = "macos", test))]
fn enclosing_app(executable: &Path) -> Option<std::path::PathBuf> {
    let path = executable
        .canonicalize()
        .unwrap_or_else(|_| executable.to_owned());
    path.ancestors()
        .take(8)
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_owned)
}

#[cfg(test)]
mod tests;
