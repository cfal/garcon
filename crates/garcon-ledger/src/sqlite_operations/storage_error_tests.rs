use std::{error::Error, io, sync::Arc};

use rusqlite::ffi;

use super::{tests::boundary, *};

fn busy() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_BUSY), None)
}

fn denied() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        ffi::Error::new(ffi::SQLITE_AUTH),
        Some("not authorized".into()),
    )
}

fn schema() -> LedgerError {
    LedgerError::Schema("Synthetic schema refusal".into())
}

fn corrupt() -> UndecodableLedgerRowError {
    UndecodableLedgerRowError {
        cause: LedgerCodecError::Type("Synthetic corrupt layout".into()),
    }
}

fn timed_out() -> io::Error {
    io::ErrorKind::TimedOut.into()
}

#[test]
fn every_storage_failure_erases_to_the_box_its_site_built() {
    let cases: [(&str, StorageError, Box<dyn Error>); 12] = [
        (
            "sqlite",
            StorageError::sqlite(busy()),
            Box::new(SqliteError::new(busy())),
        ),
        (
            "codec",
            StorageError::Codec(LedgerCodecError::Type("Synthetic codec refusal".into())),
            Box::new(LedgerCodecError::Type("Synthetic codec refusal".into())),
        ),
        (
            "undecodable",
            StorageError::Undecodable(corrupt()),
            Box::new(corrupt()),
        ),
        (
            "block read",
            StorageError::BlockRead(timed_out()),
            Box::new(BlockReadFailure(Arc::new(timed_out()))),
        ),
        (
            "block",
            StorageError::Block(BlockError::Truncated),
            Box::new(BlockError::Truncated),
        ),
        ("ledger", StorageError::Ledger(schema()), Box::new(schema())),
        ("io", StorageError::Io(timed_out()), Box::new(timed_out())),
        (
            "query of sqlite",
            StorageError::from(QueryError(busy())),
            QueryError(busy()).into(),
        ),
        (
            "query of storage",
            StorageError::from(QueryError(StorageError::Ledger(schema()))),
            QueryError(Box::<dyn Error>::from(schema())).into(),
        ),
        (
            "transaction work",
            StorageError::from(TransactionError {
                cause: TransactionStep::Work(StorageError::Undecodable(corrupt())),
                rollback_failure: None,
            }),
            TransactionError {
                cause: TransactionStep::Work(Box::<dyn Error>::from(corrupt())),
                rollback_failure: None,
            }
            .into(),
        ),
        (
            "transaction work without rollback",
            StorageError::from(TransactionError {
                cause: TransactionStep::Work(StorageError::sqlite(busy())),
                rollback_failure: Some(SqliteError::new(denied())),
            }),
            TransactionError {
                cause: TransactionStep::Work(Box::<dyn Error>::from(SqliteError::new(busy()))),
                rollback_failure: Some(SqliteError::new(denied())),
            }
            .into(),
        ),
        (
            "transaction commit without rollback",
            StorageError::from(TransactionError::<StorageError> {
                cause: TransactionStep::Commit(SqliteError::new(busy())),
                rollback_failure: Some(SqliteError::new(denied())),
            }),
            TransactionError::<Box<dyn Error>> {
                cause: TransactionStep::Commit(SqliteError::new(busy())),
                rollback_failure: Some(SqliteError::new(denied())),
            }
            .into(),
        ),
    ];
    let changed: Vec<String> = cases
        .into_iter()
        .filter_map(|(label, typed, built)| {
            let (typed, built) = (boundary(typed.into()), boundary(built));
            (typed != built).then(|| format!("{label}: {typed} != {built}"))
        })
        .collect();
    assert_eq!(changed, Vec::<String>::new());
}
