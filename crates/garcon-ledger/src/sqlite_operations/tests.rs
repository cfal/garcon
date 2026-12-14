use std::{error::Error, ops::ControlFlow};

use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::{DomainError, as_domain_error};
use rusqlite::{
    Connection,
    hooks::{AuthAction, AuthContext, Authorization, TransactionOperation},
};

use super::*;
use crate::{
    blocks::{BlockDecoder, BlockEncoder},
    connection_entry::ViewRecord,
    connection_setup::{
        LedgerSynchronous, check_legacy_schema, create_legacy_schema, load_views, migrate_schema,
        to_view, validated_current_view, view_record,
    },
    contracts::{TranscriptView, TranscriptViewStatus, transcript_view_id},
    errors::{LedgerError, safe_fence_diagnostic, transcript_failure_metadata},
    ledger_v4::{
        LedgerV4BulkWriter, NewRow, TailInserter, ViewRows, lookup_row, maintenance_snapshot,
        maintenance_step, provider_activity_watermark, require_unoccupied_view, require_view_seq,
        schema::{check_schema, create_schema, prepare_new_file},
        seal_complete_blocks,
        test_support::{AT, notice},
        validated_next_ordinal, view_seq,
    },
    staging_views::{encode_drafts, insert_encoded_rows},
};

pub(super) fn boundary(error: Box<dyn Error>) -> String {
    let display = error.to_string();
    let debug = format!("{error:?}");
    let metadata = transcript_failure_metadata(error.as_ref());
    let metadata = format!("{}/{}", metadata.name, metadata.code.unwrap_or("-"));
    let status = as_domain_error(error.as_ref()).map_or(0, |error| error.status);
    let query = is_query_failure(error.as_ref());
    let rollback = get_transaction_rollback_failure(error.as_ref())
        .map_or_else(|| "-".to_owned(), ToString::to_string);
    let fence = safe_fence_diagnostic(&LedgerError::Fenced {
        chat_id: "synthetic".into(),
        cause: error,
    });
    format!(
        "{display} | {debug} | {metadata} | status {status} | query {query} | rollback {rollback} | fence {}/{}",
        fence.cause_name, fence.cause_code
    )
}

fn witness() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE witness (id INTEGER PRIMARY KEY);
         INSERT INTO witness VALUES (1);
         CREATE TABLE parent (id INTEGER PRIMARY KEY);
         CREATE TABLE child (parent INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);",
    )
    .unwrap();
    db
}

fn without_rollback(
    db: &mut Connection,
    work: impl FnOnce(&Connection) -> Box<dyn Error>,
) -> Box<dyn Error> {
    db.authorizer(Some(|context: AuthContext<'_>| match context.action {
        AuthAction::Transaction {
            operation: TransactionOperation::Rollback,
        } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .unwrap();
    let error = work(db);
    db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
        .unwrap();
    if !db.is_autocommit() {
        db.execute_batch("ROLLBACK").unwrap();
    }
    error
}

fn duplicate(db: &Connection) -> LedgerResult<()> {
    db.execute("INSERT INTO witness VALUES (1)", [])?;
    Ok(())
}

fn orphan(db: &Connection) -> LedgerResult<()> {
    db.execute("INSERT INTO child VALUES (7)", [])?;
    Ok(())
}

fn schema() -> LedgerResult<()> {
    Err(LedgerError::Schema("Synthetic schema refusal".into()).into())
}

fn domain() -> LedgerResult<()> {
    Err(DomainError::new(
        ErrorCode::STALE_TRANSCRIPT_VIEW,
        "Synthetic domain refusal",
        409,
        false,
    )
    .into())
}

fn erased<T>(result: Result<T, impl Into<Box<dyn Error>>>) -> Box<dyn Error> {
    match result {
        Ok(_) => "the primitive succeeded".into(),
        Err(error) => error.into(),
    }
}

fn failures() -> Vec<(&'static str, Box<dyn Error>)> {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("busy.sqlite");
    let holder = Connection::open(&path).unwrap();
    let busy = Connection::open(&path).unwrap();
    busy.busy_timeout(std::time::Duration::ZERO).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let begin_busy = erased(run_transaction(&busy, || -> LedgerResult<()> { Ok(()) }));
    holder.execute_batch("ROLLBACK").unwrap();

    let mut db = witness();
    vec![
        (
            "query sqlite",
            erased(run_query(&db, |db| {
                db.execute("INSERT INTO witness VALUES (1)", [])
            })),
        ),
        ("query erased sqlite", erased(run_query(&db, duplicate))),
        ("query ledger", erased(run_query(&db, |_| schema()))),
        ("query domain", erased(run_query(&db, |_| domain()))),
        ("transaction begin busy", begin_busy),
        (
            "transaction work sqlite",
            erased(run_transaction(&db, || duplicate(&db))),
        ),
        (
            "transaction work ledger",
            erased(run_transaction(&db, schema)),
        ),
        (
            "transaction work domain",
            erased(run_transaction(&db, domain)),
        ),
        (
            "transaction work query",
            erased(run_transaction(&db, || -> LedgerResult<()> {
                run_query(&db, duplicate)?;
                Ok(())
            })),
        ),
        (
            "transaction commit",
            erased(run_transaction(&db, || orphan(&db))),
        ),
        (
            "transaction work sqlite without rollback",
            without_rollback(&mut db, |db| erased(run_transaction(db, || duplicate(db)))),
        ),
        (
            "transaction work ledger without rollback",
            without_rollback(&mut db, |db| erased(run_transaction(db, schema))),
        ),
        (
            "transaction commit without rollback",
            without_rollback(&mut db, |db| erased(run_transaction(db, || orphan(db)))),
        ),
    ]
}

#[test]
fn a_primitive_failure_erases_to_the_box_the_boundary_has_always_seen() {
    let expected: [(&str, &str); 13] = [
        (
            "query sqlite",
            r#"UNIQUE constraint failed: witness.id | QueryFailure(SqliteError(SqliteFailure(Error { code: ConstraintViolation, extended_code: 1555 }, Some("UNIQUE constraint failed: witness.id")))) | SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY | status 0 | query true | rollback - | fence SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY"#,
        ),
        (
            "query erased sqlite",
            r#"UNIQUE constraint failed: witness.id | QueryFailure(SqliteError(SqliteFailure(Error { code: ConstraintViolation, extended_code: 1555 }, Some("UNIQUE constraint failed: witness.id")))) | SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY | status 0 | query true | rollback - | fence SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY"#,
        ),
        (
            "query ledger",
            r#"Synthetic schema refusal | QueryFailure(Schema("Synthetic schema refusal")) | LedgerSchemaError/- | status 0 | query true | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "query domain",
            r#"Synthetic domain refusal | QueryFailure(DomainError { code: ErrorCode("STALE_TRANSCRIPT_VIEW"), message: "Synthetic domain refusal", status: 409, retryable: false, kind: Domain, cause: None }) | DomainError/STALE_TRANSCRIPT_VIEW | status 0 | query true | rollback - | fence DomainError/STALE_TRANSCRIPT_VIEW"#,
        ),
        (
            "transaction begin busy",
            r#"database is locked | SqliteError(SqliteFailure(Error { code: DatabaseBusy, extended_code: 5 }, Some("database is locked"))) | SQLiteError/SQLITE_BUSY | status 0 | query false | rollback - | fence SQLiteError/SQLITE_BUSY"#,
        ),
        (
            "transaction work sqlite",
            r#"UNIQUE constraint failed: witness.id | SqliteError(SqliteFailure(Error { code: ConstraintViolation, extended_code: 1555 }, Some("UNIQUE constraint failed: witness.id"))) | SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY | status 0 | query false | rollback - | fence SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY"#,
        ),
        (
            "transaction work ledger",
            r#"Synthetic schema refusal | Schema("Synthetic schema refusal") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "transaction work domain",
            r#"Synthetic domain refusal | DomainError { code: ErrorCode("STALE_TRANSCRIPT_VIEW"), message: "Synthetic domain refusal", status: 409, retryable: false, kind: Domain, cause: None } | DomainError/STALE_TRANSCRIPT_VIEW | status 409 | query false | rollback - | fence DomainError/STALE_TRANSCRIPT_VIEW"#,
        ),
        (
            "transaction work query",
            r#"UNIQUE constraint failed: witness.id | QueryFailure(SqliteError(SqliteFailure(Error { code: ConstraintViolation, extended_code: 1555 }, Some("UNIQUE constraint failed: witness.id")))) | SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY | status 0 | query true | rollback - | fence SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY"#,
        ),
        (
            "transaction commit",
            r#"FOREIGN KEY constraint failed | SqliteError(SqliteFailure(Error { code: ConstraintViolation, extended_code: 787 }, Some("FOREIGN KEY constraint failed"))) | SQLiteError/SQLITE_CONSTRAINT_FOREIGNKEY | status 0 | query false | rollback - | fence SQLiteError/SQLITE_CONSTRAINT_FOREIGNKEY"#,
        ),
        (
            "transaction work sqlite without rollback",
            r#"UNIQUE constraint failed: witness.id | TransactionFailure { cause: SqliteError(SqliteFailure(Error { code: ConstraintViolation, extended_code: 1555 }, Some("UNIQUE constraint failed: witness.id"))), rollback_failure: SqliteError(SqliteFailure(Error { code: AuthorizationForStatementDenied, extended_code: 23 }, Some("not authorized"))) } | SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY | status 0 | query false | rollback not authorized | fence SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY"#,
        ),
        (
            "transaction work ledger without rollback",
            r#"Synthetic schema refusal | TransactionFailure { cause: Schema("Synthetic schema refusal"), rollback_failure: SqliteError(SqliteFailure(Error { code: AuthorizationForStatementDenied, extended_code: 23 }, Some("not authorized"))) } | LedgerSchemaError/- | status 0 | query false | rollback not authorized | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "transaction commit without rollback",
            r#"FOREIGN KEY constraint failed | TransactionFailure { cause: SqliteError(SqliteFailure(Error { code: ConstraintViolation, extended_code: 787 }, Some("FOREIGN KEY constraint failed"))), rollback_failure: SqliteError(SqliteFailure(Error { code: AuthorizationForStatementDenied, extended_code: 23 }, Some("not authorized"))) } | SQLiteError/SQLITE_CONSTRAINT_FOREIGNKEY | status 0 | query false | rollback not authorized | fence SQLiteError/SQLITE_CONSTRAINT_FOREIGNKEY"#,
        ),
    ];
    let changed: Vec<String> = failures()
        .into_iter()
        .zip(expected)
        .filter_map(|((label, error), (expected_label, expected))| {
            let seen = boundary(error);
            (label != expected_label || seen != expected).then(|| format!("{label}: {seen}"))
        })
        .collect();
    assert_eq!(changed, Vec::<String>::new());
}

const VIEW: &str = "erasure-view";

fn v4_ledger() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    prepare_new_file(&db).unwrap();
    create_schema(&db).unwrap();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES (?, 'current', ?, 1)",
        [VIEW, AT],
    )
    .unwrap();
    db
}

fn refusing_tables() -> Connection {
    let mut db = Connection::open_in_memory().unwrap();
    db.authorizer(Some(|context: AuthContext<'_>| match context.action {
        AuthAction::CreateTable { .. } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .unwrap();
    db
}

fn with_notices(count: usize) -> Connection {
    let db = v4_ledger();
    let drafts: Vec<_> = (0..count)
        .map(|index| notice(serde_json::json!({ "index": index })))
        .collect();
    let encoded = encode_drafts(&drafts).unwrap();
    let decoder = BlockDecoder::default();
    let view = transcript_view_id(VIEW).unwrap();
    run_transaction(&db, || {
        insert_encoded_rows(
            LedgerDatabase::new(&db, LedgerFormat::V4, &decoder),
            &view,
            &encoded,
            1,
        )
    })
    .unwrap();
    db
}

fn without_ordinal(count: usize, ordinal: u64) -> Connection {
    let db = with_notices(count);
    db.execute(
        "DELETE FROM transcript_rows WHERE id & 4294967295 = ?",
        [ordinal as i64],
    )
    .unwrap();
    db
}

fn undecodable_block() -> Connection {
    let db = with_notices(64);
    run_transaction(&db, || {
        seal_complete_blocks(
            &db,
            require_view_seq(&db, VIEW)?,
            &mut BlockEncoder::new()?,
            usize::MAX,
        )
    })
    .unwrap();
    db.execute("UPDATE transcript_blocks SET payload_zstd = x'00'", [])
        .unwrap();
    db
}

fn insert_notice(db: &Connection, ordinal: u64) -> Box<dyn Error> {
    let draft = notice(serde_json::json!({}));
    erased(TailInserter::open(db, VIEW).and_then(|mut inserter| {
        inserter.insert(
            ordinal,
            NewRow {
                kind: "notice",
                at: AT,
                client_message_id: None,
                payload_json: "{}",
                data: &draft.data,
            },
        )
    }))
}

fn v4<'a>(db: &'a Connection, decoder: &'a BlockDecoder) -> LedgerDatabase<'a> {
    LedgerDatabase::new(db, LedgerFormat::V4, decoder)
}

fn rows<'a>(db: &'a Connection, decoder: &'a BlockDecoder) -> ViewRows<'a> {
    ViewRows::open(db, VIEW, decoder).unwrap().unwrap()
}

fn record(view_id: &str, status: &str) -> ViewRecord {
    ViewRecord {
        view_id: view_id.into(),
        status: status.into(),
        created_at: AT.into(),
        content_start_ordinal: 1,
    }
}

fn bulk_view() -> TranscriptView {
    TranscriptView {
        view_id: transcript_view_id(VIEW).unwrap(),
        status: TranscriptViewStatus::Current,
        created_at: AT.into(),
        content_start_ordinal: 1,
    }
}

fn stored(ordinal: u64, payload_json: &str) -> StoredLedgerRow {
    StoredLedgerRow {
        view_id: VIEW.into(),
        ordinal: Number(ordinal as f64),
        kind: "notice".into(),
        at: AT.into(),
        client_message_id: None,
        payload_json: payload_json.into(),
    }
}

fn storage_failures() -> Vec<(&'static str, Box<dyn Error>)> {
    let decoder = BlockDecoder::default();
    let empty = Connection::open_in_memory().unwrap();
    let ledger = v4_ledger();
    let future = Connection::open_in_memory().unwrap();
    future.execute_batch("PRAGMA user_version = 9").unwrap();
    let partial = Connection::open_in_memory().unwrap();
    partial.execute_batch("PRAGMA user_version = 4").unwrap();
    let far = v4_ledger();
    far.execute(
        "INSERT INTO transcript_views(view_seq, view_id, status, created_at, content_start_ordinal)
         VALUES (2147483648, 'far', 'staging', ?, 1)",
        [AT],
    )
    .unwrap();
    let headless = with_notices(1);
    headless
        .execute_batch("DROP TABLE transcript_blocks")
        .unwrap();
    let watermark = v4_ledger();
    watermark
        .execute(
            "UPDATE transcript_views
             SET last_provider_activity_ordinal = 0, last_provider_activity_at = ?",
            [AT],
        )
        .unwrap();
    let watermark_seq = view_seq(&watermark, VIEW).unwrap().unwrap();
    let gap = without_ordinal(3, 2);
    let damaged = undecodable_block();
    let healthy = with_notices(2);
    let root = tempfile::tempdir().unwrap();
    let occupied = root.path().join("occupied.sqlite");
    std::fs::write(&occupied, b"occupied").unwrap();
    let writer = |name: &str, begun: bool| {
        let mut writer =
            LedgerV4BulkWriter::create(&root.path().join(name), LedgerSynchronous::Normal).unwrap();
        if begun {
            writer.begin_view(&bulk_view()).unwrap();
        }
        writer
    };
    vec![
        ("append ordinal zero", insert_notice(&ledger, 0)),
        (
            "append duplicate ordinal",
            insert_notice(&with_notices(1), 1),
        ),
        ("missing view", erased(require_view_seq(&ledger, "missing"))),
        ("view lookup without schema", erased(view_seq(&empty, VIEW))),
        ("view sequence out of range", erased(view_seq(&far, "far"))),
        (
            "occupied new view",
            erased(require_unoccupied_view(&with_notices(1), VIEW)),
        ),
        (
            "tail gap",
            erased(rows(&gap, &decoder).validated_last_ordinal()),
        ),
        (
            "validated next ordinal over a tail gap",
            erased(validated_next_ordinal(&gap, VIEW)),
        ),
        (
            "next ordinal without blocks",
            erased(next_ordinal(v4(&headless, &decoder), VIEW)),
        ),
        (
            "legacy next ordinal without rows",
            erased(next_ordinal(
                LedgerDatabase::new(&empty, LedgerFormat::Legacy, &decoder),
                VIEW,
            )),
        ),
        (
            "undecodable block row",
            erased(rows(&damaged, &decoder).row(5)),
        ),
        (
            "scan over an undecodable block",
            erased(
                rows(&damaged, &decoder).ascending(0, 10, &mut |_| -> LedgerResult<
                    ControlFlow<()>,
                > {
                    Ok(ControlFlow::Continue(()))
                }),
            ),
        ),
        (
            "scan visitor refusal",
            erased(
                rows(&healthy, &decoder).ascending(0, 2, &mut |_| -> LedgerResult<
                    ControlFlow<()>,
                > {
                    Err(LedgerError::Ledger("Synthetic visitor refusal".into()).into())
                }),
            ),
        ),
        (
            "seal over a tail gap",
            erased(maintenance_step(
                &without_ordinal(3, 1),
                Some(&transcript_view_id(VIEW).unwrap()),
                Default::default(),
            )),
        ),
        (
            "maintenance snapshot of a missing view",
            erased(maintenance_snapshot(
                &ledger,
                Some(&transcript_view_id("missing").unwrap()),
            )),
        ),
        (
            "invalid provider watermark",
            erased(provider_activity_watermark(&watermark, watermark_seq, 1)),
        ),
        (
            "lookup names a missing row",
            erased(lookup_row(v4(&ledger, &decoder), VIEW, |_| Ok(Some(9)))),
        ),
        ("unsupported schema version", erased(check_schema(&future))),
        ("incomplete schema", erased(check_schema(&partial))),
        (
            "unsupported legacy schema version",
            erased(check_legacy_schema(&future)),
        ),
        (
            "schema created where tables are refused",
            erased(create_schema(&refusing_tables())),
        ),
        (
            "legacy schema created where tables are refused",
            erased(create_legacy_schema(&refusing_tables())),
        ),
        (
            "legacy index migration without rows",
            erased(migrate_schema(&Connection::open_in_memory().unwrap(), 1)),
        ),
        (
            "two current views",
            erased(validated_current_view(&[
                record("first", "current"),
                record("second", "current"),
            ])),
        ),
        (
            "empty current view id",
            erased(validated_current_view(&[record("", "current")])),
        ),
        (
            "unknown view status",
            erased(to_view(&record("archived", "archived"))),
        ),
        ("views without schema", erased(load_views(&empty))),
        (
            "view record without schema",
            erased(view_record(
                &empty,
                &transcript_view_id(VIEW).unwrap(),
                "staging",
            )),
        ),
        (
            "bulk target not empty",
            erased(LedgerV4BulkWriter::create(
                &occupied,
                LedgerSynchronous::Normal,
            )),
        ),
        (
            "bulk target is a directory",
            erased(LedgerV4BulkWriter::create(
                root.path(),
                LedgerSynchronous::Normal,
            )),
        ),
        (
            "bulk append without a view",
            erased(writer("viewless.sqlite", false).append(&[stored(1, "{}")])),
        ),
        (
            "bulk view begun twice",
            erased(writer("twice.sqlite", true).begin_view(&bulk_view())),
        ),
        (
            "bulk rows out of order",
            erased(writer("skipping.sqlite", true).append(&[stored(2, "{}")])),
        ),
        (
            "bulk row undecodable",
            erased(writer("malformed.sqlite", true).append(&[stored(1, "{")])),
        ),
    ]
}

#[test]
fn a_storage_operation_failure_erases_to_the_box_the_boundary_has_always_seen() {
    let expected: [(&str, &str); 34] = [
        (
            "append ordinal zero",
            r#"Transcript ordinal 0 is outside the ledger-v4 range | Schema("Transcript ordinal 0 is outside the ledger-v4 range") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "append duplicate ordinal",
            r#"UNIQUE constraint failed: transcript_rows.id | SqliteError(SqliteFailure(Error { code: ConstraintViolation, extended_code: 1555 }, Some("UNIQUE constraint failed: transcript_rows.id"))) | SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY | status 0 | query false | rollback - | fence SQLiteError/SQLITE_CONSTRAINT_PRIMARYKEY"#,
        ),
        (
            "missing view",
            r#"Transcript view is missing | Schema("Transcript view is missing") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "view lookup without schema",
            r#"no such table: transcript_views | QueryFailure(SqliteError(SqliteFailure(Error { code: Unknown, extended_code: 1 }, Some("no such table: transcript_views")))) | SQLiteError/SQLITE_ERROR | status 0 | query true | rollback - | fence SQLiteError/SQLITE_ERROR"#,
        ),
        (
            "view sequence out of range",
            r#"Stored transcript row is invalid | UndecodableLedgerRowError { cause: Type("Transcript view sequence is out of range") } | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query false | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
        (
            "occupied new view",
            r#"Stored transcript row is invalid | UndecodableLedgerRowError { cause: Type("A new transcript view sequence already holds rows or blocks") } | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query false | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
        (
            "tail gap",
            r#"Stored transcript row is invalid | UndecodableLedgerRowError { cause: Type("Transcript rows do not cover a contiguous ordinal range") } | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query false | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
        (
            "validated next ordinal over a tail gap",
            r#"Stored transcript row is invalid | QueryFailure(UndecodableLedgerRowError { cause: Type("Transcript rows do not cover a contiguous ordinal range") }) | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query true | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
        (
            "next ordinal without blocks",
            r#"no such table: transcript_blocks | QueryFailure(SqliteError(SqliteFailure(Error { code: Unknown, extended_code: 1 }, Some("no such table: transcript_blocks")))) | SQLiteError/SQLITE_ERROR | status 0 | query true | rollback - | fence SQLiteError/SQLITE_ERROR"#,
        ),
        (
            "legacy next ordinal without rows",
            r#"no such table: transcript_rows | QueryFailure(SqliteError(SqliteFailure(Error { code: Unknown, extended_code: 1 }, Some("no such table: transcript_rows")))) | SQLiteError/SQLITE_ERROR | status 0 | query true | rollback - | fence SQLiteError/SQLITE_ERROR"#,
        ),
        (
            "undecodable block row",
            r#"Stored transcript row is invalid | UndecodableLedgerRowError { cause: Block(MissingContentSize) } | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query false | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
        (
            "scan over an undecodable block",
            r#"Stored transcript row is invalid | UndecodableLedgerRowError { cause: Block(MissingContentSize) } | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query false | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
        (
            "scan visitor refusal",
            r#"Synthetic visitor refusal | Ledger("Synthetic visitor refusal") | LedgerError/- | status 0 | query false | rollback - | fence LedgerError/UNKNOWN"#,
        ),
        (
            "seal over a tail gap",
            r#"Stored transcript row is invalid | UndecodableLedgerRowError { cause: Type("Transcript tail rows do not continue the sealed blocks") } | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query false | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
        (
            "maintenance snapshot of a missing view",
            r#"Transcript view is missing | Schema("Transcript view is missing") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "invalid provider watermark",
            r#"Stored transcript row is invalid | UndecodableLedgerRowError { cause: Type("Invalid provider activity watermark") } | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query false | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
        (
            "lookup names a missing row",
            r#"Stored transcript row is invalid | UndecodableLedgerRowError { cause: Type("Transcript lookup names a missing row") } | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query false | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
        (
            "unsupported schema version",
            r#"Unsupported transcript ledger schema version 9 | Schema("Unsupported transcript ledger schema version 9") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "incomplete schema",
            r#"Transcript ledger schema is incomplete | Schema("Transcript ledger schema is incomplete") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "unsupported legacy schema version",
            r#"Unsupported transcript ledger schema version 9 | Schema("Unsupported transcript ledger schema version 9") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "schema created where tables are refused",
            r#"not authorized | SqliteError(SqliteFailure(Error { code: AuthorizationForStatementDenied, extended_code: 23 }, Some("not authorized"))) | SQLiteError/SQLITE_AUTH | status 0 | query false | rollback - | fence SQLiteError/SQLITE_AUTH"#,
        ),
        (
            "legacy schema created where tables are refused",
            r#"not authorized | SqliteError(SqliteFailure(Error { code: AuthorizationForStatementDenied, extended_code: 23 }, Some("not authorized"))) | SQLiteError/SQLITE_AUTH | status 0 | query false | rollback - | fence SQLiteError/SQLITE_AUTH"#,
        ),
        (
            "legacy index migration without rows",
            r#"no such table: main.transcript_rows | SqliteError(SqliteFailure(Error { code: Unknown, extended_code: 1 }, Some("no such table: main.transcript_rows"))) | SQLiteError/SQLITE_ERROR | status 0 | query false | rollback - | fence SQLiteError/SQLITE_ERROR"#,
        ),
        (
            "two current views",
            r#"Established transcript ledger must have exactly one current view | Schema("Established transcript ledger must have exactly one current view") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "empty current view id",
            r#"Transcript view ID is required | Type("Transcript view ID is required") | TypeError/- | status 0 | query false | rollback - | fence TypeError/UNKNOWN"#,
        ),
        (
            "unknown view status",
            r#"Invalid transcript view status archived | Schema("Invalid transcript view status archived") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "views without schema",
            r#"no such table: transcript_views | QueryFailure(SqliteError(SqliteFailure(Error { code: Unknown, extended_code: 1 }, Some("no such table: transcript_views")))) | SQLiteError/SQLITE_ERROR | status 0 | query true | rollback - | fence SQLiteError/SQLITE_ERROR"#,
        ),
        (
            "view record without schema",
            r#"no such table: transcript_views | QueryFailure(SqliteError(SqliteFailure(Error { code: Unknown, extended_code: 1 }, Some("no such table: transcript_views")))) | SQLiteError/SQLITE_ERROR | status 0 | query true | rollback - | fence SQLiteError/SQLITE_ERROR"#,
        ),
        (
            "bulk target not empty",
            r#"Bulk ledger target is not empty | Schema("Bulk ledger target is not empty") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "bulk target is a directory",
            r#"Transcript ledger path is not a regular file | Custom { kind: InvalidData, error: "Transcript ledger path is not a regular file" } | Error/- | status 0 | query false | rollback - | fence Error/UNKNOWN"#,
        ),
        (
            "bulk append without a view",
            r#"Bulk ledger has no view | Schema("Bulk ledger has no view") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "bulk view begun twice",
            r#"Bulk ledger already holds a view | Schema("Bulk ledger already holds a view") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "bulk rows out of order",
            r#"Bulk ledger rows must continue their view contiguously | Schema("Bulk ledger rows must continue their view contiguously") | LedgerSchemaError/- | status 0 | query false | rollback - | fence LedgerSchemaError/UNKNOWN"#,
        ),
        (
            "bulk row undecodable",
            r#"Stored transcript row is invalid | UndecodableLedgerRowError { cause: MalformedStoredJson(MalformedStoredJsonError { subject: "Ledger payload" }) } | UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW | status 0 | query false | rollback - | fence UndecodableLedgerRowError/UNDECODABLE_LEDGER_ROW"#,
        ),
    ];
    let failures = storage_failures();
    assert_eq!(failures.len(), expected.len());
    let changed: Vec<String> = failures
        .into_iter()
        .zip(expected)
        .filter_map(|((label, error), (expected_label, expected))| {
            let seen = boundary(error);
            (label != expected_label || seen != expected).then(|| format!("{label}: {seen}"))
        })
        .collect();
    assert_eq!(changed, Vec::<String>::new());
}
