use std::error::Error;

use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::{DomainError, as_domain_error};
use rusqlite::{
    Connection,
    hooks::{AuthAction, AuthContext, Authorization, TransactionOperation},
};

use super::*;
use crate::errors::{LedgerError, safe_fence_diagnostic, transcript_failure_metadata};

fn boundary(error: Box<dyn Error>) -> String {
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
