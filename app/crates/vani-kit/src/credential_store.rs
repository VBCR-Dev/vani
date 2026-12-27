//! Port of `macos/Sources/VaniApplyKit/CredentialStore.swift`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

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
        todo!()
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
    pub fn new(origin: impl Into<String>, username: impl Into<String>, updated_at: impl Into<String>) -> Self {
        Self { origin: origin.into(), username: username.into(), updated_at: updated_at.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialStoreError {
    pub code: String,
    pub message: String,
}

impl CredentialStoreError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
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
    raw.and_then(CredentialOrigin::parse)
        .ok_or_else(|| CredentialStoreError::new("bad_request", "credential op needs an exact http(s) origin"))
}

pub fn username(raw: Option<&str>) -> Result<String, CredentialStoreError> {
    todo!()
}

pub fn password(raw: Option<&str>) -> Result<String, CredentialStoreError> {
    todo!()
}

pub trait CredentialStoring: Send + Sync {
    fn put(&self, origin: &str, username: &str, password: &str) -> Result<StoredCredential, CredentialStoreError>;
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
        Self { service_identifier: service_identifier.into(), access_group: access_group.into() }
    }

    /// Base Keychain query matching a single exact-origin Vani internet-password item.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn base_query(&self, origin: &CredentialOrigin) -> KeychainQuery {
        todo!()
    }

    /// Full Keychain attribute dictionary for inserting a credential item.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn put_attributes(&self, origin: &CredentialOrigin, username: &str, password: &str) -> KeychainQuery {
        todo!()
    }

    /// Keychain query listing attributes (never secrets) for all Vani-scoped internet-password items.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn list_query(&self) -> KeychainQuery {
        todo!()
    }

    /// `status` is an OSStatus.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn error_message(action: &str, status: i32) -> String {
        todo!()
    }
}

/// A demo has no logins and asks the store nothing: every method refuses in one, after checking its arguments.
impl CredentialStoring for KeychainCredentialStore {
    fn put(&self, origin: &str, username: &str, password: &str) -> Result<StoredCredential, CredentialStoreError> {
        todo!()
    }

    fn get(&self, origin: &str) -> Result<Option<StoredCredential>, CredentialStoreError> {
        todo!()
    }

    fn list_origins(&self) -> Result<Vec<String>, CredentialStoreError> {
        Ok(self.list_summaries()?.into_iter().map(|s| s.origin).collect())
    }

    fn list_summaries(&self) -> Result<Vec<CredentialSummary>, CredentialStoreError> {
        todo!()
    }

    fn delete(&self, origin: &str) -> Result<bool, CredentialStoreError> {
        todo!()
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
}

impl CredentialStoring for InMemoryCredentialStore {
    fn put(&self, origin: &str, username: &str, password: &str) -> Result<StoredCredential, CredentialStoreError> {
        todo!()
    }

    fn get(&self, origin: &str) -> Result<Option<StoredCredential>, CredentialStoreError> {
        todo!()
    }

    fn list_origins(&self) -> Result<Vec<String>, CredentialStoreError> {
        todo!()
    }

    fn list_summaries(&self) -> Result<Vec<CredentialSummary>, CredentialStoreError> {
        todo!()
    }

    fn delete(&self, origin: &str) -> Result<bool, CredentialStoreError> {
        todo!()
    }
}
