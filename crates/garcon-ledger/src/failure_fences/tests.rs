use std::{collections::HashSet, convert::Infallible, error::Error, io, rc::Rc, sync::Arc};

use garcon_base::errors::NamedError;
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::{DomainError, as_domain_error};
use rusqlite::ffi;

use super::*;
use crate::{
    blocks::BlockError,
    connection_setup::{LedgerSynchronous, open_connection},
    directories::ensure_ledger_root_directory,
    errors::{BlockReadFailure, transcript_failure_metadata},
    sqlite_operations::{TransactionError, TransactionStep},
    store::{LedgerAdmissionError, StoreClosed},
};

const CHAT: &str = "fenced";

type Shape = fn() -> Box<dyn Error>;
type Refusal = (
    &'static str,
    StoreAccessError<Box<dyn Error>>,
    Box<dyn Error>,
);

fn raw(code: i32) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(code), None)
}

fn sqlite(code: i32) -> Box<dyn Error> {
    Box::new(SqliteError::new(raw(code)))
}

fn busy() -> Box<dyn Error> {
    sqlite(ffi::SQLITE_BUSY)
}

fn corrupt() -> Box<dyn Error> {
    sqlite(ffi::SQLITE_CORRUPT)
}

fn stale() -> Box<dyn Error> {
    Box::new(LedgerError::StaleView {
        chat_id: CHAT.into(),
        requested_view_id: "requested".into(),
        current_view_id: "current".into(),
    })
}

fn query(cause: Box<dyn Error>) -> Box<dyn Error> {
    Box::new(QueryFailure(cause))
}

fn transaction(cause: Box<dyn Error>, rollback_failure: Box<dyn Error>) -> Box<dyn Error> {
    Box::new(TransactionFailure {
        cause,
        rollback_failure,
    })
}

fn rolled_back(cause: TransactionStep<Box<dyn Error>>) -> Box<dyn Error> {
    TransactionError {
        cause,
        rollback_failure: None,
    }
    .into()
}

fn timed_out() -> io::Error {
    io::ErrorKind::TimedOut.into()
}

fn shapes() -> [(&'static str, Shape); 30] {
    [
        ("stale view", stale),
        ("schema", || {
            LedgerError::Schema("Synthetic schema refusal".into()).into()
        }),
        ("bulk operation abandoned", || {
            LedgerError::BulkOperationAbandoned {
                chat_id: CHAT.into(),
            }
            .into()
        }),
        ("view not initialized", || {
            LedgerError::ViewNotInitialized {
                chat_id: CHAT.into(),
            }
            .into()
        }),
        ("invalid replay request", || {
            LedgerError::InvalidReplayRequest("Synthetic replay refusal".into()).into()
        }),
        ("already fenced", || {
            LedgerError::Fenced {
                chat_id: CHAT.into(),
                cause: busy(),
            }
            .into()
        }),
        ("codec type", || {
            LedgerCodecError::Type("Synthetic codec refusal".into()).into()
        }),
        ("codec block", || {
            LedgerCodecError::Block(BlockError::Truncated).into()
        }),
        ("codec agent switch executor", || {
            LedgerCodecError::InvalidAgentSwitchExecutor.into()
        }),
        ("sqlite busy", busy),
        ("sqlite constraint", || sqlite(ffi::SQLITE_CONSTRAINT)),
        ("sqlite corrupt", corrupt),
        ("raw sqlite busy", || raw(ffi::SQLITE_BUSY).into()),
        ("raw sqlite corrupt", || raw(ffi::SQLITE_CORRUPT).into()),
        ("query sqlite busy", || query(busy())),
        ("query stale view", || query(stale())),
        ("query sqlite corrupt", || query(corrupt())),
        ("transaction busy rollback busy", || {
            transaction(busy(), busy())
        }),
        ("transaction stale view rollback busy", || {
            transaction(stale(), busy())
        }),
        ("transaction corrupt rollback busy", || {
            transaction(corrupt(), busy())
        }),
        ("transaction busy rollback corrupt", || {
            transaction(busy(), corrupt())
        }),
        ("transaction busy rollback query", || {
            transaction(busy(), query(busy()))
        }),
        ("transaction stale view rolled back", || {
            rolled_back(TransactionStep::Work(stale()))
        }),
        ("transaction busy commit rolled back", || {
            rolled_back(TransactionStep::Commit(SqliteError::new(raw(
                ffi::SQLITE_BUSY,
            ))))
        }),
        ("undecodable row", || {
            UndecodableLedgerRowError {
                cause: LedgerCodecError::Type("Synthetic corrupt layout".into()),
            }
            .into()
        }),
        ("block read", || {
            BlockReadFailure(Arc::new(timed_out())).into()
        }),
        ("block", || BlockError::Truncated.into()),
        ("io", || timed_out().into()),
        ("retryable domain", || {
            DomainError::new(
                ErrorCode::TRANSCRIPT_WORK_BUSY,
                "Synthetic busy refusal",
                503,
                true,
            )
            .into()
        }),
        ("type error", || {
            NamedError {
                name: "TypeError".into(),
                message: "Synthetic type refusal".into(),
                code: None,
            }
            .into()
        }),
    ]
}

fn returned(error: &(dyn Error + 'static)) -> String {
    let name = transcript_failure_metadata(error).name;
    as_domain_error(error).map_or_else(
        || name.to_owned(),
        |domain| format!("{name} {} retryable {}", domain.status, domain.retryable),
    )
}

fn read_fence(fences: &LedgerFailureFences) -> &'static str {
    match (
        fences.read_failures.get(CHAT),
        fences.write_failures.get(CHAT),
    ) {
        (None, _) => "none",
        (Some(read), Some(write)) if Rc::ptr_eq(&read.0, &write.0) => "same cause",
        (Some(_), Some(_)) => "rehydrate cause",
        (Some(_), None) => "read only",
    }
}

fn read(entry: &mut ConnectionEntry, shape: Shape) -> String {
    let mut fences = LedgerFailureFences::default();
    let error: Box<dyn Error> = fences
        .read(CHAT, || Ok(entry), |_| Err::<(), _>(shape()))
        .unwrap_err()
        .into();
    let fenced = if fences.has_read_failure(CHAT) {
        "fence"
    } else {
        "pass"
    };
    format!("{fenced} {}", returned(error.as_ref()))
}

fn write(
    entry: &mut ConnectionEntry,
    shape: Shape,
    in_transaction: bool,
    rehydrate: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<()>,
) -> String {
    let mut fences = LedgerFailureFences::default();
    let error: Box<dyn Error> = fences
        .write(
            CHAT,
            || Ok(&mut *entry),
            |entry| {
                if in_transaction {
                    entry.db.execute_batch("BEGIN")?;
                }
                Err::<(), _>(shape())
            },
            rehydrate,
        )
        .unwrap_err()
        .into();
    if !entry.db.is_autocommit() {
        entry.db.execute_batch("ROLLBACK").unwrap();
    }
    let fenced = if fences.write_failures.contains_key(CHAT) {
        "fence"
    } else {
        "pass"
    };
    format!(
        "{fenced} reads {} {}",
        read_fence(&fences),
        returned(error.as_ref())
    )
}

fn staged(entry: &mut ConnectionEntry, shape: Shape) -> String {
    match staged_write_error(entry, shape(), |_| Ok(())) {
        StagedWriteError::Schema(message) => format!("schema {message}"),
        StagedWriteError::Storage { read, .. } => match read {
            ReadFence::None => "storage reads none".into(),
            ReadFence::SameCause => "storage reads same cause".into(),
            ReadFence::Rehydrate(_) => "storage reads rehydrate cause".into(),
        },
    }
}

#[test]
fn each_failure_shape_keeps_its_fence_and_retry_classification() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let mut entry =
        open_connection(&root_path, CHAT, LedgerSynchronous::Normal, &HashSet::new()).unwrap();
    let actual: Vec<String> = shapes()
        .into_iter()
        .map(|(label, shape)| {
            format!(
                "{label}: read {} | write {} | write rehydrate failing {} | write in transaction {} | staged {} | compromises {}",
                read(&mut entry, shape),
                write(&mut entry, shape, false, |_| Ok(())),
                write(&mut entry, shape, false, |_| Err(corrupt())),
                write(&mut entry, shape, true, |_| Ok(())),
                staged(&mut entry, shape),
                compromises_storage(shape().as_ref()),
            )
        })
        .collect();
    let expected: [&str; 30] = [
        "stale view: read pass StaleTranscriptViewError | write pass reads none StaleTranscriptViewError | write rehydrate failing pass reads none StaleTranscriptViewError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "schema: read pass LedgerSchemaError | write pass reads none LedgerSchemaError | write rehydrate failing pass reads none LedgerSchemaError | write in transaction fence reads same cause LedgerFencedError | staged schema Synthetic schema refusal | compromises false",
        "bulk operation abandoned: read pass LedgerBulkOperationAbandonedError | write pass reads none LedgerBulkOperationAbandonedError | write rehydrate failing pass reads none LedgerBulkOperationAbandonedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "view not initialized: read pass TranscriptViewNotInitializedError | write pass reads none TranscriptViewNotInitializedError | write rehydrate failing pass reads none TranscriptViewNotInitializedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "invalid replay request: read pass InvalidTranscriptReplayRequestError | write pass reads none InvalidTranscriptReplayRequestError | write rehydrate failing pass reads none InvalidTranscriptReplayRequestError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "already fenced: read pass LedgerFencedError | write pass reads none LedgerFencedError | write rehydrate failing pass reads none LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "codec type: read pass TypeError | write pass reads none TypeError | write rehydrate failing pass reads none TypeError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "codec block: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "codec agent switch executor: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "sqlite busy: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "sqlite constraint: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "sqlite corrupt: read fence LedgerFencedError | write fence reads same cause LedgerFencedError | write rehydrate failing fence reads same cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises true",
        "raw sqlite busy: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "raw sqlite corrupt: read fence LedgerFencedError | write fence reads same cause LedgerFencedError | write rehydrate failing fence reads same cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "query sqlite busy: read fence LedgerFencedError | write fence reads same cause LedgerFencedError | write rehydrate failing fence reads same cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "query stale view: read fence LedgerFencedError | write fence reads same cause LedgerFencedError | write rehydrate failing fence reads same cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "query sqlite corrupt: read fence LedgerFencedError | write fence reads same cause LedgerFencedError | write rehydrate failing fence reads same cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises true",
        "transaction busy rollback busy: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises true",
        "transaction stale view rollback busy: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises true",
        "transaction corrupt rollback busy: read fence LedgerFencedError | write fence reads same cause LedgerFencedError | write rehydrate failing fence reads same cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises true",
        "transaction busy rollback corrupt: read fence LedgerFencedError | write fence reads same cause LedgerFencedError | write rehydrate failing fence reads same cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises true",
        "transaction busy rollback query: read fence LedgerFencedError | write fence reads same cause LedgerFencedError | write rehydrate failing fence reads same cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises true",
        "transaction stale view rolled back: read pass StaleTranscriptViewError | write pass reads none StaleTranscriptViewError | write rehydrate failing pass reads none StaleTranscriptViewError | write in transaction fence reads same cause LedgerFencedError | staged storage reads same cause | compromises false",
        "transaction busy commit rolled back: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "undecodable row: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises true",
        "block read: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "block: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "io: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "retryable domain: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
        "type error: read fence LedgerFencedError | write fence reads none LedgerFencedError | write rehydrate failing fence reads rehydrate cause LedgerFencedError | write in transaction fence reads same cause LedgerFencedError | staged storage reads none | compromises false",
    ];
    assert_eq!(actual.len(), expected.len());
    let changed: Vec<&String> = actual
        .iter()
        .zip(expected)
        .filter(|(row, expected)| row.as_str() != *expected)
        .map(|(row, _)| row)
        .collect();
    assert_eq!(changed, Vec::<&String>::new());
}

fn erased(error: Box<dyn Error>) -> String {
    let metadata = transcript_failure_metadata(error.as_ref());
    format!(
        "{error} | {error:?} | {}/{}",
        metadata.name,
        metadata.code.unwrap_or("-")
    )
}

#[test]
fn each_store_access_refusal_erases_to_the_box_the_fences_built() {
    let failure = SharedLedgerFailure::new(busy());
    let cases: [Refusal; 7] = [
        ("closed", StoreAccessError::Closed, StoreClosed.into()),
        (
            "admission",
            StoreAccessError::Admission(LedgerAdmissionError::NotInstalled),
            Box::new(LedgerAdmissionError::NotInstalled),
        ),
        (
            "fenced",
            StoreAccessError::fenced(CHAT, &failure),
            failure.fenced(CHAT),
        ),
        (
            "widened closed",
            StoreAccessError::<Infallible>::Closed.widen(),
            StoreClosed.into(),
        ),
        (
            "widened admission",
            StoreAccessError::<Infallible>::Admission(LedgerAdmissionError::UnknownChat).widen(),
            Box::new(LedgerAdmissionError::UnknownChat),
        ),
        (
            "widened fence",
            StoreAccessError::<Infallible>::fenced(CHAT, &failure).widen(),
            failure.fenced(CHAT),
        ),
        ("work", StoreAccessError::Work(stale()), stale()),
    ];
    let changed: Vec<String> = cases
        .into_iter()
        .filter_map(|(label, typed, built)| {
            let (typed, built) = (erased(typed.into()), erased(built));
            (typed != built).then(|| format!("{label}: {typed} != {built}"))
        })
        .collect();
    assert_eq!(changed, Vec::<String>::new());
}

#[test]
fn a_staged_schema_refusal_settles_as_its_work_error_without_a_fence() {
    let mut fences = LedgerFailureFences::default();
    let refusal = fences
        .settle_staged_write::<()>(
            CHAT,
            Err(StagedWriteError::Schema("synthetic staged refusal".into())),
        )
        .unwrap_err();
    assert!(
        matches!(
            &refusal,
            StoreAccessError::Work(LedgerError::Schema(message))
                if message == "synthetic staged refusal"
        ),
        "{refusal:?}"
    );
    assert!(fences.write_fence(CHAT).is_none());
    assert!(fences.read_fence(CHAT).is_none());
}

#[test]
fn typed_storage_failures_preserve_fence_classification_through_transactions() {
    let corrupt = || SqliteError::new(raw(ffi::SQLITE_CORRUPT));
    let busy = || SqliteError::new(raw(ffi::SQLITE_BUSY));
    let schema = || StorageError::Ledger(LedgerError::Schema("synthetic".into()));
    let transaction = |cause, rollback_failure| {
        StorageError::from(TransactionError {
            cause,
            rollback_failure,
        })
    };
    for error in [
        schema(),
        StorageError::Codec(LedgerCodecError::Type("synthetic".into())),
        StorageError::Sqlite(busy()),
        StorageError::Sqlite(corrupt()),
        StorageError::Query(Box::new(schema())),
        transaction(TransactionStep::Begin(busy()), None),
        transaction(TransactionStep::Commit(corrupt()), None),
        transaction(TransactionStep::Work(schema()), None),
        transaction(TransactionStep::Work(schema()), Some(busy())),
        transaction(TransactionStep::Work(schema()), Some(corrupt())),
        transaction(
            TransactionStep::Work(StorageError::Query(Box::new(schema()))),
            Some(busy()),
        ),
    ] {
        let typed = error.class();
        let erased: Box<dyn Error> = error.into();
        let expected = erased.class();
        assert_eq!(
            (typed.domain, typed.read_unsafe),
            (expected.domain, expected.read_unsafe),
            "{erased:?}"
        );
    }
}
