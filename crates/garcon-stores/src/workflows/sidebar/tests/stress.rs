use std::{
    fmt::Write as _,
    path::Path,
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use garcon_contract::workflows::{WorkflowBundle, WorkflowRunOrigin, WorkflowSemanticsVersion};
use garcon_js::clock::{ManualClock, to_iso_string};
use rusqlite::{
    Connection, TransactionBehavior, params,
    trace::{TraceEvent, TraceEventCodes},
};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

use crate::workflows::{
    WorkflowJournal, WorkflowJournalOptions,
    errors::{Fault, WorkflowStoreErrorKind},
    limits::{
        MAX_ATTEMPTS_PER_OPERATION, MAX_LIVE_RUNS, MAX_RUN_OPERATIONS, WORKFLOW_SCHEMA_VERSION,
    },
    records::{
        Acknowledged, PinnedBundle, PublishRequest, Receipt, RunAttention, RunStatus, SidebarLink,
        SidebarRun, SidebarSnapshot, StopRequest, StoppedRun,
    },
    runs,
    schema::{JOURNAL_SCHEMA, WORKFLOW_SCHEMA},
    store::{WORKFLOW_DATABASE_FILE, WorkflowStore, WorkflowStoreOptions},
};

use super::super::{SidebarCache, summaries};

fn read_summaries(
    db: &Connection,
    signal: &CancellationToken,
) -> crate::workflows::errors::FaultResult<SidebarSnapshot> {
    summaries(db, signal, &mut SidebarCache::default())
}

fn split_fixture(path: &Path, db: Connection, revision: u64) {
    let ids = crate::workflows::store::rows(&db, "SELECT id FROM execution_state", [], |row| {
        row.get::<_, String>(0)
    })
    .unwrap();
    drop(db);
    let store =
        WorkflowStore::open(path.parent().unwrap(), WorkflowStoreOptions::default()).unwrap();
    for id in ids {
        let seed = path.with_extension("seed");
        let (result, _) = store.write_run(&id, true, |db, changes| {
            db.execute("ATTACH DATABASE ? AS fixture", [seed.to_str().unwrap()])?;
            db.execute(
                "INSERT INTO execution.frozen_source SELECT * FROM fixture.frozen_source",
                [],
            )?;
            db.execute(
                "INSERT INTO execution.execution_state
                 SELECT * FROM fixture.execution_state WHERE id=?",
                [&id],
            )?;
            for table in [
                "workflow_budgets",
                "workflow_operations",
                "workflow_attempts",
            ] {
                let sql = format!(
                    "INSERT INTO execution.{table} SELECT * FROM fixture.{table} WHERE run_id=?"
                );
                db.execute(&sql, [&id])?;
            }
            db.execute(
                "INSERT OR IGNORE INTO execution.workflow_budgets VALUES (?,'',4,0)",
                [&id],
            )?;
            changes.references(db, &id)?;
            Ok(())
        });
        result.unwrap();
        store
            .read(|db| Ok(db.execute_batch("DETACH DATABASE fixture")?))
            .unwrap();
    }
    store
        .read(|db| {
            db.execute("UPDATE workflow_meta SET revision=?", [revision as i64])?;
            Ok(())
        })
        .unwrap();
}

const FIXTURE_NOW_MS: i64 = 1_735_776_000_000;
const FIXTURE_REVISION: u64 = 38;
const CANCELLATION_REVISION: u64 = 7;
const FIXTURE_BUDGET_LIMIT: u32 = 4;
const EVALUATOR_VERSION: &str = "garcon-workflows/4 monty-1.7.0";
const LIVE_RUN_COUNT: usize = MAX_LIVE_RUNS as usize;
const OPERATIONS_PER_RUN: u32 = MAX_RUN_OPERATIONS as u32;
const DUPLICATE_ATTEMPTS: u32 = MAX_ATTEMPTS_PER_OPERATION;
const LINK_OPERATION_COUNT: u32 = 32;
const LINK_ATTEMPTS_PER_CHAT: u32 = 8;
const UNCONFIRMED_ATTEMPTS_PER_RUN: usize = 2;
const ARCHIVED_UNKNOWN_OPERATIONS: u32 = 512;
const TERMINAL_RUN_COUNT: usize = 64;
const FULL_RUN_COUNT: usize = LIVE_RUN_COUNT + TERMINAL_RUN_COUNT + 1;

const MAX_LINKS_PER_RUN: usize = 32;
const MAX_TOTAL_LINKS: usize = 1024;
const REVISION_QUERY_NEEDLE: &str = "SELECT revision FROM workflow_meta";
const SUMMARY_QUERY_NEEDLE: &str =
    "SELECT summary_json,links_json,unresolved,id,updated_at FROM workflow_runs";

const RUN_INSERT_SQL: &str = "INSERT INTO execution_state (id, name, status, definition_id, revision,
     bundle_digest, snapshot_version, evaluator_version, snapshot_json, journal_version,
     journal_bytes, last_event, archived_json, archived, created_at, updated_at, origin_kind,
     origin_json)
     VALUES (?1, ?2, ?3, NULL, NULL, 'bundle', 1, ?4, '{}', 0, 0, 0, ?5, ?6, ?7, ?8, 'manual', NULL)";

const OPERATION_INSERT_SQL: &str = "INSERT INTO workflow_operations (run_id, id, ordinal,
     branch_key, sequence, action_id, occurrence, kind, origin, status, intent_digest, data_json,
     fork_source, causes_json, source_json, attempts, result_sequence, created_version)
     VALUES (?1, ?2, ?3, 'root', ?4, 'action', 0, ?5, 'program', ?6, 'intent', '{}', NULL, '[]',
     NULL, 0, NULL, 0)";

const ATTEMPT_INSERT_SQL: &str = "INSERT INTO workflow_attempts (run_id, operation_id, number,
     status, executor_id, chat_id, request_id, turn_id, client_message_id, chat_confirmed,
     claimed_at, settled_at, reason, late_outcome_json)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, ?13)";

const BUDGET_INSERT_SQL: &str =
    "INSERT INTO workflow_budgets (run_id, scope, launch_limit, used) VALUES (?1, '', ?2, 0)";

struct AttemptSpec<'a> {
    run_id: &'a str,
    operation_id: &'a str,
    number: u32,
    status: &'a str,
    executor_id: Option<&'a str>,
    chat_id: Option<&'a str>,
    confirmed: bool,
    settled_at: Option<&'a str>,
}

struct FixtureCounts {
    operations: usize,
    attempts: usize,
    archived_unknown_attempts: usize,
    unconfirmed_attempts: usize,
}

fn timestamp(ms: i64) -> String {
    to_iso_string(ms).unwrap()
}

fn create_fixture_database(path: &Path) -> Connection {
    let db = Connection::open(path.with_extension("seed")).unwrap();
    db.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    let schema = WORKFLOW_SCHEMA.join(";\n");
    db.execute_batch(&schema).unwrap();
    db.execute_batch(&JOURNAL_SCHEMA.join(";")).unwrap();
    db.execute("INSERT INTO frozen_source VALUES ('bundle','{}')", [])
        .unwrap();
    db.pragma_update(None, "user_version", WORKFLOW_SCHEMA_VERSION)
        .unwrap();

    db.busy_timeout(Duration::ZERO).unwrap();
    db
}

fn open_fixture_connection(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.busy_timeout(Duration::ZERO).unwrap();

    db
}

fn insert_operation_row(
    statement: &mut rusqlite::Statement<'_>,
    run_id: &str,
    id: &str,
    ordinal: u32,
    kind: &str,
    status: &str,
) {
    statement
        .execute(params![run_id, id, ordinal, ordinal, kind, status])
        .unwrap();
}

fn insert_attempt_row(
    statement: &mut rusqlite::Statement<'_>,
    claimed_at: &str,
    spec: &AttemptSpec<'_>,
) {
    let (request_id, turn_id, client_message_id) = match spec.executor_id {
        Some(_) => (Some("request"), Some("turn"), Some("message")),
        None => (None, None, None),
    };
    statement
        .execute(params![
            spec.run_id,
            spec.operation_id,
            spec.number,
            spec.status,
            spec.executor_id,
            spec.chat_id,
            request_id,
            turn_id,
            client_message_id,
            if spec.confirmed { 1i64 } else { 0i64 },
            claimed_at,
            spec.settled_at,
            Option::<&str>::None,
        ])
        .unwrap();
}

fn seed_cancellation_fixture(path: &Path) {
    let mut db = create_fixture_database(path);
    let at = timestamp(FIXTURE_NOW_MS);
    let idle_at = timestamp(FIXTURE_NOW_MS - 5_000);
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    tx.execute(
        "INSERT INTO workflow_meta (singleton, store_id, revision) VALUES (1, 'fixture-store', ?1)",
        [CANCELLATION_REVISION as i64],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO workflow_bundles VALUES ('bundle', '{}', 2, ?1)",
        [at.as_str()],
    )
    .unwrap();
    {
        let mut insert_run = tx.prepare(RUN_INSERT_SQL).unwrap();
        let mut insert_budget = tx.prepare(BUDGET_INSERT_SQL).unwrap();
        insert_run
            .execute(params![
                "cancel-run",
                "Run cancel-run",
                "active",
                EVALUATOR_VERSION,
                Option::<&str>::None,
                0i64,
                at.as_str(),
                at.as_str(),
            ])
            .unwrap();
        insert_budget
            .execute(params!["cancel-run", FIXTURE_BUDGET_LIMIT])
            .unwrap();
        insert_run
            .execute(params![
                "idle-run",
                "Run idle-run",
                "active",
                EVALUATOR_VERSION,
                Option::<&str>::None,
                0i64,
                idle_at.as_str(),
                idle_at.as_str(),
            ])
            .unwrap();
        insert_budget
            .execute(params!["idle-run", FIXTURE_BUDGET_LIMIT])
            .unwrap();
        let mut insert_operation = tx.prepare(OPERATION_INSERT_SQL).unwrap();
        let mut id = String::with_capacity(32);
        let mut ordinal = 0u32;
        for index in 1..=10u32 {
            id.clear();
            write!(&mut id, "unknown-op-{index:02}").unwrap();
            ordinal += 1;
            insert_operation_row(
                &mut insert_operation,
                "cancel-run",
                &id,
                ordinal,
                "timer",
                "unknown",
            );
        }
        for index in 1..=10u32 {
            id.clear();
            write!(&mut id, "link-op-{index:02}").unwrap();
            ordinal += 1;
            insert_operation_row(
                &mut insert_operation,
                "cancel-run",
                &id,
                ordinal,
                "agent",
                "completed",
            );
        }
        let mut insert_attempt = tx.prepare(ATTEMPT_INSERT_SQL).unwrap();
        for index in 1..=10u32 {
            let operation_id = format!("unknown-op-{index:02}");
            for number in 1..=DUPLICATE_ATTEMPTS {
                insert_attempt_row(
                    &mut insert_attempt,
                    &at,
                    &AttemptSpec {
                        run_id: "cancel-run",
                        operation_id: &operation_id,
                        number,
                        status: "unknown",
                        executor_id: None,
                        chat_id: None,
                        confirmed: false,
                        settled_at: Some(&at),
                    },
                );
            }
        }
        for index in 1..=10u32 {
            let operation_id = format!("link-op-{index:02}");
            for number in 1..=DUPLICATE_ATTEMPTS {
                let status = if number % 2 == 0 {
                    "succeeded"
                } else {
                    "failed"
                };
                insert_attempt_row(
                    &mut insert_attempt,
                    &at,
                    &AttemptSpec {
                        run_id: "cancel-run",
                        operation_id: &operation_id,
                        number,
                        status,
                        executor_id: Some("executor"),
                        chat_id: Some("cancel-chat"),
                        confirmed: true,
                        settled_at: Some(&at),
                    },
                );
            }
        }
    }
    tx.commit().unwrap();
    split_fixture(path, db, CANCELLATION_REVISION);
}

fn seed_worst_case_fixture(path: &Path) -> FixtureCounts {
    let mut db = create_fixture_database(path);
    let base = timestamp(FIXTURE_NOW_MS);
    let mut counts = FixtureCounts {
        operations: 0,
        attempts: 0,
        archived_unknown_attempts: 0,
        unconfirmed_attempts: 0,
    };
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    tx.execute(
        "INSERT INTO workflow_meta (singleton, store_id, revision) VALUES (1, 'fixture-store', ?1)",
        [FIXTURE_REVISION as i64],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO workflow_bundles VALUES ('bundle', '{}', 2, ?1)",
        [base.as_str()],
    )
    .unwrap();
    {
        let mut insert_run = tx.prepare(RUN_INSERT_SQL).unwrap();
        let mut insert_budget = tx.prepare(BUDGET_INSERT_SQL).unwrap();
        let mut insert_operation = tx.prepare(OPERATION_INSERT_SQL).unwrap();
        let mut insert_attempt = tx.prepare(ATTEMPT_INSERT_SQL).unwrap();
        let mut id = String::with_capacity(32);
        let archived_at = timestamp(FIXTURE_NOW_MS - 1_000_000);
        let archived_mark = format!(r#"{{"actor":"actor","at":"{archived_at}"}}"#);
        insert_run
            .execute(params![
                "archived-unresolved",
                "Run archived-unresolved",
                "completed",
                EVALUATOR_VERSION,
                Some(archived_mark.as_str()),
                1i64,
                archived_at.as_str(),
                archived_at.as_str(),
            ])
            .unwrap();
        insert_budget
            .execute(params!["archived-unresolved", FIXTURE_BUDGET_LIMIT])
            .unwrap();
        let mut ordinal = 0u32;
        for index in 1..=ARCHIVED_UNKNOWN_OPERATIONS {
            id.clear();
            write!(&mut id, "archived-op-{index:03}").unwrap();
            ordinal += 1;
            insert_operation_row(
                &mut insert_operation,
                "archived-unresolved",
                &id,
                ordinal,
                "timer",
                "unknown",
            );
            counts.operations += 1;
        }
        for index in 1..=ARCHIVED_UNKNOWN_OPERATIONS {
            let operation_id = format!("archived-op-{index:03}");
            for number in 1..=DUPLICATE_ATTEMPTS {
                insert_attempt_row(
                    &mut insert_attempt,
                    &base,
                    &AttemptSpec {
                        run_id: "archived-unresolved",
                        operation_id: &operation_id,
                        number,
                        status: "unknown",
                        executor_id: None,
                        chat_id: None,
                        confirmed: false,
                        settled_at: Some(&base),
                    },
                );
                counts.attempts += 1;
                counts.archived_unknown_attempts += 1;
            }
        }
        for index in 0..TERMINAL_RUN_COUNT {
            id.clear();
            write!(&mut id, "terminal-{index:03}").unwrap();
            let name = format!("Run terminal-{index:03}");
            let status = ["completed", "failed", "stopped", "abandoned"][index % 4];
            let updated_at = timestamp(FIXTURE_NOW_MS - 1_000 - (index as i64) * 1_000);
            insert_run
                .execute(params![
                    id.as_str(),
                    name.as_str(),
                    status,
                    EVALUATOR_VERSION,
                    Option::<&str>::None,
                    0i64,
                    updated_at.as_str(),
                    updated_at.as_str(),
                ])
                .unwrap();
            insert_budget
                .execute(params![id.as_str(), FIXTURE_BUDGET_LIMIT])
                .unwrap();
        }
        for index in 0..LIVE_RUN_COUNT {
            let run_id = format!("live-{index:03}");
            let name = format!("Run live-{index:03}");
            let status = if index % 2 == 0 { "active" } else { "blocked" };
            let updated_at = timestamp(FIXTURE_NOW_MS + 1_000 + (index as i64) * 1_000);
            insert_run
                .execute(params![
                    run_id.as_str(),
                    name.as_str(),
                    status,
                    EVALUATOR_VERSION,
                    Option::<&str>::None,
                    0i64,
                    updated_at.as_str(),
                    updated_at.as_str(),
                ])
                .unwrap();
            insert_budget
                .execute(params![run_id.as_str(), FIXTURE_BUDGET_LIMIT])
                .unwrap();
            let mut ordinal = 0u32;
            ordinal += 1;
            insert_operation_row(
                &mut insert_operation,
                &run_id,
                "link-dup",
                ordinal,
                "agent",
                "completed",
            );
            for slot in 1..=LINK_OPERATION_COUNT {
                id.clear();
                write!(&mut id, "link-{slot:02}").unwrap();
                ordinal += 1;
                insert_operation_row(
                    &mut insert_operation,
                    &run_id,
                    &id,
                    ordinal,
                    "agent",
                    "completed",
                );
            }
            ordinal += 1;
            insert_operation_row(
                &mut insert_operation,
                &run_id,
                "unknown-scan",
                ordinal,
                "timer",
                "unknown",
            );
            for decision in 1..=2048u32 {
                id.clear();
                write!(&mut id, "decision-{decision:04}").unwrap();
                ordinal += 1;
                insert_operation_row(
                    &mut insert_operation,
                    &run_id,
                    &id,
                    ordinal,
                    "user_decision",
                    "pending",
                );
            }
            for running in 1..=512u32 {
                id.clear();
                write!(&mut id, "running-{running:03}").unwrap();
                ordinal += 1;
                insert_operation_row(
                    &mut insert_operation,
                    &run_id,
                    &id,
                    ordinal,
                    "agent",
                    "running",
                );
            }
            for unknown in 1..=511u32 {
                id.clear();
                write!(&mut id, "unknown-{unknown:03}").unwrap();
                ordinal += 1;
                insert_operation_row(
                    &mut insert_operation,
                    &run_id,
                    &id,
                    ordinal,
                    "agent",
                    "unknown",
                );
            }
            for failed in 1..=512u32 {
                id.clear();
                write!(&mut id, "failed-{failed:03}").unwrap();
                ordinal += 1;
                insert_operation_row(
                    &mut insert_operation,
                    &run_id,
                    &id,
                    ordinal,
                    "shell",
                    "failed",
                );
            }
            for limited in 1..=256u32 {
                id.clear();
                write!(&mut id, "limited-{limited:03}").unwrap();
                ordinal += 1;
                insert_operation_row(
                    &mut insert_operation,
                    &run_id,
                    &id,
                    ordinal,
                    "workspace",
                    "budget-limited",
                );
            }
            for completed in 1..=223u32 {
                id.clear();
                write!(&mut id, "completed-{completed:03}").unwrap();
                ordinal += 1;
                insert_operation_row(
                    &mut insert_operation,
                    &run_id,
                    &id,
                    ordinal,
                    "agent",
                    "completed",
                );
            }
            assert_eq!(ordinal, OPERATIONS_PER_RUN);
            counts.operations += OPERATIONS_PER_RUN as usize;
            for slot in 1..=LINK_OPERATION_COUNT {
                let operation_id = format!("link-{slot:02}");
                let chat_id = format!("chat-{slot:02}");
                for number in 1..=LINK_ATTEMPTS_PER_CHAT {
                    let status = if number % 2 == 0 {
                        "succeeded"
                    } else {
                        "failed"
                    };
                    insert_attempt_row(
                        &mut insert_attempt,
                        &base,
                        &AttemptSpec {
                            run_id: &run_id,
                            operation_id: &operation_id,
                            number,
                            status,
                            executor_id: Some("executor"),
                            chat_id: Some(&chat_id),
                            confirmed: true,
                            settled_at: Some(&base),
                        },
                    );
                    counts.attempts += 1;
                }
            }
            let duplicate_chat = format!("dup-{index:03}");
            for number in 1..=DUPLICATE_ATTEMPTS {
                let status = if number % 2 == 0 {
                    "succeeded"
                } else {
                    "failed"
                };
                insert_attempt_row(
                    &mut insert_attempt,
                    &base,
                    &AttemptSpec {
                        run_id: &run_id,
                        operation_id: "link-dup",
                        number,
                        status,
                        executor_id: Some("executor"),
                        chat_id: Some(&duplicate_chat),
                        confirmed: true,
                        settled_at: Some(&base),
                    },
                );
                counts.attempts += 1;
            }
            let reserved_chat = format!("reserved-{index:03}");
            insert_attempt_row(
                &mut insert_attempt,
                &base,
                &AttemptSpec {
                    run_id: &run_id,
                    operation_id: "link-32",
                    number: LINK_ATTEMPTS_PER_CHAT + 1,
                    status: "failed",
                    executor_id: Some("executor"),
                    chat_id: Some(&reserved_chat),
                    confirmed: false,
                    settled_at: Some(&base),
                },
            );
            counts.attempts += 1;
            counts.unconfirmed_attempts += 1;
            insert_attempt_row(
                &mut insert_attempt,
                &base,
                &AttemptSpec {
                    run_id: &run_id,
                    operation_id: "link-01",
                    number: LINK_ATTEMPTS_PER_CHAT + 1,
                    status: "succeeded",
                    executor_id: Some("executor"),
                    chat_id: None,
                    confirmed: false,
                    settled_at: Some(&base),
                },
            );
            counts.attempts += 1;
            counts.unconfirmed_attempts += 1;
            insert_attempt_row(
                &mut insert_attempt,
                &base,
                &AttemptSpec {
                    run_id: &run_id,
                    operation_id: "unknown-scan",
                    number: 1,
                    status: "unknown",
                    executor_id: None,
                    chat_id: None,
                    confirmed: false,
                    settled_at: Some(&base),
                },
            );
            counts.attempts += 1;
        }
    }
    tx.commit().unwrap();
    split_fixture(path, db, FIXTURE_REVISION);
    counts
}

fn cancel_on_sql_row(
    db: &mut Connection,
    needle: &'static str,
    occurrence: usize,
    signal: &CancellationToken,
) -> (Result<SidebarSnapshot, Fault>, Duration) {
    db.flush_prepared_statement_cache();
    let marker = Arc::new(OnceLock::new());
    let matches = AtomicUsize::new(0);
    let observed = Arc::clone(&marker);
    let token = signal.clone();
    db.trace_v2(
        TraceEventCodes::SQLITE_TRACE_ROW,
        Some(move |event: TraceEvent<'_>| {
            if let TraceEvent::Row(statement) = event
                && statement.sql().contains(needle)
                && matches.fetch_add(1, Ordering::Relaxed) + 1 == occurrence
            {
                observed.set(Instant::now()).unwrap();
                token.cancel();
            }
        }),
    )
    .unwrap();
    let result = read_summaries(db, signal);
    let elapsed = marker.get().expect("cancellation row reached").elapsed();
    db.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)
        .unwrap();
    (result, elapsed)
}

fn run_by_id<'a>(snapshot: &'a SidebarSnapshot, run_id: &str) -> &'a SidebarRun {
    snapshot
        .runs
        .iter()
        .find(|run| run.run_id == run_id)
        .unwrap()
}

fn assert_cancellation_snapshot(snapshot: &SidebarSnapshot, revision: u64) {
    assert_eq!(snapshot.revision, revision);
    assert!(!snapshot.has_more_terminal);
    assert_eq!(snapshot.runs.len(), 2);
    let run = run_by_id(snapshot, "cancel-run");
    assert_eq!(run.status, RunStatus::Active);
    assert_eq!(run.origin, WorkflowRunOrigin::Manual);
    assert_eq!(run.definition_id, None);
    assert_eq!(
        run.attention,
        RunAttention {
            running: 0,
            awaiting_decision: 0,
            failed: 0,
            unknown: 10,
            budget_limited: 0,
        }
    );
    assert!(run.has_unresolved_attempts);
    assert_eq!(run.links.len(), 1);
    assert_eq!(
        run.links[0],
        SidebarLink {
            active: false,
            operation_id: "link-op-10".to_owned(),
            attempt: 32,
            chat_id: "cancel-chat".to_owned(),
            attempt_count: 320,
        }
    );
    assert!(!run.links_truncated);
    let idle = run_by_id(snapshot, "idle-run");
    assert_eq!(idle.status, RunStatus::Active);
    assert_eq!(idle.attention, RunAttention::default());
    assert!(!idle.has_unresolved_attempts);
    assert!(idle.links.is_empty());
    assert!(!idle.links_truncated);
}

fn assert_original_run_links(run: &SidebarRun) {
    let index = run.run_id.strip_prefix("live-").unwrap();
    assert!(run.links_truncated);
    assert_eq!(run.links.len(), 4);
    assert_eq!(
        run.links[0],
        SidebarLink {
            active: false,
            operation_id: "link-dup".to_owned(),
            attempt: DUPLICATE_ATTEMPTS,
            chat_id: format!("dup-{index}"),
            attempt_count: DUPLICATE_ATTEMPTS,
        }
    );
    assert_eq!(
        run.links[1],
        SidebarLink {
            active: false,
            operation_id: "link-32".to_owned(),
            attempt: LINK_ATTEMPTS_PER_CHAT,
            chat_id: "chat-32".to_owned(),
            attempt_count: LINK_ATTEMPTS_PER_CHAT,
        }
    );
    assert_eq!(
        run.links[2],
        SidebarLink {
            active: false,
            operation_id: "link-31".to_owned(),
            attempt: LINK_ATTEMPTS_PER_CHAT,
            chat_id: "chat-31".to_owned(),
            attempt_count: LINK_ATTEMPTS_PER_CHAT,
        }
    );
    assert_eq!(
        run.links[3],
        SidebarLink {
            active: false,
            operation_id: "link-30".to_owned(),
            attempt: LINK_ATTEMPTS_PER_CHAT,
            chat_id: "chat-30".to_owned(),
            attempt_count: LINK_ATTEMPTS_PER_CHAT,
        }
    );
    assert!(
        run.links
            .iter()
            .all(|link| !link.chat_id.starts_with("reserved-"))
    );
}

fn assert_archived_unresolved(run: &SidebarRun) {
    assert!(run.is_archived);
    assert_eq!(
        run.attention,
        RunAttention {
            running: 0,
            awaiting_decision: 0,
            failed: 0,
            unknown: ARCHIVED_UNKNOWN_OPERATIONS,
            budget_limited: 0,
        }
    );
    assert!(run.has_unresolved_attempts);
    assert!(run.links.is_empty());
    assert!(!run.links_truncated);
}

fn assert_worst_case_snapshot(snapshot: &SidebarSnapshot) {
    assert_eq!(snapshot.revision, FIXTURE_REVISION);
    assert!(!snapshot.has_more_terminal);
    assert_eq!(snapshot.runs.len(), FULL_RUN_COUNT);
    let mut live_runs = 0usize;
    let mut terminal_runs = 0usize;
    let mut archived_runs = 0usize;
    let mut total_links = 0usize;
    for run in &snapshot.runs {
        if run.run_id == "archived-unresolved" {
            archived_runs += 1;
            assert_archived_unresolved(run);
            continue;
        }
        match run.status {
            RunStatus::Active | RunStatus::Blocked => {
                live_runs += 1;
                let index = run.run_id.strip_prefix("live-").unwrap();
                assert_eq!(run.name, format!("Run live-{index}"));
                assert_eq!(run.origin, WorkflowRunOrigin::Manual);
                assert_eq!(run.definition_id, None);
                assert_eq!(
                    run.attention,
                    RunAttention {
                        running: 512,
                        awaiting_decision: 2048,
                        failed: 512,
                        unknown: 512,
                        budget_limited: 256,
                    }
                );
                assert!(run.has_unresolved_attempts);
                assert_original_run_links(run);
                total_links += run.links.len();
            }
            _ => {
                terminal_runs += 1;
                assert!(run.run_id.starts_with("terminal-"));
                assert!(run.links.is_empty());
                assert!(!run.links_truncated);
                assert_eq!(run.attention, RunAttention::default());
                assert!(!run.has_unresolved_attempts);
            }
        }
    }
    assert_eq!(live_runs, LIVE_RUN_COUNT);
    assert_eq!(terminal_runs, TERMINAL_RUN_COUNT);
    assert_eq!(archived_runs, 1);
    assert_eq!(total_links, MAX_TOTAL_LINKS);
}

async fn timed_stop(
    journal: &WorkflowJournal,
    request: StopRequest,
    start: &Instant,
    transaction: &OnceLock<Instant>,
) -> (Acknowledged<StoppedRun>, Duration) {
    let submitted = start.elapsed();
    let result = journal.stop(request).await;
    let completed = start.elapsed();
    let started = transaction.get().unwrap().duration_since(*start);
    assert!(submitted <= started && started <= completed);
    let stopped = result.unwrap();
    eprintln!(
        "sidebar stop run={} submitted_ms={:.3} worker_begin_exclusive_ms={:.3} completed_ms={:.3} submission_to_begin_exclusive_ms={:.3}",
        stopped.run.id,
        submitted.as_secs_f64() * 1_000.0,
        started.as_secs_f64() * 1_000.0,
        completed.as_secs_f64() * 1_000.0,
        (started - submitted).as_secs_f64() * 1_000.0,
    );
    (stopped, completed)
}

fn stop_request(run_id: &str, operation_id: &str) -> StopRequest {
    StopRequest {
        receipt: Receipt {
            actor: "actor".to_owned(),
            operation_id: operation_id.to_owned(),
            intent_digest: "intent".to_owned(),
        },
        run_id: run_id.to_owned(),
    }
}

fn assert_post_stop_snapshot(snapshot: &SidebarSnapshot, revision: u64, stopped_ids: &[&str]) {
    assert_eq!(snapshot.revision, revision);
    assert!(!snapshot.has_more_terminal);
    let live_count = LIVE_RUN_COUNT - stopped_ids.len();
    assert_eq!(snapshot.runs.len(), FULL_RUN_COUNT);
    for stopped in stopped_ids {
        assert_eq!(
            snapshot
                .runs
                .iter()
                .filter(|run| run.run_id.as_str() == *stopped)
                .count(),
            1
        );
    }
    let mut live_runs = 0usize;
    let mut terminal_runs = 0usize;
    let mut archived_runs = 0usize;
    let mut total_links = 0usize;
    let mut found_stopped = 0usize;
    for run in &snapshot.runs {
        if run.run_id == "archived-unresolved" {
            archived_runs += 1;
            assert_archived_unresolved(run);
            continue;
        }
        match run.status {
            RunStatus::Active | RunStatus::Blocked => {
                assert!(!stopped_ids.contains(&run.run_id.as_str()));
                live_runs += 1;
                let index = run.run_id.strip_prefix("live-").unwrap();
                assert_eq!(run.name, format!("Run live-{index}"));
                assert_eq!(run.origin, WorkflowRunOrigin::Manual);
                assert_eq!(run.definition_id, None);
                assert_eq!(run.journal_version, 0);
                assert_eq!(
                    run.attention,
                    RunAttention {
                        running: 512,
                        awaiting_decision: 2048,
                        failed: 512,
                        unknown: 512,
                        budget_limited: 256,
                    }
                );
                assert!(run.has_unresolved_attempts);
                assert_original_run_links(run);
                total_links += run.links.len();
            }
            _ => {
                terminal_runs += 1;
                if stopped_ids.contains(&run.run_id.as_str()) {
                    found_stopped += 1;
                    assert_eq!(run.status, RunStatus::Stopped);
                    assert_eq!(run.journal_version, 1);
                    assert_eq!(run.updated_at, timestamp(FIXTURE_NOW_MS));
                    assert_eq!(
                        run.attention,
                        RunAttention {
                            running: 512,
                            awaiting_decision: 0,
                            failed: 512,
                            unknown: 512,
                            budget_limited: 0,
                        }
                    );
                    assert!(run.has_unresolved_attempts);
                    assert_original_run_links(run);
                    total_links += run.links.len();
                } else {
                    assert!(run.run_id.starts_with("terminal-"));
                    assert_eq!(run.journal_version, 0);
                    assert_eq!(run.attention, RunAttention::default());
                    assert!(!run.has_unresolved_attempts);
                    assert!(run.links.is_empty());
                    assert!(!run.links_truncated);
                }
            }
        }
    }
    assert_eq!(live_runs, live_count);
    assert_eq!(terminal_runs, TERMINAL_RUN_COUNT + stopped_ids.len());
    assert_eq!(archived_runs, 1);
    assert_eq!(found_stopped, stopped_ids.len());
    assert_eq!(total_links, MAX_TOTAL_LINKS);
}

#[test]
fn cancellation_during_sidebar_summaries_leaves_journal_operable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(WORKFLOW_DATABASE_FILE);
    seed_cancellation_fixture(&path);
    let mut db = open_fixture_connection(&path);
    let first_signal = CancellationToken::new();
    let (first_result, _) = cancel_on_sql_row(&mut db, REVISION_QUERY_NEEDLE, 1, &first_signal);
    assert!(matches!(
        first_result,
        Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    let link_signal = CancellationToken::new();
    let (link_result, _) = cancel_on_sql_row(&mut db, SUMMARY_QUERY_NEEDLE, 1, &link_signal);
    assert!(matches!(
        link_result,
        Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    let (third_result, _) =
        cancel_on_sql_row(&mut db, SUMMARY_QUERY_NEEDLE, 2, &CancellationToken::new());
    assert!(matches!(
        third_result,
        Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    let snapshot = read_summaries(&db, &CancellationToken::new()).unwrap();
    assert_cancellation_snapshot(&snapshot, CANCELLATION_REVISION);
    drop(db);
    let store = WorkflowStore::open(dir.path(), WorkflowStoreOptions::default()).unwrap();
    let snapshot = store
        .read(|db| read_summaries(db, &CancellationToken::new()))
        .unwrap();
    assert_cancellation_snapshot(&snapshot, CANCELLATION_REVISION);
    let now = timestamp(FIXTURE_NOW_MS + 10_000);
    let request = StopRequest {
        receipt: Receipt {
            actor: "actor".to_owned(),
            operation_id: "stop-after-cancel".to_owned(),
            intent_digest: "intent".to_owned(),
        },
        run_id: "cancel-run".to_owned(),
    };
    let (stopped, commit) =
        store.write_run("cancel-run", false, |db, _| runs::stop(db, &request, &now));
    let stopped = stopped.unwrap();
    assert_eq!(stopped.version, 1);
    let commit = commit.expect("stop must commit journal changes");
    assert_eq!(commit.revision, CANCELLATION_REVISION + 1);
    let snapshot = store
        .read(|db| read_summaries(db, &CancellationToken::new()))
        .unwrap();
    assert_eq!(snapshot.revision, CANCELLATION_REVISION + 1);
    assert_eq!(snapshot.runs.len(), 2);
    let run = run_by_id(&snapshot, "cancel-run");
    assert_eq!(run.status, RunStatus::Stopped);
    assert_eq!(
        run.attention,
        RunAttention {
            running: 0,
            awaiting_decision: 0,
            failed: 0,
            unknown: 10,
            budget_limited: 0,
        }
    );
    assert!(run.has_unresolved_attempts);
    assert_eq!(run.links.len(), 1);
    assert_eq!(run.links[0].attempt_count, 320);
    let idle = run_by_id(&snapshot, "idle-run");
    assert_eq!(idle.status, RunStatus::Active);
    assert_eq!(idle.attention, RunAttention::default());
    assert!(!idle.has_unresolved_attempts);
}

#[test]
#[ignore = "explicit worst-case sidebar benchmark: 256 live runs x 4096 operations"]
fn worst_case_sidebar_collection_and_mutation_contention() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(WORKFLOW_DATABASE_FILE);
    let seed_started = Instant::now();
    let counts = seed_worst_case_fixture(&path);
    let seed_elapsed = seed_started.elapsed();
    assert_eq!(
        counts.operations,
        LIVE_RUN_COUNT * OPERATIONS_PER_RUN as usize + ARCHIVED_UNKNOWN_OPERATIONS as usize
    );
    assert_eq!(
        counts.archived_unknown_attempts,
        ARCHIVED_UNKNOWN_OPERATIONS as usize * DUPLICATE_ATTEMPTS as usize
    );
    assert_eq!(
        counts.unconfirmed_attempts,
        LIVE_RUN_COUNT * UNCONFIRMED_ATTEMPTS_PER_RUN
    );
    assert_eq!(
        counts.attempts,
        counts.archived_unknown_attempts
            + LIVE_RUN_COUNT
                * (LINK_OPERATION_COUNT as usize * LINK_ATTEMPTS_PER_CHAT as usize
                    + DUPLICATE_ATTEMPTS as usize
                    + UNCONFIRMED_ATTEMPTS_PER_RUN
                    + 1)
    );
    let mut db = open_fixture_connection(&path);
    let mut timings = Vec::new();
    let mut last_snapshot = None;
    for _ in 0..2 {
        let started = Instant::now();
        let snapshot = read_summaries(&db, &CancellationToken::new()).unwrap();
        let elapsed = started.elapsed();
        assert_worst_case_snapshot(&snapshot);
        timings.push(elapsed);
        last_snapshot = Some(snapshot);
    }
    let encoded_bytes = serde_json::to_vec(last_snapshot.as_ref().unwrap())
        .unwrap()
        .len();
    let mut cache = SidebarCache::default();
    let signal = CancellationToken::new();
    let baseline = summaries(&db, &signal, &mut cache).unwrap();
    assert_worst_case_snapshot(&baseline);
    for run_id in ["live-000", "terminal-000", "archived-unresolved"] {
        cache.dirty.insert(run_id.to_owned());
        let started = Instant::now();
        let refreshed = summaries(&db, &signal, &mut cache).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(&refreshed, &baseline);
        assert!(cache.contains_run(run_id));
        eprintln!(
            "sidebar single cache miss run={run_id} refresh_ms={:.3}",
            elapsed.as_secs_f64() * 1_000.0
        );
    }
    let first_signal = CancellationToken::new();
    let (first_result, first_elapsed) =
        cancel_on_sql_row(&mut db, REVISION_QUERY_NEEDLE, 1, &first_signal);
    assert!(matches!(
        first_result,
        Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    let link_signal = CancellationToken::new();
    let (link_result, link_elapsed) =
        cancel_on_sql_row(&mut db, SUMMARY_QUERY_NEEDLE, 1, &link_signal);
    assert!(matches!(
        link_result,
        Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    drop(db);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let local = LocalSet::new();
    let journal_started = Instant::now();
    let (journal, opened) = local
        .block_on(
            &runtime,
            WorkflowJournal::open(
                dir.path(),
                WorkflowJournalOptions {
                    clock: Rc::new(ManualClock::new(FIXTURE_NOW_MS)),
                    retain_executor_references: None,
                    retain_provider_references: None,
                    store: WorkflowStoreOptions::default(),
                },
            ),
        )
        .unwrap();
    let journal_open_elapsed = journal_started.elapsed();
    assert_eq!(opened.revision, FIXTURE_REVISION);
    assert!(opened.recovered.is_empty());
    assert_eq!(opened.active_run_ids.len(), LIVE_RUN_COUNT / 2);
    let starts = local.block_on(&runtime, journal.trace_write_starts::<4>());
    let [begin_a, begin_b, begin_c, begin_d] = starts.as_ref();
    let started = Instant::now();
    let start = &started;
    let journal_ref = &journal;
    let stop_a = StopRequest {
        receipt: Receipt {
            actor: "actor".to_owned(),
            operation_id: "stop-a".to_owned(),
            intent_digest: "intent".to_owned(),
        },
        run_id: "live-000".to_owned(),
    };
    let stop_b = StopRequest {
        receipt: Receipt {
            actor: "actor".to_owned(),
            operation_id: "stop-b".to_owned(),
            intent_digest: "intent".to_owned(),
        },
        run_id: "live-001".to_owned(),
    };
    let ((read_result, read_elapsed), (stop_a, stop_a_elapsed), (stop_b, stop_b_elapsed)) = local
        .block_on(&runtime, async move {
            let read = async move {
                let result = journal_ref
                    .sidebar_summaries(&CancellationToken::new())
                    .await;
                (result, start.elapsed())
            };
            let stop_a = timed_stop(journal_ref, stop_a, start, begin_a);
            let stop_b = timed_stop(journal_ref, stop_b, start, begin_b);
            tokio::join!(read, stop_a, stop_b)
        });
    let snapshot = read_result.unwrap();
    assert_worst_case_snapshot(&snapshot);
    assert!(stop_a_elapsed >= read_elapsed);
    assert!(stop_b_elapsed >= stop_a_elapsed);
    assert_eq!(stop_a.run.id, "live-000");
    assert_eq!(stop_a.run.status, RunStatus::Stopped);
    assert_eq!(stop_a.result.version, 1);
    assert_eq!(stop_b.run.id, "live-001");
    assert_eq!(stop_b.run.status, RunStatus::Stopped);
    assert_eq!(stop_b.result.version, 1);
    assert_eq!(journal.revision(), FIXTURE_REVISION + 2);
    let summary_a = local
        .block_on(&runtime, journal.run_summary("live-000".to_owned()))
        .unwrap();
    assert_eq!(summary_a.status, RunStatus::Stopped);
    assert_eq!(summary_a.journal_version, 1);
    let summary_b = local
        .block_on(&runtime, journal.run_summary("live-001".to_owned()))
        .unwrap();
    assert_eq!(summary_b.status, RunStatus::Stopped);
    assert_eq!(summary_b.journal_version, 1);
    let stopped_after_first = ["live-000", "live-001"];
    let post_stop_started = Instant::now();
    let post_first = local
        .block_on(
            &runtime,
            journal.sidebar_summaries(&CancellationToken::new()),
        )
        .unwrap();
    let post_stop_dirty_elapsed = post_stop_started.elapsed();
    assert_post_stop_snapshot(&post_first, FIXTURE_REVISION + 2, &stopped_after_first);
    let mut warm_after_first = Vec::new();
    let mut previous_warm = None;
    for _ in 0..3 {
        let warm_started = Instant::now();
        let warm = local
            .block_on(
                &runtime,
                journal.sidebar_summaries(&CancellationToken::new()),
            )
            .unwrap();
        warm_after_first.push(warm_started.elapsed());
        assert_post_stop_snapshot(&warm, FIXTURE_REVISION + 2, &stopped_after_first);
        if let Some(previous) = &previous_warm {
            assert_eq!(&warm, previous);
        }
        previous_warm = Some(warm);
    }
    let stop_c = stop_request("live-002", "stop-c");
    let stop_c_started = Instant::now();
    let (stop_c, stop_c_elapsed) = local.block_on(
        &runtime,
        timed_stop(&journal, stop_c, &stop_c_started, begin_c),
    );
    assert_eq!(stop_c.run.id, "live-002");
    assert_eq!(stop_c.run.status, RunStatus::Stopped);
    assert_eq!(stop_c.run.journal_version, 1);
    assert_eq!(stop_c.result.version, 1);
    assert_eq!(journal.revision(), FIXTURE_REVISION + 3);
    let summary_c = local
        .block_on(&runtime, journal.run_summary("live-002".to_owned()))
        .unwrap();
    assert_eq!(summary_c.status, RunStatus::Stopped);
    assert_eq!(summary_c.journal_version, 1);
    let stopped_after_single = ["live-000", "live-001", "live-002"];
    let refresh_started = Instant::now();
    let after_single = local
        .block_on(
            &runtime,
            journal.sidebar_summaries(&CancellationToken::new()),
        )
        .unwrap();
    let single_refresh_elapsed = refresh_started.elapsed();
    assert_post_stop_snapshot(&after_single, FIXTURE_REVISION + 3, &stopped_after_single);
    let warm_before_started = Instant::now();
    let warm_before_stop = local
        .block_on(
            &runtime,
            journal.sidebar_summaries(&CancellationToken::new()),
        )
        .unwrap();
    let warm_before_stop_elapsed = warm_before_started.elapsed();
    assert_post_stop_snapshot(
        &warm_before_stop,
        FIXTURE_REVISION + 3,
        &stopped_after_single,
    );
    let stop_d = stop_request("live-003", "stop-d");
    let started = Instant::now();
    let start = &started;
    let journal_ref = &journal;
    let ((warm_read_result, warm_read_elapsed), (stop_d, stop_d_elapsed)) =
        local.block_on(&runtime, async move {
            let read = async move {
                let result = journal_ref
                    .sidebar_summaries(&CancellationToken::new())
                    .await;
                (result, start.elapsed())
            };
            let stop = timed_stop(journal_ref, stop_d, start, begin_d);
            tokio::join!(read, stop)
        });
    let warm_pre_stop = warm_read_result.unwrap();
    assert_post_stop_snapshot(&warm_pre_stop, FIXTURE_REVISION + 3, &stopped_after_single);
    assert_eq!(
        run_by_id(&warm_pre_stop, "live-003").status,
        RunStatus::Blocked
    );
    assert_eq!(run_by_id(&warm_pre_stop, "live-003").journal_version, 0);
    assert!(stop_d_elapsed >= warm_read_elapsed);
    assert_eq!(stop_d.run.id, "live-003");
    assert_eq!(stop_d.run.status, RunStatus::Stopped);
    assert_eq!(stop_d.run.journal_version, 1);
    assert_eq!(stop_d.result.version, 1);
    assert_eq!(journal.revision(), FIXTURE_REVISION + 4);
    let summary_d = local
        .block_on(&runtime, journal.run_summary("live-003".to_owned()))
        .unwrap();
    assert_eq!(summary_d.status, RunStatus::Stopped);
    assert_eq!(summary_d.journal_version, 1);
    let stopped_after_simultaneous = ["live-000", "live-001", "live-002", "live-003"];
    let post_d_started = Instant::now();
    let post_simultaneous = local
        .block_on(
            &runtime,
            journal.sidebar_summaries(&CancellationToken::new()),
        )
        .unwrap();
    let simultaneous_refresh_elapsed = post_d_started.elapsed();
    assert_post_stop_snapshot(
        &post_simultaneous,
        FIXTURE_REVISION + 4,
        &stopped_after_simultaneous,
    );
    let stopped_live = run_by_id(&post_simultaneous, "live-003");
    assert_eq!(stopped_live.status, RunStatus::Stopped);
    assert_eq!(stopped_live.journal_version, 1);
    assert_eq!(stopped_live.updated_at, timestamp(FIXTURE_NOW_MS));
    assert_ne!(
        run_by_id(&warm_pre_stop, "live-003").status,
        stopped_live.status
    );
    let mut warm_after_final = Vec::new();
    let mut previous_final = None;
    for _ in 0..2 {
        let warm_started = Instant::now();
        let warm = local
            .block_on(
                &runtime,
                journal.sidebar_summaries(&CancellationToken::new()),
            )
            .unwrap();
        warm_after_final.push(warm_started.elapsed());
        assert_post_stop_snapshot(&warm, FIXTURE_REVISION + 4, &stopped_after_simultaneous);
        if let Some(previous) = &previous_final {
            assert_eq!(&warm, previous);
        }
        previous_final = Some(warm);
    }
    let bundle = WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: [("main.py".into(), "x = 1".into())].into(),
    };
    let request = PublishRequest {
        receipt: Receipt {
            actor: "actor".into(),
            operation_id: "publish-after-stops".into(),
            intent_digest: "publish-intent".into(),
        },
        definition_id: "review".into(),
        name: "Review".into(),
        expected_head: None,
        bundle: PinnedBundle {
            digest: bundle.digest(),
            bundle,
        },
    };
    let publish_started = Instant::now();
    let published = local.block_on(&runtime, journal.publish(request)).unwrap();
    let publish_elapsed = publish_started.elapsed();
    assert_eq!(published.revision, 1);
    assert_eq!(journal.revision(), FIXTURE_REVISION + 5);
    assert_eq!(
        local.block_on(&runtime, journal.cached_sidebar_run_count()),
        FULL_RUN_COUNT
    );
    let read_started = Instant::now();
    let after_publish = local
        .block_on(
            &runtime,
            journal.sidebar_summaries(&CancellationToken::new()),
        )
        .unwrap();
    let read_after_publish = read_started.elapsed();
    let mut expected = previous_final.unwrap();
    expected.revision = FIXTURE_REVISION + 5;
    assert_eq!(after_publish, expected);
    eprintln!(
        "sidebar definition publish_ms={:.3} cached_read_ms={:.3} revision={} cached_runs={FULL_RUN_COUNT}",
        publish_elapsed.as_secs_f64() * 1_000.0,
        read_after_publish.as_secs_f64() * 1_000.0,
        after_publish.revision,
    );
    eprintln!(
        "sidebar worst-case fixture: live_runs={} terminal_runs={} operations={} attempts={} archived_unknown_attempts={} unconfirmed_attempts={} seed_ms={:.3}",
        LIVE_RUN_COUNT,
        TERMINAL_RUN_COUNT,
        counts.operations,
        counts.attempts,
        counts.archived_unknown_attempts,
        counts.unconfirmed_attempts,
        seed_elapsed.as_secs_f64() * 1_000.0,
    );
    for (sample, duration) in timings.iter().enumerate() {
        eprintln!(
            "sidebar worst-case direct collection sample={sample} ms={:.3}",
            duration.as_secs_f64() * 1_000.0,
        );
    }
    eprintln!(
        "sidebar worst-case snapshot: encoded_bytes={} links={} truncated_live_runs={} max_links_per_run={}",
        encoded_bytes, MAX_TOTAL_LINKS, LIVE_RUN_COUNT, MAX_LINKS_PER_RUN,
    );
    eprintln!(
        "sidebar worst-case cancellation: first_batch_cancel_to_return_ms={:.3} older_batch_cancel_to_return_ms={:.3}",
        first_elapsed.as_secs_f64() * 1_000.0,
        link_elapsed.as_secs_f64() * 1_000.0,
    );
    eprintln!(
        "sidebar worst-case journal contention: open_ms={:.3} read_ms={:.3} stop_a_completed_ms={:.3} stop_b_completed_ms={:.3} revision_after={}",
        journal_open_elapsed.as_secs_f64() * 1_000.0,
        read_elapsed.as_secs_f64() * 1_000.0,
        stop_a_elapsed.as_secs_f64() * 1_000.0,
        stop_b_elapsed.as_secs_f64() * 1_000.0,
        journal.revision(),
    );
    eprintln!(
        "sidebar warm journal: post_stops_dirty_ms={:.3} warm_after_stops_ms={:?} warm_before_simultaneous_ms={:.3}",
        post_stop_dirty_elapsed.as_secs_f64() * 1_000.0,
        warm_after_first
            .iter()
            .map(|duration| duration.as_secs_f64() * 1_000.0)
            .collect::<Vec<_>>(),
        warm_before_stop_elapsed.as_secs_f64() * 1_000.0,
    );
    eprintln!(
        "sidebar single-run dirty refresh: stop_ms={:.3} refresh_ms={:.3} revision={} stopped_version={}",
        stop_c_elapsed.as_secs_f64() * 1_000.0,
        single_refresh_elapsed.as_secs_f64() * 1_000.0,
        after_single.revision,
        stop_c.result.version,
    );
    eprintln!(
        "sidebar simultaneous warm mutation: warm_read_ms={:.3} stop_completed_ms={:.3} refresh_ms={:.3} revision={} stopped_version={}",
        warm_read_elapsed.as_secs_f64() * 1_000.0,
        stop_d_elapsed.as_secs_f64() * 1_000.0,
        simultaneous_refresh_elapsed.as_secs_f64() * 1_000.0,
        post_simultaneous.revision,
        stop_d.result.version,
    );
    eprintln!(
        "sidebar warm journal after stops: warm_ms={:?} revision={}",
        warm_after_final
            .iter()
            .map(|duration| duration.as_secs_f64() * 1_000.0)
            .collect::<Vec<_>>(),
        post_simultaneous.revision,
    );
    local.block_on(&runtime, async {
        let signal = CancellationToken::new();
        let snapshot = journal.sidebar_summaries(&signal).await.unwrap();
        assert_eq!(snapshot.runs.len(), FULL_RUN_COUNT);
        assert!(!snapshot.has_more_terminal);
        assert_eq!(journal.sidebar_summaries(&signal).await.unwrap(), snapshot);
        for run in snapshot
            .runs
            .iter()
            .filter(|run| run.run_id.starts_with("terminal-"))
        {
            assert_eq!(run.journal_version, 0);
            assert_eq!(run.attention, RunAttention::default());
            assert!(!run.has_unresolved_attempts);
            assert!(run.links.is_empty());
            assert!(!run.links_truncated);
        }
        let archived = run_by_id(&snapshot, "archived-unresolved");
        assert_archived_unresolved(archived);
        assert!(
            snapshot
                .runs
                .iter()
                .map(|run| run.links.len())
                .sum::<usize>()
                <= MAX_TOTAL_LINKS
        );
        journal.close().await;
    });
}

use super::{database, insert_simple};

#[test]
fn large_history_is_complete_in_one_snapshot() {
    let db = database();
    for i in 0..1200 {
        insert_simple(&db, &format!("run-{i:04}"), "completed", "t0", false);
    }
    let mut cache = SidebarCache::default();
    super::project_runs(&db).unwrap();
    let snapshot = summaries(&db, &CancellationToken::new(), &mut cache).unwrap();
    assert_eq!(snapshot.runs.len(), 1200);
    assert!(!snapshot.has_more_terminal);
    for (index, run) in snapshot.runs.iter().enumerate() {
        assert_eq!(run.run_id, format!("run-{index:04}"));
    }
}

#[test]
fn truncated_history_keeps_an_older_active_receipt_until_settlement() {
    use super::super::links;
    use crate::workflows::{journal::turns, store::Changes};
    use garcon_contract::workflows::{
        WorkflowDelivery, WorkflowTurnKind, WorkflowTurnReceipt, WorkflowTurnResult,
        WorkflowTurnStatus,
    };

    let db = database();
    insert_simple(&db, "run", "active", "t0", false);
    let receipt = WorkflowTurnReceipt {
        receipt_id: "request".into(),
        chat_id: "chat-00".into(),
        turn_id: "turn".into(),
        kind: WorkflowTurnKind::Chat,
        delivery: WorkflowDelivery::Started,
    };
    let mut attempts = db.prepare(ATTEMPT_INSERT_SQL).unwrap();
    for index in 0..=MAX_LINKS_PER_RUN {
        let chat = format!("chat-{index:02}");
        let op = format!("op-{index:02}");
        super::insert_operation(
            &db,
            "run",
            &op,
            index as u32 + 1,
            "start-agent",
            "completed",
        );
        for number in 1..=if index == 0 { 2 } else { 1 } {
            insert_attempt_row(
                &mut attempts,
                "t0",
                &AttemptSpec {
                    run_id: "run",
                    operation_id: &op,
                    number,
                    status: "succeeded",
                    executor_id: Some("executor"),
                    chat_id: Some(&chat),
                    confirmed: true,
                    settled_at: Some("t1"),
                },
            );
        }
    }
    db.execute(
        "UPDATE workflow_attempts SET turn_reserved=1, accepted_turn=turn_id, receipt_json=?
         WHERE operation_id='op-00' AND number=1",
        [serde_json::to_string(&receipt).unwrap()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO turn_evidence(chat_id,turn_id) VALUES ('chat-00','turn')",
        [],
    )
    .unwrap();
    let signal = CancellationToken::new();
    let waiting = super::read_summaries(&db, &signal).unwrap();
    let run = run_by_id(&waiting, "run");
    assert_eq!(run.attention.running, 0);
    assert!(run.links_truncated);
    assert_eq!(run.links.len(), MAX_LINKS_PER_RUN);
    assert_eq!(run.links[0].chat_id, "chat-32");
    assert_eq!(run.links[30].chat_id, "chat-02");
    let active = run.links.last().unwrap();
    assert_eq!(active.chat_id, receipt.chat_id);
    assert!(active.active);
    assert_eq!(active.attempt, 2);
    assert_eq!(active.attempt_count, 2);

    let candidates = super::read_links(&db, "run").unwrap();
    let mut budget = 100;
    let admitted = links::admit_links(std::slice::from_ref(run), &[&candidates], &mut budget);
    assert_eq!(admitted, [1]);
    let mut limited = run.clone();
    links::apply_admitted(&mut limited, &candidates, admitted[0]);
    assert_eq!(limited.links.as_slice(), std::slice::from_ref(active));
    assert!(limited.links_truncated);

    turns::save(
        &db,
        &mut Changes::default(),
        "run",
        &receipt,
        WorkflowTurnResult::Chat {
            chat_id: receipt.chat_id.clone(),
            turn_id: receipt.turn_id.clone(),
            delivery: receipt.delivery,
            status: WorkflowTurnStatus::Completed,
            error: None,
            text: Some("done".into()),
            checkpoint: None,
        },
        None,
        "t2",
    )
    .unwrap();
    let settled = super::read_summaries(&db, &signal).unwrap();
    let run = run_by_id(&settled, "run");
    assert!(run.links_truncated);
    assert_eq!(run.links.len(), MAX_LINKS_PER_RUN);
    assert!(
        run.links
            .iter()
            .all(|link| !link.active && link.chat_id != receipt.chat_id)
    );
    assert_eq!(run.links.last().unwrap().chat_id, "chat-01");
}
