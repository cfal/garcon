use super::{
    AfterSetAsideStep, BUSY_TIMEOUT, Changes, Fault, RUNS_DIRECTORY, WORKFLOW_DATABASE_FILE,
    WorkflowCommit, WorkflowStore, log_fault, require_schema, rows,
};
use crate::{
    error::StoreError,
    private_sqlite::{open_private_sqlite_database, with_existing_private_sqlite_file},
    workflows::{
        codes::run_status,
        errors::{
            FaultResult, WorkflowResult, WorkflowStoreError, WorkflowStoreErrorKind, conflict,
            invalid, not_found,
        },
        limits::WORKFLOW_SCHEMA_VERSION,
        records::{RunReferences, RunSummary},
        runs,
        schema::JOURNAL_SCHEMA,
        sidebar::links::{collect_run_links, unresolved_attempts},
    },
};
use garcon_base::{
    json_file_store::{containing_dir, sync_directory_blocking},
    log::{Logger, create_logger},
    private_file::directory_builder,
};
use rusqlite::{Connection, TransactionBehavior, params};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

const SIDECARS: [&str; 3] = ["-journal", "-wal", "-shm"];
const PREVIOUS_DIRECTORY: &str = "workflows-previous";

pub(super) fn set_aside(
    path: &Path,
    database: Connection,
    version: i64,
    after_step: Option<&AfterSetAsideStep>,
) -> FaultResult<()> {
    database.execute_batch("BEGIN EXCLUSIVE")?;
    let journal_mode: String = database.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    database.execute_batch("ROLLBACK")?;
    let busy = if journal_mode.eq_ignore_ascii_case("wal") {
        database.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            row.get::<_, i64>(0)
        })?
    } else {
        0
    };
    drop(database);
    if busy != 0 {
        return Err(StoreError::from("The older workflow database is still in use.").into());
    }
    let step = || after_step.map_or(Ok(()), |after_step| after_step());
    let workspace = containing_dir(path);
    let previous = workspace.join(PREVIOUS_DIRECTORY);
    let directory = unfinished_directory(workspace, path, &previous, version)?;
    step()?;
    move_entry(&workspace.join(RUNS_DIRECTORY), &directory)?;
    step()?;
    for suffix in SIDECARS {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        move_entry(Path::new(&sidecar), &directory)?;
        step()?;
    }
    sync_directories(workspace, &previous, &directory)?;
    move_entry(path, &directory)?;
    sync_directories(workspace, &previous, &directory)?;
    step()?;
    create_logger("workflow-store").warn(&format!(
        "Workflow storage has schema version {version} and this Garcon needs \
         {WORKFLOW_SCHEMA_VERSION}. The database, its run files and its side files were set aside \
         to {}. Garcon started with an empty workflow database, so the saved workflows and runs \
         of the old one are not listed.",
        directory.display()
    ));
    Ok(())
}

fn moving_entries(workspace: &Path, path: &Path) -> Vec<PathBuf> {
    let mut entries = vec![workspace.join(RUNS_DIRECTORY)];
    entries.extend(SIDECARS.map(|suffix| {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        PathBuf::from(sidecar)
    }));
    entries.push(path.to_path_buf());
    entries
}

fn move_conflict(workspace: &Path, path: &Path, directory: &Path) -> FaultResult<bool> {
    for source in moving_entries(workspace, path) {
        if !source.try_exists().map_err(StoreError::from)? {
            continue;
        }
        let name = source
            .file_name()
            .ok_or_else(|| invalid("Invalid workflow path."))?;
        if directory
            .join(name)
            .try_exists()
            .map_err(StoreError::from)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn sync_directories(workspace: &Path, previous: &Path, directory: &Path) -> FaultResult<()> {
    for path in [workspace, previous, directory] {
        sync_directory_blocking(path).map_err(StoreError::from)?;
    }
    Ok(())
}

fn unfinished_directory(
    workspace: &Path,
    path: &Path,
    previous: &Path,
    version: i64,
) -> FaultResult<PathBuf> {
    match fs::symlink_metadata(previous) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            directory_builder()
                .create(previous)
                .map_err(StoreError::from)?;
        }
        Err(error) => return Err(StoreError::from(error).into()),
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(StoreError::from("Invalid previous workflow storage.").into()),
    }
    let mut serial = 1;
    loop {
        let name = if serial == 1 {
            format!("v{version}")
        } else {
            format!("v{version}-{serial}")
        };
        let directory = previous.join(name);
        match fs::symlink_metadata(&directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                directory_builder()
                    .create(&directory)
                    .map_err(StoreError::from)?;
                return Ok(directory);
            }
            Err(error) => return Err(StoreError::from(error).into()),
            Ok(metadata) if !metadata.is_dir() => {
                return Err(StoreError::from("Invalid previous workflow storage.").into());
            }
            Ok(_) => {}
        }
        if directory
            .join(WORKFLOW_DATABASE_FILE)
            .try_exists()
            .map_err(StoreError::from)?
            || move_conflict(workspace, path, &directory)?
        {
            serial += 1;
            continue;
        }
        return Ok(directory);
    }
}

fn move_entry(source: &Path, directory: &Path) -> FaultResult<()> {
    match fs::symlink_metadata(source) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(StoreError::from(error).into()),
        Ok(_) => {}
    }
    let name = source
        .file_name()
        .ok_or_else(|| invalid("Invalid workflow path."))?;
    let target = directory.join(name);
    if target.try_exists().map_err(StoreError::from)? {
        return Err(
            StoreError::from("The previous workflow storage already holds this file.").into(),
        );
    }
    fs::rename(source, &target).map_err(StoreError::from)?;
    Ok(())
}

pub(super) fn configure(db: &Connection) -> FaultResult<()> {
    db.busy_timeout(BUSY_TIMEOUT)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL")?;
    let mode: String = db.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
    if mode != "delete"
        || db.query_row("PRAGMA synchronous", [], |row| row.get::<_, i64>(0))? != 2
        || !db.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, bool>(0))?
    {
        return Err(WorkflowStoreError::incompatible_schema().into());
    }
    Ok(())
}

pub(super) fn directory(root: &Path, id: &str) -> FaultResult<PathBuf> {
    if id.is_empty()
        || id.len() > 255
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(invalid("Invalid workflow run ID."));
    }
    if root.is_symlink() {
        return Err(StoreError::from("Invalid workflow root.").into());
    }
    Ok(root.join(id))
}

pub(super) fn cleanup(db: &Connection, root: &Path) -> FaultResult<()> {
    for id in rows(db, "SELECT id FROM pending_cleanup", [], |row| {
        row.get::<_, String>(0)
    })? {
        if db
            .prepare("SELECT 1 FROM workflow_runs WHERE id=?")?
            .exists([&id])?
        {
            return Err(StoreError::from("Cannot clean up an indexed workflow.").into());
        }
        let dir = directory(root, &id)?;
        if dir.is_symlink() {
            return Err(StoreError::from("Invalid workflow directory.").into());
        }
        if dir.try_exists().map_err(StoreError::from)? {
            fs::remove_dir_all(dir).map_err(StoreError::from)?;
        }
        db.execute("DELETE FROM pending_cleanup WHERE id=?", [id])?;
    }
    Ok(())
}

fn attach(db: &Connection, root: &Path, id: &str, create: bool) -> FaultResult<bool> {
    let exists = db
        .prepare_cached("SELECT 1 FROM workflow_runs WHERE id=?")?
        .exists([id])?;
    if !exists && !create {
        return Err(not_found("The workflow run does not exist."));
    }
    let dir = directory(root, id)?;
    let path = dir.join("journal.sqlite");
    if !exists {
        directory_builder()
            .recursive(true)
            .create(root)
            .map_err(StoreError::from)?;
        if dir.is_symlink() || dir.try_exists().map_err(StoreError::from)? {
            return Err(conflict("Workflow directory already exists."));
        }
        db.execute("INSERT INTO pending_cleanup VALUES (?)", [id])?;
        directory_builder().create(&dir).map_err(StoreError::from)?;
        directory_builder()
            .create(dir.join("artifacts"))
            .map_err(StoreError::from)?;
    } else if !path.is_file() || dir.is_symlink() {
        return Err(unreadable_run(
            StoreError::from("Missing workflow journal.").into(),
        ));
    }
    if path.is_symlink() || dir.join("journal.sqlite-journal").is_symlink() {
        return Err(StoreError::from("Invalid journal file.").into());
    }
    if !exists {
        let journal = open_private_sqlite_database(&path, || Ok(()))?;
        configure(&journal)?;
        let tx = journal.unchecked_transaction()?;
        tx.execute_batch(&JOURNAL_SCHEMA.join(";\n"))?;
        tx.commit()?;
    }
    let filename = path
        .to_str()
        .ok_or_else(|| invalid("Invalid workflow path."))?;
    let mut attached = false;
    let result = with_existing_private_sqlite_file(&path, || {
        db.execute("ATTACH DATABASE ? AS execution", [filename])?;
        attached = true;
        Ok(())
    })
    .map_err(Fault::from)
    .and_then(|()| validate_attachment(db, exists.then_some(id)));
    if attached && result.is_err() {
        db.execute_batch("DETACH DATABASE execution")?;
    }
    if exists {
        result.map_err(unreadable_run)?;
    } else {
        result?;
    }
    Ok(!exists)
}

fn unreadable_run(fault: Fault) -> Fault {
    let Fault::Storage(error) = fault else {
        return fault;
    };
    log_fault("could not read a run", error);
    unreadable()
}

fn unreadable() -> Fault {
    WorkflowStoreError::new(
        WorkflowStoreErrorKind::UnreadableRun,
        "The saved file of this workflow run could not be read. It may be missing or damaged.",
    )
    .into()
}

fn validate_attachment(db: &Connection, existing_id: Option<&str>) -> FaultResult<()> {
    db.execute_batch("PRAGMA execution.synchronous=FULL")?;
    let mode: String =
        db.query_row("PRAGMA execution.journal_mode=DELETE", [], |row| row.get(0))?;
    if mode != "delete"
        || db.query_row("PRAGMA execution.synchronous", [], |row| {
            row.get::<_, i64>(0)
        })? != 2
        || !db.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, bool>(0))?
    {
        return Err(WorkflowStoreError::incompatible_schema().into());
    }
    require_schema(db, super::Schema::Execution)?;
    if let Some(id) = existing_id
        && (!db
            .prepare("SELECT 1 FROM execution.execution_state WHERE id=?")?
            .exists([id])?
            || db
                .prepare("SELECT 1 FROM execution.execution_state WHERE evaluator_version<>?")?
                .exists([garcon_contract::workflows::WorkflowSemanticsVersion::Monty.as_str()])?)
    {
        return Err(WorkflowStoreError::incompatible_schema().into());
    }
    Ok(())
}

impl WorkflowStore {
    fn detach(&self, db: &Connection) -> FaultResult<()> {
        if self.attached.take().is_some() {
            db.execute_batch("DETACH DATABASE execution")?;
        }
        Ok(())
    }

    fn select_run(&self, db: &Connection, id: &str, create: bool) -> FaultResult<bool> {
        if self.attached.borrow().as_deref() == Some(id) {
            return Ok(false);
        }
        if self.unreadable.borrow().contains(id) {
            return Err(unreadable());
        }
        self.detach(db)?;
        let created = attach(db, &self.root, id, create)?;
        self.attached.replace(Some(id.to_owned()));
        Ok(created)
    }

    pub(crate) fn read_run<T>(
        &self,
        id: &str,
        operation: impl FnOnce(&Connection) -> FaultResult<T>,
    ) -> WorkflowResult<T> {
        self.read(|db| {
            self.select_run(db, id, false)?;
            let result = operation(db);
            if matches!(result, Err(Fault::Storage(_))) {
                self.detach(db)?;
                self.unreadable.borrow_mut().insert(id.to_owned());
            }
            result.map_err(unreadable_run)
        })
    }

    pub(crate) fn write_run<T>(
        &self,
        id: &str,
        create: bool,
        operation: impl FnOnce(&Connection, &mut Changes) -> FaultResult<T>,
    ) -> (WorkflowResult<T>, Option<WorkflowCommit>) {
        let result = self.read(|db| {
            let created = self.select_run(db, id, create)?;
            let behavior = if create {
                TransactionBehavior::Exclusive
            } else {
                TransactionBehavior::Immediate
            };
            let result = self.transaction(db, Some(id), behavior, operation);
            if created && matches!(result, Err(Fault::Domain(_))) {
                self.detach(db)?;
                cleanup(db, &self.root)?;
            }
            result
        });
        match result {
            Ok((value, commit)) => (Ok(value), commit),
            Err(error) => (Err(error), None),
        }
    }

    pub(crate) fn finish_deletion(
        &self,
        mut deletion: crate::workflows::records::RunDeletion,
    ) -> (WorkflowResult<()>, Option<WorkflowCommit>) {
        deletion.completed = true;
        deletion.pending_archive = None;
        let id = deletion.run_id.as_str();
        if let Err(error) = self.read_run(id, |_| Ok(())) {
            return (Err(error), None);
        }
        let (result, commit) = self.write(|db, changes| {
            let protected = db
                .prepare_cached(
                    "SELECT 1 FROM workflow_runs
                 WHERE id=? AND (status='active' OR unresolved)",
                )?
                .exists([id])?;
            if protected || runs::pending_stop(db, id, runs::run_state(db, id)?.status)? {
                return Err(conflict(
                    "A live run or one with unresolved effects cannot be deleted.",
                ));
            }
            if db.execute("DELETE FROM workflow_runs WHERE id=? AND archived=1", [id])? != 1 {
                return Err(conflict(
                    "The pending workflow deletion lost its archived run.",
                ));
            }
            let updated = db.execute(
                "UPDATE workflow_receipts SET result_json=? WHERE actor=? AND operation_id=?
                 AND json_extract(result_json,'$.deletionRunId')=? AND json_extract(result_json,'$.completed')=0",
                params![
                    serde_json::to_string(&deletion)?,
                    deletion.receipt.actor,
                    deletion.receipt.operation_id,
                    id
                ],
            )?;
            if updated != 1 {
                return Err(conflict("The workflow deletion receipt changed."));
            }
            db.execute("INSERT INTO pending_cleanup VALUES (?)", [id])?;
            changes.references.push((id.to_owned(), None));
            changes.mark_run(id);
            Ok(())
        });
        (
            result.and_then(|()| {
                self.read(|db| {
                    self.detach(db)?;
                    cleanup(db, &self.root)
                })
            }),
            commit,
        )
    }
}

pub(in crate::workflows) fn project(
    db: &Connection,
    id: &str,
    references: Option<&RunReferences>,
) -> FaultResult<RunSummary> {
    let references = references.map(serde_json::to_string).transpose()?;
    let summary = runs::run_summary(db, id)?;
    let attempts_changed = db.execute("DELETE FROM changed_attempts WHERE run_id=?", [id])? != 0;
    let pending_stop = runs::pending_stop(db, id, summary.status)?;
    let claimed = db
        .prepare_cached(
            "SELECT 1 FROM workflow_attempts WHERE run_id=? AND status='claimed'
         UNION ALL SELECT 1 FROM turn_evidence WHERE outcome IS NULL AND detached=0",
        )?
        .exists([id])?;
    if summary.status == crate::workflows::records::RunStatus::Active && !summary.stalled() {
        db.execute(
            "UPDATE execution_state SET report_claimed=0 WHERE id=? AND report_claimed=1",
            [id],
        )?;
    }
    let encoded = serde_json::to_string(&summary)?;
    if !attempts_changed {
        let updated = db.execute(
            "UPDATE workflow_runs SET report_claimed=(SELECT report_claimed FROM execution_state WHERE id=?1),
             status=?2, archived=?3, updated_at=?4, summary_json=?5,
             claimed=?6, unresolved=?7, references_json=CASE WHEN ?3 THEN NULL ELSE coalesce(?8,references_json) END
             WHERE id=?1",
            params![
                id,
                run_status(summary.status),
                summary.archived_at.is_some(),
                summary.updated_at,
                encoded,
                claimed,
                pending_stop || unresolved_attempts(db, id)?,
                references,
            ],
        )?;
        if updated != 0 {
            return Ok(summary);
        }
    }
    let links = collect_run_links(db, &CancellationToken::new(), id)?;
    db.execute(
        "INSERT INTO workflow_runs(id,evaluator_version,status,origin_kind,archived,updated_at,
           claimed,unresolved,summary_json,links_json,references_json,report_claimed)
         SELECT id,evaluator_version,status,origin_kind,archived,updated_at,
           ?2,?3,?4,?5,?6,report_claimed
         FROM execution_state WHERE id=?1
         ON CONFLICT(id) DO UPDATE SET status=excluded.status, archived=excluded.archived,
           updated_at=excluded.updated_at, claimed=excluded.claimed, unresolved=excluded.unresolved,
           summary_json=excluded.summary_json, links_json=excluded.links_json,
           report_claimed=excluded.report_claimed,
           references_json=CASE WHEN excluded.archived THEN NULL
             ELSE coalesce(excluded.references_json, workflow_runs.references_json) END",
        params![
            id,
            claimed,
            pending_stop || links.has_unresolved_attempts,
            encoded,
            serde_json::to_string(&links)?,
            references
        ],
    )?;
    db.execute("DELETE FROM pending_cleanup WHERE id=?", [id])?;
    index_unknown_attempts(db, id)?;
    Ok(summary)
}

fn index_unknown_attempts(db: &Connection, id: &str) -> FaultResult<()> {
    db.execute(
        "DELETE FROM unresolved_attempts AS u WHERE run_id=? AND NOT EXISTS
         (SELECT 1 FROM workflow_attempts a WHERE a.run_id=u.run_id
          AND a.operation_id=u.operation_id AND a.number=u.number
          AND a.status='unknown' AND a.late_outcome_json IS NULL)",
        [id],
    )?;
    db.execute(
        "INSERT INTO unresolved_attempts(run_id,operation_id,number,executor_id,chat_id,
           request_id,turn_id,client_message_id)
         SELECT run_id,operation_id,number,executor_id,chat_id,request_id,turn_id,client_message_id
         FROM workflow_attempts INDEXED BY workflow_attempts_native_unknown
         WHERE run_id=? AND status='unknown' AND late_outcome_json IS NULL
           AND executor_id IS NOT NULL ORDER BY sequence
         ON CONFLICT(run_id,operation_id,number) DO NOTHING",
        [id],
    )?;
    Ok(())
}
