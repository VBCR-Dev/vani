// Ports SQLiteBankStoreTests. How a refused row is noted, and what bank.json does about it, is in bank_store's tests.

use std::fs;

use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::bank::Settings;
use crate::bank_store::tests::{SKIPPED, answer, answer_json, bank_json, bank_of, noted};

const TOO_BIG: i64 = i32::MAX as i64 + 1;

fn temp_mirror() -> (TempDir, SQLiteBankStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SQLiteBankStore::new(dir.path().join("store")).unwrap();
    (dir, store)
}

fn counted(key: &str, value: &str, uses: i64, fills: i64) -> Answer {
    Answer {
        uses,
        fills,
        ..answer(key, value)
    }
}

#[test]
fn schema_creation_and_empty_read() {
    let (_dir, store) = temp_mirror();
    assert_eq!(store.read().unwrap(), Snapshot::new(0, Bank::empty()));
    assert_eq!(store.current_revision().unwrap(), 0);
}

#[test]
fn automatic_migration_from_bank_json() {
    let dir = tempfile::tempdir().unwrap();
    let row = Answer {
        labels: vec!["name".to_owned()],
        signatures: vec!["sig:1".to_owned()],
        ..answer("full_name", "Ada Lovelace")
    };
    let mut bank = bank_of([row]);
    bank.settings = Settings::new(true, vec!["ignore.example".to_owned()]);
    fs::write(
        dir.path().join("bank.json"),
        json!({ "rev": 7, "bank": bank }).to_string(),
    )
    .unwrap();
    assert_eq!(
        SQLiteBankStore::new(dir.path()).unwrap().read().unwrap(),
        Snapshot::new(7, bank)
    );
}

#[test]
fn granular_patch_upsert_and_delete() {
    let (_dir, store) = temp_mirror();
    let secret = Answer {
        labels: vec!["ssn".to_owned()],
        ..answer("secret_ssn", "000-00-0000")
    };
    let res = store
        .patch(&[answer("city", "London"), secret], &[], None)
        .unwrap();
    assert_eq!(
        res,
        SQLiteBankStorePatchResult {
            rev: 1,
            dropped_secret: 1
        }
    );
    assert_eq!(
        store.read().unwrap().bank,
        bank_of([answer("city", "London")])
    );

    assert_eq!(store.patch(&[], &["city".to_owned()], None).unwrap().rev, 2);
    assert_eq!(store.read().unwrap(), Snapshot::new(2, Bank::empty()));
}

/// Keys and values are bound, never written into the SQL.
#[test]
fn read_loads_every_answer_row() {
    let (_dir, store) = temp_mirror();
    let keys = [
        "a_key",
        "b_key",
        "it's_key",
        "c_key",
        "x'); DROP TABLE answers;--",
        "役職 名",
    ];
    let rows = keys.map(|k| answer(k, &format!("v-{k}")));
    store.patch(&rows, &[], None).unwrap();
    assert_eq!(store.read().unwrap().bank, bank_of(rows));
}

#[test]
fn resync_replaces_rows_and_sets_the_revision() {
    let (_dir, store) = temp_mirror();
    store
        .resync(&Snapshot::new(1, bank_of([answer("stale_row", "v")])))
        .unwrap();
    let row = Answer {
        labels: vec!["l".to_owned(), "second".to_owned()],
        ..answer("fresh_row", "v")
    };
    let mut bank = bank_of([row]);
    bank.settings = Settings::new(true, vec!["h.example".to_owned()]);
    store.resync(&Snapshot::new(7, bank.clone())).unwrap();
    assert_eq!(store.read().unwrap(), Snapshot::new(7, bank));
    // Rev 7 is now the base for a patch.
    assert_eq!(store.patch(&[], &[], Some(7)).unwrap().rev, 8);
    let e = store.patch(&[], &[], Some(7)).unwrap_err();
    assert_eq!(
        e.downcast_ref(),
        Some(&SQLiteBankStoreStoreError::Conflict(8))
    );
}

#[test]
fn resync_keeps_the_largest_counter() {
    let (_dir, store) = temp_mirror();
    let max = i64::from(i32::MAX);
    let bank = bank_of([counted("role title", "engineer", max, max)]);
    store.resync(&Snapshot::new(2, bank.clone())).unwrap();
    assert_eq!(store.read().unwrap().bank, bank);
}

/// A snapshot that bypasses count() must not fail the mirror. The unfit row is skipped and noted.
#[test]
fn resync_skips_a_counter_past_the_largest() {
    let (_dir, store) = temp_mirror();
    let kept = counted("kept row", "kept-row", 4, 2);
    let overflow = counted("overflow row", "skipped-row", TOO_BIG, 1);
    let notes = noted(|| {
        store
            .resync(&Snapshot::new(4, bank_of([overflow, kept.clone()])))
            .unwrap()
    });
    assert_eq!(notes, SKIPPED);
    assert_eq!(
        store.read().unwrap(),
        Snapshot::new(4, bank_of([kept.clone()]))
    );

    let both = bank_of([counted("overflow row", "now-kept", 1, 1), kept]);
    store.resync(&Snapshot::new(5, both.clone())).unwrap();
    assert_eq!(store.read().unwrap().bank, both);
}

#[test]
fn patch_skips_a_counter_past_the_largest_and_a_later_patch_saves() {
    let (_dir, store) = temp_mirror();
    let kept = counted("kept row", "kept-row", 1, 0);
    let notes = noted(|| {
        let res = store
            .patch(
                &[
                    counted("overflow row", "skipped-row", 2, TOO_BIG),
                    kept.clone(),
                ],
                &[],
                None,
            )
            .unwrap();
        assert_eq!(
            res,
            SQLiteBankStorePatchResult {
                rev: 1,
                dropped_secret: 0
            }
        );
    });
    assert_eq!(notes, SKIPPED);
    assert_eq!(store.read().unwrap().bank, bank_of([kept.clone()]));

    let fixed = counted("overflow row", "now-kept", 2, 3);
    assert_eq!(
        store
            .patch(std::slice::from_ref(&fixed), &[], None)
            .unwrap()
            .rev,
        2
    );
    assert_eq!(store.read().unwrap().bank, bank_of([fixed, kept]));
}

#[test]
fn put_is_a_compare_and_swap() {
    let (_dir, store) = temp_mirror();
    let bank = |key: &str| bank_json(&[answer_json(key, json!({}))]);
    assert_eq!(
        store.put(0, &bank("aa")).unwrap(),
        PutResult::Stored {
            rev: 1,
            dropped_secret: 0
        }
    );
    let PutResult::Conflict(snap) = store.put(0, &bank("bb")).unwrap() else {
        panic!("a stale put must conflict")
    };
    assert_eq!(snap, store.read().unwrap());
    assert!(store.put(1, &json!({ "version": 9 })).is_err());
    assert_eq!(store.current_revision().unwrap(), 1);
}

#[test]
fn a_file_that_is_not_a_database_is_an_error_and_is_left() {
    let dir = tempfile::tempdir().unwrap();
    let junk = "not a database, and long enough to have a header ".repeat(8);
    fs::write(dir.path().join("bank.sqlite"), &junk).unwrap();
    assert!(SQLiteBankStore::new(dir.path()).is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("bank.sqlite")).unwrap(),
        junk
    );
}

#[cfg(unix)]
#[test]
fn directory_and_database_files_are_the_owners_alone() {
    use crate::bank_store::tests::mode;
    let (_dir, store) = temp_mirror();
    assert_eq!(mode(&store.directory), 0o700);
    assert_eq!(mode(&store.database_url), 0o600);

    // A second open handle makes SQLite keep the -wal and -shm files after the writer closes its own.
    let reader =
        Connection::open_with_flags(&store.database_url, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let rows: i64 = reader
        .query_row("SELECT COUNT(*) FROM answers;", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 0);
    store
        .resync(&Snapshot::new(1, bank_of([answer("city", "London")])))
        .unwrap();
    for name in ["bank.sqlite", "bank.sqlite-wal", "bank.sqlite-shm"] {
        assert_eq!(mode(&store.directory.join(name)), 0o600, "{name}");
    }
}
