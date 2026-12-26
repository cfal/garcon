mod cache;
mod stress;

use garcon_contract::workflows::WorkflowRunOrigin;
use rusqlite::{Connection, params};
use tokio_util::sync::CancellationToken;

use super::super::{
    errors::{Fault, FaultResult, WorkflowStoreErrorKind},
    records::{RunAttention, RunStatus, SidebarRun, SidebarSnapshot},
    schema::WORKFLOW_SCHEMA,
};
use super::attention::{self, ATTENTION_DECISION_SQL, ATTENTION_STATUS_SQL};
use super::{SidebarCache, check_cancelled};

impl SidebarCache {
    pub(super) fn contains_run(&self, run_id: &str) -> bool {
        let Some(updated_at) = self.positions.get(run_id) else {
            return false;
        };
        self.entries
            .contains_key(&super::HistoryPosition::new(updated_at, run_id))
    }
}

pub(super) fn read_links(
    db: &Connection,
    run_id: &str,
) -> FaultResult<super::links::RunLinkCandidates> {
    Ok(db.query_row(
        "SELECT summary_json,links_json,unresolved FROM workflow_runs WHERE id=?",
        [run_id],
        |row| super::read_cached_run(row).map(|entry| entry.links),
    )?)
}

fn cached_summaries(
    db: &Connection,
    signal: &CancellationToken,
    cache: &mut SidebarCache,
) -> FaultResult<SidebarSnapshot> {
    project_runs(db)?;
    super::summaries(db, signal, cache)
}

fn project_runs(db: &Connection) -> FaultResult<()> {
    use crate::workflows::store;
    let ids = store::rows(db, "SELECT id FROM execution_state", [], |row| {
        row.get::<_, String>(0)
    })?;
    for id in ids {
        store::files::project(db, &id, store::run_references(db, &id)?.as_ref())?;
    }
    Ok(())
}

fn read_summaries(db: &Connection, signal: &CancellationToken) -> FaultResult<SidebarSnapshot> {
    cached_summaries(db, signal, &mut SidebarCache::default())
}

fn populate_attention(
    db: &Connection,
    runs: &mut [SidebarRun],
    signal: &CancellationToken,
) -> FaultResult<()> {
    for run in runs.iter_mut() {
        check_cancelled(signal)?;
        run.attention = attention::run_attention(db, &run.run_id)?;
        run.has_unresolved_attempts =
            super::links::collect_run_links(db, signal, &run.run_id)?.has_unresolved_attempts;
    }
    Ok(())
}

fn database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    db.execute_batch(&crate::workflows::schema::JOURNAL_SCHEMA.join(";"))
        .unwrap();
    db.execute_batch("INSERT INTO frozen_source VALUES ('bundle','{}')")
        .unwrap();
    db.execute_batch(&WORKFLOW_SCHEMA.join(";\n")).unwrap();
    db.execute(
        "INSERT INTO workflow_meta (singleton, store_id, revision) VALUES (1, 'fixture-store', 38)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO workflow_bundles VALUES ('bundle', '{}', 2, 't0')",
        [],
    )
    .unwrap();
    db
}

fn insert_run(
    db: &Connection,
    id: &str,
    status: &str,
    created_at: &str,
    updated_at: &str,
    archived: bool,
) {
    let archived_json: Option<&str> = archived.then_some(r#"{"actor":"actor","at":"t0"}"#);
    db.execute(
        "INSERT INTO execution_state (id, name, status, definition_id, revision, bundle_digest,
             snapshot_version, evaluator_version, snapshot_json, journal_version, journal_bytes,
             last_event, archived_json, archived, created_at, updated_at, origin_kind, origin_json)
         VALUES (?, ?, ?, NULL, NULL, 'bundle', 1, 'garcon-workflows/5 monty-1.7.0', '{}', 0, 0, 0,
             ?, ?, ?, ?, 'manual', NULL)",
        params![
            id,
            format!("Run {id}"),
            status,
            archived_json,
            if archived { 1 } else { 0 },
            created_at,
            updated_at,
        ],
    )
    .unwrap();
    db.execute("INSERT INTO workflow_budgets VALUES (?,'',4,0)", [id])
        .unwrap();
}

fn insert_simple(db: &Connection, id: &str, status: &str, updated_at: &str, archived: bool) {
    insert_run(db, id, status, updated_at, updated_at, archived);
}

fn insert_operation(
    db: &Connection,
    run_id: &str,
    id: &str,
    ordinal: u32,
    kind: &str,
    status: &str,
) {
    db.execute(
        "INSERT INTO workflow_operations (run_id, id, ordinal, branch_key, sequence, action_id,
             occurrence, kind, origin, status, intent_digest, data_json, fork_source, causes_json,
             source_json, attempts, result_sequence, created_version)
         VALUES (?, ?, ?, 'branch', ?, 'action', 0, ?, 'program', ?, 'intent', '{}', NULL, '[]',
             NULL, 0, NULL, 0)",
        params![run_id, id, ordinal, ordinal, kind, status],
    )
    .unwrap();
}

fn insert_attempt(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    number: u32,
    status: &str,
    executor_id: Option<&str>,
    late_outcome_json: Option<&str>,
) {
    let (request_id, turn_id, client_message_id) = match executor_id {
        Some(_) => (Some("request"), Some("turn"), Some("message")),
        None => (None, None, None),
    };
    let settled_at: Option<&str> = (status != "claimed").then_some("t1");
    db.execute(
        "INSERT INTO workflow_attempts (run_id, operation_id, number, status, executor_id,
             chat_id, request_id, turn_id, client_message_id, chat_confirmed, claimed_at,
             settled_at, reason, late_outcome_json)
         VALUES (?, ?, ?, ?, ?, NULL, ?, ?, ?, 0, 't0', ?, NULL, ?)",
        params![
            run_id,
            operation_id,
            number,
            status,
            executor_id,
            request_id,
            turn_id,
            client_message_id,
            settled_at,
            late_outcome_json,
        ],
    )
    .unwrap();
}

fn sidebar_run(run_id: &str) -> SidebarRun {
    SidebarRun {
        is_archived: false,
        run_id: run_id.to_owned(),
        name: String::new(),
        status: RunStatus::Active,
        origin: WorkflowRunOrigin::Manual,
        definition_id: None,
        updated_at: String::new(),
        journal_version: 0,
        attention: RunAttention::default(),
        has_unresolved_attempts: false,
        links: Vec::new(),
        links_truncated: false,
    }
}

fn plan(db: &Connection, sql: &str, params: impl rusqlite::Params) -> String {
    let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let details = statement
        .query_map(params, |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    details.join("\n")
}

#[test]
fn empty_journal_returns_revision_and_no_runs() {
    let db = database();
    let snapshot = read_summaries(&db, &CancellationToken::new()).unwrap();
    assert_eq!(snapshot.revision, 38);
    assert!(snapshot.runs.is_empty());
    assert!(!snapshot.has_more_terminal);
}

#[test]
fn live_and_terminal_runs_merge_in_sidebar_order() {
    let db = database();
    insert_simple(&db, "live-old", "active", "2026-01-01T00:00:01.000Z", false);
    insert_simple(
        &db,
        "terminal-new",
        "completed",
        "2026-01-01T00:00:09.000Z",
        false,
    );
    insert_simple(
        &db,
        "blocked-mid",
        "active",
        "2026-01-01T00:00:05.000Z",
        false,
    );
    insert_simple(
        &db,
        "terminal-tie-b",
        "failed",
        "2026-01-01T00:00:05.000Z",
        false,
    );
    insert_simple(
        &db,
        "archived-live",
        "active",
        "2026-01-01T00:00:10.000Z",
        true,
    );
    insert_simple(
        &db,
        "archived-terminal",
        "completed",
        "2026-01-01T00:00:11.000Z",
        true,
    );
    insert_simple(
        &db,
        "stopped-run",
        "stopped",
        "2026-01-01T00:00:03.000Z",
        false,
    );
    insert_simple(
        &db,
        "abandoned-run",
        "abandoned",
        "2026-01-01T00:00:02.000Z",
        false,
    );
    let snapshot = read_summaries(&db, &CancellationToken::new()).unwrap();
    let ids: Vec<&str> = snapshot
        .runs
        .iter()
        .map(|run| run.run_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "archived-terminal",
            "archived-live",
            "terminal-new",
            "blocked-mid",
            "terminal-tie-b",
            "stopped-run",
            "abandoned-run",
            "live-old",
        ]
    );
    assert!(!snapshot.has_more_terminal);
}

#[test]
fn terminal_history_includes_all_unarchived_runs() {
    let db = database();
    for index in 0..50 {
        insert_simple(
            &db,
            &format!("run-{index:02}"),
            "completed",
            "2026-01-01T00:00:00.000Z",
            false,
        );
    }
    let snapshot = read_summaries(&db, &CancellationToken::new()).unwrap();
    assert_eq!(snapshot.runs.len(), 50);
    assert!(!snapshot.has_more_terminal);

    insert_simple(
        &db,
        "run-50",
        "completed",
        "2026-01-01T00:00:00.000Z",
        false,
    );
    let snapshot = read_summaries(&db, &CancellationToken::new()).unwrap();
    assert_eq!(snapshot.runs.len(), 51);
    assert!(!snapshot.has_more_terminal);
    assert_eq!(snapshot.runs.first().unwrap().run_id, "run-00");
    assert_eq!(snapshot.runs.last().unwrap().run_id, "run-50");
    assert!(snapshot.runs.iter().any(|run| run.run_id == "run-50"));
}

#[test]
fn updated_older_run_is_eligible_independent_of_creation_order() {
    let db = database();
    insert_run(
        &db,
        "created-old",
        "completed",
        "2026-01-01T00:00:00.000Z",
        "2026-01-01T00:00:09.000Z",
        false,
    );
    insert_run(
        &db,
        "created-new",
        "completed",
        "2026-01-01T00:00:08.000Z",
        "2026-01-01T00:00:01.000Z",
        false,
    );
    let snapshot = read_summaries(&db, &CancellationToken::new()).unwrap();
    let ids: Vec<&str> = snapshot
        .runs
        .iter()
        .map(|run| run.run_id.as_str())
        .collect();
    assert_eq!(ids, vec!["created-old", "created-new"]);
}

#[test]
fn summaries_report_run_fields_and_independent_revision() {
    let db = database();
    db.execute_batch(
        "INSERT INTO workflow_definitions VALUES (1, 'definition', 'Fixture', 1, 't0', NULL);
         INSERT INTO workflow_revisions VALUES ('definition', 1, 'Fixture', 'bundle', 't0', 'actor');",
    )
    .unwrap();
    insert_run(
        &db,
        "published-run",
        "active",
        "2026-01-01T00:00:00.000Z",
        "2026-01-01T00:00:04.000Z",
        false,
    );
    db.execute(
        "UPDATE execution_state SET definition_id = 'definition', revision = 1, journal_version = 7,
             origin_kind = 'schedule', origin_json = ? WHERE id = 'published-run'",
        [r#"{"kind":"schedule","scheduleId":"schedule","slotUtc":"2026-01-01T00:00:00.000Z"}"#],
    )
    .unwrap();
    insert_run(
        &db,
        "unsaved-run",
        "completed",
        "2026-01-01T00:00:00.000Z",
        "2026-01-01T00:00:03.000Z",
        false,
    );
    let snapshot = read_summaries(&db, &CancellationToken::new()).unwrap();
    assert_eq!(snapshot.revision, 38);
    assert_eq!(snapshot.runs.len(), 2);
    let published = &snapshot.runs[0];
    assert_eq!(published.run_id, "published-run");
    assert_eq!(published.name, "Run published-run");
    assert_eq!(published.status, RunStatus::Active);
    assert_eq!(published.definition_id.as_deref(), Some("definition"));
    assert_eq!(published.updated_at, "2026-01-01T00:00:04.000Z");
    assert_eq!(published.journal_version, 7);
    assert_eq!(published.attention, RunAttention::default());
    assert!(!published.has_unresolved_attempts);
    assert!(published.links.is_empty());
    assert!(!published.links_truncated);
    assert!(matches!(
        published.origin,
        WorkflowRunOrigin::Schedule { .. }
    ));
    let unsaved = &snapshot.runs[1];
    assert_eq!(unsaved.definition_id, None);
    assert_eq!(unsaved.origin, WorkflowRunOrigin::Manual);
    assert_eq!(unsaved.journal_version, 0);
}

#[test]
fn attention_counts_statuses_and_pending_decisions() {
    let db = database();
    insert_simple(&db, "run", "active", "2026-01-01T00:00:00.000Z", false);
    insert_operation(&db, "run", "running", 1, "agent", "running");
    insert_operation(&db, "run", "failed", 2, "shell", "failed");
    insert_operation(&db, "run", "unknown", 3, "timer", "unknown");
    insert_operation(&db, "run", "limited", 4, "workspace", "budget-limited");
    insert_operation(&db, "run", "decision-1", 5, "user_decision", "pending");
    insert_operation(&db, "run", "decision-2", 6, "user_decision", "pending");
    insert_operation(&db, "run", "pending-agent", 7, "agent", "pending");
    insert_operation(&db, "run", "completed", 8, "agent", "completed");
    insert_operation(&db, "run", "stopped", 9, "shell", "stopped");
    let attention = attention::run_attention(&db, "run").unwrap();
    assert_eq!(
        attention,
        RunAttention {
            running: 1,
            awaiting_decision: 2,
            failed: 1,
            unknown: 1,
            budget_limited: 1,
        }
    );
}

#[test]
fn attention_counts_many_pending_decisions_beside_running_work() {
    let db = database();
    insert_simple(&db, "run", "active", "2026-01-01T00:00:00.000Z", false);
    insert_operation(&db, "run", "running", 1, "agent", "running");
    for index in 0..300 {
        insert_operation(
            &db,
            "run",
            &format!("decision-{index}"),
            index + 2,
            "user_decision",
            "pending",
        );
    }
    insert_operation(&db, "run", "pending-agent", 400, "agent", "pending");
    let attention = attention::run_attention(&db, "run").unwrap();
    assert_eq!(
        attention,
        RunAttention {
            running: 1,
            awaiting_decision: 300,
            failed: 0,
            unknown: 0,
            budget_limited: 0,
        }
    );
}

#[test]
fn unresolved_attempts_cover_claimed_and_unknown_only() {
    let db = database();
    let cases = [
        ("claimed", true),
        ("claimed-no-executor", true),
        ("unknown", true),
        ("unknown-no-executor", true),
        ("late", false),
        ("settled", false),
        ("failed", false),
    ];
    for (id, _) in cases {
        insert_simple(&db, id, "active", "2026-01-01T00:00:00.000Z", false);
        insert_operation(&db, id, "op", 1, "timer", "unknown");
    }
    insert_attempt(&db, "claimed", "op", 1, "claimed", Some("executor"), None);
    insert_attempt(&db, "claimed-no-executor", "op", 1, "claimed", None, None);
    insert_attempt(&db, "unknown", "op", 1, "unknown", Some("executor"), None);
    insert_attempt(&db, "unknown-no-executor", "op", 1, "unknown", None, None);
    insert_attempt(
        &db,
        "late",
        "op",
        1,
        "unknown",
        Some("executor"),
        Some("{}"),
    );
    insert_attempt(&db, "settled", "op", 1, "succeeded", Some("executor"), None);
    insert_attempt(&db, "failed", "op", 1, "failed", Some("executor"), None);
    let mut runs: Vec<SidebarRun> = cases.iter().map(|(id, _)| sidebar_run(id)).collect();
    populate_attention(&db, &mut runs, &CancellationToken::new()).unwrap();
    let flags: Vec<bool> = runs.iter().map(|run| run.has_unresolved_attempts).collect();
    let expected: Vec<bool> = cases.iter().map(|(_, flag)| *flag).collect();
    assert_eq!(flags, expected);
}

#[test]
fn late_resolution_clears_only_its_own_contribution() {
    let db = database();
    insert_simple(&db, "resolved", "active", "2026-01-01T00:00:00.000Z", false);
    insert_operation(&db, "resolved", "op", 1, "timer", "unknown");
    insert_attempt(&db, "resolved", "op", 1, "unknown", Some("executor"), None);
    insert_simple(&db, "claimed", "active", "2026-01-01T00:00:00.000Z", false);
    insert_operation(&db, "claimed", "op", 1, "timer", "unknown");
    insert_attempt(&db, "claimed", "op", 1, "claimed", Some("executor"), None);
    let mut runs = vec![sidebar_run("resolved"), sidebar_run("claimed")];
    populate_attention(&db, &mut runs, &CancellationToken::new()).unwrap();
    assert!(runs[0].has_unresolved_attempts);
    assert!(runs[1].has_unresolved_attempts);
    db.execute(
        "UPDATE workflow_attempts SET late_outcome_json = '{}' WHERE run_id = 'resolved'",
        [],
    )
    .unwrap();
    populate_attention(&db, &mut runs, &CancellationToken::new()).unwrap();
    assert!(!runs[0].has_unresolved_attempts);
    assert!(runs[1].has_unresolved_attempts);
}

#[test]
fn selected_unknown_is_found_among_archived_attempts() {
    let db = database();
    insert_simple(
        &db,
        "archived",
        "completed",
        "2026-01-01T00:00:00.000Z",
        true,
    );
    insert_operation(&db, "archived", "op", 1, "timer", "unknown");
    for number in 1..=300 {
        insert_attempt(&db, "archived", "op", number, "unknown", None, None);
    }
    insert_simple(&db, "selected", "active", "2026-01-01T00:00:01.000Z", false);
    insert_operation(&db, "selected", "op", 1, "timer", "unknown");
    insert_attempt(&db, "selected", "op", 1, "unknown", None, None);
    let mut runs = vec![sidebar_run("selected"), sidebar_run("untouched")];
    populate_attention(&db, &mut runs, &CancellationToken::new()).unwrap();
    assert!(runs[0].has_unresolved_attempts);
    assert!(!runs[1].has_unresolved_attempts);
}

#[test]
fn archived_unknown_does_not_flag_selected_runs() {
    let db = database();
    insert_simple(
        &db,
        "archived",
        "completed",
        "2026-01-01T00:00:00.000Z",
        true,
    );
    insert_operation(&db, "archived", "op", 1, "timer", "unknown");
    insert_attempt(&db, "archived", "op", 1, "unknown", None, None);
    insert_simple(&db, "selected", "active", "2026-01-01T00:00:01.000Z", false);
    let mut runs = vec![sidebar_run("selected")];
    populate_attention(&db, &mut runs, &CancellationToken::new()).unwrap();
    assert!(!runs[0].has_unresolved_attempts);
}

#[test]
fn cancelled_signal_returns_cancelled_without_a_snapshot() {
    let db = database();
    insert_simple(&db, "run", "active", "2026-01-01T00:00:00.000Z", false);
    let signal = CancellationToken::new();
    signal.cancel();
    let error = read_summaries(&db, &signal).unwrap_err();
    assert!(matches!(
        error,
        Fault::Domain(error) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    let snapshot = read_summaries(&db, &CancellationToken::new()).unwrap();
    assert_eq!(snapshot.runs.len(), 1);
}

#[test]
fn attention_cancellation_is_a_domain_error() {
    let db = database();
    insert_simple(&db, "run", "active", "2026-01-01T00:00:00.000Z", false);
    let signal = CancellationToken::new();
    signal.cancel();
    let mut runs = vec![sidebar_run("run")];
    let error = populate_attention(&db, &mut runs, &signal).unwrap_err();
    assert!(matches!(
        error,
        Fault::Domain(error) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
}

#[test]
fn sidebar_queries_use_the_expected_indexes() {
    let db = database();
    let query = plan(&db, super::SUMMARIES_SQL, []);
    assert!(query.contains("workflow_history"), "{query}");
    assert!(!query.contains("TEMP B-TREE"), "{query}");
    let targeted = plan(&db, super::TARGETED_SUMMARY_SQL, ["run"]);
    assert!(targeted.contains("SEARCH workflow_runs"), "{targeted}");
    assert!(targeted.contains("USING INDEX"), "{targeted}");
    assert!(targeted.contains("id=?"), "{targeted}");
    let status = plan(&db, ATTENTION_STATUS_SQL, ["run"]);
    assert!(
        status.contains("COVERING INDEX workflow_operations_status"),
        "{status}"
    );
    let decision = plan(&db, ATTENTION_DECISION_SQL, ["run"]);
    assert!(
        decision.contains("workflow_operations_status"),
        "{decision}"
    );
    assert!(decision.contains("(run_id=? AND status=?)"), "{decision}");
}

#[test]
fn report_and_launch_queries_use_the_partial_run_indexes() {
    let db = database();
    let reports = plan(&db, super::super::service::PENDING_REPORTS, []);
    assert!(
        reports.contains("workflow_runs_reports") && reports.contains("workflow_runs_live"),
        "{reports}"
    );
    assert!(
        !reports.lines().any(|l| l.ends_with("SCAN workflow_runs")),
        "{reports}"
    );
    let active = plan(&db, super::super::runs::COUNT_ACTIVE, []);
    assert!(active.contains("workflow_runs_live"), "{active}");
}
