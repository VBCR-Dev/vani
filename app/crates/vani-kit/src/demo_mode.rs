//! Port of `macos/Sources/VaniApplyKit/DemoMode.swift`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use unicode_segmentation::UnicodeSegmentation;

use crate::app_group::make_private_directory;
use crate::bank_validator::prefix_characters;
use crate::distribution_channel::MAC_APP_STORE;
use crate::vani_process::os_error_text;

#[cfg(unix)]
pub(crate) const SOCKET_PATH_LIMIT: &str = if cfg!(target_os = "macos") {
    "macOS allows"
} else {
    "the limit is"
};

/// The demo's program off the Mac (PORTING.md, "Decisions").
#[cfg(any(not(target_os = "macos"), test))]
const DEMO_EXECUTABLE: &str = "vani-apply-demo";

#[cfg(any(not(target_os = "macos"), test))]
fn bundle_id_of_executable(executable: &Path) -> Option<String> {
    (executable.file_stem()? == DEMO_EXECUTABLE).then(|| DemoMode::BUNDLE_ID.to_owned())
}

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
        let no = |why: String| Err(DemoRefusal::new(why));
        if !path.starts_with('/') {
            return no("the demo root must be an absolute path".into());
        }
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() || parts.contains(&"..") || parts.contains(&".") || path.contains('\0')
        {
            return no("the demo root must be a plain path without . or .. parts".into());
        }
        let clean = format!("/{}", parts.join("/"));
        let root = DemoRoot::new(PathBuf::from(&clean));
        #[cfg(not(unix))]
        {
            let _ = uid;
            no("a demo needs macOS or Linux".into())
        }
        #[cfg(unix)]
        {
            use std::io::Read;
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            let st = match std::fs::symlink_metadata(&clean) {
                Ok(st) => st,
                Err(e) => return no(format!("{clean}: {}", os_error_text(&e))),
            };
            if !st.is_dir() {
                return no(format!("{clean} is not a real directory"));
            }
            if st.uid() != uid {
                return no(format!("{clean} is not owned by this user"));
            }
            if st.mode() & 0o7777 != 0o700 {
                return no(format!("{clean} must have mode 0700"));
            }
            let bytes = root.socket().as_os_str().len();
            if bytes > Self::MAX_SOCKET_PATH_BYTES {
                return no(format!(
                    "the control socket path is {bytes} bytes; {SOCKET_PATH_LIMIT} {}, so choose a shorter demo root",
                    Self::MAX_SOCKET_PATH_BYTES
                ));
            }
            let marker = format!("{clean}/{}", Self::MARKER_NAME);
            // Non-blocking, so a pipe nobody writes to cannot hang the launch.
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&marker);
            let Ok(file) = file else {
                return no(format!(
                    "{marker} is missing or is a link, so this is not a demo root"
                ));
            };
            if !file
                .metadata()
                .is_ok_and(|st| st.is_file() && st.uid() == uid)
            {
                return no(format!("{marker} is not a regular file owned by this user"));
            }
            let mut data = Vec::new();
            let read = file.take(1025).read_to_end(&mut data);
            let version =
                serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&data)
                    .ok()
                    .and_then(|m| crate::bank_validator::strict_int(m.get("version")));
            if read.is_err() || data.len() > 1024 || version != Some(1) {
                return no(format!("{marker} is not {{\"version\":1}}"));
            }
            Ok(root)
        }
    }

    pub fn is_valid_file_name(name: &str) -> bool {
        let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        name.len() <= 64
            && name.bytes().next().is_some_and(alnum)
            && name
                .bytes()
                .all(|b| alnum(b) || matches!(b, b'.' | b'_' | b'-'))
    }

    /// A file in `out/`, which is made when absent and refused when it is a link.
    pub fn out_file(&self, name: &str) -> Result<PathBuf, DemoRefusal> {
        if !Self::is_valid_file_name(name) {
            return Err(DemoRefusal::new(format!(
                "{} is not a valid file name",
                prefix_characters(name, 80)
            )));
        }
        let out = self.out();
        if let Err(e) = make_private_directory(&out)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(DemoRefusal::new(format!(
                "cannot make {}: {}",
                out.display(),
                os_error_text(&e)
            )));
        }
        let real = std::fs::symlink_metadata(&out).is_ok_and(|st| {
            #[cfg(unix)]
            let ours = std::os::unix::fs::MetadataExt::uid(&st) == current_uid();
            #[cfg(not(unix))]
            let ours = true;
            st.is_dir() && ours
        });
        if !real {
            return Err(DemoRefusal::new(format!(
                "{} is not a real directory owned by this user",
                out.display()
            )));
        }
        Ok(out.join(name))
    }

    /// Where an export the owner would have named in a save panel goes: the suggested name made safe, with a
    /// number when it is taken, so a demo never overwrites an earlier take.
    pub fn export_file(&self, suggested: &str) -> Result<PathBuf, DemoRefusal> {
        let lowered = suggested.to_lowercase();
        let safe: String = lowered
            .graphemes(true)
            .map(|c| match c.as_bytes() {
                &[b] if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') => b as char,
                _ => '-',
            })
            .skip_while(|c| !c.is_ascii_alphanumeric())
            .take(50)
            .collect();
        let base = if safe.is_empty() { "export" } else { &safe };
        let (stem, extension) = match base.rsplit_once('.') {
            Some((stem, extension)) if !extension.is_empty() => (stem, format!(".{extension}")),
            _ => (base.trim_end_matches('.'), String::new()),
        };
        for n in 1..=999 {
            let name = if n == 1 {
                base.to_owned()
            } else {
                format!("{stem}-{n}{extension}")
            };
            let file = self.out_file(&name)?;
            if std::fs::symlink_metadata(&file).is_err() {
                return Ok(file);
            }
        }
        Err(DemoRefusal::new(format!(
            "{} already holds 999 files named {base}",
            self.out().display()
        )))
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
        if bundle_id != Some(Self::BUNDLE_ID) {
            return Self::Off;
        }
        let mut at = arguments
            .iter()
            .enumerate()
            .filter(|(_, a)| *a == Self::ARGUMENT)
            .map(|(i, _)| i);
        let path = match (at.next(), at.next()) {
            (Some(i), None) => arguments.get(i + 1),
            _ => None,
        };
        let Some(path) = path else {
            return Self::Refused(DemoRefusal::new(format!(
                "the demo app needs {} <absolute demo root> exactly once",
                Self::ARGUMENT
            )));
        };
        match DemoRoot::validate(path, current_uid()) {
            Ok(root) => Self::Active(root),
            Err(why) => Self::Refused(why),
        }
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
        let Some(demo) = demo else {
            return text.to_owned();
        };
        let path = demo.url.to_string_lossy();
        // On the Mac /tmp and /var are links into /private, and either name can come back from a tool.
        let bare = path
            .strip_prefix("/private")
            .filter(|rest| rest.starts_with('/'))
            .unwrap_or(&path);
        let private = format!("/private{bare}");
        [
            (private.as_str(), Self::SHOWN_ROOT),
            (bare, Self::SHOWN_ROOT),
            (home, "~"),
        ]
        .into_iter()
        .filter(|(long, _)| long.chars().nth(1).is_some())
        .fold(text.to_owned(), |out, (long, short)| {
            out.replace(long, short)
        })
    }

    /// Starts a demo as a first launch: the app's own settings on this computer (which filters are on, what was
    /// announced) would otherwise come from the last demo, of whatever root, into the next video. Call it before
    /// anything reads one. `defaults` is the file those settings are kept in. Outside a demo it touches nothing.
    pub fn start_fresh(demo: Option<&DemoRoot>, defaults: &Path) {
        if demo.is_some() {
            // Absent is as good as removed; a folder there is not the settings file.
            let _ = std::fs::remove_file(defaults);
        }
    }
}

/// `DemoMode::root`, for the callers that only ask whether this is a demo.
pub fn root() -> Option<&'static DemoRoot> {
    DemoMode::root()
}

/// `CFBundleIdentifier` of the running app; None for a program outside a bundle. Off the Mac there are no
/// bundles, and the demo is the executable named `DEMO_EXECUTABLE`.
fn bundle_id() -> Option<String> {
    #[cfg(not(target_os = "macos"))]
    return bundle_id_of_executable(&std::env::current_exe().ok()?);
    #[cfg(target_os = "macos")]
    crate::distribution_channel::DistributionChannel::info_value(
        "CFBundleIdentifier",
        std::env::current_exe().ok().as_deref(),
    )
}

#[cfg(test)]
pub(crate) mod tests;
