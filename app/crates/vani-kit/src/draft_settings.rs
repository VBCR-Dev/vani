//! Port of `macos/Sources/VaniApplyKit/DraftSettings.swift`, with the clients other Swift files add
//! to `DraftSettings` in extensions.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::de::{DeserializeOwned, Error as _};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::bank_store::{PathProbeLeaf, is_absent, leaf};
use crate::bank_validator::BankError;
use crate::contacts::{JarvisLocation, JarvisLocationState};
use crate::demo_mode::DemoMode;
use crate::diagnostic_bundle::{
    DiagnosticBundleBackend, DiagnosticBundleClient, DiagnosticBundleClientOptions,
    RefusingDiagnosticBundleBackend,
};
use crate::drafting::{
    DraftReply, DraftRunner, DraftRunnerKeySource, DraftRunnerOptions, KeyLookup, is_valid_name,
};
use crate::exclusions::ExclusionsClient;
use crate::job_applied::{JobsBackend, RefusingJobsBackend};
use crate::jobs::{JobsClient, JobsClientOptions};
use crate::jobs_serve::JobsServeClient;
use crate::model_catalog::{ModelCatalogClient, ModelCatalogClientOptions};
use crate::model_switch::ModelSwitchClient;
use crate::motivation_notes::MotivationNotesClient;
use crate::similar_labels::{
    PROCESS_SECONDS, RefusingSimilarBackend, SimilarBackend, SimilarLabels, SimilarLabelsOptions,
};
use crate::similar_resident::SimilarResident;
use crate::target_summary::{TargetSummaryClient, TargetSummaryClientOptions};
use crate::vani_process::process_environment;

/// Where `vani draft` finds Vani's config and state, and which Anthropic
/// account (Console organisation) anthropic-account launches it with. Kept
/// beside the bank in the App Group folder so the app and the Chrome host read
/// the same values. Empty paths mean Vani's own default
/// (~/Library/Application Support/Vani); an empty account lets anthropic-account
/// pick (the first line of ~/.anthropic-accounts).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DraftSettings {
    pub vani_config: String,
    pub vani_state_dir: String,
    /// A name from `anthropic-account list`, passed as `--account`. A name, not
    /// a secret; the key and any workspace id stay with anthropic-account.
    pub anthropic_account: String,
    /// Days of age that halve a job's freshness bonus in the Jobs ranking
    /// (`vani jobs --half-life`). `None` leaves it to Vani's default (10 days).
    pub jobs_half_life_days: Option<f64>,
    /// App-scoped security-scoped bookmark for a user-selected `vani_config`
    /// path in sandboxed Mac App Store builds. Omitted when empty or direct.
    /// Kept as read on every system, so a save elsewhere never drops it.
    pub vani_config_bookmark: Option<Vec<u8>>,
    /// App-scoped security-scoped bookmark for a user-selected `vani_state_dir`
    /// path in sandboxed Mac App Store builds. Omitted when empty or direct.
    pub vani_state_dir_bookmark: Option<Vec<u8>>,
}

/// Keys sorted, as Swift saves them; an absent optional is left out, never null.
impl Serialize for DraftSettings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut m = serializer.serialize_map(None)?;
        m.serialize_entry("anthropicAccount", &self.anthropic_account)?;
        if let Some(days) = self.jobs_half_life_days {
            // Swift writes a whole number of days without a fraction.
            if days.fract() == 0.0 && days.abs() < 1e15 {
                m.serialize_entry("jobsHalfLifeDays", &(days as i64))?;
            } else {
                m.serialize_entry("jobsHalfLifeDays", &days)?;
            }
        }
        m.serialize_entry("vaniConfig", &self.vani_config)?;
        if let Some(b) = &self.vani_config_bookmark {
            m.serialize_entry("vaniConfigBookmark", &base64_encode(b))?;
        }
        m.serialize_entry("vaniStateDir", &self.vani_state_dir)?;
        if let Some(b) = &self.vani_state_dir_bookmark {
            m.serialize_entry("vaniStateDirBookmark", &base64_encode(b))?;
        }
        m.end()
    }
}

/// Every field may be absent, so a file saved before a field existed still
/// loads. A file from before accounts carries "anthropicWorkspace"; it is
/// ignored, because a workspace now belongs to its account's registry line.
impl<'de> Deserialize<'de> for DraftSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        fn field<T: DeserializeOwned + Default, E: serde::de::Error>(
            map: &mut Map<String, Value>,
            key: &str,
        ) -> Result<T, E> {
            let value = map.remove(key).unwrap_or(Value::Null);
            serde_json::from_value::<Option<T>>(value)
                .map(Option::unwrap_or_default)
                .map_err(|_| E::custom(format_args!("{key} has the wrong type")))
        }
        fn bookmark(map: &Map<String, Value>, key: &str) -> Option<Vec<u8>> {
            map.get(key).and_then(Value::as_str).and_then(base64_decode)
        }
        let mut map = Map::<String, Value>::deserialize(deserializer).map_err(D::Error::custom)?;
        Ok(Self {
            vani_config: field(&mut map, "vaniConfig")?,
            vani_state_dir: field(&mut map, "vaniStateDir")?,
            anthropic_account: field(&mut map, "anthropicAccount")?,
            // A half-life that is not a usable number reads as unset rather than failing the whole file.
            jobs_half_life_days: map
                .get("jobsHalfLifeDays")
                .and_then(Value::as_f64)
                .and_then(DraftSettings::usable_half_life),
            vani_config_bookmark: bookmark(&map, "vaniConfigBookmark"),
            vani_state_dir_bookmark: bookmark(&map, "vaniStateDirBookmark"),
        })
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding, as Swift's `Data` is coded in JSON.
pub(crate) fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(BASE64[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `None` for anything that is not whole, padded, standard base64.
pub(crate) fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let pad = bytes.iter().rev().take_while(|b| **b == b'=').count();
    if pad > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes[..bytes.len() - pad].chunks(4) {
        let mut n = 0u32;
        for (i, b) in chunk.iter().enumerate() {
            let v = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            n |= u32::from(v) << (18 - 6 * i);
        }
        out.extend_from_slice(&n.to_be_bytes()[1..chunk.len()]);
    }
    Some(out)
}

/// The settings file exists but cannot be used. Reading it as defaults would point vani at the
/// wrong config and account, so every consumer must refuse or say so, never carry on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSettingsLoadError {
    pub reason: String,
}

impl DraftSettingsLoadError {
    pub const CODE: &'static str = "settings";

    pub fn reply(&self) -> DraftReply {
        DraftReply::failure(Self::CODE, self.to_string())
    }
}

impl std::fmt::Display for DraftSettingsLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Draft settings ({}) are unreadable: {}. Fix or delete the file, or save the settings again in Vani Apply.",
            DraftSettings::FILE_NAME,
            self.reason
        )
    }
}

impl std::error::Error for DraftSettingsLoadError {}

/// The defaulted arguments of `DraftSettings::jobs_client`.
///
/// `resident` asks the process's one `vani jobs serve` for these paths (`JobsServeClient::shared`)
/// to answer the views and find; only the app and the vani agent set it, so a short-lived
/// process (the Chrome host) starts no serve. `find_only` marks the vani agent's serve, which is
/// only ever asked find (`JobsServeClient::new`).
/// `export_timeout` bounds an export (`JobsClient::EXPORT_TIMEOUT`, longer than a view's).
#[derive(Debug, Clone)]
pub struct DraftSettingsJobsClientOptions {
    pub timeout: Duration,
    pub export_timeout: Duration,
    pub resident: bool,
    pub find_only: bool,
    pub jarvis: JarvisLocationState,
}

impl Default for DraftSettingsJobsClientOptions {
    fn default() -> Self {
        Self {
            timeout: JobsClient::TIMEOUT,
            export_timeout: JobsClient::EXPORT_TIMEOUT,
            resident: false,
            find_only: false,
            jarvis: JarvisLocationState::Absent,
        }
    }
}

impl DraftSettings {
    pub(crate) const FILE_NAME: &'static str = "draft-settings.json";
    pub(crate) const MAX_FILE_BYTES: usize = 256 * 1024;

    /// Active security-scoped bookmarks for any custom external paths stored in these settings.
    pub fn security_scoped_bookmarks(&self) -> Vec<Vec<u8>> {
        [
            (&self.vani_config, &self.vani_config_bookmark),
            (&self.vani_state_dir, &self.vani_state_dir_bookmark),
        ]
        .into_iter()
        .filter(|(path, _)| !path.is_empty())
        .filter_map(|(_, bookmark)| bookmark.clone())
        .collect()
    }

    /// `days` when `vani jobs --half-life` accepts it (more than 0, at most a year).
    pub(crate) fn usable_half_life(days: f64) -> Option<f64> {
        (days.is_finite() && days > 0.0 && days <= JobsClient::MAX_HALF_LIFE_DAYS).then_some(days)
    }

    pub(crate) fn url(directory: &Path) -> PathBuf {
        directory.join(Self::FILE_NAME)
    }

    /// A missing file is the defaults (nothing was ever saved). A file that is present but cannot
    /// be read or decoded is a `DraftSettingsLoadError`. A regular file over `MAX_FILE_BYTES` is refused before it is read.
    pub fn load(directory: &Path) -> Result<DraftSettings, DraftSettingsLoadError> {
        let refuse = |reason: String| Err(DraftSettingsLoadError { reason });
        let too_large = || refuse(format!("larger than {} bytes", Self::MAX_FILE_BYTES));
        let file = Self::url(directory);
        match leaf(&file) {
            PathProbeLeaf::Absent => return Ok(DraftSettings::default()),
            PathProbeLeaf::DanglingLink => {
                return refuse("cannot be read (a link to a missing file)".into());
            }
            PathProbeLeaf::NotRegular | PathProbeLeaf::Unavailable => {
                return refuse("cannot be read".into());
            }
            PathProbeLeaf::Regular(bytes) if bytes > Self::MAX_FILE_BYTES as i64 => {
                return too_large();
            }
            PathProbeLeaf::Regular(_) => {}
        }
        let data = match read_up_to(&file, Self::MAX_FILE_BYTES) {
            Ok(Some(data)) => data,
            Ok(None) => return too_large(),
            // Only a path lstat reports as absent is "never saved"; a dangling symlink is present but unreadable.
            Err(e) if e.kind() == ErrorKind::NotFound && is_absent(&file) => {
                return Ok(DraftSettings::default());
            }
            Err(e) => return refuse(format!("cannot be read ({e})")),
        };
        serde_json::from_slice(&data).or_else(|_| refuse("not valid settings JSON".into()))
    }

    /// Paths must be absolute (or empty for the default). The account is
    /// trimmed and must be a name anthropic-account accepts (or empty).
    pub fn validated(&self) -> Result<DraftSettings, BankError> {
        for (name, path) in [
            ("Vani config", &self.vani_config),
            ("Vani state folder", &self.vani_state_dir),
        ] {
            if !path.is_empty()
                && (!Path::new(path).is_absolute() || path.contains('\0') || path.len() > 1024)
            {
                return Err(BankError::new(
                    format!("{name} must be an absolute path"),
                    None,
                ));
            }
        }
        let mut out = self.clone();
        if self
            .jobs_half_life_days
            .is_some_and(|days| Self::usable_half_life(days).is_none())
        {
            let why = format!(
                "Freshness half-life must be more than 0 and at most {} days",
                JobsClient::MAX_HALF_LIFE_DAYS
            );
            return Err(BankError::new(why, None));
        }
        if self.vani_config.is_empty() {
            out.vani_config_bookmark = None;
        }
        if self.vani_state_dir.is_empty() {
            out.vani_state_dir_bookmark = None;
        }
        out.anthropic_account = self.anthropic_account.trim().to_owned();
        if !out.anthropic_account.is_empty() && !is_valid_name(&out.anthropic_account) {
            let why = "Anthropic account must be a name from anthropic-account list (letters, digits, . _ -)";
            return Err(BankError::new(why, None));
        }
        Ok(out)
    }

    pub fn save(&self, directory: &Path) -> Result<(), BankError> {
        let failed =
            |what: &str, e: std::io::Error| BankError::new(format!("cannot {what}: {e}"), None);
        let data = serde_json::to_vec(&self.validated()?)
            .map_err(|e| BankError::new(format!("cannot write draft settings: {e}"), None))?;
        make_private_directory(directory).map_err(|e| failed("write draft settings", e))?;
        let temporary = directory.join(format!(".draft-settings.{}.tmp", unique_suffix()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options
            .open(&temporary)
            .map_err(|e| failed("write draft settings", e))?;
        let written = file
            .write_all(&data)
            .map_err(|e| failed("write draft settings", e))
            .and_then(|()| sync(&file).map_err(|e| failed("sync draft settings temp file", e)));
        drop(file);
        let replaced = written.and_then(|()| {
            std::fs::rename(&temporary, Self::url(directory))
                .map_err(|e| failed("replace draft settings", e))
        });
        if replaced.is_err() {
            let _ = std::fs::remove_file(&temporary);
            return replaced;
        }
        // The rename reaches the disk with the folder; the settings are already in place without it.
        #[cfg(unix)]
        if let Ok(folder) = File::open(directory) {
            let _ = sync(&folder);
        }
        Ok(())
    }

    /// The config and state folder vani is run with (`None`: vani's default).
    pub fn jobs_paths(&self) -> (Option<String>, Option<String>) {
        (
            non_empty(&self.vani_config),
            non_empty(&self.vani_state_dir),
        )
    }

    /// `vani jobs` with the same config and state folder as drafting, so the app's Jobs
    /// tab, the Chrome host and the agent all read and write one set of marks. It reads no key.
    pub fn jobs_client(
        &self,
        vani_binary: &Path,
        options: DraftSettingsJobsClientOptions,
    ) -> JobsClient {
        let (config_path, state_dir) = self.jobs_paths();
        let serve = options.resident.then(|| {
            JobsServeClient::shared(
                vani_binary,
                config_path.as_deref(),
                state_dir.as_deref(),
                options.find_only,
            )
        });
        JobsClient::new(
            vani_binary.to_path_buf(),
            JobsClientOptions {
                config_path,
                state_dir,
                half_life_days: self.jobs_half_life_days,
                timeout: options.timeout,
                export_timeout: Some(options.export_timeout),
                serve,
                jarvis: options.jarvis,
            },
        )
    }

    /// A runner for `vani_binary` with these paths and this account. Pass
    /// `DraftRunnerKeySource::AnthropicAccount(locate(&candidates()))` to launch through the installed
    /// anthropic-account when the config names the anthropic provider, and `DraftRunner::KEYCHAIN_TIMEOUT`.
    /// Callers must pass an explicit `jarvis` state so
    /// model-backed launches never silently drop Jarvis PII containment.
    pub fn runner(
        &self,
        vani_binary: &Path,
        keys: DraftRunnerKeySource,
        keychain_timeout: Duration,
        decision_key: Option<KeyLookup>,
        jarvis: JarvisLocationState,
    ) -> DraftRunner {
        let (config_path, state_dir) = self.jobs_paths();
        DraftRunner::new(
            vani_binary,
            DraftRunnerOptions {
                config_path,
                state_dir,
                keys,
                account: non_empty(&self.anthropic_account),
                keychain_timeout,
                decision_key,
                jarvis,
                ..Default::default()
            },
        )
    }

    /// The runner for the settings saved in `directory`. When the file is present but unreadable
    /// the runner refuses every launch with code "settings" and the reason.
    pub fn runner_loading_from(
        directory: &Path,
        vani_binary: &Path,
        keys: DraftRunnerKeySource,
    ) -> DraftRunner {
        let jarvis = saved_jarvis(directory);
        match Self::load(directory) {
            Ok(settings) => settings.runner(
                vani_binary,
                keys,
                DraftRunner::KEYCHAIN_TIMEOUT,
                None,
                jarvis,
            ),
            Err(e) => DraftRunner::new(
                vani_binary,
                DraftRunnerOptions {
                    keys,
                    jarvis,
                    refusal: Some(e.reply()),
                    ..Default::default()
                },
            ),
        }
    }

    /// The `similar` backend (`vani answers similar`) for the settings saved in `directory`, with the same config and state
    /// folder as drafting, so it embeds with the configured snapshot and shares its vector cache. It reads no key. With an
    /// unreadable file every request is unavailable, with the reason: never the default config.
    ///
    /// `resident` (the vani agent's) asks the agent's shared `vani answers serve` first (`similar_resident`) unless
    /// `stored`, the app's saved `SimilarResident::DEFAULTS_KEY` value, turns it off, in which case a resident already
    /// running is stopped on a thread of its
    /// own (its graces would otherwise come out of this request's budget), so its memory comes back now rather than at
    /// its idle exit. The Chrome host passes false: it is a process per message.
    pub fn similar(
        directory: &Path,
        vani_binary: &Path,
        resident: bool,
        stored: Option<&Value>,
    ) -> Arc<dyn SimilarBackend> {
        let settings = match Self::load(directory) {
            Ok(settings) => settings,
            Err(e) => {
                let reason = format!("the app's settings could not be read: {e}");
                return Arc::new(RefusingSimilarBackend { reason });
            }
        };
        let (config_path, state_dir) = settings.jobs_paths();
        let mut kept = None;
        if resident {
            if SimilarResident::is_enabled(stored) {
                kept = SimilarResident::shared(
                    vani_binary,
                    config_path.as_deref(),
                    state_dir.as_deref(),
                );
            } else {
                SimilarResident::stop_shared(false, false);
            }
        }
        Arc::new(SimilarLabels::new(
            vani_binary.to_path_buf(),
            SimilarLabelsOptions {
                config_path,
                state_dir,
                timeout: PROCESS_SECONDS,
                resident: kept,
            },
        ))
    }

    /// The Jobs backend for the settings saved in `directory`; with an unreadable file every call
    /// returns the load error, so no mark or find runs against the default config and state.
    /// `resident` and `find_only` as for `jobs_client`.
    pub fn jobs_backend(
        directory: &Path,
        vani_binary: &Path,
        timeout: Duration,
        resident: bool,
        find_only: bool,
    ) -> Arc<dyn JobsBackend> {
        match Self::load(directory) {
            Ok(settings) => {
                let jarvis = saved_jarvis(directory);
                let options = DraftSettingsJobsClientOptions {
                    timeout,
                    resident,
                    find_only,
                    jarvis,
                    ..Default::default()
                };
                Arc::new(settings.jobs_client(vani_binary, options))
            }
            Err(e) => Arc::new(RefusingJobsBackend {
                error: BankError::new(e.to_string(), None),
            }),
        }
    }

    /// The diagnostic bundle backend (`vani support bundle --diagnostic-stdin --json`) for the
    /// settings saved in `directory`. With an unreadable settings file every call refuses rather
    /// than falling back to default config/state.
    pub fn diagnostic_bundle_backend(
        directory: &Path,
        vani_binary: &Path,
        timeout: Duration,
    ) -> Arc<dyn DiagnosticBundleBackend> {
        match Self::load(directory) {
            Ok(settings) => {
                let (config_path, state_dir) = settings.jobs_paths();
                let jarvis = saved_jarvis(directory);
                Arc::new(DiagnosticBundleClient::new(
                    vani_binary.to_path_buf(),
                    DiagnosticBundleClientOptions {
                        config_path,
                        state_dir,
                        timeout,
                        jarvis,
                    },
                ))
            }
            Err(e) => Arc::new(RefusingDiagnosticBundleBackend::new(BankError::new(
                e.to_string(),
                Some(DraftSettingsLoadError::CODE.into()),
            ))),
        }
    }

    // MARK: the clients of the same config

    /// The model switch for the same config drafting uses.
    pub fn model_switch_client(&self, vani_binary: &Path) -> ModelSwitchClient {
        let (config, state) = self.jobs_paths();
        ModelSwitchClient::new(vani_binary, config, state, ModelSwitchClient::TIMEOUT)
    }

    /// The live model lists, for the same config and account drafting uses.
    pub fn model_catalog_client(&self, vani_binary: &Path) -> ModelCatalogClient {
        let (config_path, state_dir) = self.jobs_paths();
        let account = non_empty(&self.anthropic_account);
        ModelCatalogClient::new(
            vani_binary,
            ModelCatalogClientOptions {
                config_path,
                state_dir,
                account,
                ..Default::default()
            },
        )
    }

    /// Exclusions in the same config drafting and Jobs use.
    pub fn exclusions_client(&self, vani_binary: &Path) -> ExclusionsClient {
        let (config, state) = self.jobs_paths();
        ExclusionsClient::new(vani_binary, config, state, ExclusionsClient::TIMEOUT)
    }

    /// Target summary and identifying-words client for the configured Vani config/state.
    pub fn target_summary_client(&self, vani_binary: &Path) -> TargetSummaryClient {
        let (config_path, state_dir) = self.jobs_paths();
        TargetSummaryClient::new(
            vani_binary,
            TargetSummaryClientOptions {
                config_path,
                state_dir,
                ..Default::default()
            },
        )
    }

    /// Motivation notes in the same config drafting uses.
    pub fn motivation_notes_client(&self, vani_binary: &Path) -> MotivationNotesClient {
        let (config, state) = self.jobs_paths();
        MotivationNotesClient::new(vani_binary, config, state, MotivationNotesClient::TIMEOUT)
    }
}

/// The Jarvis configuration saved beside the settings in `directory`.
fn saved_jarvis(directory: &Path) -> JarvisLocationState {
    JarvisLocation::load(directory, &process_environment(), DemoMode::root())
}

/// The whole file, or `None` when it holds more than `max` bytes.
pub(crate) fn read_up_to(file: &Path, max: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut data = Vec::new();
    File::open(file)?
        .take(max as u64 + 1)
        .read_to_end(&mut data)?;
    Ok((data.len() <= max).then_some(data))
}

/// `directory`, made when absent, readable by this user only.
fn make_private_directory(directory: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)?;
    // One that was already there may be wider; it may also be another's to change.
    #[cfg(unix)]
    let _ = std::fs::set_permissions(
        directory,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    );
    Ok(())
}

/// What tells this process's temporary files apart, and from another's.
fn unique_suffix() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{}-{now}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Everything written to `file` on the disk itself (`F_FULLFSYNC` on macOS), or on the drive where a
/// volume does not offer that.
fn sync(file: &File) -> std::io::Result<()> {
    let synced = file.sync_all();
    #[cfg(unix)]
    let synced = synced.or_else(|e| {
        // SAFETY: the descriptor is `file`'s, open for the whole call.
        if unsafe { libc::fsync(std::os::fd::AsRawFd::as_raw_fd(file)) } == 0 {
            Ok(())
        } else {
            Err(e)
        }
    });
    synced
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_owned())
}

#[cfg(test)]
mod tests;
