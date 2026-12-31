//! Port of `macos/Sources/VaniApplyKit/CredentialStore.swift`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use time::OffsetDateTime;

use crate::bank::iso_now;

/// Validated exact http(s) origin for Keychain credential scoping (scheme + host + optional non-default port).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CredentialOrigin {
    pub scheme: String,
    pub host: String,
    pub port: i64,
    pub canonical: String,
}

impl CredentialOrigin {
    pub const MAX_BYTES: usize = 256;

    /// Parse and validate an exact canonical http(s) origin (matching WHATWG URL.origin).
    /// Refuses paths, queries, fragments, userinfo, non-http(s) schemes, and non-canonical forms.
    pub fn parse(raw: &str) -> Option<CredentialOrigin> {
        if raw.len() > Self::MAX_BYTES {
            return None;
        }
        let url = url::Url::parse(raw).ok()?;
        if !matches!(url.scheme(), "http" | "https") || url.origin().ascii_serialization() != raw {
            return None;
        }
        let port = url.port_or_known_default().filter(|port| *port != 0)?;
        Some(CredentialOrigin {
            scheme: url.scheme().to_owned(),
            host: url.host_str()?.to_owned(),
            port: i64::from(port),
            canonical: raw.to_owned(),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct StoredCredential {
    pub origin: String,
    pub username: String,
    pub password: String,
    pub updated_at: String,
}

impl StoredCredential {
    pub fn new(
        origin: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
        updated_at: impl Into<String>,
    ) -> Self {
        Self {
            origin: origin.into(),
            username: username.into(),
            password: password.into(),
            updated_at: updated_at.into(),
        }
    }
}

/// Never prints the password.
impl fmt::Debug for StoredCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredential")
            .field("origin", &self.origin)
            .field("username", &self.username)
            .field("password", &"<withheld>")
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSummary {
    pub origin: String,
    pub username: String,
    pub updated_at: String,
}

impl CredentialSummary {
    pub fn new(
        origin: impl Into<String>,
        username: impl Into<String>,
        updated_at: impl Into<String>,
    ) -> Self {
        Self {
            origin: origin.into(),
            username: username.into(),
            updated_at: updated_at.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialStoreError {
    pub code: String,
    pub message: String,
}

impl CredentialStoreError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for CredentialStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CredentialStoreError {}

// CredentialValidation. A caller holding JSON passes `as_str()`: None (absent, or not a string) is refused.

pub const MAX_USERNAME_BYTES: usize = 512;
pub const MAX_PASSWORD_BYTES: usize = 4096;

pub fn origin(raw: Option<&str>) -> Result<CredentialOrigin, CredentialStoreError> {
    raw.and_then(CredentialOrigin::parse).ok_or_else(|| {
        CredentialStoreError::new("bad_request", "credential op needs an exact http(s) origin")
    })
}

pub fn username(raw: Option<&str>) -> Result<String, CredentialStoreError> {
    raw.filter(|s| {
        !s.is_empty() && s.len() <= MAX_USERNAME_BYTES && !s.bytes().any(|b| b.is_ascii_control())
    })
    .map(str::to_owned)
    .ok_or_else(|| {
        let why = format!(
            "credential username must be a non-empty string within {MAX_USERNAME_BYTES} bytes"
        );
        CredentialStoreError::new("bad_request", why)
    })
}

pub fn password(raw: Option<&str>) -> Result<String, CredentialStoreError> {
    raw.filter(|s| !s.is_empty() && s.len() <= MAX_PASSWORD_BYTES)
        .map(str::to_owned)
        .ok_or_else(|| {
            let why = format!(
                "credential password must be a non-empty string within {MAX_PASSWORD_BYTES} bytes"
            );
            CredentialStoreError::new("bad_request", why)
        })
}

pub trait CredentialStoring: Send + Sync {
    fn put(
        &self,
        origin: &str,
        username: &str,
        password: &str,
    ) -> Result<StoredCredential, CredentialStoreError>;
    fn get(&self, origin: &str) -> Result<Option<StoredCredential>, CredentialStoreError>;
    fn list_origins(&self) -> Result<Vec<String>, CredentialStoreError>;
    fn list_summaries(&self) -> Result<Vec<CredentialSummary>, CredentialStoreError>;
    fn delete(&self, origin: &str) -> Result<bool, CredentialStoreError>;
}

/// One value of a Keychain query, before it becomes a CoreFoundation object.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum KeychainValue {
    Text(String),
    Int(i64),
    Bool(bool),
    Data(Vec<u8>),
    /// A Security.framework constant, by its symbol name ("kSecClassInternetPassword").
    Constant(&'static str),
}

/// Never prints a value: a query being inserted holds the password.
#[cfg(any(target_os = "macos", test))]
impl fmt::Debug for KeychainValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeychainValue::Constant(name) => f.write_str(name),
            _ => f.write_str("<withheld>"),
        }
    }
}

/// A Keychain query: attribute symbol name ("kSecAttrServer") to value. Plain data, so what is asked of
/// the Keychain is tested on every system.
#[cfg(any(target_os = "macos", test))]
pub(crate) type KeychainQuery = BTreeMap<&'static str, KeychainValue>;

#[cfg(any(target_os = "macos", test))]
pub(crate) const ERR_SEC_MISSING_ENTITLEMENT: i32 = -34018;

/// The system's credential store.
///
/// macOS: Security.framework `kSecClassInternetPassword` items, scoped by exact origin and
/// `service_identifier` (`kSecAttrSecurityDomain`), stored in the Data Protection Keychain with
/// `kSecAttrAccessGroup` so `vani-apply-host` (Chrome) and `VaniApplyExtension` (Safari) share the same
/// credentials without touching `bank.json`. Elsewhere: the Secret Service or the Credential Manager,
/// under the same service; `access_group` has no meaning there.
#[derive(Debug, Clone)]
pub struct KeychainCredentialStore {
    pub service_identifier: String,
    pub access_group: String,
}

impl KeychainCredentialStore {
    pub const SERVICE_IDENTIFIER: &'static str = "dev.vbcr.vani.credentials";

    pub fn new(service_identifier: impl Into<String>, access_group: impl Into<String>) -> Self {
        Self {
            service_identifier: service_identifier.into(),
            access_group: access_group.into(),
        }
    }

    /// Base Keychain query matching a single exact-origin Vani internet-password item.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn base_query(&self, origin: &CredentialOrigin) -> KeychainQuery {
        let protocol = if origin.scheme == "https" {
            "kSecAttrProtocolHTTPS"
        } else {
            "kSecAttrProtocolHTTP"
        };
        BTreeMap::from([
            (
                "kSecClass",
                KeychainValue::Constant("kSecClassInternetPassword"),
            ),
            ("kSecAttrServer", KeychainValue::Text(origin.host.clone())),
            ("kSecAttrProtocol", KeychainValue::Constant(protocol)),
            ("kSecAttrPort", KeychainValue::Int(origin.port)),
            ("kSecAttrPath", KeychainValue::Text(String::new())),
            (
                "kSecAttrSecurityDomain",
                KeychainValue::Text(self.service_identifier.clone()),
            ),
            (
                "kSecAttrAuthenticationType",
                KeychainValue::Constant("kSecAttrAuthenticationTypeHTMLForm"),
            ),
            (
                "kSecAttrAccessGroup",
                KeychainValue::Text(self.access_group.clone()),
            ),
            ("kSecUseDataProtectionKeychain", KeychainValue::Bool(true)),
            ("kSecAttrSynchronizable", KeychainValue::Bool(false)),
        ])
    }

    /// Full Keychain attribute dictionary for inserting a credential item.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn put_attributes(
        &self,
        origin: &CredentialOrigin,
        username: &str,
        password: &str,
    ) -> KeychainQuery {
        let mut attributes = self.base_query(origin);
        attributes.extend([
            ("kSecAttrAccount", KeychainValue::Text(username.to_owned())),
            (
                "kSecValueData",
                KeychainValue::Data(password.as_bytes().to_vec()),
            ),
            (
                "kSecAttrLabel",
                KeychainValue::Text(format!("Vani ({})", origin.canonical)),
            ),
            (
                "kSecAttrComment",
                KeychainValue::Text(origin.canonical.clone()),
            ),
            (
                "kSecAttrAccessible",
                KeychainValue::Constant("kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly"),
            ),
        ]);
        attributes
    }

    /// Keychain query listing attributes (never secrets) for all Vani-scoped internet-password items.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn list_query(&self) -> KeychainQuery {
        BTreeMap::from([
            (
                "kSecClass",
                KeychainValue::Constant("kSecClassInternetPassword"),
            ),
            (
                "kSecAttrSecurityDomain",
                KeychainValue::Text(self.service_identifier.clone()),
            ),
            (
                "kSecAttrAccessGroup",
                KeychainValue::Text(self.access_group.clone()),
            ),
            ("kSecUseDataProtectionKeychain", KeychainValue::Bool(true)),
            ("kSecAttrSynchronizable", KeychainValue::Bool(false)),
            (
                "kSecMatchLimit",
                KeychainValue::Constant("kSecMatchLimitAll"),
            ),
            ("kSecReturnAttributes", KeychainValue::Bool(true)),
            ("kSecReturnData", KeychainValue::Bool(false)),
        ])
    }

    /// `status` is an OSStatus.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn error_message(action: &str, status: i32) -> String {
        if status == ERR_SEC_MISSING_ENTITLEMENT {
            return format!(
                "this build of Vani Apply cannot {action} sign-ins: it is not signed for the shared Keychain, which needs an Apple provisioning profile"
            );
        }
        #[cfg(target_os = "macos")]
        if let Some(message) = system::status_message(status) {
            return format!("Keychain could not {action} credential ({status}: {message})");
        }
        format!("Keychain could not {action} credential (OSStatus {status})")
    }
}

/// A demo has no logins and asks the store nothing: every method refuses in one, after checking its arguments.
impl CredentialStoring for KeychainCredentialStore {
    fn put(
        &self,
        origin: &str,
        username: &str,
        password: &str,
    ) -> Result<StoredCredential, CredentialStoreError> {
        let parsed = self::origin(Some(origin))?;
        let username = self::username(Some(username))?;
        let password = self::password(Some(password))?;
        refuse_in_demo()?;
        let updated_at = system::put(self, &parsed, &username, &password)?;
        Ok(StoredCredential::new(
            parsed.canonical,
            username,
            password,
            updated_at,
        ))
    }

    fn get(&self, origin: &str) -> Result<Option<StoredCredential>, CredentialStoreError> {
        let parsed = self::origin(Some(origin))?;
        refuse_in_demo()?;
        system::get(self, &parsed)
    }

    fn list_origins(&self) -> Result<Vec<String>, CredentialStoreError> {
        Ok(self
            .list_summaries()?
            .into_iter()
            .map(|s| s.origin)
            .collect())
    }

    fn list_summaries(&self) -> Result<Vec<CredentialSummary>, CredentialStoreError> {
        refuse_in_demo()?;
        system::list(self)
    }

    fn delete(&self, origin: &str) -> Result<bool, CredentialStoreError> {
        let parsed = self::origin(Some(origin))?;
        refuse_in_demo()?;
        system::delete(self, &parsed)
    }
}

/// Thread-safe in-memory credential store for unit tests.
#[derive(Default)]
pub struct InMemoryCredentialStore {
    items: Mutex<BTreeMap<String, StoredCredential>>,
}

impl InMemoryCredentialStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn items(&self) -> MutexGuard<'_, BTreeMap<String, StoredCredential>> {
        self.items.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl CredentialStoring for InMemoryCredentialStore {
    fn put(
        &self,
        origin: &str,
        username: &str,
        password: &str,
    ) -> Result<StoredCredential, CredentialStoreError> {
        let origin = self::origin(Some(origin))?.canonical;
        let updated_at = iso_now(OffsetDateTime::now_utc());
        let record = StoredCredential::new(
            origin,
            self::username(Some(username))?,
            self::password(Some(password))?,
            updated_at,
        );
        self.items().insert(record.origin.clone(), record.clone());
        Ok(record)
    }

    fn get(&self, origin: &str) -> Result<Option<StoredCredential>, CredentialStoreError> {
        let origin = self::origin(Some(origin))?.canonical;
        Ok(self.items().get(&origin).cloned())
    }

    fn list_origins(&self) -> Result<Vec<String>, CredentialStoreError> {
        Ok(self.items().keys().cloned().collect())
    }

    fn list_summaries(&self) -> Result<Vec<CredentialSummary>, CredentialStoreError> {
        Ok(self
            .items()
            .values()
            .map(|c| CredentialSummary::new(&c.origin, &c.username, &c.updated_at))
            .collect())
    }

    fn delete(&self, origin: &str) -> Result<bool, CredentialStoreError> {
        let origin = self::origin(Some(origin))?.canonical;
        Ok(self.items().remove(&origin).is_some())
    }
}

/// What messages call the store. "Keychain" is the Mac's own name for it.
const STORE: &str = if cfg!(target_os = "macos") {
    "Keychain"
} else {
    "The system's credential store"
};

/// A demo has no logins and asks the store nothing.
fn refuse_in_demo() -> Result<(), CredentialStoreError> {
    if crate::demo_mode::root().is_none() {
        return Ok(());
    }
    let store = if cfg!(target_os = "macos") {
        "the Keychain"
    } else {
        "the system's credential store"
    };
    Err(CredentialStoreError::new(
        "keychain",
        format!("a demo does not use {store}"),
    ))
}

/// Security.framework, for the Data Protection Keychain: the only file with these calls.
#[cfg(target_os = "macos")]
mod system {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::ptr;

    use core_foundation::array::CFArray;
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::data::CFData;
    use core_foundation::date::CFDate;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use core_foundation::string::{CFString, CFStringRef};
    use security_framework_sys::access_control::kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly;
    use security_framework_sys::base::{
        SecCopyErrorMessageString, errSecItemNotFound, errSecSuccess,
    };
    use security_framework_sys::item::*;
    use security_framework_sys::keychain_item::{SecItemAdd, SecItemCopyMatching, SecItemDelete};
    use time::{Duration, OffsetDateTime};

    use super::{
        CredentialOrigin, CredentialStoreError, CredentialSummary, KeychainCredentialStore,
        KeychainQuery, KeychainValue, STORE, StoredCredential,
    };
    use crate::bank::iso_now;

    // What security-framework-sys does not declare.
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecAttrAccessible: CFStringRef;
        static kSecAttrAuthenticationTypeHTMLForm: CFStringRef;
        static kSecAttrModificationDate: CFStringRef;
        static kSecAttrProtocolHTTP: CFStringRef;
        static kSecAttrProtocolHTTPS: CFStringRef;
        static kSecMatchLimitOne: CFStringRef;
        // security-framework-sys has this one only behind a feature for its macOS version.
        static kSecUseDataProtectionKeychain: CFStringRef;
    }

    /// The constant a query names. One that is not listed here fails the call, so a query never loses a term.
    fn constant(name: &str) -> Result<CFString, CredentialStoreError> {
        macro_rules! by_name {
            ($($symbol:ident)*) => {
                match name {
                    // SAFETY: each is a CFString the framework defines and never frees.
                    $(stringify!($symbol) => unsafe { $symbol },)*
                    _ => {
                        let why = format!("{STORE} has no attribute {name}");
                        return Err(CredentialStoreError::new("keychain", why));
                    }
                }
            };
        }
        let symbol: CFStringRef = by_name! {
            kSecAttrAccessGroup kSecAttrAccessible kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly kSecAttrAccount
            kSecAttrAuthenticationType kSecAttrAuthenticationTypeHTMLForm kSecAttrComment kSecAttrLabel
            kSecAttrModificationDate kSecAttrPath kSecAttrPort kSecAttrProtocol kSecAttrProtocolHTTP
            kSecAttrProtocolHTTPS kSecAttrSecurityDomain kSecAttrServer kSecAttrSynchronizable kSecClass
            kSecClassInternetPassword kSecMatchLimit kSecMatchLimitAll kSecMatchLimitOne kSecReturnAttributes
            kSecReturnData kSecUseDataProtectionKeychain kSecValueData
        };
        // SAFETY: a live CFString; the get rule takes its own reference.
        Ok(unsafe { CFString::wrap_under_get_rule(symbol) })
    }

    fn dictionary(
        query: &KeychainQuery,
    ) -> Result<CFDictionary<CFString, CFType>, CredentialStoreError> {
        let mut pairs = Vec::with_capacity(query.len());
        for (name, value) in query {
            let value = match value {
                KeychainValue::Text(s) => CFString::new(s).into_CFType(),
                KeychainValue::Int(n) => CFNumber::from(*n).into_CFType(),
                KeychainValue::Bool(b) => CFBoolean::from(*b).into_CFType(),
                KeychainValue::Data(d) => CFData::from_buffer(d).into_CFType(),
                KeychainValue::Constant(name) => constant(name)?.into_CFType(),
            };
            pairs.push((constant(name)?, value));
        }
        Ok(CFDictionary::from_CFType_pairs(&pairs))
    }

    fn failed(action: &str, status: i32) -> CredentialStoreError {
        CredentialStoreError::new(
            "keychain",
            KeychainCredentialStore::error_message(action, status),
        )
    }

    /// The system's words for an OSStatus.
    pub(super) fn status_message(status: i32) -> Option<String> {
        // SAFETY: takes any status; the string returned, when there is one, is this caller's to release.
        unsafe {
            let message = SecCopyErrorMessageString(status, ptr::null_mut());
            (!message.is_null()).then(|| CFString::wrap_under_create_rule(message).to_string())
        }
    }

    fn copy_matching(
        query: &KeychainQuery,
        action: &str,
    ) -> Result<Option<CFType>, CredentialStoreError> {
        let query = dictionary(query)?;
        let mut result = ptr::null();
        // SAFETY: `query` lives through the call, and `result` receives one reference this caller owns.
        let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
        if status == errSecItemNotFound {
            return Ok(None);
        }
        if status != errSecSuccess {
            return Err(failed(action, status));
        }
        // SAFETY: when it is not null, it is owned as above.
        Ok((!result.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(result) }))
    }

    /// Whether there was one.
    fn delete_item(
        store: &KeychainCredentialStore,
        origin: &CredentialOrigin,
        action: &str,
    ) -> Result<bool, CredentialStoreError> {
        let query = dictionary(&store.base_query(origin))?;
        // SAFETY: `query` lives through the call.
        let status = unsafe { SecItemDelete(query.as_concrete_TypeRef()) };
        if status != errSecSuccess && status != errSecItemNotFound {
            return Err(failed(action, status));
        }
        Ok(status == errSecSuccess)
    }

    /// One attribute of an item, when it is there and of this type.
    fn attribute<T: core_foundation::ConcreteCFType>(item: &CFDictionary, name: &str) -> Option<T> {
        let key = constant(name).ok()?;
        let value = item.find(key.as_concrete_TypeRef().cast::<c_void>())?;
        // SAFETY: the dictionary holds CF objects, and the get rule takes this caller's own reference.
        unsafe { CFType::wrap_under_get_rule(*value) }.downcast::<T>()
    }

    fn text(item: &CFDictionary, name: &str) -> Option<String> {
        attribute::<CFString>(item, name).map(|s| s.to_string())
    }

    fn updated_at(item: &CFDictionary) -> String {
        // CFAbsoluteTime counts seconds from 2001-01-01.
        const UNIX_TO_2001: i64 = 978_307_200;
        attribute::<CFDate>(item, "kSecAttrModificationDate")
            .and_then(|date| Duration::checked_seconds_f64(date.abs_time()))
            .and_then(|since| {
                OffsetDateTime::from_unix_timestamp(UNIX_TO_2001)
                    .ok()?
                    .checked_add(since)
            })
            .map(iso_now)
            .unwrap_or_default()
    }

    /// The origin of an item with no comment that names it.
    fn reconstruct_origin(item: &CFDictionary) -> Option<CredentialOrigin> {
        let host = text(item, "kSecAttrServer")?.to_lowercase();
        let protocol = text(item, "kSecAttrProtocol")?;
        let is = |name: &str| constant(name).is_ok_and(|c| c == protocol.as_str());
        let (scheme, standard) = if is("kSecAttrProtocolHTTPS") {
            ("https", 443)
        } else if is("kSecAttrProtocolHTTP") {
            ("http", 80)
        } else {
            return None;
        };
        let port = attribute::<CFNumber>(item, "kSecAttrPort")
            .and_then(|n| n.to_i64())
            .unwrap_or(standard);
        let port = if port == standard {
            String::new()
        } else {
            format!(":{port}")
        };
        CredentialOrigin::parse(&format!("{scheme}://{host}{port}"))
    }

    pub(super) fn put(
        store: &KeychainCredentialStore,
        origin: &CredentialOrigin,
        username: &str,
        password: &str,
    ) -> Result<String, CredentialStoreError> {
        let item = dictionary(&store.put_attributes(origin, username, password))?;
        delete_item(store, origin, "replace")?;
        // SAFETY: `item` lives through the call, and a null result asks for nothing back.
        let status = unsafe { SecItemAdd(item.as_concrete_TypeRef(), ptr::null_mut()) };
        if status != errSecSuccess {
            return Err(failed("save", status));
        }
        Ok(iso_now(OffsetDateTime::now_utc()))
    }

    pub(super) fn get(
        store: &KeychainCredentialStore,
        origin: &CredentialOrigin,
    ) -> Result<Option<StoredCredential>, CredentialStoreError> {
        let mut query = store.base_query(origin);
        query.insert(
            "kSecMatchLimit",
            KeychainValue::Constant("kSecMatchLimitOne"),
        );
        query.insert("kSecReturnAttributes", KeychainValue::Bool(true));
        query.insert("kSecReturnData", KeychainValue::Bool(true));
        let Some(found) = copy_matching(&query, "read")? else {
            return Ok(None);
        };
        let read = || {
            let item = found.downcast::<CFDictionary>()?;
            let username = text(&item, "kSecAttrAccount")?;
            let password = attribute::<CFData>(&item, "kSecValueData")?;
            let password = String::from_utf8(password.bytes().to_vec()).ok()?;
            Some(StoredCredential::new(
                &origin.canonical,
                username,
                password,
                updated_at(&item),
            ))
        };
        read().map(Some).ok_or_else(|| {
            CredentialStoreError::new("keychain", "Keychain returned a malformed credential item")
        })
    }

    pub(super) fn list(
        store: &KeychainCredentialStore,
    ) -> Result<Vec<CredentialSummary>, CredentialStoreError> {
        let rows =
            copy_matching(&store.list_query(), "list")?.and_then(|rows| rows.downcast::<CFArray>());
        let mut by_origin = BTreeMap::new();
        for row in rows.iter().flat_map(|rows| rows.iter()) {
            // SAFETY: the array holds CF objects, and the get rule takes this caller's own reference.
            let Some(item) =
                unsafe { CFType::wrap_under_get_rule(*row) }.downcast::<CFDictionary>()
            else {
                continue;
            };
            let named = text(&item, "kSecAttrComment")
                .and_then(|comment| CredentialOrigin::parse(&comment));
            let Some(origin) = named.or_else(|| reconstruct_origin(&item)) else {
                continue;
            };
            let username = text(&item, "kSecAttrAccount").unwrap_or_default();
            let summary = CredentialSummary::new(&origin.canonical, username, updated_at(&item));
            by_origin.insert(origin.canonical, summary);
        }
        Ok(by_origin.into_values().collect())
    }

    pub(super) fn delete(
        store: &KeychainCredentialStore,
        origin: &CredentialOrigin,
    ) -> Result<bool, CredentialStoreError> {
        delete_item(store, origin, "delete")
    }
}

/// The Secret Service or the Credential Manager. Neither lists items through `keyring`, so beside one item for
/// each origin there is an index of the origins, usernames and times (never a password), in pages: the Credential
/// Manager holds at most 2560 bytes in an item.
#[cfg(not(target_os = "macos"))]
mod system {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    use keyring::{Entry, Error};
    use serde::de::DeserializeOwned;
    use serde::{Deserialize, Serialize};
    use time::OffsetDateTime;

    use super::{
        CredentialOrigin, CredentialStoreError, CredentialSummary, KeychainCredentialStore, STORE,
        StoredCredential,
    };
    use crate::bank::iso_now;
    use crate::bank_store::{make_private_directory, with_file_lock};

    #[derive(Serialize, Deserialize)]
    struct Item {
        username: String,
        password: String,
        updated_at: String,
    }

    #[derive(Serialize, Deserialize)]
    struct IndexRow {
        username: String,
        updated_at: String,
    }

    type Page = BTreeMap<String, IndexRow>;

    /// Room for the longest origin and username, below the Credential Manager's limit.
    const MAX_PAGE_BYTES: usize = 2400;
    const MAX_PAGES: usize = 200;
    /// The Credential Manager's limit for one item (CRED_MAX_CREDENTIAL_BLOB_SIZE). The Secret Service has none.
    const MAX_ITEM_BYTES: Option<usize> = if cfg!(any(windows, test)) {
        Some(2560)
    } else {
        None
    };

    fn failed(action: &str, e: &Error) -> CredentialStoreError {
        let why = match e {
            // These print the bytes or the items found.
            Error::BadEncoding(_) => "the item is not text".to_owned(),
            Error::Ambiguous(items) => format!("{} items have the same name", items.len()),
            e => e.to_string(),
        };
        CredentialStoreError::new(
            "keychain",
            format!("{STORE} could not {action} credential ({why})"),
        )
    }

    fn malformed(action: &str) -> CredentialStoreError {
        let why = format!("{STORE} could not {action} credential (it returned a malformed item)");
        CredentialStoreError::new("keychain", why)
    }

    fn read<T: DeserializeOwned>(
        service: &str,
        name: &str,
        action: &str,
    ) -> Result<Option<T>, CredentialStoreError> {
        match Entry::new(service, name).and_then(|entry| entry.get_secret()) {
            Ok(data) => serde_json::from_slice(&data)
                .map(Some)
                .map_err(|_| malformed(action)),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(failed(action, &e)),
        }
    }

    fn write<T: Serialize>(
        service: &str,
        name: &str,
        value: &T,
        action: &str,
    ) -> Result<(), CredentialStoreError> {
        let data = serde_json::to_vec(value).map_err(|_| malformed(action))?;
        Entry::new(service, name)
            .and_then(|entry| entry.set_secret(&data))
            .map_err(|e| failed(action, &e))
    }

    /// Whether there was one.
    fn remove(service: &str, name: &str, action: &str) -> Result<bool, CredentialStoreError> {
        match Entry::new(service, name).and_then(|entry| entry.delete_credential()) {
            Ok(()) => Ok(true),
            Err(Error::NoEntry) => Ok(false),
            Err(e) => Err(failed(action, &e)),
        }
    }

    /// No origin is named like this.
    fn page_name(n: usize) -> String {
        format!("index {n}")
    }

    /// The pages up to the first that is not there.
    fn pages(service: &str, action: &str) -> Result<Vec<Page>, CredentialStoreError> {
        let mut pages = Vec::new();
        while pages.len() < MAX_PAGES
            && let Some(page) = read(service, &page_name(pages.len()), action)?
        {
            pages.push(page);
        }
        Ok(pages)
    }

    /// Take `origin` out of the index. A page left empty stays, so that the pages after it are still found.
    fn unlist(service: &str, origin: &str, action: &str) -> Result<bool, CredentialStoreError> {
        let mut listed = false;
        for (n, mut page) in pages(service, action)?.into_iter().enumerate() {
            if page.remove(origin).is_some() {
                write(service, &page_name(n), &page, action)?;
                listed = true;
            }
        }
        Ok(listed)
    }

    fn enlist(
        service: &str,
        origin: &str,
        username: &str,
        updated_at: &str,
    ) -> Result<(), CredentialStoreError> {
        let pages = pages(service, "save")?;
        let next = pages.len();
        for (n, mut page) in pages.into_iter().chain([Page::new()]).enumerate() {
            let row = IndexRow {
                username: username.to_owned(),
                updated_at: updated_at.to_owned(),
            };
            page.insert(origin.to_owned(), row);
            let size = serde_json::to_vec(&page)
                .map_err(|_| malformed("save"))?
                .len();
            if n < MAX_PAGES && (n == next || size <= MAX_PAGE_BYTES) {
                return write(service, &page_name(n), &page, "save");
            }
        }
        Err(CredentialStoreError::new(
            "keychain",
            format!("{STORE} already holds as many sign-ins as Vani can list"),
        ))
    }

    fn lock_path() -> Result<PathBuf, CredentialStoreError> {
        #[cfg(test)]
        let directory = std::env::temp_dir().join(format!("vani-kit-tests-{}", std::process::id()));
        #[cfg(not(test))]
        let directory = crate::app_group::store_directory()
            .map_err(|e| CredentialStoreError::new("keychain", e.to_string()))?;
        make_private_directory(&directory).map_err(|_| {
            CredentialStoreError::new("keychain", "cannot create the folder of the sign-ins' lock")
        })?;
        Ok(directory.join("credentials.lock"))
    }

    /// One reader or writer at a time, in this process and the others: the index is read, changed and written back.
    fn locked<T>(
        body: impl FnOnce() -> Result<T, CredentialStoreError>,
    ) -> Result<T, CredentialStoreError> {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        with_file_lock(
            &lock_path()?,
            true,
            Duration::from_secs(5),
            "the list of saved sign-ins",
            || Ok(body()?),
        )
        .map_err(|e| {
            e.downcast::<CredentialStoreError>()
                .unwrap_or_else(|e| CredentialStoreError::new("keychain", e.to_string()))
        })
    }

    pub(super) fn put(
        store: &KeychainCredentialStore,
        origin: &CredentialOrigin,
        username: &str,
        password: &str,
    ) -> Result<String, CredentialStoreError> {
        let service = &store.service_identifier;
        let updated_at = iso_now(OffsetDateTime::now_utc());
        let item = Item {
            username: username.to_owned(),
            password: password.to_owned(),
            updated_at: updated_at.clone(),
        };
        // Before anything is touched: the save is sure to fail, and the sign-in there now would be lost for it.
        if let Some(limit) = MAX_ITEM_BYTES
            && serde_json::to_vec(&item)
                .map_err(|_| malformed("save"))?
                .len()
                > limit
        {
            let why = format!(
                "{STORE} cannot hold a sign-in this long; any sign-in saved before is unchanged"
            );
            return Err(CredentialStoreError::new("keychain", why));
        }
        locked(|| {
            // Listed first: a password that is saved but not listed could not be found again to be deleted.
            unlist(service, &origin.canonical, "replace")?;
            enlist(service, &origin.canonical, username, &updated_at)?;
            let saved = write(service, &origin.canonical, &item, "save");
            if saved.is_err() {
                // The Mac's store has nothing for the origin after a save that failed, so neither has this one.
                let _ = remove(service, &origin.canonical, "save");
                let _ = unlist(service, &origin.canonical, "save");
            }
            saved
        })?;
        Ok(updated_at)
    }

    pub(super) fn get(
        store: &KeychainCredentialStore,
        origin: &CredentialOrigin,
    ) -> Result<Option<StoredCredential>, CredentialStoreError> {
        let item: Option<Item> = read(&store.service_identifier, &origin.canonical, "read")?;
        Ok(item.map(|i| {
            StoredCredential::new(&origin.canonical, i.username, i.password, i.updated_at)
        }))
    }

    pub(super) fn list(
        store: &KeychainCredentialStore,
    ) -> Result<Vec<CredentialSummary>, CredentialStoreError> {
        let pages = locked(|| pages(&store.service_identifier, "list"))?;
        let by_origin: Page = pages.into_iter().flatten().collect();
        Ok(by_origin
            .into_iter()
            .filter(|(origin, _)| CredentialOrigin::parse(origin).is_some())
            .map(|(origin, row)| CredentialSummary::new(origin, row.username, row.updated_at))
            .collect())
    }

    pub(super) fn delete(
        store: &KeychainCredentialStore,
        origin: &CredentialOrigin,
    ) -> Result<bool, CredentialStoreError> {
        let service = &store.service_identifier;
        locked(|| {
            let removed = remove(service, &origin.canonical, "delete")?;
            Ok(unlist(service, &origin.canonical, "delete")? || removed)
        })
    }
}

#[cfg(test)]
mod tests;
