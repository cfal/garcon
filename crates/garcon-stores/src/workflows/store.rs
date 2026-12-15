use std::{cell::RefCell, collections::HashMap, error::Error, path::Path};

use garcon_base::{
    errors::ErrorInput,
    log::{Logger, create_logger},
};
use garcon_contract::workflows::WorkflowSemanticsVersion;
use garcon_interface::diagnostics::diagnostic_error_code;
use rusqlite::{
    Connection, OptionalExtension, Params, Row, ToSql, Transaction, TransactionBehavior,
    types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
};
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use crate::error::{StoreError, StoreResult};
use crate::private_sqlite::{
    configure_durable_sqlite, open_private_sqlite_database, secure_private_sqlite_sidecars,
};

use super::{
    errors::{Fault, FaultResult, WorkflowResult, WorkflowStoreError},
    limits::WORKFLOW_SCHEMA_VERSION,
    records::{AttemptRef, AttemptReservation, JournalEventKind, OpenedJournal, RunReferences},
    schema::WORKFLOW_SCHEMA,
};

pub const WORKFLOW_DATABASE_FILE: &str = "workflow-journal.sqlite";

pub(super) const RESTART_REASON: &str =
    "The controller restarted before this attempt settled; its outcome is unknown.";

#[cfg(test)]
mod tests;

type BeforeCommit = Box<dyn Fn() -> StoreResult<()> + Send>;
type BeforeRead = Box<dyn Fn() -> StoreResult<()> + Send>;

#[derive(Default)]
pub struct WorkflowStoreOptions {
    pub after_database_open: Option<Box<dyn FnOnce() -> StoreResult<()> + Send>>,
    pub before_commit: Option<BeforeCommit>,
    pub before_read: Option<BeforeRead>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowCommit {
    pub revision: u64,
    pub references: Vec<(String, Option<RunReferences>)>,
}

#[derive(Default)]
pub(crate) struct Changes {
    references: Vec<(String, Option<RunReferences>)>,
    trigger_admission: Option<CancellationToken>,
}

impl Changes {
    pub(crate) fn require_trigger_admission(&mut self, signal: CancellationToken) {
        self.trigger_admission = Some(signal);
    }

    pub(crate) fn references(&mut self, db: &Connection, run_id: &str) -> FaultResult<()> {
        let references = run_references(db, run_id)?;
        self.references.retain(|(id, _)| id != run_id);
        self.references.push((run_id.to_owned(), references));
        Ok(())
    }
}

pub struct WorkflowStore {
    database: RefCell<Option<Connection>>,
    store_id: String,
    before_commit: Option<BeforeCommit>,
    before_read: Option<BeforeRead>,
}

pub(crate) struct Opened {
    pub(crate) journal: OpenedJournal,
    pub(crate) references: HashMap<String, RunReferences>,
}

impl WorkflowStore {
    pub fn open(workspace_dir: &Path, options: WorkflowStoreOptions) -> WorkflowResult<Self> {
        let WorkflowStoreOptions {
            after_database_open,
            before_commit,
            before_read,
        } = options;
        let path = workspace_dir.join(WORKFLOW_DATABASE_FILE);
        match open(&path, after_database_open) {
            Ok((database, store_id)) => Ok(Self {
                database: RefCell::new(Some(database)),
                store_id,
                before_commit,
                before_read,
            }),
            Err(Fault::Domain(error)) => Err(error),
            Err(Fault::Storage(error)) => {
                log_fault("open failed", error);
                Err(WorkflowStoreError::unavailable())
            }
        }
    }

    pub fn store_id(&self) -> &str {
        &self.store_id
    }

    pub fn available(&self) -> bool {
        self.database.borrow().is_some()
    }

    pub fn close(&self) {
        self.database.take();
    }

    pub(crate) fn read<T>(
        &self,
        operation: impl FnOnce(&Connection) -> FaultResult<T>,
    ) -> WorkflowResult<T> {
        let outcome = {
            let database = self.database.borrow();
            let Some(database) = database.as_ref() else {
                return Err(WorkflowStoreError::unavailable());
            };
            match self
                .before_read
                .as_ref()
                .map_or(Ok(()), |before_read| before_read())
            {
                Ok(()) => operation(database),
                Err(error) => Err(error.into()),
            }
        };
        self.settle(outcome)
    }

    pub(crate) fn write<T>(
        &self,
        operation: impl FnOnce(&Connection, &mut Changes) -> FaultResult<T>,
    ) -> (WorkflowResult<T>, Option<WorkflowCommit>) {
        let outcome = {
            let database = self.database.borrow();
            let Some(database) = database.as_ref() else {
                return (Err(WorkflowStoreError::unavailable()), None);
            };
            self.transaction(database, operation)
        };
        match self.settle(outcome) {
            Ok((value, commit)) => (Ok(value), commit),
            Err(error) => (Err(error), None),
        }
    }

    fn transaction<T>(
        &self,
        database: &Connection,
        operation: impl FnOnce(&Connection, &mut Changes) -> FaultResult<T>,
    ) -> FaultResult<(T, Option<WorkflowCommit>)> {
        let tx = Transaction::new_unchecked(database, TransactionBehavior::Immediate)?;
        let before = database.total_changes();
        let mut changes = Changes::default();
        let value = operation(&tx, &mut changes)?;
        let commit = if database.total_changes() == before {
            None
        } else {
            tx.execute(
                "UPDATE workflow_meta SET revision = revision + 1 WHERE singleton = 1",
                [],
            )?;
            if let Some(before_commit) = &self.before_commit {
                before_commit()?;
            }
            Some(WorkflowCommit {
                revision: meta_revision(&tx)?,
                references: changes.references,
            })
        };
        if let Some(signal) = changes.trigger_admission {
            super::triggered_starts::check_admission(&signal)?;
        }
        tx.commit()?;
        Ok((value, commit))
    }

    fn settle<T>(&self, outcome: FaultResult<T>) -> WorkflowResult<T> {
        match outcome {
            Ok(value) => Ok(value),
            Err(Fault::Domain(error)) => Err(error),
            Err(Fault::Storage(error)) => {
                log_fault("fenced", error);
                self.close();
                Err(WorkflowStoreError::unavailable())
            }
        }
    }

    pub fn revision(&self) -> WorkflowResult<u64> {
        self.read(meta_revision)
    }

    pub(crate) fn opened(&self, now: &str) -> WorkflowResult<Opened> {
        let (recovered, _) = self.write(|db, _| recover_claimed_attempts(db, now));
        let recovered = recovered?;
        self.read(|db| {
            let mut references = HashMap::new();
            let mut active_run_ids = Vec::new();
            let runs = rows(
                db,
                "SELECT id, status = 'active' FROM workflow_runs
                 WHERE archived = 0 ORDER BY sequence DESC",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )?;
            for (id, active) in runs {
                if active {
                    active_run_ids.push(id.clone());
                }
                if let Some(run) = run_references(db, &id)? {
                    references.insert(id, run);
                }
            }
            Ok(Opened {
                journal: OpenedJournal {
                    revision: meta_revision(db)?,
                    recovered,
                    active_run_ids,
                },
                references,
            })
        })
    }
}

fn recover_claimed_attempts(db: &Connection, now: &str) -> FaultResult<Vec<AttemptRef>> {
    let claimed = rows(
        db,
        &format!(
            "SELECT run_id, operation_id, number, {RESERVATION_COLUMNS}
             FROM workflow_attempts WHERE status = 'claimed' ORDER BY sequence"
        ),
        [],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
                optional_reservation(row, 3)?,
            ))
        },
    )?;
    let mut native = Vec::new();
    for (run_id, operation_id, number, reservation) in claimed {
        db.execute(
            "UPDATE workflow_attempts SET status = 'unknown', settled_at = ?, reason = ?
             WHERE run_id = ? AND operation_id = ? AND number = ?",
            rusqlite::params![now, RESTART_REASON, run_id, operation_id, number],
        )?;
        db.execute(
            "UPDATE workflow_operations SET status = 'unknown' WHERE run_id = ? AND id = ?",
            [&run_id, &operation_id],
        )?;
        append_event(
            db,
            &run_id,
            now,
            Some(&operation_id),
            &JournalEventKind::Unknown {
                operation_id: operation_id.clone(),
                attempt: number,
                reason: RESTART_REASON.to_owned(),
                workspace_result: None,
            },
            false,
        )?;
        if let Some(reservation) = reservation {
            native.push(AttemptRef {
                run_id,
                operation_id,
                number,
                reservation,
            });
        }
    }
    super::pr_reviews::fail_interrupted(db, now)?;
    Ok(native)
}

pub(crate) const RESERVATION_COLUMNS: &str =
    "executor_id, chat_id, request_id, turn_id, client_message_id";

pub(crate) fn reservation(row: &Row<'_>, start: usize) -> rusqlite::Result<AttemptReservation> {
    Ok(AttemptReservation {
        executor_id: row.get(start)?,
        chat_id: row.get(start + 1)?,
        request_id: row.get(start + 2)?,
        turn_id: row.get(start + 3)?,
        client_message_id: row.get(start + 4)?,
    })
}

pub(crate) fn optional_reservation(
    row: &Row<'_>,
    start: usize,
) -> rusqlite::Result<Option<AttemptReservation>> {
    if row.get::<_, Option<String>>(start)?.is_some() {
        reservation(row, start).map(Some)
    } else {
        Ok(None)
    }
}

pub(crate) fn run_references(db: &Connection, run_id: &str) -> FaultResult<Option<RunReferences>> {
    let archived: Option<bool> = db
        .prepare_cached("SELECT archived FROM workflow_runs WHERE id = ?")?
        .query_row([run_id], |row| row.get(0))
        .optional()?;
    if archived != Some(false) {
        return Ok(None);
    }
    let mut references = RunReferences::default();
    for (kind, id) in rows(
        db,
        "SELECT kind, target_id FROM workflow_run_targets WHERE run_id = ?",
        [run_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )? {
        if kind == "executor" {
            references.executors.insert(id);
        } else {
            references.api_providers.insert(id);
        }
    }
    for (executor, chat) in rows(
        db,
        "SELECT executor_id, chat_id FROM workflow_attempts WHERE run_id = ? AND executor_id IS NOT NULL",
        [run_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
    )? {
        references.executors.insert(executor);
        references.chats.extend(chat);
    }
    for (executor, chat) in rows(
        db,
        "SELECT executor_id, chat_id FROM workflow_checkpoints WHERE run_id = ?",
        [run_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )? {
        references.executors.insert(executor);
        references.chats.insert(chat);
    }
    Ok(Some(references))
}

pub(crate) fn append_event(
    db: &Connection,
    run_id: &str,
    now: &str,
    operation_id: Option<&str>,
    event: &JournalEventKind,
    enforce_journal_limit: bool,
) -> FaultResult<(u64, u64)> {
    let payload = serde_json::to_string(event)?;
    let (last, version, bytes): (u64, u64, u64) = db
        .prepare_cached(
            "SELECT last_event, journal_version, journal_bytes FROM workflow_runs WHERE id = ?",
        )?
        .query_row([run_id], |row| {
            Ok((uint(row, 0)?, uint(row, 1)?, uint(row, 2)?))
        })?;
    let bytes = bytes + payload.len() as u64;
    if enforce_journal_limit {
        super::validation::journal_bytes(bytes)?;
    }
    let (sequence, version) = (last + 1, version + 1);
    db.prepare_cached(
        "INSERT INTO workflow_events (run_id, sequence, version, kind, operation_id, at, payload_json)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )?
    .execute(rusqlite::params![
        run_id,
        Int(sequence),
        Int(version),
        event_kind_name(event),
        operation_id,
        now,
        payload
    ])?;
    db.prepare_cached(
        "UPDATE workflow_runs SET last_event = ?, journal_version = ?, journal_bytes = ?, updated_at = ?
         WHERE id = ?",
    )?
    .execute(rusqlite::params![Int(sequence), Int(version), Int(bytes), now, run_id])?;
    Ok((sequence, version))
}

fn event_kind_name(event: &JournalEventKind) -> &'static str {
    match event {
        JournalEventKind::Succeeded { .. } => "succeeded",
        JournalEventKind::Failed { .. } => "failed",
        JournalEventKind::Unknown { .. } => "unknown",
        JournalEventKind::Decided { .. } => "decided",
        JournalEventKind::TimerFired { .. } => "timer-fired",
        JournalEventKind::Signal { .. } => "signal",
        JournalEventKind::IntakeClosed { .. } => "intake-closed",
        JournalEventKind::RetryAdmitted { .. } => "retry-admitted",
        JournalEventKind::OperationAdded { .. } => "operation-added",
        JournalEventKind::BudgetExtended { .. } => "budget-extended",
        JournalEventKind::Stopped { .. } => "stopped",
        JournalEventKind::Abandoned { .. } => "abandoned",
    }
}

fn open(
    path: &Path,
    after_database_open: Option<Box<dyn FnOnce() -> StoreResult<()> + Send>>,
) -> FaultResult<(Connection, String)> {
    let database = open_private_sqlite_database(path, || match after_database_open {
        Some(after_open) => after_open(),
        None => Ok(()),
    })?;
    let version = database.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
    if version == 0 {
        let count: i64 = database.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name NOT GLOB 'sqlite_*'",
            [],
            |row| row.get(0),
        )?;
        if count != 0 {
            return Err(WorkflowStoreError::incompatible_schema().into());
        }
    } else if version == WORKFLOW_SCHEMA_VERSION {
        require_schema(&database)?;
        require_integrity(&database)?;
        if database
            .prepare("SELECT 1 FROM workflow_runs WHERE evaluator_version <> ?")?
            .exists([WorkflowSemanticsVersion::Monty.as_str()])?
        {
            return Err(WorkflowStoreError::incompatible_schema().into());
        }
    } else {
        return Err(WorkflowStoreError::incompatible_schema().into());
    }
    configure_durable_sqlite(&database)?;
    if version == 0 {
        let tx = Transaction::new_unchecked(&database, TransactionBehavior::Immediate)?;
        tx.execute_batch(&WORKFLOW_SCHEMA.join(";\n"))?;
        tx.pragma_update(None, "user_version", WORKFLOW_SCHEMA_VERSION)?;
        tx.execute(
            "INSERT INTO workflow_meta VALUES (1, ?, 0)",
            [uuid::Uuid::new_v4().to_string()],
        )?;
        require_schema(&tx)?;
        require_integrity(&tx)?;
        tx.commit()?;
    }
    let store_id = database.query_row(
        "SELECT store_id FROM workflow_meta WHERE singleton = 1",
        [],
        |row| row.get(0),
    )?;
    secure_private_sqlite_sidecars(path)?;
    Ok((database, store_id))
}

fn require_schema(database: &Connection) -> FaultResult<()> {
    let mut statement = database.prepare(
        "SELECT sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*' AND sql IS NOT NULL",
    )?;
    let mut actual: Vec<String> = statement
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    actual.sort();
    let mut expected = WORKFLOW_SCHEMA.to_vec();
    expected.sort_unstable();
    if actual != expected {
        return Err(WorkflowStoreError::incompatible_schema().into());
    }
    Ok(())
}

fn require_integrity(database: &Connection) -> StoreResult<()> {
    let integrity: String = database.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if integrity != "ok" || database.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err("Invalid workflow database integrity.".into());
    }
    Ok(())
}

fn meta_revision(db: &Connection) -> FaultResult<u64> {
    Ok(db.query_row(
        "SELECT revision FROM workflow_meta WHERE singleton = 1",
        [],
        |row| uint(row, 0),
    )?)
}

fn log_fault(reason: &str, error: StoreError) {
    let error: Box<dyn Error> = error.into();
    create_logger("workflow-store").warn(&format!(
        "Workflow storage {reason}. {{ errorCode: {} }}",
        diagnostic_error_code(ErrorInput::Error(error.as_ref()))
    ));
}

pub(crate) fn rows<T>(
    db: &Connection,
    sql: &str,
    parameters: impl Params,
    convert: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> FaultResult<Vec<T>> {
    Ok(db
        .prepare_cached(sql)?
        .query_map(parameters, convert)?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn migrate_action_rules(action: &mut serde_json::Value) -> bool {
    action
        .pointer_mut("/settings/scriptPermissions/rules")
        .is_some_and(garcon_contract::script_permissions::migrate_stored_script_rules)
}

pub(crate) fn stored_policy_column<T: DeserializeOwned>(
    row: &Row<'_>,
    index: usize,
    migrate: impl FnOnce(&mut serde_json::Value) -> bool,
) -> rusqlite::Result<T> {
    json_column(row, index).or_else(|error| {
        let mut value = json_column(row, index)?;
        if !migrate(&mut value) {
            return Err(error);
        }
        serde_json::from_value(value).map_err(|_| error)
    })
}

pub(crate) fn json_column<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    garcon_js::json::from_str(&text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

pub(crate) fn optional_json_column<T: DeserializeOwned>(
    row: &Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<T>> {
    match row.get::<_, Option<String>>(index)? {
        None => Ok(None),
        Some(text) => garcon_js::json::from_str(&text).map(Some).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Int(pub(crate) u64);

impl ToSql for Int {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        i64::try_from(self.0)
            .map(ToSqlOutput::from)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
    }
}

impl FromSql for Int {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let value = i64::column_result(value)?;
        u64::try_from(value)
            .map(Int)
            .map_err(|_| FromSqlError::OutOfRange(value))
    }
}

pub(crate) fn uint(row: &Row<'_>, index: usize) -> rusqlite::Result<u64> {
    row.get::<_, Int>(index).map(|value| value.0)
}

pub(crate) fn optional_uint(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<u64>> {
    row.get::<_, Option<Int>>(index)
        .map(|value| value.map(|value| value.0))
}
