// Ports CredentialStoreTests. testNativeProtocolCredentialOps... and ...Validation... are about native_protocol's
// replies; what they show of the store (exact origins, summaries without a password, a second delete) is here, for both
// stores. The macOS Keychain itself is not touched by any test.

use super::*;

const ORIGIN: &str = "https://acme.myworkdayjobs.com";

#[test]
fn origin_parsing_and_canonicalization() {
    let parts = |raw: &str| {
        let o = CredentialOrigin::parse(raw).unwrap();
        assert_eq!(o.canonical, raw);
        (o.scheme, o.host, o.port)
    };
    let want = |scheme: &str, host: &str, port| (scheme.to_owned(), host.to_owned(), port);
    assert_eq!(parts(ORIGIN), want("https", "acme.myworkdayjobs.com", 443));
    assert_eq!(
        parts("https://portal.example.com:8443"),
        want("https", "portal.example.com", 8443)
    );
    assert_eq!(
        parts("http://localhost:3000"),
        want("http", "localhost", 3000)
    );

    // Paths, queries, fragments, userinfo, a default port written out, uppercase, other schemes, control characters.
    let long = format!("https://{}.com", "a".repeat(260));
    for bad in [
        "",
        "https://acme.myworkdayjobs.com/",
        "https://acme.myworkdayjobs.com/login",
        "https://acme.myworkdayjobs.com?next=/",
        "https://acme.myworkdayjobs.com#top",
        "https://user:pass@acme.myworkdayjobs.com",
        "https://acme.myworkdayjobs.com:443",
        "http://example.com:80",
        "https://ACME.myworkdayjobs.com",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "chrome-extension://abcdef",
        "https://acme.myworkdayjobs.com\n",
        " https://acme.myworkdayjobs.com",
        "not-an-origin",
        &long,
    ] {
        assert_eq!(CredentialOrigin::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn keychain_attributes_use_internet_password_and_the_shared_access_group() {
    use KeychainValue::{Bool, Constant, Data, Int, Text};
    let group = "HAUHVD8M37.dev.vbcr.vani";
    let store = KeychainCredentialStore::new(KeychainCredentialStore::SERVICE_IDENTIFIER, group);
    let origin = CredentialOrigin::parse(ORIGIN).unwrap();
    let text = |s: &str| Text(s.to_owned());
    let holds = |query: &KeychainQuery, want: &[(&str, KeychainValue)]| {
        for (name, value) in want {
            assert!(query.get(name) == Some(value), "{name}");
        }
    };
    let put = store.put_attributes(&origin, "alice@example.test", "synthetic-password-1");
    let shared = [
        ("kSecClass", Constant("kSecClassInternetPassword")),
        ("kSecAttrSecurityDomain", text("dev.vbcr.vani.credentials")),
        ("kSecAttrAccessGroup", text(group)),
        ("kSecUseDataProtectionKeychain", Bool(true)),
    ];
    holds(&put, &shared);
    holds(
        &put,
        &[
            ("kSecAttrServer", text("acme.myworkdayjobs.com")),
            ("kSecAttrProtocol", Constant("kSecAttrProtocolHTTPS")),
            ("kSecAttrPort", Int(443)),
            ("kSecAttrPath", text("")),
            ("kSecAttrAccount", text("alice@example.test")),
            ("kSecValueData", Data(b"synthetic-password-1".to_vec())),
            ("kSecAttrComment", text(ORIGIN)),
            (
                "kSecAttrAccessible",
                Constant("kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly"),
            ),
        ],
    );
    let list = store.list_query();
    holds(&list, &shared);
    holds(
        &list,
        &[
            ("kSecReturnAttributes", Bool(true)),
            ("kSecReturnData", Bool(false)),
        ],
    );

    let shown = format!("{put:?} {list:?}");
    assert!(
        !shown.contains("synthetic") && !shown.contains("alice"),
        "{shown}"
    );
}

#[test]
fn a_missing_entitlement_is_explained() {
    let why = KeychainCredentialStore::error_message("save", ERR_SEC_MISSING_ENTITLEMENT);
    assert!(
        why.contains("cannot save sign-ins") && why.contains("not signed for the shared Keychain"),
        "{why}"
    );
}

#[test]
fn a_password_is_never_printed() {
    let c = StoredCredential::new(
        ORIGIN,
        "candidate@example.test",
        "synthetic-secret-pw",
        "now",
    );
    assert!(!format!("{c:?}").contains("synthetic-secret-pw"));
}

/// What every store does, whatever keeps the items.
fn is_a_credential_store(store: &dyn CredentialStoring) {
    assert!(store.list_origins().unwrap().is_empty());
    assert_eq!(store.get(ORIGIN).unwrap(), None);
    let saved = store
        .put(ORIGIN, "candidate@example.test", "synthetic-secret-pw")
        .unwrap();
    assert_eq!(store.get(ORIGIN).unwrap(), Some(saved.clone()));
    assert_eq!(
        (saved.username.as_str(), saved.password.as_str()),
        ("candidate@example.test", "synthetic-secret-pw")
    );

    // A different subdomain, scheme or port must not match.
    for other in [
        "https://other.myworkdayjobs.com",
        "http://acme.myworkdayjobs.com",
        "https://acme.myworkdayjobs.com:8443",
    ] {
        assert_eq!(store.get(other).unwrap(), None, "{other}");
    }
    let summary = CredentialSummary::new(ORIGIN, "candidate@example.test", saved.updated_at);
    assert_eq!(store.list_summaries().unwrap(), [summary]);

    // One sign-in for an origin: a second save replaces it.
    store
        .put(ORIGIN, "second@example.test", "another-pw")
        .unwrap();
    assert_eq!(store.list_origins().unwrap(), [ORIGIN]);
    assert_eq!(
        store.get(ORIGIN).unwrap().unwrap().username,
        "second@example.test"
    );

    let long = "p".repeat(MAX_PASSWORD_BYTES + 1);
    let who = "u".repeat(MAX_USERNAME_BYTES + 1);
    for (origin, username, password) in [
        ("https://acme.myworkdayjobs.com/login", "alice", "pw"),
        (ORIGIN, "", "pw"),
        (ORIGIN, "alice", ""),
        (ORIGIN, "bad\nuser", "pw"),
        (ORIGIN, &who, "pw"),
        (ORIGIN, "alice", &long),
    ] {
        let e = store.put(origin, username, password).unwrap_err();
        assert_eq!(e.code, "bad_request");
        assert!(!e.message.contains("alice"), "{e}");
    }
    assert_eq!(
        store
            .get("https://acme.myworkdayjobs.com/login")
            .unwrap_err()
            .code,
        "bad_request"
    );
    assert_eq!(
        store.delete("not-an-origin").unwrap_err().code,
        "bad_request"
    );
    assert_eq!(
        store.get(ORIGIN).unwrap().unwrap().username,
        "second@example.test",
        "a refused save changes nothing"
    );

    assert!(store.delete(ORIGIN).unwrap());
    assert!(!store.delete(ORIGIN).unwrap());
    assert_eq!(store.get(ORIGIN).unwrap(), None);
    assert!(store.list_origins().unwrap().is_empty());
}

#[test]
fn the_in_memory_store() {
    is_a_credential_store(&InMemoryCredentialStore::new());
}

/// The system store of Linux and Windows, over items kept in memory: the real ones need a desktop session.
#[cfg(not(target_os = "macos"))]
mod system_store {
    use std::any::Any;
    use std::collections::HashMap;
    use std::sync::Once;

    use keyring::credential::{
        Credential, CredentialApi, CredentialBuilderApi, CredentialPersistence,
    };
    use keyring::{Error, Result};

    use super::*;

    static ITEMS: Mutex<BTreeMap<(String, String), Vec<u8>>> = Mutex::new(BTreeMap::new());

    fn items() -> MutexGuard<'static, BTreeMap<(String, String), Vec<u8>>> {
        ITEMS.lock().unwrap_or_else(PoisonError::into_inner)
    }

    struct Item(String, String);

    impl CredentialApi for Item {
        fn set_password(&self, password: &str) -> Result<()> {
            self.set_secret(password.as_bytes())
        }

        fn set_secret(&self, secret: &[u8]) -> Result<()> {
            // The Credential Manager's own limit.
            if secret.len() > 2560 || secret.windows(8).any(|w| w == b"refuseme") {
                return Err(Error::TooLong("secret".to_owned(), 2560));
            }
            items().insert((self.0.clone(), self.1.clone()), secret.to_vec());
            Ok(())
        }

        fn get_password(&self) -> Result<String> {
            String::from_utf8(self.get_secret()?).map_err(|e| Error::BadEncoding(e.into_bytes()))
        }

        fn get_secret(&self) -> Result<Vec<u8>> {
            items()
                .get(&(self.0.clone(), self.1.clone()))
                .cloned()
                .ok_or(Error::NoEntry)
        }

        fn get_attributes(&self) -> Result<HashMap<String, String>> {
            Ok(HashMap::new())
        }

        fn update_attributes(&self, _: &HashMap<&str, &str>) -> Result<()> {
            Ok(())
        }

        fn delete_credential(&self) -> Result<()> {
            items()
                .remove(&(self.0.clone(), self.1.clone()))
                .map(|_| ())
                .ok_or(Error::NoEntry)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    struct Builder;

    impl CredentialBuilderApi for Builder {
        fn build(&self, _: Option<&str>, service: &str, user: &str) -> Result<Box<Credential>> {
            Ok(Box::new(Item(service.to_owned(), user.to_owned())))
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn persistence(&self) -> CredentialPersistence {
            CredentialPersistence::ProcessOnly
        }
    }

    /// Each test has its own service, as the items are the whole process's.
    fn store(service: &str) -> KeychainCredentialStore {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| keyring::set_default_credential_builder(Box::new(Builder)));
        KeychainCredentialStore::new(service, "")
    }

    fn held(service: &str) -> Vec<String> {
        items()
            .keys()
            .filter(|(s, _)| s == service)
            .map(|(_, user)| user.clone())
            .collect()
    }

    #[test]
    fn it_is_a_credential_store() {
        is_a_credential_store(&store("whole"));
    }

    #[test]
    fn more_sign_ins_than_one_item_can_list_are_all_listed() {
        let store = store("many");
        let origins: Vec<String> = (100..160)
            .map(|i| format!("https://portal-{i}.example.com"))
            .collect();
        for origin in &origins {
            store.put(origin, "candidate@example.test", "pw").unwrap();
        }
        assert_eq!(store.list_origins().unwrap(), origins);
        let pages = held("many")
            .iter()
            .filter(|name| name.starts_with("index "))
            .count();
        assert!(pages > 1, "{pages}");
        // Emptying the first page does not hide the ones after it, and its room is used again.
        for origin in &origins[..40] {
            assert!(store.delete(origin).unwrap());
        }
        assert_eq!(store.list_origins().unwrap(), origins[40..]);
        store
            .put(&origins[0], "candidate@example.test", "pw")
            .unwrap();
        assert_eq!(store.list_origins().unwrap().len(), 21);
        assert_eq!(
            held("many")
                .iter()
                .filter(|name| name.starts_with("index "))
                .count(),
            pages
        );
    }

    #[test]
    fn a_save_the_system_refuses_is_an_error_and_leaves_nothing() {
        let store = store("refusing");
        store.put(ORIGIN, "candidate@example.test", "pw").unwrap();
        let e = store
            .put(ORIGIN, "candidate@example.test", "refuseme-now")
            .unwrap_err();
        assert_eq!(e.code, "keychain");
        assert!(!e.message.contains("refuseme"), "{e}");
        assert_eq!(store.get(ORIGIN).unwrap(), None);
        assert!(store.list_origins().unwrap().is_empty());
    }

    /// A password `password` allows can still be more than one item of the Credential Manager holds.
    #[test]
    fn a_sign_in_too_long_for_the_system_keeps_the_one_before() {
        let store = store("long");
        store.put(ORIGIN, "candidate@example.test", "pw").unwrap();
        let before = store.list_summaries().unwrap();
        for bytes in [2560, MAX_PASSWORD_BYTES] {
            let e = store
                .put(ORIGIN, "second@example.test", &"p".repeat(bytes))
                .unwrap_err();
            assert_eq!(e.code, "keychain");
            assert!(
                !e.message.contains("ppp") && !e.message.contains("second"),
                "{e}"
            );
            assert_eq!(store.get(ORIGIN).unwrap().unwrap().password, "pw");
            assert_eq!(store.list_summaries().unwrap(), before);
        }
        store
            .put(ORIGIN, "second@example.test", &"p".repeat(2400))
            .unwrap();
        assert_eq!(store.get(ORIGIN).unwrap().unwrap().password.len(), 2400);
    }

    #[test]
    fn an_item_that_is_not_vanis_is_an_error_that_does_not_show_it() {
        let store = store("damaged");
        items().insert(
            ("damaged".to_owned(), ORIGIN.to_owned()),
            b"synthetic-raw".to_vec(),
        );
        let e = store.get(ORIGIN).unwrap_err();
        assert_eq!(e.code, "keychain");
        assert!(!e.message.contains("synthetic-raw"), "{e}");
        items().insert(("damaged".to_owned(), "index 0".to_owned()), b"[]".to_vec());
        assert!(
            store.list_origins().is_err(),
            "a list that cannot be read is not an empty one"
        );
    }

    #[test]
    fn saves_at_the_same_time_are_all_listed() {
        let store = store("together");
        std::thread::scope(|s| {
            for i in 0..8 {
                let store = &store;
                s.spawn(move || {
                    store
                        .put(&format!("https://p{i}.example.com"), "u", "pw")
                        .unwrap()
                });
            }
        });
        assert_eq!(store.list_origins().unwrap().len(), 8);
    }
}
