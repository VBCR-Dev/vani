//! The system's store for model keys, one generic item per (service, login name): the login Keychain
//! on macOS, the same items the Swift app and `vani` use; the Secret Service on Linux; the Credential
//! Manager on Windows. Errors name the store's own status, never a value.

#[cfg(target_os = "macos")]
pub(super) use mac::*;
#[cfg(not(target_os = "macos"))]
pub(super) use portable::*;

#[cfg(target_os = "macos")]
mod mac {
    use std::ptr;

    use core_foundation::base::{CFType, CFTypeRef, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::data::CFData;
    use core_foundation::date::CFDate;
    use core_foundation::dictionary::{CFDictionary, CFMutableDictionary};
    use core_foundation::string::{CFString, CFStringRef};
    use security_framework_sys::base::{errSecItemNotFound, errSecSuccess};
    use security_framework_sys::item::{
        kSecAttrAccount, kSecAttrLabel, kSecAttrService, kSecClass, kSecClassGenericPassword,
        kSecMatchLimit, kSecReturnAttributes, kSecReturnData, kSecValueData,
    };
    use security_framework_sys::keychain_item::{
        SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate,
    };
    use time::OffsetDateTime;

    use crate::drafting::KeychainFailure;

    // Not in security-framework-sys.
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecAttrModificationDate: CFStringRef;
        static kSecMatchLimitOne: CFStringRef;
    }

    /// 2001-01-01T00:00:00Z, CFDate's epoch, in Unix seconds.
    const CF_EPOCH: f64 = 978_307_200.0;

    type Query = CFMutableDictionary<CFString, CFType>;

    fn constant(name: CFStringRef) -> CFString {
        // SAFETY: every caller passes one of Security's own string constants, which are never freed.
        unsafe { CFString::wrap_under_get_rule(name) }
    }

    fn matching(service: &str, account: &str) -> Query {
        let mut query = Query::new();
        // SAFETY: reading the framework's constants, initialised when it was loaded.
        unsafe {
            query.set(
                constant(kSecClass),
                constant(kSecClassGenericPassword).into_CFType(),
            );
            query.set(
                constant(kSecAttrService),
                CFString::new(service).into_CFType(),
            );
            query.set(
                constant(kSecAttrAccount),
                CFString::new(account).into_CFType(),
            );
        }
        query
    }

    fn check(status: i32) -> Result<(), KeychainFailure> {
        match status {
            s if s == errSecSuccess => Ok(()),
            s if s == errSecItemNotFound => Err(KeychainFailure::NotFound),
            s => Err(KeychainFailure::Status(format!("status {s}"))),
        }
    }

    /// The one item `service` and `account` name, with what `wanted` asks to be returned.
    fn copy(
        service: &str,
        account: &str,
        wanted: CFStringRef,
    ) -> Result<Option<CFType>, KeychainFailure> {
        let mut query = matching(service, account);
        query.set(constant(wanted), CFBoolean::true_value().into_CFType());
        let mut out: CFTypeRef = ptr::null();
        // SAFETY: the query outlives the call, and a non-null result is owned by this function.
        unsafe {
            query.set(
                constant(kSecMatchLimit),
                constant(kSecMatchLimitOne).into_CFType(),
            );
            check(SecItemCopyMatching(query.as_concrete_TypeRef(), &mut out))?;
            Ok((!out.is_null()).then(|| CFType::wrap_under_create_rule(out)))
        }
    }

    pub(in crate::drafting) fn update(
        service: &str,
        account: &str,
        key: &str,
    ) -> Result<(), KeychainFailure> {
        let query = matching(service, account);
        // SAFETY: both dictionaries outlive the call.
        unsafe {
            let data = CFData::from_buffer(key.as_bytes()).into_CFType();
            let change = CFDictionary::from_CFType_pairs(&[(constant(kSecValueData), data)]);
            check(SecItemUpdate(
                query.as_concrete_TypeRef(),
                change.as_concrete_TypeRef(),
            ))
        }
    }

    pub(in crate::drafting) fn add(
        service: &str,
        account: &str,
        key: &str,
    ) -> Result<(), KeychainFailure> {
        let mut item = matching(service, account);
        // SAFETY: the item outlives the call; a null result pointer asks for nothing back.
        unsafe {
            item.set(
                constant(kSecValueData),
                CFData::from_buffer(key.as_bytes()).into_CFType(),
            );
            item.set(
                constant(kSecAttrLabel),
                CFString::new(service).into_CFType(),
            );
            check(SecItemAdd(item.as_concrete_TypeRef(), ptr::null_mut()))
        }
    }

    pub(in crate::drafting) fn delete(service: &str, account: &str) -> Result<(), KeychainFailure> {
        let query = matching(service, account);
        // SAFETY: the query outlives the call.
        check(unsafe { SecItemDelete(query.as_concrete_TypeRef()) })
    }

    pub(in crate::drafting) fn read(
        service: &str,
        account: &str,
    ) -> Result<Vec<u8>, KeychainFailure> {
        // SAFETY: reading a framework constant.
        let item = copy(service, account, unsafe { kSecReturnData })?;
        item.and_then(|i| i.downcast::<CFData>())
            .map(|d| d.bytes().to_vec())
            .ok_or_else(|| KeychainFailure::Status("no data".into()))
    }

    /// When the item was last changed, when the store says. The query returns attributes only, so it
    /// never raises an access prompt.
    pub(in crate::drafting) fn modification_date(
        service: &str,
        account: &str,
    ) -> Result<Option<OffsetDateTime>, KeychainFailure> {
        // SAFETY: reading a framework constant.
        let item = copy(service, account, unsafe { kSecReturnAttributes })?;
        let Some(attributes) = item.and_then(|i| i.downcast::<CFDictionary>()) else {
            return Ok(None);
        };
        // SAFETY: the value found belongs to `attributes`, and is retained before that is released.
        let date = unsafe {
            attributes
                .find(kSecAttrModificationDate.cast())
                .and_then(|v| CFType::wrap_under_get_rule(*v).downcast::<CFDate>())
        };
        Ok(date.and_then(|d| {
            let nanoseconds = (d.abs_time() + CF_EPOCH) * 1e9;
            OffsetDateTime::from_unix_timestamp_nanos(nanoseconds as i128).ok()
        }))
    }
}

#[cfg(not(target_os = "macos"))]
mod portable {
    use keyring::Entry;
    use time::OffsetDateTime;

    use crate::drafting::KeychainFailure;

    fn failure(e: keyring::Error) -> KeychainFailure {
        // `Ambiguous` and `BadEncoding` carry what was found, so they are named here, not printed.
        KeychainFailure::Status(match e {
            keyring::Error::NoEntry => return KeychainFailure::NotFound,
            keyring::Error::Ambiguous(_) => "more than one item matches".into(),
            keyring::Error::BadEncoding(_) => "the item is not text".into(),
            e => e.to_string(),
        })
    }

    fn entry(service: &str, account: &str) -> Result<Entry, KeychainFailure> {
        Entry::new(service, account).map_err(failure)
    }

    /// The store replaces or creates in one call, so there is never an item to `add` after this.
    pub(in crate::drafting) fn update(
        service: &str,
        account: &str,
        key: &str,
    ) -> Result<(), KeychainFailure> {
        entry(service, account)?.set_password(key).map_err(failure)
    }

    pub(in crate::drafting) fn add(
        service: &str,
        account: &str,
        key: &str,
    ) -> Result<(), KeychainFailure> {
        update(service, account, key)
    }

    pub(in crate::drafting) fn delete(service: &str, account: &str) -> Result<(), KeychainFailure> {
        entry(service, account)?
            .delete_credential()
            .map_err(failure)
    }

    pub(in crate::drafting) fn read(
        service: &str,
        account: &str,
    ) -> Result<Vec<u8>, KeychainFailure> {
        // The Windows backend keeps UTF-16, which only `get_password` turns back into the text it was given.
        entry(service, account)?
            .get_password()
            .map(String::into_bytes)
            .map_err(failure)
    }

    /// Whether the item exists; neither store's client says when it was changed. The secret is not
    /// fetched, but a locked Secret Service collection is asked to unlock.
    pub(in crate::drafting) fn modification_date(
        service: &str,
        account: &str,
    ) -> Result<Option<OffsetDateTime>, KeychainFailure> {
        entry(service, account)?
            .get_attributes()
            .map(|_| None)
            .map_err(failure)
    }
}
