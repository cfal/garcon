use std::{
    collections::HashSet,
    error::Error,
    fs::OpenOptions,
    io::{Seek, SeekFrom, Write},
};

use garcon_ledger::{
    connection_entry::ConnectionEntry,
    connection_setup::{LedgerSynchronous, open_connection, rehydrate_connection},
    directories::ensure_ledger_root_directory,
    errors::{LedgerCodecError, LedgerError, safe_fence_diagnostic},
    failure_fences::LedgerFailureFences,
    sqlite_operations::{
        TransactionFailure, as_error, get_transaction_rollback_failure, run_query, run_transaction,
    },
};
use rusqlite::{
    Connection, ffi,
    hooks::{AuthAction, AuthContext, Authorization, TransactionOperation},
};

#[test]
fn failed_transaction_rolls_back_and_remains_a_write_fence() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let mut entry = open_connection(
        &root_path,
        "test",
        LedgerSynchronous::Normal,
        &HashSet::new(),
    )
    .unwrap();
    let mut fences = LedgerFailureFences::default();

    let response = fences.write(
        "test",
        || Ok(&mut entry),
        |entry| -> Result<(), Box<dyn Error>> {
            run_transaction(&entry.db, || {
                entry.db.execute_batch(
                    "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
                     VALUES ('one', 'current', 'synthetic-time', 1)",
                )?;
                entry.db.execute_batch(
                    "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
                     VALUES ('two', 'current', 'synthetic-time', 1)",
                )?;
                Ok::<_, rusqlite::Error>(())
            })
            .map_err(Into::into)
        },
        rehydrate_connection,
    );
    let error: Box<dyn Error> = response.unwrap_err().into();
    assert!(matches!(
        error.downcast_ref::<LedgerError>(),
        Some(LedgerError::Fenced { .. })
    ));
    let diagnostic = safe_fence_diagnostic(error.as_ref());
    assert_eq!(diagnostic.cause_name, "SQLiteError");
    assert_eq!(diagnostic.cause_code, "SQLITE_CONSTRAINT_UNIQUE");
    assert!(entry.db.is_autocommit());
    assert!(entry.current.is_none());
    let count = fences
        .read(
            "test",
            || Ok(&mut entry),
            |entry| -> Result<i64, Box<dyn Error>> {
                Ok(entry
                    .db
                    .query_row("SELECT count(*) FROM transcript_views", [], |row| {
                        row.get::<_, i64>(0)
                    })?)
            },
        )
        .unwrap();
    assert_eq!(count, 0);
    assert!(
        fences
            .write(
                "test",
                || panic!("a fenced write must not acquire the connection"),
                |_| -> Result<(), Box<dyn Error>> { Ok(()) },
                rehydrate_connection
            )
            .is_err()
    );
}

#[test]
fn a_failed_query_fences_only_the_originating_chat() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let mut a = open_connection(
        &root_path,
        "one",
        LedgerSynchronous::Normal,
        &HashSet::new(),
    )
    .unwrap();
    let mut b = open_connection(
        &root_path,
        "two",
        LedgerSynchronous::Normal,
        &HashSet::new(),
    )
    .unwrap();
    let mut fences = LedgerFailureFences::default();
    let fail: Box<dyn Error> = fences
        .read(
            "one",
            || Ok(&mut a),
            |entry| -> Result<String, Box<dyn Error>> {
                run_query(&entry.db, |db| {
                    db.query_row("SELECT nope FROM transcript_views", [], |row| {
                        row.get::<_, String>(0)
                    })
                })
                .map_err(Into::into)
            },
        )
        .unwrap_err()
        .into();
    assert_eq!(
        safe_fence_diagnostic(fail.as_ref()).cause_code,
        "SQLITE_ERROR"
    );
    assert!(fences.has_read_failure("one"));
    assert!(!fences.has_read_failure("two"));
    assert!(
        fences
            .write(
                "one",
                || panic!("must not reopen a fenced ledger"),
                |_| -> Result<(), Box<dyn Error>> { Ok(()) },
                rehydrate_connection
            )
            .is_err()
    );
    assert!(
        fences
            .read(
                "two",
                || Ok(&mut b),
                |_| -> Result<(), Box<dyn Error>> { Ok(()) }
            )
            .is_ok()
    );
}

#[test]
fn sqlite_corruption_during_a_write_fences_reads_even_in_autocommit() {
    assert_read_fence_for_autocommit_write("SQLITE_CORRUPT", |_| Err(corrupt_write().into()));
}

#[test]
fn corruption_in_a_transaction_cause_fences_reads_even_in_autocommit() {
    assert_read_fence_for_autocommit_write("SQLITE_CORRUPT", |entry| {
        Err(TransactionFailure {
            cause: as_error(corrupt_write()),
            rollback_failure: as_error(entry.db.execute_batch("ROLLBACK").unwrap_err()),
        }
        .into())
    });
}

fn corrupt_write() -> rusqlite::Error {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("fault.sqlite");
    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE probe (value TEXT)").unwrap();
    let root_page: i64 = db
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE name = 'probe'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let page_size: i64 = db
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap();
    drop(db);
    let mut bytes = OpenOptions::new().write(true).open(&path).unwrap();
    let offset = u64::try_from((root_page - 1) * page_size).unwrap();
    bytes.seek(SeekFrom::Start(offset)).unwrap();
    bytes.write_all(&[0]).unwrap();
    drop(bytes);
    let db = Connection::open(path).unwrap();

    let error = db
        .execute("INSERT INTO probe VALUES ('synthetic')", [])
        .unwrap_err();
    assert!(db.is_autocommit());
    error
}

#[test]
fn query_failure_during_a_write_fences_reads_even_in_autocommit() {
    assert_read_fence_for_autocommit_write("SQLITE_ERROR", |entry| {
        run_query(&entry.db, |db| {
            db.query_row("SELECT nonexistent FROM transcript_views", [], |_| Ok(()))
        })
        .map_err(Into::into)
    });
}

#[test]
fn query_failure_during_rollback_fences_reads_after_the_connection_exits_its_transaction() {
    assert_read_fence_for_autocommit_write("SQLITE_ERROR", |entry| {
        let cause = entry.db.execute_batch("ROLLBACK").unwrap_err();
        let rollback_failure = run_query(&entry.db, |db| {
            db.query_row("SELECT nonexistent FROM transcript_views", [], |_| Ok(()))
        })
        .unwrap_err()
        .into();
        Err(TransactionFailure {
            cause: as_error(cause),
            rollback_failure,
        }
        .into())
    });
}

#[test]
fn a_malformed_row_type_error_does_not_fence_the_ledger() {
    let root = tempfile::tempdir().unwrap();
    let mut entry = open_connection(
        root.path().to_str().unwrap(),
        "test",
        LedgerSynchronous::Normal,
        &HashSet::new(),
    )
    .unwrap();
    let mut fences = LedgerFailureFences::default();
    let failure: Box<dyn Error> = fences
        .write::<(), Box<dyn Error>>(
            "test",
            || Ok(&mut entry),
            |_| Err(LedgerCodecError::Type("Malformed row".into()).into()),
            |_| panic!("a type error must not attempt recovery"),
        )
        .unwrap_err()
        .into();
    assert!(
        matches!(failure.downcast_ref::<LedgerCodecError>(), Some(LedgerCodecError::Type(message)) if message == "Malformed row")
    );
    assert!(
        fences
            .read(
                "test",
                || Ok(&mut entry),
                |_| -> Result<(), Box<dyn Error>> { Ok(()) }
            )
            .is_ok()
    );
    assert!(
        fences
            .write(
                "test",
                || Ok(&mut entry),
                |_| -> Result<(), Box<dyn Error>> { Ok(()) },
                rehydrate_connection
            )
            .is_ok()
    );
}

fn assert_read_fence_for_autocommit_write(
    expected_code: &str,
    work: impl FnOnce(&mut ConnectionEntry) -> Result<(), Box<dyn Error>>,
) {
    let root = tempfile::tempdir().unwrap();
    let mut entry = open_connection(
        root.path().to_str().unwrap(),
        "test",
        LedgerSynchronous::Normal,
        &HashSet::new(),
    )
    .unwrap();
    let mut fences = LedgerFailureFences::default();
    let failure: Box<dyn Error> = fences
        .write(
            "test",
            || Ok(&mut entry),
            work,
            |_| panic!("a read-unsafe write must not attempt recovery"),
        )
        .unwrap_err()
        .into();
    assert_eq!(
        safe_fence_diagnostic(failure.as_ref()).cause_code,
        expected_code
    );
    assert!(entry.db.is_autocommit());
    let read: Box<dyn Error> = fences
        .read::<(), Box<dyn Error>>(
            "test",
            || panic!("a fenced read must not acquire the connection"),
            |_| Ok(()),
        )
        .unwrap_err()
        .into();
    assert!(matches!(
        read.downcast_ref::<LedgerError>(),
        Some(LedgerError::Fenced { .. })
    ));
    assert_eq!(
        safe_fence_diagnostic(read.as_ref()).cause_code,
        expected_code
    );
}

#[test]
fn failed_rollback_preserves_the_sqlite_cause_and_fences_reads() {
    let root = tempfile::tempdir().unwrap();
    let mut entry = open_connection(
        root.path().to_str().unwrap(),
        "test",
        LedgerSynchronous::Normal,
        &HashSet::new(),
    )
    .unwrap();
    entry
        .db
        .authorizer(Some(|context: AuthContext<'_>| match context.action {
            AuthAction::Transaction {
                operation: TransactionOperation::Rollback,
            } => Authorization::Deny,
            _ => Authorization::Allow,
        }))
        .unwrap();

    let mut fences = LedgerFailureFences::default();
    let error: Box<dyn Error> = fences
        .write::<(), Box<dyn Error>>(
            "test",
            || Ok(&mut entry),
            |entry| {
                run_transaction(&entry.db, || -> Result<(), Box<dyn Error>> {
                    Err(rusqlite::Error::SqliteFailure(
                        ffi::Error::new(ffi::SQLITE_CORRUPT),
                        Some("database disk image is malformed".into()),
                    )
                    .into())
                })
                .map_err(Into::into)
            },
            rehydrate_connection,
        )
        .unwrap_err()
        .into();
    entry
        .db
        .authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
        .unwrap();
    entry.db.execute_batch("ROLLBACK").unwrap();

    let diagnostic = safe_fence_diagnostic(error.as_ref());
    assert_eq!(diagnostic.cause_name, "SQLiteError");
    assert_eq!(diagnostic.cause_code, "SQLITE_CORRUPT");
    assert!(fences.has_read_failure("test"));
}

#[test]
fn a_busy_begin_does_not_roll_back_another_connections_transaction() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("test.sqlite");
    let one = Connection::open(&path).unwrap();
    let two = Connection::open(path).unwrap();
    two.busy_timeout(std::time::Duration::ZERO).unwrap();
    one.execute_batch("BEGIN IMMEDIATE").unwrap();
    let result: Result<(), Box<dyn Error>> =
        run_transaction(&two, || -> Result<(), Box<dyn Error>> {
            panic!("busy write reached statements")
        })
        .map_err(Into::into);
    let error = result.unwrap_err();
    assert!(get_transaction_rollback_failure(error.as_ref()).is_none());
    assert_eq!(error.to_string(), "database is locked");
    assert!(two.is_autocommit());
    assert!(!one.is_autocommit());
    one.execute_batch("ROLLBACK").unwrap();
}
