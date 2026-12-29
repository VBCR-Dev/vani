//! Swift has no tests of this module: a scoped bookmark needs a sandboxed app. What can be said without one is.

use super::*;

#[test]
fn what_is_no_bookmark_gives_no_access() {
    assert!(resolve(b"bookmark-bytes").is_err());
    let scopes = SecurityScopedBookmarksActiveScopes::new();
    assert!(
        scopes
            .replace(&[b"bookmark-bytes".to_vec(), Vec::new()])
            .is_empty()
    );
    scopes.stop_all();
    scopes.stop_all();
}

#[test]
#[cfg(not(target_os = "macos"))]
fn elsewhere_a_bookmark_is_an_error() {
    let err = create(Path::new("/")).unwrap_err().to_string();
    assert!(err.contains("only on macOS"), "{err}");
}
