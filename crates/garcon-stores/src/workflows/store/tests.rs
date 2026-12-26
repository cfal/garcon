use super::{RUNS_DIRECTORY, WORKFLOW_DATABASE_FILE, WorkflowStore, WorkflowStoreOptions};
use crate::{
    private_sqlite::open_private_sqlite_database,
    workflows::{
        definitions,
        errors::{WorkflowResult, WorkflowStoreErrorKind},
        limits::WORKFLOW_SCHEMA_VERSION,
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
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const SIDECARS: [&str; 3] = ["-journal", "-wal", "-shm"];
const OLDER: i64 = WORKFLOW_SCHEMA_VERSION - 1;
const USER_VERSION: &str = "PRAGMA user_version";
const REVISION: &str = "SELECT revision FROM workflow_meta WHERE singleton = 1";
const SAVED_RUNS: &str = "SELECT count(*) FROM workflow_runs";
const SAVED_DEFINITIONS: &str = "SELECT count(*) FROM workflow_definitions";

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut sidecar = path.as_os_str().to_owned();
    sidecar.push(suffix);
    PathBuf::from(sidecar)
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_str().unwrap().to_owned())
        .collect();
    names.sort_unstable();
    names
}

fn scalar(path: &Path, sql: &str) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

fn older_folder(root: &Path) -> PathBuf {
    root.join("workflows-previous")
        .join(format!("v{OLDER}"))
        .join(WORKFLOW_DATABASE_FILE)
}

fn relabel(path: &Path) -> Vec<u8> {
    Connection::open(path)
        .unwrap()
        .pragma_update(None, "user_version", OLDER)
        .unwrap();
    fs::read(path).unwrap()
}

fn generated_workspace() -> (tempfile::TempDir, PathBuf) {
    let workspace = tempfile::tempdir().unwrap();
    let store = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    publish_save(&store, "definition-old").unwrap();
    start_lock_run(&store, "run-old");
    store.close();
    let path = workspace.path().join(WORKFLOW_DATABASE_FILE);
    (workspace, path)
}

fn older_workspace() -> (tempfile::TempDir, Vec<u8>) {
    let (workspace, path) = generated_workspace();
    Connection::open(&path).unwrap().execute_batch(
        "DROP INDEX workflow_runs_reports; ALTER TABLE workflow_runs DROP COLUMN report_claimed;"
    ).unwrap();
    let database = relabel(&path);
    for suffix in SIDECARS {
        fs::write(sidecar(&path, suffix), []).unwrap();
    }
    (workspace, database)
}

fn wal_workspace() -> tempfile::TempDir {
    let (workspace, path) = generated_workspace();
    let stage = tempfile::tempdir().unwrap();
    let staged = stage.path().join(WORKFLOW_DATABASE_FILE);
    fs::rename(&path, &staged).unwrap();
    {
        let connection = Connection::open(&staged).unwrap();
        connection
            .execute_batch(&format!(
                "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
                 PRAGMA wal_checkpoint(TRUNCATE); PRAGMA user_version = {OLDER}"
            ))
            .unwrap();
        for suffix in ["", "-wal", "-shm"] {
            fs::copy(sidecar(&staged, suffix), sidecar(&path, suffix)).unwrap();
        }
    }
    let database = fs::read(&path).unwrap();
    assert_eq!(
        i32::from_be_bytes(database[60..64].try_into().unwrap()) as i64,
        WORKFLOW_SCHEMA_VERSION
    );
    workspace
}

fn assert_set_aside(root: &Path, database: &[u8]) -> PathBuf {
    assert_eq!(
        names(&root.join("workflows-previous")),
        [format!("v{OLDER}")]
    );
    let older = older_folder(root).parent().unwrap().to_path_buf();
    assert_eq!(fs::read(older_folder(root)).unwrap(), database);
    assert_eq!(scalar(&older_folder(root), USER_VERSION), OLDER);
    assert!(
        older
            .join(RUNS_DIRECTORY)
            .join("run-old/journal.sqlite")
            .is_file()
    );
    assert!(
        older
            .join(RUNS_DIRECTORY)
            .join("run-old/artifacts")
            .is_dir()
    );
    for suffix in SIDECARS {
        assert!(
            older
                .join(format!("{WORKFLOW_DATABASE_FILE}{suffix}"))
                .is_file()
        );
    }
    assert!(!root.join(RUNS_DIRECTORY).exists());
    assert_eq!(
        scalar(&root.join(WORKFLOW_DATABASE_FILE), USER_VERSION),
        WORKFLOW_SCHEMA_VERSION
    );
    assert_eq!(scalar(&root.join(WORKFLOW_DATABASE_FILE), SAVED_RUNS), 0);
    older
}

#[test]
fn an_older_database_is_set_aside_with_its_runs_and_side_files() {
    let (workspace, database) = older_workspace();
    let root = workspace.path();
    let store = WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    assert!(store.available());
    let older = assert_set_aside(root, &database);
    assert_eq!(scalar(&older.join(WORKFLOW_DATABASE_FILE), SAVED_RUNS), 1);
    assert_eq!(
        run_and_receipt_counts(&store, "run-old", &lock_receipt("start-run-old")),
        (0, 0, 0)
    );
    publish_save(&store, "definition-new").unwrap();
    start_lock_run(&store, "run-new");
    assert!(
        root.join(RUNS_DIRECTORY)
            .join("run-new/journal.sqlite")
            .is_file()
    );
    assert!(!root.join(RUNS_DIRECTORY).join("run-old").exists());
}

#[test]
fn an_older_database_with_damaged_data_pages_is_set_aside() {
    let (workspace, mut database) = older_workspace();
    let root = workspace.path();
    let connection = Connection::open(root.join(WORKFLOW_DATABASE_FILE)).unwrap();
    let page = connection
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = 'workflow_runs'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap() as usize;
    let page_size = connection
        .query_row("PRAGMA page_size", [], |row| row.get::<_, i64>(0))
        .unwrap() as usize;
    drop(connection);
    let offset = (page - 1) * page_size;
    database[offset..offset + page_size].fill(0x5a);
    fs::write(root.join(WORKFLOW_DATABASE_FILE), &database).unwrap();
    WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    assert_set_aside(root, &database);
    assert!(
        Connection::open(older_folder(root))
            .unwrap()
            .query_row("SELECT * FROM workflow_runs LIMIT 1", [], |row| {
                row.get::<_, String>(0)
            })
            .is_err()
    );
}

#[test]
fn a_set_aside_stopped_after_any_single_step_is_finished_without_a_second_folder() {
    const STEPS: [&str; 6] = ["folder", "runs", "journal", "wal", "shm", "database"];
    for stopped_at in 0..STEPS.len() {
        let (workspace, database) = older_workspace();
        let root = workspace.path();
        let steps = Arc::new(AtomicUsize::new(0));
        let counter = steps.clone();
        let stopped = WorkflowStore::open(
            root,
            WorkflowStoreOptions {
                after_set_aside_step: Some(Box::new(move || {
                    if counter.fetch_add(1, Ordering::SeqCst) == stopped_at {
                        Err("stopped".into())
                    } else {
                        Ok(())
                    }
                })),
                ..WorkflowStoreOptions::default()
            },
        )
        .err()
        .unwrap();
        assert_eq!(stopped.kind, WorkflowStoreErrorKind::Unavailable);
        assert_eq!(steps.load(Ordering::SeqCst), stopped_at + 1);
        WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
        assert_set_aside(root, &database);
    }
}

#[test]
fn a_recreated_run_directory_is_set_aside_in_the_next_folder() {
    let (workspace, database) = older_workspace();
    let root = workspace.path();
    let previous = root.join("workflows-previous");
    let interrupted = previous.join(format!("v{OLDER}"));
    fs::create_dir_all(&interrupted).unwrap();
    fs::rename(root.join(RUNS_DIRECTORY), interrupted.join(RUNS_DIRECTORY)).unwrap();
    let recreated = root.join(RUNS_DIRECTORY).join("run-new");
    fs::create_dir_all(recreated.join("artifacts")).unwrap();
    fs::write(recreated.join("journal.sqlite"), []).unwrap();

    let store = WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    let completed = previous.join(format!("v{OLDER}-2"));
    assert_eq!(
        names(&previous),
        [format!("v{OLDER}"), format!("v{OLDER}-2")]
    );
    assert!(interrupted.join(RUNS_DIRECTORY).join("run-old").is_dir());
    assert!(!interrupted.join(WORKFLOW_DATABASE_FILE).exists());
    assert!(completed.join(RUNS_DIRECTORY).join("run-new").is_dir());
    assert!(!completed.join(RUNS_DIRECTORY).join("run-old").exists());
    assert_eq!(
        fs::read(completed.join(WORKFLOW_DATABASE_FILE)).unwrap(),
        database
    );
    assert_eq!(scalar(&root.join(WORKFLOW_DATABASE_FILE), SAVED_RUNS), 0);
    store.close();
    WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    assert_eq!(
        names(&previous),
        [format!("v{OLDER}"), format!("v{OLDER}-2")]
    );
}

#[test]
fn a_second_older_database_is_set_aside_beside_the_first() {
    let (workspace, first) = older_workspace();
    let root = workspace.path();
    let path = root.join(WORKFLOW_DATABASE_FILE);
    WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    let older = assert_set_aside(root, &first);
    let store = WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    publish_save(&store, "definition-later").unwrap();
    store.close();
    let second = relabel(&path);
    WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    let later = root.join("workflows-previous").join(format!("v{OLDER}-2"));
    assert_eq!(
        names(&root.join("workflows-previous")),
        [format!("v{OLDER}"), format!("v{OLDER}-2")]
    );
    assert_eq!(fs::read(older.join(WORKFLOW_DATABASE_FILE)).unwrap(), first);
    assert_eq!(
        fs::read(later.join(WORKFLOW_DATABASE_FILE)).unwrap(),
        second
    );
}

#[test]
fn a_wal_database_is_checkpointed_before_it_is_set_aside() {
    let workspace = wal_workspace();
    let root = workspace.path();
    let store = WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    let older = older_folder(root).parent().unwrap().to_path_buf();
    assert_eq!(names(&older), [RUNS_DIRECTORY, WORKFLOW_DATABASE_FILE]);
    assert_eq!(scalar(&older_folder(root), USER_VERSION), OLDER);
    assert_eq!(scalar(&older_folder(root), SAVED_RUNS), 1);
    assert_eq!(names(root), ["workflows-previous", WORKFLOW_DATABASE_FILE]);
    assert_eq!(scalar(&root.join(WORKFLOW_DATABASE_FILE), SAVED_RUNS), 0);
    store.close();
}

#[test]
fn a_busy_checkpoint_leaves_the_older_database_and_its_files_in_place() {
    let workspace = wal_workspace();
    let root = workspace.path();
    let path = root.join(WORKFLOW_DATABASE_FILE);
    let reader = Connection::open(&path).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    reader
        .query_row("SELECT count(*) FROM workflow_meta", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();
    let refused = WorkflowStore::open(root, WorkflowStoreOptions::default())
        .err()
        .unwrap();
    assert_eq!(refused.kind, WorkflowStoreErrorKind::Unavailable);
    assert!(!root.join("workflows-previous").exists());
    for suffix in ["", "-wal", "-shm"] {
        assert!(sidecar(&path, suffix).is_file(), "{suffix}");
    }
    assert_eq!(scalar(&path, USER_VERSION), OLDER);
    assert_eq!(scalar(&path, SAVED_RUNS), 1);
    drop(reader);
    WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    assert_eq!(
        names(&root.join("workflows-previous")),
        [format!("v{OLDER}")]
    );
    assert_eq!(scalar(&older_folder(root), USER_VERSION), OLDER);
    assert_eq!(scalar(&older_folder(root), SAVED_RUNS), 1);
    assert_eq!(scalar(&root.join(WORKFLOW_DATABASE_FILE), SAVED_RUNS), 0);
}

#[test]
fn an_external_write_transaction_leaves_the_older_database_in_place() {
    let (workspace, database) = older_workspace();
    let root = workspace.path();
    let path = root.join(WORKFLOW_DATABASE_FILE);
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let refused = WorkflowStore::open(root, WorkflowStoreOptions::default())
        .err()
        .unwrap();
    assert_eq!(refused.kind, WorkflowStoreErrorKind::Unavailable);
    assert!(!root.join("workflows-previous").exists());
    assert!(root.join(RUNS_DIRECTORY).join("run-old").is_dir());
    assert_eq!(fs::read(&path).unwrap(), database);
    drop(writer);
    WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    assert_set_aside(root, &database);
}

#[test]
fn a_hot_journal_is_rolled_back_before_the_database_is_set_aside() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let path = root.join(WORKFLOW_DATABASE_FILE);
    {
        let store = WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
        publish_save(&store, "definition-old").unwrap();
        store.close();
    }
    relabel(&path);
    let before = scalar(&path, REVISION);
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch("PRAGMA synchronous=OFF; BEGIN IMMEDIATE")
        .unwrap();
    writer
        .execute(
            "UPDATE workflow_meta SET revision = revision + 1 WHERE singleton = 1",
            [],
        )
        .unwrap();
    let journal = fs::read(sidecar(&path, "-journal")).unwrap();
    assert!(journal.starts_with(b"\xd9\xd5\x05\xf9\x20\xa1\x63\xd7"));
    writer.execute_batch("COMMIT").unwrap();
    fs::write(sidecar(&path, "-journal"), journal).unwrap();
    let torn = tempfile::tempdir().unwrap();
    fs::copy(&path, torn.path().join(WORKFLOW_DATABASE_FILE)).unwrap();
    assert_eq!(
        scalar(&torn.path().join(WORKFLOW_DATABASE_FILE), REVISION),
        before + 1
    );

    WorkflowStore::open(root, WorkflowStoreOptions::default()).unwrap();
    let older = older_folder(root).parent().unwrap().to_path_buf();
    assert_eq!(names(&older), [WORKFLOW_DATABASE_FILE]);
    assert_eq!(scalar(&older_folder(root), USER_VERSION), OLDER);
    assert_eq!(scalar(&older_folder(root), REVISION), before);
    assert_eq!(scalar(&older_folder(root), SAVED_DEFINITIONS), 1);
}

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
    stop: Arc<AtomicBool>,
    handle: thread::JoinHandle<bool>,
}

impl HeldReadLock {
    fn until_a_writer_waits(
        path: &Path,
        query: &'static str,
        before_release: impl FnOnce() + Send + 'static,
    ) -> Self {
        let (locked, held) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let handle = thread::spawn({
            let (path, stop) = (path.to_owned(), stop.clone());
            move || {
                let count = |db: &Connection| db.query_row(query, [], |row| row.get::<_, i64>(0));
                let reader = Connection::open(&path).unwrap();
                let transaction = reader.unchecked_transaction().unwrap();
                count(&transaction).unwrap();
                locked.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                while !stop.load(Ordering::SeqCst) && Instant::now() < deadline {
                    let probe =
                        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                            .unwrap();
                    probe.busy_timeout(Duration::ZERO).unwrap();
                    if count(&probe).is_err() {
                        before_release();
                        return true;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                false
            }
        });
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        Self { stop, handle }
    }

    fn saw_a_waiting_writer(self) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap()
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
        chat_rights: None,
        ticket_store_id: None,
        evaluator_version: WorkflowSemanticsVersion::Monty.as_str().into(),
        bundle_digest,
        target: WorkflowTarget {
            permission_mode: None,
            script_permissions: None,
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
        source: RunSource::Unsaved {
            bundle: Box::new(pinned),
        },
        snapshot: lock_snapshot(bundle_digest, "Lock probe run"),
    };
    store
        .write_run(run_id, true, |db, changes| {
            runs::start_run(
                db,
                changes,
                &request,
                &WorkflowRunOrigin::Manual,
                LOCK_TEST_NOW,
            )
        })
        .0
        .unwrap();
}

fn publish_save(store: &WorkflowStore, id: &str) -> WorkflowResult<()> {
    let mut request = lock_publish_request(id);
    request.receipt = lock_receipt(&uuid::Uuid::new_v4().to_string());
    store
        .write(|db, _| definitions::publish(db, &request, LOCK_TEST_NOW).map(drop))
        .0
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
fn saves_wait_for_external_readers_and_refused_ones_do_not() {
    let workspace = tempfile::tempdir().unwrap();
    let store = WorkflowStore::open(workspace.path(), WorkflowStoreOptions::default()).unwrap();
    start_lock_run(&store, "run-lock");
    let central = workspace.path().join(WORKFLOW_DATABASE_FILE);
    let journal = workspace
        .path()
        .join("workflow-runs/run-lock/journal.sqlite");
    let read_central = || {
        HeldReadLock::until_a_writer_waits(&central, "SELECT count(*) FROM workflow_meta", || ())
    };

    let reader = read_central();
    publish_save(&store, "definition").unwrap();
    assert!(reader.saw_a_waiting_writer());

    let reader =
        HeldReadLock::until_a_writer_waits(&journal, "SELECT count(*) FROM execution_state", || ());
    let rename = RenameRunRequest {
        receipt: lock_receipt("rename"),
        run_id: "run-lock".into(),
        name: "Renamed run".into(),
    };
    let (renamed, _) = store.write_run("run-lock", false, |db, _| runs::rename_run(db, &rename));
    assert_eq!(renamed.unwrap().name, "Renamed run");
    assert!(reader.saw_a_waiting_writer());

    let reader = read_central();
    let refused = publish_save(&store, "definition").unwrap_err();
    assert_eq!(refused.kind, WorkflowStoreErrorKind::Conflict);
    assert!(!reader.saw_a_waiting_writer());
    assert!(store.available());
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
    let revoked = admission.clone();
    let reader = HeldReadLock::until_a_writer_waits(
        &workspace.path().join(WORKFLOW_DATABASE_FILE),
        "SELECT count(*) FROM workflow_meta",
        move || revoked.cancel(),
    );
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
    assert!(reader.saw_a_waiting_writer());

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
