//! Port of `macos/Sources/VaniApplyKit/DemoMode.swift`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::distribution_channel::MAC_APP_STORE;

/// The folder a demo run lives in: everything the demo app and its children read or write is under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoRoot {
    pub url: PathBuf,
}

impl DemoRoot {
    pub const MARKER_NAME: &'static str = ".vani-demo";
    /// macOS's sockaddr_un.sun_path holds 104 bytes with its NUL; Linux allows more, but one bound
    /// keeps a root usable on both.
    pub const MAX_SOCKET_PATH_BYTES: usize = 103;

    pub(crate) fn new(url: PathBuf) -> Self {
        Self { url }
    }

    pub fn store(&self) -> PathBuf {
        self.url.join("store")
    }

    pub fn config(&self) -> PathBuf {
        self.url.join("config.json")
    }

    pub fn state(&self) -> PathBuf {
        self.url.join("state")
    }

    pub fn home(&self) -> PathBuf {
        self.url.join("home")
    }

    pub fn vani(&self) -> PathBuf {
        self.url.join("bin").join("vani")
    }

    pub fn socket(&self) -> PathBuf {
        self.url.join("control.sock")
    }

    pub fn out(&self) -> PathBuf {
        self.url.join("out")
    }

    /// The app's and its children's temporary files, which would otherwise share folders with the owner's app.
    pub fn temp(&self) -> PathBuf {
        self.home().join("tmp")
    }

    /// The path as a root, or why it is not one. The directory and its marker are looked at with lstat, so a
    /// link can never stand in for either. `uid` is this user's (`current_uid`) unless a test passes another.
    pub fn validate(path: &str, uid: u32) -> Result<DemoRoot, DemoRefusal> {
        let _ = (path, uid);
        todo!()
    }

    pub fn is_valid_file_name(name: &str) -> bool {
        let _ = name;
        todo!()
    }

    /// A file in `out/`, which is made when absent and refused when it is a link.
    pub fn out_file(&self, name: &str) -> Result<PathBuf, DemoRefusal> {
        let _ = name;
        todo!()
    }

    /// Where an export the owner would have named in a save panel goes: the suggested name made safe, with a
    /// number when it is taken, so a demo never overwrites an earlier take.
    pub fn export_file(&self, suggested: &str) -> Result<PathBuf, DemoRefusal> {
        let _ = suggested;
        todo!()
    }
}

/// `getuid()`; 0 on a system that has no user ids, where no demo root validates.
pub(crate) fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: getuid has no preconditions and cannot fail.
        unsafe { libc::getuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoRefusal {
    pub description: String,
}

impl DemoRefusal {
    pub fn new(why: impl Into<String>) -> Self {
        Self {
            description: why.into(),
        }
    }
}

impl fmt::Display for DemoRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.description)
    }
}

impl std::error::Error for DemoRefusal {}

/// Whether this process is the demo app. The one policy every isolation seam asks (`DemoMode::root`): None means
/// the app behaves exactly as shipped. Decided once from the bundle id and argv, so nothing can turn it on or
/// off later, and compiled out of the Mac App Store build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemoMode {
    Off,
    Active(DemoRoot),
    /// The demo bundle without a usable root. It must exit: falling back would show the owner's data.
    Refused(DemoRefusal),
}

impl DemoMode {
    pub const BUNDLE_ID: &'static str = "dev.vbcr.vani.apply.demo";
    pub const ARGUMENT: &'static str = "-VaniApplyDemo";
    /// What a demo calls its root on screen; vani-demo's shim writes the same (shownRoot in cmd/vani-demo/scrub.go).
    pub const SHOWN_ROOT: &'static str = "~/Vani Demo";
    /// Stands in for every key a demo would read: the shim never spends one, and the Keychain is never asked.
    pub(crate) const PLACEHOLDER_KEY: &'static str = "demo-placeholder";

    pub fn current() -> &'static DemoMode {
        static CURRENT: OnceLock<DemoMode> = OnceLock::new();
        CURRENT.get_or_init(|| {
            if MAC_APP_STORE {
                return DemoMode::Off;
            }
            let arguments: Vec<String> = std::env::args_os()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            DemoMode::resolve(bundle_id().as_deref(), &arguments)
        })
    }

    /// The root of the running demo, or None in every other process.
    pub fn root() -> Option<&'static DemoRoot> {
        match Self::current() {
            Self::Active(root) => Some(root),
            _ => None,
        }
    }

    pub fn resolve(bundle_id: Option<&str>, arguments: &[String]) -> DemoMode {
        let _ = (bundle_id, arguments);
        todo!()
    }

    /// Ends a demo bundle that has no usable root, before anything is read. Call it first in `main`.
    pub fn exit_if_refused() {
        if let Self::Refused(why) = Self::current() {
            eprintln!("Vani Apply Demo: {why}");
            std::process::exit(78); // EX_CONFIG
        }
    }

    /// `text` as the app may show it. A demo is filmed for the public, and the path of its root or of the home folder
    /// has the owner's name in it. Outside a demo (`demo` is None) it is the text itself.
    pub fn shown(text: &str, demo: Option<&DemoRoot>, home: &str) -> String {
        let _ = (text, demo, home);
        todo!()
    }

    /// Starts a demo as a first launch: the app's own settings on this computer (which filters are on, what was
    /// announced) would otherwise come from the last demo, of whatever root, into the next video. Call it before
    /// anything reads one. `defaults` is the file those settings are kept in. Outside a demo it touches nothing.
    pub fn start_fresh(demo: Option<&DemoRoot>, defaults: &Path) {
        let _ = (demo, defaults);
        todo!()
    }
}

/// `DemoMode::root`, for the callers that only ask whether this is a demo.
pub fn root() -> Option<&'static DemoRoot> {
    DemoMode::root()
}

/// `CFBundleIdentifier` of the running app; None for a program outside a bundle and off the Mac.
fn bundle_id() -> Option<String> {
    crate::distribution_channel::DistributionChannel::info_value(
        "CFBundleIdentifier",
        std::env::current_exe().ok().as_deref(),
    )
}
