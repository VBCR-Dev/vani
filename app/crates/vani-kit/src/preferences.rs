//! The app's own small settings (`UserDefaults` in Swift), one JSON object in the store folder.
//!
//! The file is read anew each time and written whole, so the app, the agent and the browser host see one
//! another's changes. A file that cannot be read (absent, a link, not a JSON object, too large) reads as
//! empty, and stays as it is until a value is set.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::app_group::make_private_directory;
use crate::vani_process::open_private;
use crate::wire::whole_numbers;

/// Far more than the app's settings come to.
const MAX_BYTES: u64 = 1 << 20;

/// The settings kept in one file. It holds no value itself, so copies agree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preferences {
    file: PathBuf,
}

impl Preferences {
    pub const FILE_NAME: &'static str = "preferences.json";

    /// The settings of the store folder `store` (`app_group::store_directory`).
    pub fn in_store(store: &Path) -> Self {
        Self::new(store.join(Self::FILE_NAME))
    }

    pub fn new(file: PathBuf) -> Self {
        Self { file }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The value set for `key`; None for one never set.
    pub fn value(&self, key: &str) -> Option<Value> {
        self.read().remove(key)
    }

    pub fn string(&self, key: &str) -> Option<String> {
        match self.value(key)? {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        self.value(key)?.as_bool()
    }

    pub fn integer(&self, key: &str) -> Option<i64> {
        whole_numbers(&self.value(key)?).as_i64()
    }

    /// Sets `key`, or removes it with None. The file is replaced in one step, mode 0600.
    pub fn set(&self, key: &str, value: Option<Value>) -> io::Result<()> {
        if let Some(folder) = self.file.parent() {
            make_private_directory(folder)?;
        }
        // Held to the end, so a change made elsewhere meanwhile is not written over.
        let lock = open_private(
            OpenOptions::new().write(true).create(true).truncate(false),
            &self.beside(".lock"),
        )?;
        lock.lock()?;
        let mut all = self.read();
        if all.get(key) == value.as_ref() {
            return Ok(());
        }
        match value {
            Some(value) => {
                all.insert(key.to_owned(), value);
            }
            None => {
                all.remove(key);
            }
        }
        all.sort_keys();
        let written = self.beside(".tmp");
        // One left by a crash, perhaps not a plain file.
        let _ = std::fs::remove_file(&written);
        let mut file = open_private(OpenOptions::new().write(true).create_new(true), &written)?;
        file.write_all(&serde_json::to_vec_pretty(&all)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&written, &self.file)
    }

    fn beside(&self, suffix: &str) -> PathBuf {
        let mut name = self.file.clone().into_os_string();
        name.push(suffix);
        name.into()
    }

    fn read(&self) -> Map<String, Value> {
        self.try_read().unwrap_or_default()
    }

    fn try_read(&self) -> Option<Map<String, Value>> {
        // Looked at first: opening a pipe left there would wait for a writer.
        if !std::fs::symlink_metadata(&self.file).ok()?.is_file() {
            return None;
        }
        let file: File = open_private(OpenOptions::new().read(true), &self.file).ok()?;
        let mut data = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut data).ok()?;
        if data.len() as u64 > MAX_BYTES {
            return None;
        }
        serde_json::from_slice(&data).ok()
    }
}

/// What the Swift app kept for `key` in its `UserDefaults`, on a Mac it ran on, and nothing anywhere else. A string, or a
/// number as the yes or no it stands for.
pub fn swift_default(key: &str) -> Option<Value> {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSNumber, NSString, NSUserDefaults};
        let domain = NSString::from_str(crate::similar_resident::SimilarResident::DEFAULTS_DOMAIN);
        let saved = NSUserDefaults::standardUserDefaults().persistentDomainForName(&domain)?;
        let value = saved.objectForKey(&NSString::from_str(key))?;
        match value.downcast::<NSString>() {
            Ok(text) => Some(Value::from(text.to_string())),
            Err(value) => Some(Value::from(value.downcast::<NSNumber>().ok()?.boolValue())),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = key;
        None
    }
}

#[cfg(test)]
mod tests;
