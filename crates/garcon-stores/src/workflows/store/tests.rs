use super::{WORKFLOW_DATABASE_FILE, WorkflowStore, WorkflowStoreOptions};
use crate::{
    private_sqlite::open_private_sqlite_database,
    workflows::{
        definitions,
        errors::{WorkflowResult, WorkflowStoreErrorKind},
        records::{
            PinnedBundle, PublishRequest, Receipt, RenameRunRequest, RunBudget, RunConsent,
            RunSnapshot, RunSource, RunTargets, StartRunRequest,
        },
        runs,
        schema::JOURNAL_SCHEMA,
        triggered_starts,
    },
};
use garcon_contract::workflows::{
    WorkflowAction, WorkflowActionKind, WorkflowBundle, WorkflowProgram, WorkflowRunOrigin,
    WorkflowSemanticsVersion, WorkflowTarget, workflow_json_digest,
};
use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

#[test]
fn incompatible_schema_is_refused_without_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(WORKFLOW_DATABASE_FILE);
    let store = WorkflowStore::open(dir.path(), WorkflowStoreOptions::default()).unwrap();
    store.close();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP INDEX workflow_runs_listing")
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    assert!(WorkflowStore::open(dir.path(), WorkflowStoreOptions::default()).is_err());
    assert_eq!(std::fs::read(path).unwrap(), before);
}

impl super::WorkflowStore {
    pub(in crate::workflows) fn trace_statements(
        &self,
        observe: impl Fn(&str) + Send + Sync + 'static,
    ) {
        use rusqlite::trace::{TraceEvent, TraceEventCodes};

        self.database
            .borrow_mut()
            .as_mut()
            .unwrap()
            .trace_v2(
                TraceEventCodes::SQLITE_TRACE_STMT,
                Some(move |event: TraceEvent<'_>| {
                    if let TraceEvent::Stmt(_, sql) = event {
                        observe(sql);
                    }
                }),
            )
            .unwrap();
    }
}

#[test]
fn interrupted_cleanup_is_retried_only_for_marked_directories() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().join("workflow-runs");
    let store = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    for id in ["creating", "deleting", "unrelated"] {
        std::fs::create_dir_all(root.join(id).join("artifacts")).unwrap();
    }
    store
        .read(|db| {
            Ok(db.execute_batch("INSERT INTO pending_cleanup VALUES ('creating'),('deleting')")?)
        })
        .unwrap();
    store.close();
    let reopened = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    assert!(!root.join("creating").exists());
    assert!(!root.join("deleting").exists());
    assert!(root.join("unrelated").exists());
    for id in ["..", "../escape", "/absolute", "a/b", "a\\b"] {
        assert!(reopened.write_run(id, true, |_, _| Ok(())).0.is_err());
        assert!(reopened.available());
    }
}

#[cfg(unix)]
#[test]
fn cleanup_refuses_a_symlinked_run_root() {
    let workspace = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let protected = external.path().join("run");
    std::fs::create_dir(&protected).unwrap();
    std::os::unix::fs::symlink(external.path(), workspace.path().join("workflow-runs")).unwrap();
    let store = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    store
        .read(|db| Ok(db.execute_batch("INSERT INTO pending_cleanup VALUES ('run')")?))
        .unwrap();
    store.close();
    assert!(WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).is_err());
    assert!(protected.is_dir());
}

#[test]
fn foreign_key_failure_in_central_coordination_preserves_evidence() {
    let workspace = tempfile::tempdir().unwrap();
    let store = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    store.close();
    let path = workspace.path().join(WORKFLOW_DATABASE_FILE);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys=OFF;
        INSERT INTO workflow_pending_timers VALUES ('missing','timer',123)",
    )
    .unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    assert!(WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).is_err());
    assert_eq!(std::fs::read(path).unwrap(), before);
}

const LOCK_TEST_NOW: &str = "2025-01-02T00:00:00.000Z";

struct HeldReadLock {
    locked: mpsc::Receiver<()>,
    release: mpsc::Sender<()>,
    stop: Arc<AtomicBool>,
    handle: thread::JoinHandle<bool>,
}

impl HeldReadLock {
    fn hold_until_writer_waits(
        path: &Path,
        query: &'static str,
        cancel_before_release: Option<CancellationToken>,
    ) -> Self {
        let (locked_tx, locked) = mpsc::channel();
        let (release, _unused_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = Arc::clone(&stop);
        let path = path.to_owned();
        let handle = thread::spawn(move || {
            let connection = Connection::open(&path).unwrap();
            connection.busy_timeout(Duration::ZERO).unwrap();
            let transaction = connection.unchecked_transaction().unwrap();
            transaction
                .query_row(query, [], |row| row.get::<_, i64>(0))
                .unwrap();
            locked_tx.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut saw_busy = false;
            while !reader_stop.load(Ordering::SeqCst) && Instant::now() < deadline {
                let probe =
                    Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
                probe.busy_timeout(Duration::ZERO).unwrap();
                let blocked = matches!(
                    probe.query_row(query, [], |row| row.get::<_, i64>(0)),
                    Err(rusqlite::Error::SqliteFailure(error, _))
                        if error.code == ErrorCode::DatabaseBusy
                );
                drop(probe);
                if blocked {
                    saw_busy = true;
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
            if saw_busy && let Some(token) = cancel_before_release {
                token.cancel();
            }
            transaction.rollback().unwrap();
            saw_busy
        });
        Self {
            locked,
            release,
            stop,
            handle,
        }
    }

    fn hold_until_released(path: &Path, query: &'static str) -> Self {
        let (locked_tx, locked) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let path = path.to_owned();
        let handle = thread::spawn(move || {
            let connection = Connection::open(&path).unwrap();
            connection.busy_timeout(Duration::ZERO).unwrap();
            let transaction = connection.unchecked_transaction().unwrap();
            transaction
                .query_row(query, [], |row| row.get::<_, i64>(0))
                .unwrap();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(30));
            transaction.rollback().unwrap();
            true
        });
        Self {
            locked,
            release,
            stop,
            handle,
        }
    }

    fn wait_locked(&self) {
        self.locked.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    fn join(self) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap()
    }

    fn release_and_join(self) {
        let _ = self.release.send(());
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.handle.join().unwrap();
    }
}

fn lock_receipt(operation: &str) -> Receipt {
    Receipt {
        actor: "user-a".into(),
        operation_id: operation.into(),
        intent_digest: workflow_json_digest(json!({ "operation": operation })),
    }
}

fn lock_pinned_bundle() -> PinnedBundle {
    let bundle = WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("main.py".into(), "x = 1".into())]),
    };
    PinnedBundle {
        digest: bundle.digest(),
        bundle,
    }
}

fn lock_publish_request(id: &str) -> PublishRequest {
    PublishRequest {
        receipt: lock_receipt(&format!("publish-{id}")),
        definition_id: id.into(),
        name: "Lock probe".into(),
        expected_head: None,
        bundle: lock_pinned_bundle(),
    }
}

fn lock_snapshot(bundle_digest: String, name: &str) -> RunSnapshot {
    RunSnapshot {
        snapshot_version: 1,
        ticket_store_id: None,
        evaluator_version: WorkflowSemanticsVersion::Monty.as_str().into(),
        bundle_digest,
        target: WorkflowTarget {
            model_spec: None,
            project_spec: None,
            executor_id: "executor-a".into(),
            project_path: "/synthetic/project".into(),
            agent_id: "agent-a".into(),
        },
        name: name.into(),
        inputs: BTreeMap::from([("topic".into(), json!("synthetic"))]),
        inputs_digest: "inputs-digest-1".into(),
        program: WorkflowProgram {
            name: "Lock probe".into(),
            inputs: BTreeMap::new(),
            actions: vec![WorkflowAction {
                id: "research".into(),
                kind: WorkflowActionKind::Agent,
                prompt: Some("Synthetic instruction.".into()),
                script: None,
                settings: Default::default(),
                choices: Vec::new(),
                signals: BTreeMap::new(),
                source: None,
            }],
        },
        consent: RunConsent {
            preview_digest: "preview-digest-1".into(),
            bypass_confirmed: false,
            confirmed_by: "user-a".into(),
            confirmed_username: None,
            confirmed_at: LOCK_TEST_NOW.into(),
        },
        targets: RunTargets {
            selections: Vec::new(),
            executors: BTreeSet::from(["executor-a".into()]),
            api_providers: BTreeSet::new(),
        },
        budget: RunBudget {
            launches: 4,
            per_action: BTreeMap::new(),
        },
    }
}

fn start_lock_run(store: &WorkflowStore, run_id: &str) {
    let pinned = lock_pinned_bundle();
    let bundle_digest = pinned.digest.clone();
    let request = StartRunRequest {
        receipt: lock_receipt(&format!("start-{run_id}")),
        run_id: run_id.into(),
        source: RunSource::Draft {
            bundle: Box::new(pinned),
        },
        snapshot: lock_snapshot(bundle_digest, "Lock probe run"),
    };
    store
        .write_run(run_id, true, |db, changes| {
            runs::start_run(db, changes, &request, LOCK_TEST_NOW)
        })
        .0
        .unwrap();
}

fn publish_save(store: &WorkflowStore, id: &str) -> (WorkflowResult<()>, bool) {
    let request = lock_publish_request(id);
    let (result, commit) = store.write(|db, _| {
        definitions::publish(db, &request, LOCK_TEST_NOW)?;
        Ok(())
    });
    (result, commit.is_some())
}

fn run_and_receipt_counts(
    store: &WorkflowStore,
    run_id: &str,
    receipt: &Receipt,
) -> (i64, i64, i64) {
    store
        .read(|db| {
            let runs = db.query_row(
                "SELECT count(*) FROM workflow_runs WHERE id = ?",
                [run_id],
                |row| row.get::<_, i64>(0),
            )?;
            let receipts = db.query_row(
                "SELECT count(*) FROM workflow_receipts WHERE actor = ? AND operation_id = ?",
                [receipt.actor.as_str(), receipt.operation_id.as_str()],
                |row| row.get::<_, i64>(0),
            )?;
            let triggered = db.query_row(
                "SELECT count(*) FROM workflow_triggered_starts WHERE run_id = ?",
                [run_id],
                |row| row.get::<_, i64>(0),
            )?;
            Ok((runs, receipts, triggered))
        })
        .unwrap()
}

#[test]
fn save_waits_for_an_external_reader_of_workflows_sqlite() {
    let workspace = tempfile::tempdir().unwrap();
    let store = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    let reader = HeldReadLock::hold_until_writer_waits(
        &workspace.path().join(WORKFLOW_DATABASE_FILE),
        "SELECT count(*) FROM workflow_meta",
        None,
    );
    reader.wait_locked();
    let (result, committed) = publish_save(&store, "definition-after-reader");
    assert!(reader.join(), "save did not contend on the external reader");
    assert!(result.is_ok(), "{result:?}");
    assert!(committed);
    assert!(store.available());
    assert!(publish_save(&store, "definition-after-release").0.is_ok());
    assert!(store.available());
}

#[test]
fn run_save_waits_for_an_external_reader_of_its_journal() {
    let workspace = tempfile::tempdir().unwrap();
    let store = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    start_lock_run(&store, "run-lock");
    let journal_path = workspace
        .path()
        .join("workflow-runs")
        .join("run-lock")
        .join("journal.sqlite");
    let reader = HeldReadLock::hold_until_writer_waits(
        &journal_path,
        "SELECT count(*) FROM execution_state",
        None,
    );
    reader.wait_locked();
    let rename = RenameRunRequest {
        receipt: lock_receipt("rename-run-lock"),
        run_id: "run-lock".into(),
        name: "Renamed run".into(),
    };
    let (result, commit) =
        store.write_run("run-lock", false, |db, _| runs::rename_run(db, &rename));
    assert!(
        reader.join(),
        "save did not contend on the run journal reader"
    );
    let renamed = result.unwrap();
    assert_eq!(renamed.name, "Renamed run");
    assert!(commit.is_some());
    assert!(store.available());
    let name = store
        .read_run("run-lock", |db| Ok(runs::run_summary(db, "run-lock")?.name))
        .unwrap();
    assert_eq!(name, "Renamed run");
    assert!(store.available());
}

#[test]
fn held_reader_ends_in_unavailable_after_the_busy_timeout() {
    let workspace = tempfile::tempdir().unwrap();
    let store = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    let reader = HeldReadLock::hold_until_released(
        &workspace.path().join(WORKFLOW_DATABASE_FILE),
        "SELECT count(*) FROM workflow_meta",
    );
    reader.wait_locked();
    let started = Instant::now();
    let (result, _) = publish_save(&store, "definition-never-released");
    let waited = started.elapsed();
    reader.release_and_join();
    assert_eq!(
        result.unwrap_err().kind,
        WorkflowStoreErrorKind::Unavailable
    );
    assert!(waited >= Duration::from_millis(4_900), "waited {waited:?}");
    assert!(!store.available());
}

#[test]
fn open_waits_for_an_external_lock_on_workflows_sqlite() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join(WORKFLOW_DATABASE_FILE);
    WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default())
        .unwrap()
        .close();
    let locker = Connection::open(&path).unwrap();
    let lock_tx = Transaction::new_unchecked(&locker, TransactionBehavior::Exclusive).unwrap();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    let (opened_tx, opened_rx) = mpsc::channel();
    let workspace_path = workspace.path().to_owned();
    let opener = thread::spawn(move || {
        let options = WorkflowStoreOptions {
            after_database_open: Some(Box::new(move || {
                ready_tx.send(()).map_err(|_| "open observer left")?;
                go_rx
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|_| "open release signal timed out")?;
                Ok(())
            })),
            ..WorkflowStoreOptions::default()
        };
        let outcome = match WorkflowStore::open(&workspace_path, options) {
            Ok(store) => {
                let available = store.available();
                store.close();
                Ok(available)
            }
            Err(error) => Err(error),
        };
        opened_tx.send(outcome).unwrap();
    });
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    go_tx.send(()).unwrap();
    assert!(
        matches!(
            opened_rx.recv_timeout(Duration::from_millis(300)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ),
        "store open did not wait for the external lock"
    );
    lock_tx.rollback().unwrap();
    drop(locker);
    let available = opened_rx
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert!(available);
    opener.join().unwrap();
}

#[test]
fn triggered_start_revoked_while_waiting_for_reader_saves_nothing() {
    let workspace = tempfile::tempdir().unwrap();
    let store = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    let published = store
        .write(|db, _| {
            definitions::publish(db, &lock_publish_request("trigger-def"), LOCK_TEST_NOW)
        })
        .0
        .unwrap();
    let run_id = "triggered-run";
    let journal_path = workspace
        .path()
        .join("workflow-runs")
        .join(run_id)
        .join("journal.sqlite");
    std::fs::create_dir_all(journal_path.parent().unwrap().join("artifacts")).unwrap();
    {
        let journal = open_private_sqlite_database(&journal_path, || Ok(())).unwrap();
        super::files::configure(&journal).unwrap();
        let tx = journal.unchecked_transaction().unwrap();
        tx.execute_batch(&JOURNAL_SCHEMA.join(";\n")).unwrap();
        tx.commit().unwrap();
    }
    let journal_filename = journal_path.to_str().unwrap().to_owned();
    store
        .read(|db| {
            db.execute(
                "ATTACH DATABASE ? AS execution",
                [journal_filename.as_str()],
            )?;
            db.execute_batch("PRAGMA execution.synchronous=FULL")?;
            Ok(())
        })
        .unwrap();
    store.attached.replace(Some(run_id.to_owned()));

    let admission = CancellationToken::new();
    let reader = HeldReadLock::hold_until_writer_waits(
        &workspace.path().join(WORKFLOW_DATABASE_FILE),
        "SELECT count(*) FROM workflow_meta",
        Some(admission.clone()),
    );
    reader.wait_locked();
    let request = StartRunRequest {
        receipt: lock_receipt("trigger-start"),
        run_id: run_id.into(),
        source: RunSource::Published {
            definition_id: "trigger-def".into(),
            revision: published.revision,
        },
        snapshot: lock_snapshot(published.bundle_digest, "Triggered run"),
    };
    let origin = WorkflowRunOrigin::Schedule {
        schedule_id: "schedule-1".into(),
        slot_utc: LOCK_TEST_NOW.into(),
    };
    let operation_signal = admission.clone();
    let (result, _) = store.write_run(run_id, true, move |db, changes| {
        let started = triggered_starts::start(
            db,
            changes,
            &request,
            origin,
            operation_signal,
            LOCK_TEST_NOW,
        )?;
        changes.mark_run(&started.run_id);
        Ok(started)
    });
    assert!(reader.join(), "triggered start did not wait on the reader");
    assert!(
        admission.is_cancelled(),
        "admission was not revoked in time"
    );

    let receipt = lock_receipt("trigger-start");
    let error = result.expect_err("a revoked trigger must not commit its run");
    assert_eq!(error.kind, WorkflowStoreErrorKind::Conflict);
    assert!(store.available());
    assert_eq!(run_and_receipt_counts(&store, run_id, &receipt), (0, 0, 0));
    store.close();

    let reopened = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    assert!(reopened.available());
    assert_eq!(
        run_and_receipt_counts(&reopened, run_id, &receipt),
        (0, 0, 0)
    );
}
