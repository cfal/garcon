use std::{
    path::Path,
    time::{Duration, Instant},
};

use rusqlite::{Connection, TransactionBehavior};

use crate::workflows::sidebar::attention::{ATTENTION_DECISION_SQL, ATTENTION_STATUS_SQL};

const STATUS_INDEX: &str = "workflow_operations_status";
const GENERAL_STATUS_INDEX: &str = "workflow_operations_status_general";
const GENERAL_STATUS_INDEX_SQL: &str =
    "CREATE INDEX workflow_operations_status_general ON workflow_operations(run_id, status)";
const PARTIAL_STATUS_INDEX_SQL: &str = "CREATE INDEX workflow_operations_status ON workflow_operations(run_id) WHERE status = 'pending' AND kind = 'user_decision'";

fn query_plan(db: &Connection, sql: &str) -> String {
    let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let details = statement
        .query_map(["run"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    details.join("\n")
}

fn used_bytes(db: &Connection) -> u64 {
    let page_count: i64 = db
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    let freelist_count: i64 = db
        .query_row("PRAGMA freelist_count", [], |row| row.get(0))
        .unwrap();
    let page_size: i64 = db
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap();
    u64::try_from(page_count - freelist_count).unwrap() * u64::try_from(page_size).unwrap()
}

pub(super) fn install_candidate(path: &Path) -> (Duration, u64) {
    let mut db = super::open_fixture_connection(path);
    {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        tx.execute_batch(GENERAL_STATUS_INDEX_SQL).unwrap();
        tx.execute_batch(&format!("DROP INDEX {STATUS_INDEX}"))
            .unwrap();
        tx.commit().unwrap();
    }
    let before = used_bytes(&db);
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let started = Instant::now();
    tx.execute_batch(PARTIAL_STATUS_INDEX_SQL).unwrap();
    tx.commit().unwrap();
    let elapsed = started.elapsed();
    let after = used_bytes(&db);
    (elapsed, after.saturating_sub(before))
}

pub(super) fn verify_plan(path: &Path, candidate: bool) {
    let db = super::open_fixture_connection(path);
    let status = query_plan(&db, ATTENTION_STATUS_SQL);
    let decision = query_plan(&db, ATTENTION_DECISION_SQL);
    let status_index = if candidate {
        GENERAL_STATUS_INDEX
    } else {
        STATUS_INDEX
    };
    assert!(
        status.contains(&format!("COVERING INDEX {status_index} (")),
        "{status}"
    );
    if candidate {
        assert!(
            decision.contains(&format!("COVERING INDEX {STATUS_INDEX} (run_id=?)")),
            "{decision}"
        );
    } else {
        assert!(
            decision.contains(&format!("INDEX {STATUS_INDEX} (run_id=? AND status=?)")),
            "{decision}"
        );
    }
    eprintln!("index plan candidate={candidate} status: {status}");
    eprintln!("index plan candidate={candidate} decision: {decision}");
}
