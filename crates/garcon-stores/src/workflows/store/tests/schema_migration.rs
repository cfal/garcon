use std::path::{Path, PathBuf};

use rusqlite::Connection;

use super::super::{map_open_result, open, upgrade_v3_to_v4};
#[cfg(unix)]
use super::super::{open_database, publish_open_handle};
use super::{retained_rows, seed};
use crate::private_sqlite::configure_durable_sqlite;
use crate::workflows::{
    errors::{Fault, WorkflowStoreErrorKind},
    limits::{WORKFLOW_SCHEMA_VERSION, WORKFLOW_SCHEMA_VERSION_V3},
    schema::{WORKFLOW_RUNS_SIDEBAR_TERMINAL_INDEX, schema_for_version},
};

fn schema_objects(database: &Connection) -> Vec<String> {
    let mut statement = database
        .prepare(
            "SELECT sql FROM sqlite_schema
             WHERE name NOT GLOB 'sqlite_*' AND sql IS NOT NULL",
        )
        .unwrap();
    let mut objects: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    objects.sort();
    objects
}

fn expected_schema(version: i64) -> Vec<String> {
    let mut schema: Vec<String> = schema_for_version(version)
        .unwrap()
        .into_iter()
        .map(str::to_owned)
        .collect();
    schema.sort();
    schema
}

fn user_version(database: &Connection) -> i64 {
    database
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap()
}

fn foreign_key_violations(database: &Connection) -> i64 {
    database
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut sidecar = path.as_os_str().to_owned();
    sidecar.push(suffix);
    PathBuf::from(sidecar)
}

#[test]
fn v3_upgrade_adds_only_the_terminal_index_and_preserves_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.sqlite");
    let database = seed(&path, WORKFLOW_SCHEMA_VERSION_V3);
    let before_rows = retained_rows(&database);
    let before_schema = schema_objects(&database);
    assert_eq!(before_schema, expected_schema(WORKFLOW_SCHEMA_VERSION_V3));
    assert_eq!(user_version(&database), WORKFLOW_SCHEMA_VERSION_V3);
    drop(database);

    let (database, store_id) = open(&path, None).unwrap();
    assert_eq!(store_id, "fixture-store");
    assert_eq!(user_version(&database), WORKFLOW_SCHEMA_VERSION);
    let after_schema = schema_objects(&database);
    assert_eq!(after_schema, expected_schema(WORKFLOW_SCHEMA_VERSION));
    let added: Vec<String> = after_schema
        .iter()
        .filter(|sql| !before_schema.contains(*sql))
        .cloned()
        .collect();
    assert_eq!(added, vec![WORKFLOW_RUNS_SIDEBAR_TERMINAL_INDEX.to_owned()]);
    let removed: Vec<String> = before_schema
        .iter()
        .filter(|sql| !after_schema.contains(*sql))
        .cloned()
        .collect();
    assert!(removed.is_empty());
    assert_eq!(retained_rows(&database), before_rows);
    assert_eq!(foreign_key_violations(&database), 0);
    assert_eq!(
        database
            .query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    let terminal_index: String = database
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type = 'index' AND name = ?",
            ["workflow_runs_sidebar_terminal"],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(terminal_index, WORKFLOW_RUNS_SIDEBAR_TERMINAL_INDEX);
    assert!(
        terminal_index
            .ends_with("archived = 0 AND status IN ('completed','failed','stopped','abandoned')")
    );
    drop(database);

    let (reopened, reopened_store_id) = open(&path, None).unwrap();
    assert_eq!(reopened_store_id, "fixture-store");
    assert_eq!(user_version(&reopened), WORKFLOW_SCHEMA_VERSION);
    assert_eq!(
        schema_objects(&reopened),
        expected_schema(WORKFLOW_SCHEMA_VERSION)
    );
    assert_eq!(retained_rows(&reopened), before_rows);
    assert_eq!(foreign_key_violations(&reopened), 0);
}

#[test]
fn an_empty_workflow_meta_is_refused_before_mutation() {
    for seeded in [WORKFLOW_SCHEMA_VERSION_V3, WORKFLOW_SCHEMA_VERSION] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.sqlite");
        let database = seed(&path, seeded);
        database
            .execute_batch("DELETE FROM workflow_meta;")
            .unwrap();
        let before_rows = retained_rows(&database);
        let before_schema = schema_objects(&database);
        assert_eq!(before_schema, expected_schema(seeded));
        drop(database);
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            open(&path, None),
            Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::IncompatibleSchema
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!sidecar(&path, "-wal").exists());
        assert!(!sidecar(&path, "-shm").exists());
        let database = Connection::open(&path).unwrap();
        assert_eq!(user_version(&database), seeded);
        assert_eq!(schema_objects(&database), before_schema);
        assert_eq!(retained_rows(&database), before_rows);
        assert_eq!(foreign_key_violations(&database), 0);
    }
}

#[test]
fn an_unsupported_evaluator_is_refused_before_mutation() {
    for seeded in [WORKFLOW_SCHEMA_VERSION_V3, WORKFLOW_SCHEMA_VERSION] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.sqlite");
        let database = seed(&path, seeded);
        database
            .execute(
                "UPDATE workflow_runs SET evaluator_version = 'garcon-workflows/2 old'",
                [],
            )
            .unwrap();
        drop(database);
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            open(&path, None),
            Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::IncompatibleSchema
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!sidecar(&path, "-wal").exists());
        assert!(!sidecar(&path, "-shm").exists());
    }
}

#[test]
fn a_terminal_index_mismatch_is_refused_without_changes() {
    for (seeded, sql) in [
        (
            WORKFLOW_SCHEMA_VERSION_V3,
            WORKFLOW_RUNS_SIDEBAR_TERMINAL_INDEX,
        ),
        (
            WORKFLOW_SCHEMA_VERSION,
            "DROP INDEX workflow_runs_sidebar_terminal",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.sqlite");
        let database = seed(&path, seeded);
        database.execute_batch(sql).unwrap();
        drop(database);
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            open(&path, None),
            Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::IncompatibleSchema
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[test]
fn v3_upgrade_rolls_back_a_precommit_failure_and_preserves_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.sqlite");
    let database = seed(&path, WORKFLOW_SCHEMA_VERSION_V3);
    database
        .execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM workflow_checkpoints;")
        .unwrap();
    configure_durable_sqlite(&database).unwrap();
    let before_rows = retained_rows(&database);
    let before_schema = schema_objects(&database);
    assert_eq!(before_schema, expected_schema(WORKFLOW_SCHEMA_VERSION_V3));
    assert_eq!(user_version(&database), WORKFLOW_SCHEMA_VERSION_V3);
    assert!(foreign_key_violations(&database) > 0);

    assert!(matches!(
        upgrade_v3_to_v4(&database),
        Err(Fault::Storage(_))
    ));
    assert_eq!(user_version(&database), WORKFLOW_SCHEMA_VERSION_V3);
    assert_eq!(schema_objects(&database), before_schema);
    assert_eq!(retained_rows(&database), before_rows);
    assert!(foreign_key_violations(&database) > 0);
    drop(database);

    let database = Connection::open(&path).unwrap();
    assert_eq!(user_version(&database), WORKFLOW_SCHEMA_VERSION_V3);
    assert_eq!(
        schema_objects(&database),
        expected_schema(WORKFLOW_SCHEMA_VERSION_V3)
    );
    assert_eq!(retained_rows(&database), before_rows);
    assert!(foreign_key_violations(&database) > 0);
}

#[test]
fn a_fresh_database_initializes_canonical_v4_and_reopens_without_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.sqlite");
    let (database, store_id) = open(&path, None).unwrap();
    assert!(!store_id.is_empty());
    assert_eq!(user_version(&database), WORKFLOW_SCHEMA_VERSION);
    assert_eq!(
        schema_objects(&database),
        expected_schema(WORKFLOW_SCHEMA_VERSION)
    );
    assert_eq!(foreign_key_violations(&database), 0);
    assert_eq!(
        database
            .query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    let rows = retained_rows(&database);
    let meta_revision: i64 = database
        .query_row(
            "SELECT revision FROM workflow_meta WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(meta_revision, 0);
    drop(database);

    let (database, reopened_store_id) = open(&path, None).unwrap();
    assert_eq!(reopened_store_id, store_id);
    assert_eq!(user_version(&database), WORKFLOW_SCHEMA_VERSION);
    assert_eq!(
        schema_objects(&database),
        expected_schema(WORKFLOW_SCHEMA_VERSION)
    );
    assert_eq!(retained_rows(&database), rows);
}

#[test]
fn v4_reopen_validates_without_schema_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.sqlite");
    let database = seed(&path, WORKFLOW_SCHEMA_VERSION);
    let before_rows = retained_rows(&database);
    let before_schema = schema_objects(&database);
    assert_eq!(before_schema, expected_schema(WORKFLOW_SCHEMA_VERSION));
    drop(database);

    for _ in 0..2 {
        let (database, store_id) = open(&path, None).unwrap();
        assert_eq!(store_id, "fixture-store");
        assert_eq!(user_version(&database), WORKFLOW_SCHEMA_VERSION);
        assert_eq!(schema_objects(&database), before_schema);
        assert_eq!(retained_rows(&database), before_rows);
    }
}

#[cfg(unix)]
#[test]
fn postcommit_sidecar_failure_is_unavailable_and_revalidates_on_reopen() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.sqlite");
    let database = seed(&path, WORKFLOW_SCHEMA_VERSION_V3);
    let before_rows = retained_rows(&database);
    drop(database);

    let database = open_database(&path, None).unwrap();
    assert_eq!(user_version(&database), WORKFLOW_SCHEMA_VERSION);
    assert_eq!(retained_rows(&database), before_rows);
    let shm = sidecar(&path, "-shm");
    assert!(shm.exists());
    let target = dir.path().join("shm-target");
    std::fs::write(&target, b"").unwrap();
    std::fs::remove_file(&shm).unwrap();
    symlink(&target, &shm).unwrap();

    let error = map_open_result(publish_open_handle(&path, database))
        .err()
        .unwrap();
    assert_eq!(error.kind, WorkflowStoreErrorKind::Unavailable);
    if std::fs::symlink_metadata(&shm).is_ok() {
        let _ = std::fs::remove_file(&shm);
    }

    let (reopened, store_id) = open(&path, None).unwrap();
    assert_eq!(store_id, "fixture-store");
    assert_eq!(user_version(&reopened), WORKFLOW_SCHEMA_VERSION);
    assert_eq!(
        schema_objects(&reopened),
        expected_schema(WORKFLOW_SCHEMA_VERSION)
    );
    assert_eq!(retained_rows(&reopened), before_rows);
    assert_eq!(foreign_key_violations(&reopened), 0);
}

#[test]
fn a_postcommit_storage_fault_is_reported_as_unavailable() {
    let storage: crate::error::StoreError = "Synthetic postcommit failure".into();
    let error = map_open_result(Err(Fault::Storage(storage))).err().unwrap();
    assert_eq!(error.kind, WorkflowStoreErrorKind::Unavailable);
}
