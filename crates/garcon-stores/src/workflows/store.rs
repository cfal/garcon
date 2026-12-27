use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    error::Error,
    path::Path,
    time::Duration,
};

use garcon_base::{
    errors::ErrorInput,
    log::{Logger, create_logger},
};
use garcon_interface::diagnostics::diagnostic_error_code;
use rusqlite::{
    Connection, OptionalExtension, Params, Row, ToSql, Transaction, TransactionBehavior,
    types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
};
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use crate::error::{StoreError, StoreResult};
use crate::private_sqlite::{open_private_sqlite_database, secure_private_sqlite_sidecars};

use super::{
    errors::{Fault, FaultResult, WorkflowResult, WorkflowStoreError},
    limits::WORKFLOW_SCHEMA_VERSION,
    records::{
        AttemptRef, AttemptReservation, JournalEventKind, OpenedJournal, RunReferences, RunSummary,
    },
    schema::WORKFLOW_SCHEMA,
    sidebar::SidebarCache,
};

pub const WORKFLOW_DATABASE_FILE: &str = "workflows.sqlite";
pub(super) const RUNS_DIRECTORY: &str = "workflow-runs";

const BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

pub(super) const RESTART_REASON: &str =
    "The controller restarted before this attempt settled; its outcome is unknown.";

pub(super) mod files;
#[cfg(test)]
mod tests;

type AfterSetAsideStep = Box<dyn Fn() -> StoreResult<()> + Send>;
type BeforeCommit = Box<dyn Fn() -> StoreResult<()> + Send>;
type BeforeRead = Box<dyn Fn() -> StoreResult<()> + Send>;

#[derive(Default)]
pub struct WorkflowStoreOptions {
    pub after_database_open: Option<Box<dyn FnOnce() -> StoreResult<()> + Send>>,
    pub after_set_aside_step: Option<AfterSetAsideStep>,
    pub before_commit: Option<BeforeCommit>,
    pub before_read: Option<BeforeRead>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowCommit {
    pub(super) summary: Option<RunSummary>,
    pub revision: u64,
    pub references: Vec<(String, Option<RunReferences>)>,
}

#[derive(Default)]
pub(crate) enum SidebarChange {
    #[default]
    Unclassified,
    Unchanged,
    Run(String),
    Multiple,
}

#[derive(Default)]
pub(crate) struct Changes {
    references: Vec<(String, Option<RunReferences>)>,
    trigger_admission: Option<CancellationToken>,
    sidebar: SidebarChange,
}

impl Changes {
    pub(crate) fn require_trigger_admission(&mut self, signal: CancellationToken) {
        self.trigger_admission = Some(signal);
    }

    pub(crate) fn mark_sidebar_details_unchanged(&mut self) {
        if matches!(self.sidebar, SidebarChange::Unclassified) {
            self.sidebar = SidebarChange::Unchanged;
        }
    }

    pub(crate) fn mark_run(&mut self, run_id: &str) {
        match &self.sidebar {
            SidebarChange::Unclassified | SidebarChange::Unchanged => {
                self.sidebar = SidebarChange::Run(run_id.to_owned());
            }
            SidebarChange::Run(previous) if previous != run_id => {
                self.sidebar = SidebarChange::Multiple;
            }
            SidebarChange::Run(_) | SidebarChange::Multiple => {}
        }
    }

    pub(crate) fn references(&mut self, db: &Connection, run_id: &str) -> FaultResult<()> {
        let references = run_references(db, run_id)?;
        if let Some(targets) = &references
            && !targets.chats.is_empty()
            && db.prepare_cached(
            "SELECT 1 FROM workflow_receipts AS r, json_each(r.result_json,'$.children') AS child
             WHERE json_extract(r.result_json,'$.deletionRunId') IS NOT NULL
               AND json_extract(r.result_json,'$.completed')=0
               AND child.value IN (SELECT value FROM json_each(?))"
            )?.exists([serde_json::to_string(&targets.chats)?])?
        {
            return Err(super::errors::conflict("A referenced chat is pending workflow deletion."));
        }
        self.references.retain(|(id, _)| id != run_id);
        self.references.push((run_id.to_owned(), references));
        Ok(())
    }
}

pub struct WorkflowStore {
    root: std::path::PathBuf,
    attached: RefCell<Option<String>>,
    unreadable: RefCell<HashSet<String>>,
    database: RefCell<Option<Connection>>,
    sidebar_cache: RefCell<SidebarCache>,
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
            after_set_aside_step,
            before_commit,
            before_read,
        } = options;
        let path = workspace_dir.join(WORKFLOW_DATABASE_FILE);
        let (database, store_id) = map_open_result(open(
            &path,
            after_database_open,
            after_set_aside_step.as_ref(),
        ))?;
        let store = Self {
            attached: RefCell::default(),
            unreadable: RefCell::default(),
            root: workspace_dir.join(RUNS_DIRECTORY),
            database: RefCell::new(Some(database)),
            sidebar_cache: RefCell::new(SidebarCache::default()),
            store_id,
            before_commit,
            before_read,
        };
        store.read(|db| files::cleanup(db, &store.root))?;
        Ok(store)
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

    pub(crate) fn read_sidebar<T>(
        &self,
        operation: impl FnOnce(&Connection, &mut SidebarCache) -> FaultResult<T>,
    ) -> WorkflowResult<T> {
        self.read(move |db| operation(db, &mut self.sidebar_cache.borrow_mut()))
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
            self.transaction(database, None, TransactionBehavior::Immediate, operation)
        };
        match self.settle(outcome) {
            Ok((value, commit)) => (Ok(value), commit),
            Err(error) => (Err(error), None),
        }
    }

    fn transaction<T>(
        &self,
        database: &Connection,
        run_id: Option<&str>,
        behavior: TransactionBehavior,
        operation: impl FnOnce(&Connection, &mut Changes) -> FaultResult<T>,
    ) -> FaultResult<(T, Option<WorkflowCommit>)> {
        let tx = Transaction::new_unchecked(database, behavior)?;
        let before = database.total_changes();
        let mut changes = Changes::default();
        let value = operation(&tx, &mut changes)?;
        let commit = if database.total_changes() == before {
            None
        } else {
            let summary = if let Some(id) = run_id {
                let references = changes
                    .references
                    .iter()
                    .rfind(|(run_id, _)| run_id == id)
                    .and_then(|(_, targets)| targets.as_ref());
                Some(files::project(&tx, id, references)?)
            } else {
                None
            };
            tx.execute(
                "UPDATE workflow_meta SET revision = revision + 1 WHERE singleton = 1",
                [],
            )?;
            if let Some(before_commit) = &self.before_commit {
                before_commit()?;
            }
            Some(WorkflowCommit {
                summary,
                revision: meta_revision(&tx)?,
                references: changes.references,
            })
        };
        if let Some(signal) = changes.trigger_admission {
            super::triggered_starts::check_admission(&signal)?;
        }
        tx.commit()?;
        if let Some(commit) = &commit {
            let mut cache = self.sidebar_cache.borrow_mut();
            cache.commit(commit.revision, changes.sidebar);
            if let Some(summary) = &commit.summary {
                cache.update_summary(summary);
            }
        }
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
        let interrupted = self.read(|db| {
            rows(
                db,
                "SELECT id FROM workflow_runs
                 WHERE claimed
                 ORDER BY sequence",
                [],
                |row| row.get::<_, String>(0),
            )
        })?;
        let mut recovered = Vec::new();
        for id in interrupted {
            match self
                .write_run(&id, false, |db, changes| {
                    recover_claimed_attempts(db, changes, now)
                })
                .0
            {
                Ok(attempts) => recovered.extend(attempts),
                Err(error) if self.available() => {
                    log_fault("could not recover a run", error.message.into())
                }
                Err(error) => return Err(error),
            }
        }
        self.read(|db| {
            let mut references = HashMap::new();
            let mut active_run_ids = Vec::new();
            let runs = rows(
                db,
                "SELECT id, status='active', references_json FROM workflow_runs
                 WHERE archived=0 ORDER BY sequence DESC",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, bool>(1)?,
                        json_column(row, 2)?,
                    ))
                },
            )?;
            for (id, active, targets) in runs {
                if active {
                    active_run_ids.push(id.clone());
                }
                references.insert(id, targets);
            }
            Ok(Opened {
                journal: OpenedJournal {
                    revision: meta_revision(db)?,
                    highest_run_id: db.query_row(
                        "SELECT highest_run_id FROM workflow_meta WHERE singleton = 1",
                        [],
                        |row| uint(row, 0),
                    )?,
                    recovered,
                    active_run_ids,
                },
                references,
            })
        })
    }
}

fn recover_claimed_attempts(
    db: &Connection,
    changes: &mut Changes,
    now: &str,
) -> FaultResult<Vec<AttemptRef>> {
    super::journal::turns::recover(db)?;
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
        if super::journal::turns::recover_attempt(
            db,
            changes,
            (&run_id, &operation_id, number),
            now,
        )? {
            continue;
        }
        db.execute(
            "UPDATE workflow_attempts SET status = 'unknown', settled_at = ?, reason = ?
             WHERE run_id = ? AND operation_id = ? AND number = ?",
            rusqlite::params![now, RESTART_REASON, run_id, operation_id, number],
        )?;
        super::journal::set_operation_status(
            db,
            &run_id,
            &operation_id,
            garcon_contract::workflows::WorkflowOperationStatus::Unknown,
        )?;
        append_event(
            db,
            &run_id,
            now,
            Some(&operation_id),
            &JournalEventKind::Unknown {
                turn: None,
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
        .prepare_cached("SELECT archived FROM execution_state WHERE id = ?")?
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
            "SELECT last_event, journal_version, journal_bytes FROM execution_state WHERE id = ?",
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
        "UPDATE execution_state SET last_event = ?, journal_version = ?, journal_bytes = ?, updated_at = ?
         WHERE id = ?",
    )?
    .execute(rusqlite::params![Int(sequence), Int(version), Int(bytes), now, run_id])?;
    Ok((sequence, version))
}

fn event_kind_name(event: &JournalEventKind) -> &'static str {
    match event {
        JournalEventKind::TurnConfirmed { .. } => "turn-confirmed",
        JournalEventKind::BypassApproved { .. } => "bypass-approved",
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

fn map_open_result(
    result: FaultResult<(Connection, String)>,
) -> WorkflowResult<(Connection, String)> {
    match result {
        Ok(opened) => Ok(opened),
        Err(Fault::Domain(error)) => Err(error),
        Err(Fault::Storage(error)) => {
            log_fault("open failed", error);
            Err(WorkflowStoreError::unavailable())
        }
    }
}

fn open(
    path: &Path,
    after_database_open: Option<Box<dyn FnOnce() -> StoreResult<()> + Send>>,
    after_set_aside_step: Option<&AfterSetAsideStep>,
) -> FaultResult<(Connection, String)> {
    let database = open_database(path, after_database_open, after_set_aside_step)?;
    publish_open_handle(path, database)
}

fn open_database(
    path: &Path,
    mut after_database_open: Option<Box<dyn FnOnce() -> StoreResult<()> + Send>>,
    after_set_aside_step: Option<&AfterSetAsideStep>,
) -> FaultResult<Connection> {
    loop {
        let database = open_private_sqlite_database(path, || match after_database_open.take() {
            Some(after_open) => after_open(),
            None => Ok(()),
        })?;
        database.busy_timeout(BUSY_TIMEOUT)?;
        let version = database.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
        match version {
            0 => require_empty_database(&database)?,
            WORKFLOW_SCHEMA_VERSION => {
                require_versioned_database(&database)?;
            }
            version if version > 0 && version < WORKFLOW_SCHEMA_VERSION => {
                files::set_aside(path, database, version, after_set_aside_step)?;
                continue;
            }
            _ => return Err(WorkflowStoreError::incompatible_schema().into()),
        }
        files::configure(&database)?;
        if version == 0 {
            initialize_database(&database)?;
        }
        return Ok(database);
    }
}

fn publish_open_handle(path: &Path, database: Connection) -> FaultResult<(Connection, String)> {
    let store_id = database.query_row(
        "SELECT store_id FROM workflow_meta WHERE singleton = 1",
        [],
        |row| row.get(0),
    )?;
    secure_private_sqlite_sidecars(path)?;
    Ok((database, store_id))
}

fn require_empty_database(database: &Connection) -> FaultResult<()> {
    let count: i64 = database.query_row(
        "SELECT count(*) FROM sqlite_master WHERE name NOT GLOB 'sqlite_*'",
        [],
        |row| row.get(0),
    )?;
    if count != 0 {
        return Err(WorkflowStoreError::incompatible_schema().into());
    }
    Ok(())
}

fn require_versioned_database(database: &Connection) -> FaultResult<()> {
    require_schema(database, Schema::Main)?;
    require_integrity(database)?;
    require_valid_summaries(database)?;
    require_valid_meta(database)
}

fn require_valid_summaries(database: &Connection) -> FaultResult<()> {
    if database
        .prepare_cached("SELECT 1 FROM workflow_runs WHERE json_valid(summary_json) = 0 OR evaluator_version<>?")?
        .exists([garcon_contract::workflows::WorkflowSemanticsVersion::Monty.as_str()])?
    {
        return Err(WorkflowStoreError::incompatible_schema().into());
    }
    Ok(())
}

fn require_valid_meta(database: &Connection) -> FaultResult<()> {
    let valid = database
        .prepare_cached(
            "SELECT 1 FROM workflow_meta
             WHERE singleton = 1 AND store_id <> '' AND revision >= 0",
        )?
        .exists([])?;
    if !valid {
        return Err(WorkflowStoreError::incompatible_schema().into());
    }
    Ok(())
}

fn initialize_database(database: &Connection) -> FaultResult<()> {
    let tx = Transaction::new_unchecked(database, TransactionBehavior::Immediate)?;
    tx.execute_batch(&WORKFLOW_SCHEMA.join(";\n"))?;
    tx.pragma_update(None, "user_version", WORKFLOW_SCHEMA_VERSION)?;
    tx.execute(
        "INSERT INTO workflow_meta (singleton, store_id, revision) VALUES (1, ?, 0)",
        [uuid::Uuid::new_v4().to_string()],
    )?;
    require_schema(&tx, Schema::Main)?;
    require_integrity(&tx)?;
    tx.commit()?;
    Ok(())
}

enum Schema {
    Main,
    Execution,
}

fn require_schema(database: &Connection, target: Schema) -> FaultResult<()> {
    let (table, schema) = match target {
        Schema::Main => ("main.sqlite_schema", WORKFLOW_SCHEMA),
        Schema::Execution => ("execution.sqlite_schema", super::schema::JOURNAL_SCHEMA),
    };
    let mut statement = database.prepare(&format!(
        "SELECT sql FROM {table} WHERE name NOT GLOB 'sqlite_*' AND sql IS NOT NULL",
    ))?;
    let mut actual: Vec<String> = statement
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    actual.sort();
    let mut expected = schema.to_vec();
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

pub(crate) fn stored_json<T: DeserializeOwned>(text: &str) -> Result<T, serde_json::Error> {
    use garcon_contract::script_permissions::ScriptPreset;
    use serde_json::Value;

    fn keep_level(settings: &mut Value) {
        let Some(settings) = settings.as_object_mut() else {
            return;
        };
        let Some(limit) = settings
            .get("scriptPermissions")
            .filter(|limit| limit.get("mode").is_some())
        else {
            return;
        };
        match ScriptPreset::from_earlier_setting(limit) {
            ScriptPreset::Privileged => settings.remove("scriptPermissions"),
            preset => settings.insert("scriptPermissions".into(), serde_json::json!(preset)),
        };
    }

    garcon_js::json::from_str(text).or_else(|error| {
        if !text.contains("scriptPermissions") {
            return Err(error);
        }
        let mut value: Value = garcon_js::json::from_str(text)?;
        keep_level(&mut value);
        for key in ["runDefaults", "settings"] {
            if let Some(settings) = value.get_mut(key) {
                keep_level(settings);
            }
        }
        if let Some(actions) = value
            .pointer_mut("/program/actions")
            .and_then(Value::as_array_mut)
        {
            for action in actions {
                if let Some(settings) = action.get_mut("settings") {
                    keep_level(settings);
                }
            }
        }
        serde_json::from_value(value)
    })
}

pub(crate) fn json_column<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    stored_json(&text).map_err(|error| {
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
        Some(text) => stored_json(&text).map(Some).map_err(|error| {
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
