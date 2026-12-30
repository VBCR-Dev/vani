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
#[derive(Debug, Clone)]
pub struct Preferences {
    file: PathBuf,
    /// What the Swift app has for a key the file says nothing of.
    earlier: Option<fn(&str) -> Option<Value>>,
}

impl Preferences {
    pub const FILE_NAME: &'static str = "preferences.json";

    /// The settings of the store folder `store` (`app_group::store_directory`). On a Mac a key the file does not have
    /// is read from the Swift app's defaults, so what was set there, or with `defaults write`, still holds. A demo
    /// and any folder but the app's own read the file alone.
    pub fn in_store(store: &Path) -> Self {
        #[cfg(target_os = "macos")]
        let earlier = (crate::demo_mode::root().is_none()
            && crate::app_group::store_directory().is_ok_and(|own| own == store))
        .then_some(swift_default as fn(&str) -> Option<Value>);
        #[cfg(not(target_os = "macos"))]
        let earlier = None;
        Self {
            earlier,
            ..Self::new(store.join(Self::FILE_NAME))
        }
    }

    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            earlier: None,
        }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The value set for `key`; None for one never set.
    pub fn value(&self, key: &str) -> Option<Value> {
        match self.read().remove(key) {
            // Removed here while the Swift app still has one (`set`).
            Some(Value::Null) => None,
            None => self.earlier(key),
            value => value,
        }
    }

    fn earlier(&self, key: &str) -> Option<Value> {
        self.earlier.and_then(|earlier| earlier(key))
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
        // Only taken out, it would read as the Swift app's again.
        let value = value.or_else(|| self.earlier(key).map(|_| Value::Null));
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

/// The Swift app's own value for `key` (`UserDefaults`), as the port keeps it.
#[cfg(target_os = "macos")]
fn swift_default(key: &str) -> Option<Value> {
    use core_foundation::base::{CFType, CFTypeRef, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::data::CFData;
    use core_foundation::number::CFNumber;
    use core_foundation::string::{CFString, CFStringRef};

    unsafe extern "C" {
        fn CFPreferencesCopyAppValue(key: CFStringRef, application: CFStringRef) -> CFTypeRef;
    }
    let key = CFString::new(key);
    let domain = CFString::new(crate::similar_resident::SimilarResident::DEFAULTS_DOMAIN);
    // SAFETY: both strings live through the call.
    let value = unsafe {
        CFPreferencesCopyAppValue(key.as_concrete_TypeRef(), domain.as_concrete_TypeRef())
    };
    if value.is_null() {
        return None;
    }
    // SAFETY: not null, and this caller's to release.
    let value = unsafe { CFType::wrap_under_create_rule(value) };
    if let Some(b) = value.downcast::<CFBoolean>() {
        Some(bool::from(b).into())
    } else if let Some(n) = value.downcast::<CFNumber>() {
        n.to_i64()
            .map(Value::from)
            .or_else(|| n.to_f64().map(Value::from))
    } else if let Some(s) = value.downcast::<CFString>() {
        Some(s.to_string().into())
    } else {
        // The manual run's options, which Swift keeps as JSON data and the port as the object itself.
        serde_json::from_slice(value.downcast::<CFData>()?.bytes()).ok()
    }
}

#[cfg(test)]
mod tests;
