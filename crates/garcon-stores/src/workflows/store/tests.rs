use super::{WORKFLOW_DATABASE_FILE, WorkflowStore, WorkflowStoreOptions};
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
