//! Ports `ChromeConnector.swift`.

// Registers the native messaging host with Chrome (and Chromium) for this
// user: a small JSON manifest naming the host binary and the extension id(s)
// allowed to start it. Only an explicit "Connect" in the app writes it;
// "Disconnect" removes exactly that file.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use crate::bank_validator::BankError;
use crate::demo_mode::DemoRoot;
use crate::distribution_channel::DistributionChannel;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChromeConnectorBrowser {
    Chrome,
    Chromium,
}

impl ChromeConnectorBrowser {
    pub const ALL_CASES: [Self; 2] = [Self::Chrome, Self::Chromium];

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Chrome => "Google Chrome",
            Self::Chromium => "Chromium",
        }
    }

    /// Relative to `ChromeConnector::application_support`.
    pub(crate) fn hosts_directory(self) -> PathBuf {
        PathBuf::from(self.profile_directory()).join("NativeMessagingHosts")
    }

    /// The browser's profile root; its presence means the browser has been run.
    pub(crate) fn profile_directory(self) -> &'static str {
        match self {
            Self::Chrome if cfg!(target_os = "macos") => "Google/Chrome",
            Self::Chrome => "google-chrome",
            Self::Chromium if cfg!(target_os = "macos") => "Chromium",
            Self::Chromium => "chromium",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChromeConnectorStatus {
    BrowserNotFound,
    NotConnected,
    Connected,
    /// A manifest exists but names another binary or extension (the app moved, or the id changed); the text says which.
    Stale(String),
    /// Mac App Store sandboxed build: writing to Chrome's NativeMessagingHosts folder is unsupported.
    UnsupportedInSandbox,
    /// Windows, where a host is registered in the registry: not offered yet.
    UnsupportedOnThisSystem,
}

#[derive(Clone, Debug)]
pub struct ChromeConnector {
    /// The folder the browsers keep their profiles under: `~/Library/Application Support`, or `~/.config` on Linux.
    pub application_support: PathBuf,
    pub host_binary: PathBuf,
    pub channel: DistributionChannel,
}

impl ChromeConnector {
    pub const HOST_NAME: &'static str = "dev.vbcr.vani_apply";
    /// The id Chrome derives from the public key in extension/static/chrome-key.json (local unpacked build).
    pub const DEFAULT_EXTENSION_ID: &'static str = "clhaobdmkmapebgnmpcfmakbfakmgfip";
    /// The Chrome Web Store-assigned extension id once published (`None` until a store listing is live).
    pub const STORE_EXTENSION_ID: Option<&'static str> = None;

    /// True when this build can write Chrome's NativeMessagingHosts manifest.
    /// Sandboxed Mac App Store builds cannot write outside their container without user grants.
    /// Windows builds cannot either: the registry is not written yet.
    pub fn is_supported(channel: DistributionChannel) -> bool {
        !cfg!(windows) && channel != DistributionChannel::MacAppStore
    }

    pub fn new(
        application_support: PathBuf,
        host_binary: PathBuf,
        channel: DistributionChannel,
    ) -> Self {
        Self {
            application_support,
            host_binary,
            channel,
        }
    }

    pub fn for_current_user(
        host_binary: PathBuf,
        channel: DistributionChannel,
        demo: Option<&DemoRoot>,
    ) -> Self {
        let home = demo.map_or_else(crate::app_group::home_directory, DemoRoot::home);
        let support = if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".config"
        };
        Self::new(home.join(support), host_binary, channel)
    }

    pub fn manifest_url(&self, browser: ChromeConnectorBrowser) -> PathBuf {
        self.application_support
            .join(browser.hosts_directory())
            .join(format!("{}.json", Self::HOST_NAME))
    }

    pub fn is_valid_extension_id(id: &str) -> bool {
        id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
    }

    /// Combines the primary/custom extension id, the published Chrome Web Store id (if configured),
    /// and the unpacked developer id (`DEFAULT_EXTENSION_ID`), deduplicated in order.
    pub fn resolved_extension_ids(primary: Option<&str>, include_default: bool) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let default = include_default.then_some(Self::DEFAULT_EXTENSION_ID);
        for id in [primary, Self::STORE_EXTENSION_ID, default]
            .into_iter()
            .flatten()
        {
            if !id.is_empty() && !out.iter().any(|o| o == id) {
                out.push(id.to_owned());
            }
        }
        out
    }

    /// Validates every extension id with `is_valid_extension_id` and returns deduplicated `chrome-extension://<id>/` origins.
    pub fn allowed_origins(extension_ids: &[String]) -> Result<Vec<String>, BankError> {
        if extension_ids.is_empty() {
            return Err(BankError::new(
                "at least one Chrome extension id is required",
                None,
            ));
        }
        let mut origins = Vec::new();
        for id in extension_ids {
            if !Self::is_valid_extension_id(id) {
                return Err(BankError::new(
                    format!("{id} is not a Chrome extension id"),
                    None,
                ));
            }
            let origin = format!("chrome-extension://{id}/");
            if !origins.contains(&origin) {
                origins.push(origin);
            }
        }
        Ok(origins)
    }

    pub fn manifest(&self, extension_ids: &[String]) -> Result<Vec<u8>, BankError> {
        let origins = Self::allowed_origins(extension_ids)?;
        // A path that is not UTF-8 cannot be written in the manifest; a mangled one would name nothing.
        let path = self.host_binary.to_str().ok_or_else(|| {
            BankError::new(
                "the browser helper's path is not valid text; move Vani Apply",
                None,
            )
        })?;
        let manifest = json!({
            "allowed_origins": origins,
            "description": "Vani Apply answer bank",
            "name": Self::HOST_NAME,
            "path": path,
            "type": "stdio",
        });
        serde_json::to_vec_pretty(&manifest).map_err(|e| BankError::new(e.to_string(), None))
    }

    pub fn status(
        &self,
        browser: ChromeConnectorBrowser,
        extension_ids: &[String],
    ) -> ChromeConnectorStatus {
        use ChromeConnectorStatus::*;
        if cfg!(windows) {
            return UnsupportedOnThisSystem;
        }
        if !Self::is_supported(self.channel) {
            return UnsupportedInSandbox;
        }
        let stale = |why: &str| Stale(why.to_owned());
        let Ok(data) = std::fs::read(self.manifest_url(browser)) else {
            let profile = self.application_support.join(browser.profile_directory());
            return if profile.exists() {
                NotConnected
            } else {
                BrowserNotFound
            };
        };
        let Ok(Value::Object(manifest)) = serde_json::from_slice(&data) else {
            return stale("the host manifest is unreadable");
        };
        let path = manifest.get("path").and_then(Value::as_str);
        if path.is_none() || path != self.host_binary.to_str() {
            return stale("it points at another copy of the app");
        }
        let Ok(expected) = Self::allowed_origins(extension_ids) else {
            return stale("the configured extension id is invalid");
        };
        if manifest.get("allowed_origins") != Some(&json!(expected)) {
            return stale("it allows a different extension id");
        }
        if !is_executable(&self.host_binary) {
            return stale("the host binary is missing");
        }
        Connected
    }

    /// A refusal is a `BankError`; a folder or file that could not be written is its `std::io::Error`.
    pub fn connect(
        &self,
        browser: ChromeConnectorBrowser,
        extension_ids: &[String],
    ) -> anyhow::Result<()> {
        if !Self::is_supported(self.channel) {
            let why = if cfg!(windows) {
                "Connecting Chrome is not available on Windows yet."
            } else {
                "Chrome native messaging is not available in the Mac App Store version of Vani Apply. Download the notarized direct release from GitHub to connect Chrome."
            };
            return Err(BankError::new(why, None).into());
        }
        let data = self.manifest(extension_ids)?;
        let url = self.manifest_url(browser);
        if let Some(folder) = url.parent() {
            std::fs::create_dir_all(folder)?;
        }
        replace_file(&url, &data)?;
        Ok(())
    }

    /// Remove our manifest only; never anything else in that directory.
    pub fn disconnect(&self, browser: ChromeConnectorBrowser) -> std::io::Result<()> {
        if !Self::is_supported(self.channel) {
            return Ok(());
        }
        match std::fs::remove_file(self.manifest_url(browser)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }
}

/// Writes `data` beside `dest` (mode 0600) and renames it over, so no reader sees half a file.
pub(crate) fn replace_file(dest: &Path, data: &[u8]) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = dest.file_name().unwrap_or_default().to_owned();
    name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let temp = dest.with_file_name(name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&temp)
        .and_then(|mut f| f.write_all(data))
        .and_then(|()| std::fs::rename(&temp, dest));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// `FileManager.isExecutableFile`: a file this user may run.
pub(crate) fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `c` is a NUL-terminated string that outlives the call.
        path.is_file() && unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests;
