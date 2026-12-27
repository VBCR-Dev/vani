//! Ports `ChromeConnector.swift`.

// Registers the native messaging host with Chrome (and Chromium) for this
// user: a small JSON manifest naming the host binary and the extension id(s)
// allowed to start it. Only an explicit "Connect" in the app writes it;
// "Disconnect" removes exactly that file.

use std::path::PathBuf;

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
        _host_binary: PathBuf,
        _channel: DistributionChannel,
        _demo: Option<&DemoRoot>,
    ) -> Self {
        todo!()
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
    pub fn resolved_extension_ids(_primary: Option<&str>, _include_default: bool) -> Vec<String> {
        todo!()
    }

    /// Validates every extension id with `is_valid_extension_id` and returns deduplicated `chrome-extension://<id>/` origins.
    pub fn allowed_origins(_extension_ids: &[String]) -> Result<Vec<String>, BankError> {
        todo!()
    }

    pub fn manifest(&self, _extension_ids: &[String]) -> Result<Vec<u8>, BankError> {
        todo!()
    }

    pub fn status(
        &self,
        _browser: ChromeConnectorBrowser,
        _extension_ids: &[String],
    ) -> ChromeConnectorStatus {
        todo!()
    }

    /// A refusal is a `BankError`; a folder or file that could not be written is its `std::io::Error`.
    pub fn connect(
        &self,
        _browser: ChromeConnectorBrowser,
        _extension_ids: &[String],
    ) -> anyhow::Result<()> {
        todo!()
    }

    /// Remove our manifest only; never anything else in that directory.
    pub fn disconnect(&self, _browser: ChromeConnectorBrowser) -> std::io::Result<()> {
        todo!()
    }
}
