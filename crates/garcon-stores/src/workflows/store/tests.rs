use std::path::Path;

use rusqlite::{Connection, types::Value};

use super::super::schema::schema_for_version;
use super::open;
use crate::workflows::limits::{WORKFLOW_SCHEMA_VERSION, WORKFLOW_SCHEMA_VERSION_V3};

mod schema_migration;

const EVIDENCE: &str = "
INSERT INTO workflow_meta VALUES (1, 'fixture-store', 38);
INSERT INTO workflow_bundles VALUES ('fixture-bundle', '{}', 2, 't0');
INSERT INTO workflow_definitions VALUES (9, 'definition', 'Fixture', 1, 't0', NULL);
INSERT INTO workflow_revisions VALUES ('definition', 1, 'Fixture', 'fixture-bundle', 't0', 'actor');
INSERT INTO workflow_receipts VALUES ('actor', 'start', 'fingerprint', '{\"runId\":\"run\"}');
INSERT INTO workflow_runs VALUES (12, 'run', 'Fixture', 'active', 'definition', 1, 'fixture-bundle',
  1, 'garcon-workflows/3 monty-1.7.0', '{}', 7, 150, 2, NULL, NULL, NULL, NULL, 0, 't0', 't1', 'manual', NULL);
INSERT INTO workflow_run_targets VALUES ('run', 'executor', 'fixture-executor');
INSERT INTO workflow_run_targets VALUES ('run', 'api-provider', 'fixture-provider');
INSERT INTO workflow_budgets VALUES ('run', '', 3, 2);
INSERT INTO workflow_operations VALUES ('run', 'producer', 1, '[]', 0, 'research', 0,
  'agent', 'program', 'completed', 'producer-intent', '{}', NULL, '[]', NULL, 1, 2, 1);
INSERT INTO workflow_attempts VALUES (13, 'run', 'producer', 1, 'succeeded', 'fixture-executor',
  'fixture-chat', 'request', 'turn', 'message', 1, 't0', 't1', NULL, NULL);
INSERT INTO workflow_checkpoints VALUES ('run', 'checkpoint', 'producer', 1, 'fixture-executor',
  'fixture-chat', 'view', 8, 'turn', 5, '92b30f59-eaa9-4bcc-9af2-fddf3ded235b');
INSERT INTO workflow_operations VALUES ('run', 'child', 2, '[]', 1, 'review', 0,
  'fork', 'program', 'unknown', 'child-intent', '{}', 'checkpoint', '[]', NULL, 1, NULL, 7);
INSERT INTO workflow_attempts VALUES (17, 'run', 'child', 1, 'unknown', 'fixture-executor',
  'other-chat', 'request2', 'turn2', 'message2', 0, 't1', 't2', 'Fixture uncertainty', NULL);
INSERT INTO workflow_events VALUES ('run', 1, 3, 'signal', 'producer', 't0', '{}');
INSERT INTO workflow_events VALUES ('run', 2, 6, 'succeeded', 'producer', 't1', '{}');
INSERT INTO workflow_intakes VALUES ('run', 'producer', 'finding', NULL, NULL);
INSERT INTO workflow_subscriptions VALUES ('run', 'producer', 'finding', 'subscriber');
INSERT INTO workflow_signals VALUES ('run', 'producer', 'finding', 'F1', 'digest', 1);
INSERT INTO workflow_deliveries VALUES ('run', 'producer', 'finding', 'F1', 'subscriber', 'child');
UPDATE sqlite_sequence SET seq = 31 WHERE name = 'workflow_attempts';
";

fn seed(path: &Path, version: i64) -> Connection {
    let schema = schema_for_version(version).unwrap();
    let sql = schema.join(";\n");

    let database = Connection::open(path).unwrap();
    database.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    database.execute_batch(&sql).unwrap();
    database
        .pragma_update(None, "user_version", version)
        .unwrap();
    database.execute_batch(EVIDENCE).unwrap();
    database
}

fn retained_rows(database: &Connection) -> Vec<Vec<Vec<Value>>> {
    [
        "workflow_meta",
        "workflow_bundles",
        "workflow_definitions",
        "workflow_revisions",
        "workflow_receipts",
        "workflow_runs",
        "workflow_run_targets",
        "workflow_budgets",
        "workflow_operations",
        "workflow_attempts",
        "workflow_checkpoints",
        "workflow_events",
        "workflow_intakes",
        "workflow_subscriptions",
        "workflow_signals",
        "workflow_deliveries",
        "sqlite_sequence",
    ]
    .into_iter()
    .map(|table| {
        let mut statement = database
            .prepare(&format!("SELECT * FROM {table} ORDER BY 1, 2"))
            .unwrap();
        let columns = statement.column_count();
        statement
            .query_map([], |row| (0..columns).map(|index| row.get(index)).collect())
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    })
    .collect()
}

#[test]
fn reopening_retains_all_evidence_and_sequence_counters() {
    for seeded in [WORKFLOW_SCHEMA_VERSION_V3, WORKFLOW_SCHEMA_VERSION] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.sqlite");
        let database = seed(&path, seeded);
        let before = retained_rows(&database);
        drop(database);

        for _ in 0..2 {
            let (database, store_id) = open(&path, None).unwrap();
            assert_eq!(store_id, "fixture-store");
            assert_eq!(retained_rows(&database), before);
            assert_eq!(
                database
                    .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                    .unwrap(),
                WORKFLOW_SCHEMA_VERSION
            );
            assert_eq!(
                database
                    .query_row("SELECT origin_kind FROM workflow_runs", [], |row| {
                        row.get::<_, String>(0)
                    })
                    .unwrap(),
                "manual"
            );
            assert_eq!(
                database
                    .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                        row.get::<_, u32>(0)
                    })
                    .unwrap(),
                0
            );
        }
    }
}

#[test]
fn a_foreign_key_violation_is_refused_without_changes() {
    for seeded in [WORKFLOW_SCHEMA_VERSION_V3, WORKFLOW_SCHEMA_VERSION] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.sqlite");
        let database = seed(&path, seeded);
        database
            .execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM workflow_checkpoints;")
            .unwrap();
        drop(database);
        let before = std::fs::read(&path).unwrap();
        assert!(open(&path, None).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[test]
fn a_schema_mismatch_is_refused_without_changes() {
    for seeded in [WORKFLOW_SCHEMA_VERSION_V3, WORKFLOW_SCHEMA_VERSION] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.sqlite");
        let database = seed(&path, seeded);
        database
            .execute_batch("DROP INDEX workflow_attempts_unknown")
            .unwrap();
        drop(database);
        let before = std::fs::read(&path).unwrap();
        assert!(open(&path, None).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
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
