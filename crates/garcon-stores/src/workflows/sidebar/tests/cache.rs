use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use rusqlite::{
    Connection, params,
    trace::{TraceEvent, TraceEventCodes},
};
use tokio_util::sync::CancellationToken;

use super::super::super::{
    errors::{Fault, WorkflowStoreErrorKind},
    records::{RunAttention, RunStatus, SidebarRun, SidebarSnapshot},
    store::SidebarChange,
};
use super::super::{SidebarCache, summaries};
use super::{cached_summaries, read_summaries};

impl SidebarCache {
    pub(in crate::workflows) fn cached_run_count(&self, revision: u64) -> usize {
        if self.revision == Some(revision) {
            self.entries
                .values()
                .filter(|entry| !self.dirty.contains(&entry.run.run_id))
                .count()
        } else {
            0
        }
    }
}

struct AttemptSpec<'a> {
    run_id: &'a str,
    operation_id: &'a str,
    number: u32,
    status: &'a str,
    executor_id: Option<&'a str>,
    chat_id: Option<&'a str>,
    chat_confirmed: bool,
    late_outcome_json: Option<&'a str>,
}

fn insert_attempt(db: &Connection, attempt: &AttemptSpec<'_>) {
    let (request_id, turn_id, client_message_id) = match attempt.executor_id {
        Some(_) => (Some("request"), Some("turn"), Some("message")),
        None => (None, None, None),
    };
    let settled_at: Option<&str> = (attempt.status != "claimed").then_some("t1");
    db.execute(
        "INSERT INTO workflow_attempts (run_id, operation_id, number, status, executor_id,
             chat_id, request_id, turn_id, client_message_id, chat_confirmed, claimed_at,
             settled_at, reason, late_outcome_json)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 't0', ?, NULL, ?)",
        params![
            attempt.run_id,
            attempt.operation_id,
            attempt.number,
            attempt.status,
            attempt.executor_id,
            attempt.chat_id,
            request_id,
            turn_id,
            client_message_id,
            attempt.chat_confirmed,
            settled_at,
            attempt.late_outcome_json,
        ],
    )
    .unwrap();
}

fn insert_confirmed_attempt(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    number: u32,
    status: &str,
    chat_id: &str,
) {
    insert_attempt(
        db,
        &AttemptSpec {
            run_id,
            operation_id,
            number,
            status,
            executor_id: Some("executor"),
            chat_id: Some(chat_id),
            chat_confirmed: true,
            late_outcome_json: None,
        },
    );
}

fn insert_unknown_attempt(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    number: u32,
    late_outcome_json: Option<&str>,
) {
    insert_attempt(
        db,
        &AttemptSpec {
            run_id,
            operation_id,
            number,
            status: "unknown",
            executor_id: None,
            chat_id: None,
            chat_confirmed: false,
            late_outcome_json,
        },
    );
}

fn insert_claimed_attempt(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    number: u32,
    chat_id: Option<&str>,
) {
    insert_attempt(
        db,
        &AttemptSpec {
            run_id,
            operation_id,
            number,
            status: "claimed",
            executor_id: Some("executor"),
            chat_id,
            chat_confirmed: false,
            late_outcome_json: None,
        },
    );
}

fn bump_revision(db: &Connection) -> u64 {
    db.execute(
        "UPDATE workflow_meta SET revision = revision + 1 WHERE singleton = 1",
        [],
    )
    .unwrap();
    let revision: i64 = db
        .query_row(
            "SELECT revision FROM workflow_meta WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    revision as u64
}

fn assert_matches_uncached(
    db: &Connection,
    cache: &mut SidebarCache,
    signal: &CancellationToken,
) -> SidebarSnapshot {
    let expected = read_summaries(db, signal).unwrap();
    let actual = cached_summaries(db, signal, cache).unwrap();
    assert_eq!(actual, expected);
    actual
}

fn run_by_id<'a>(snapshot: &'a SidebarSnapshot, run_id: &str) -> &'a SidebarRun {
    snapshot
        .runs
        .iter()
        .find(|run| run.run_id == run_id)
        .unwrap()
}

fn cancel_cached_on_sql_statement(
    db: &mut Connection,
    cache: &mut SidebarCache,
    needle: &'static str,
    signal: &CancellationToken,
) -> (Result<SidebarSnapshot, Fault>, bool) {
    db.flush_prepared_statement_cache();
    let marker = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&marker);
    let token = signal.clone();
    db.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(move |event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(_, sql) = event
                && sql.contains(needle)
            {
                observed.store(true, Ordering::SeqCst);
                token.cancel();
            }
        }),
    )
    .unwrap();
    let result = cached_summaries(db, signal, cache);
    db.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)
        .unwrap();
    (result, marker.load(Ordering::SeqCst))
}

fn seed_mixed_runs(db: &Connection) {
    super::insert_simple(
        db,
        "archived-live",
        "active",
        "2026-01-01T00:00:10.000Z",
        true,
    );
    super::insert_simple(
        db,
        "archived-done",
        "completed",
        "2026-01-01T00:00:11.000Z",
        true,
    );
    super::insert_operation(db, "archived-live", "archived-op", 1, "agent", "completed");
    insert_confirmed_attempt(
        db,
        "archived-live",
        "archived-op",
        1,
        "succeeded",
        "chat-archived",
    );
    super::insert_operation(
        db,
        "archived-done",
        "archived-unknown",
        1,
        "timer",
        "unknown",
    );
    insert_unknown_attempt(db, "archived-done", "archived-unknown", 1, None);
    super::insert_simple(db, "live-a", "active", "2026-01-01T00:00:05.000Z", false);
    super::insert_simple(db, "live-b", "blocked", "2026-01-01T00:00:09.000Z", false);
    super::insert_simple(db, "done-a", "completed", "2026-01-01T00:00:08.000Z", false);
    super::insert_simple(db, "done-b", "failed", "2026-01-01T00:00:05.000Z", false);
    super::insert_simple(
        db,
        "stopped-run",
        "stopped",
        "2026-01-01T00:00:03.000Z",
        false,
    );
    super::insert_simple(
        db,
        "abandoned-run",
        "abandoned",
        "2026-01-01T00:00:02.000Z",
        false,
    );
    super::insert_operation(db, "live-a", "run-op", 1, "agent", "running");
    super::insert_operation(db, "live-a", "fail-op", 2, "shell", "failed");
    super::insert_operation(db, "live-a", "unknown-op", 3, "timer", "unknown");
    super::insert_operation(db, "live-a", "limited-op", 4, "workspace", "budget-limited");
    super::insert_operation(db, "live-a", "decision-1", 5, "user_decision", "pending");
    super::insert_operation(db, "live-a", "decision-2", 6, "user_decision", "pending");
    super::insert_operation(db, "live-a", "pending-agent", 7, "agent", "pending");
    super::insert_operation(db, "live-a", "agent-op", 8, "agent", "completed");
    super::insert_operation(db, "live-a", "start-op", 9, "start-agent", "completed");
    super::insert_operation(db, "live-a", "shell-op", 10, "shell", "failed");
    super::insert_operation(db, "live-a", "workspace-op", 11, "workspace", "completed");
    super::insert_operation(db, "live-a", "timer-op", 12, "timer", "completed");
    insert_claimed_attempt(db, "live-a", "run-op", 1, Some("reserved-chat"));
    insert_unknown_attempt(db, "live-a", "unknown-op", 1, None);
    insert_confirmed_attempt(db, "live-a", "agent-op", 1, "succeeded", "chat-agent");
    insert_confirmed_attempt(db, "live-a", "start-op", 1, "failed", "chat-start");
    insert_confirmed_attempt(db, "live-a", "shell-op", 1, "succeeded", "chat-shell");
    insert_confirmed_attempt(
        db,
        "live-a",
        "workspace-op",
        1,
        "succeeded",
        "chat-workspace",
    );
    insert_confirmed_attempt(db, "live-a", "timer-op", 1, "succeeded", "chat-timer");
    insert_confirmed_attempt(db, "live-a", "decision-1", 1, "succeeded", "chat-decision");
    insert_confirmed_attempt(db, "live-a", "agent-op", 2, "failed", "chat-agent");
    super::insert_operation(db, "live-b", "claimed-op", 1, "timer", "completed");
    insert_claimed_attempt(db, "live-b", "claimed-op", 1, None);
    super::insert_operation(db, "done-a", "unknown-late", 1, "agent", "unknown");
    super::insert_operation(db, "done-a", "unknown-open", 2, "timer", "unknown");
    insert_attempt(
        db,
        &AttemptSpec {
            run_id: "done-a",
            operation_id: "unknown-late",
            number: 1,
            status: "unknown",
            executor_id: Some("executor"),
            chat_id: Some("chat-late"),
            chat_confirmed: true,
            late_outcome_json: Some("{}"),
        },
    );
    insert_unknown_attempt(db, "done-a", "unknown-open", 1, None);
    super::insert_operation(db, "done-b", "retry-op", 1, "agent", "completed");
    for number in 1..=35u32 {
        let chat = format!("chat-{:02}", number - 1);
        insert_confirmed_attempt(db, "done-b", "retry-op", number, "succeeded", &chat);
    }
}

#[test]
fn warm_reads_match_uncached_across_dirty_mixed_runs() {
    let db = super::database();
    seed_mixed_runs(&db);
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(snapshot.revision, 38);
    let ids: Vec<&str> = snapshot
        .runs
        .iter()
        .map(|run| run.run_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "archived-done",
            "archived-live",
            "live-b",
            "done-a",
            "done-b",
            "live-a",
            "stopped-run",
            "abandoned-run",
        ]
    );
    let live_a = run_by_id(&snapshot, "live-a");
    assert_eq!(
        live_a.attention,
        RunAttention {
            running: 1,
            awaiting_decision: 2,
            failed: 2,
            unknown: 1,
            budget_limited: 1,
        }
    );
    assert!(live_a.has_unresolved_attempts);
    assert_eq!(live_a.links.len(), 3);
    assert_eq!(live_a.links[0].chat_id, "chat-agent");
    assert_eq!(live_a.links[0].attempt, 2);
    assert_eq!(live_a.links[0].attempt_count, 2);
    assert_eq!(live_a.links[1].chat_id, "chat-shell");
    assert_eq!(live_a.links[2].chat_id, "chat-start");
    assert!(!live_a.links_truncated);
    let live_b = run_by_id(&snapshot, "live-b");
    assert_eq!(live_b.attention, RunAttention::default());
    assert!(live_b.has_unresolved_attempts);
    assert!(live_b.links.is_empty());
    let done_a = run_by_id(&snapshot, "done-a");
    assert_eq!(done_a.attention.unknown, 2);
    assert!(done_a.has_unresolved_attempts);
    assert_eq!(done_a.links.len(), 1);
    assert_eq!(done_a.links[0].chat_id, "chat-late");
    let done_b = run_by_id(&snapshot, "done-b");
    assert_eq!(done_b.attention, RunAttention::default());
    assert!(!done_b.has_unresolved_attempts);
    assert_eq!(done_b.links.len(), 32);
    assert!(done_b.links_truncated);
    assert_eq!(done_b.links[0].chat_id, "chat-34");
    assert_eq!(done_b.links[0].attempt, 35);
    assert_eq!(done_b.links[31].chat_id, "chat-03");
    assert_eq!(cache.revision, Some(38));
    assert_eq!(cache.entries.len(), 8);
    assert_matches_uncached(&db, &mut cache, &signal);

    super::insert_operation(&db, "live-a", "new-op", 100, "agent", "running");
    insert_confirmed_attempt(&db, "live-a", "new-op", 1, "succeeded", "chat-new");
    let revision = bump_revision(&db);
    assert_eq!(revision, 39);
    cache.commit(revision, SidebarChange::Run("live-a".into()));
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    let live_a = run_by_id(&snapshot, "live-a");
    assert_eq!(live_a.attention.running, 2);
    assert_eq!(live_a.journal_version, 0);
    assert!(live_a.links.iter().any(|link| link.chat_id == "chat-new"));
    assert_eq!(cache.entries.len(), 8);

    db.execute(
        "UPDATE workflow_operations SET status = 'completed'
         WHERE run_id = 'done-a' AND id = 'unknown-open'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE workflow_attempts SET late_outcome_json = '{}'
         WHERE run_id = 'done-a' AND operation_id = 'unknown-open'",
        [],
    )
    .unwrap();
    let revision = bump_revision(&db);
    assert_eq!(revision, 40);
    cache.commit(revision, SidebarChange::Run("done-a".into()));
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    let done_a = run_by_id(&snapshot, "done-a");
    assert_eq!(done_a.attention.unknown, 1);
    assert!(!done_a.has_unresolved_attempts);

    db.execute(
        "UPDATE workflow_attempts SET status = 'succeeded', settled_at = 't1'
         WHERE run_id = 'live-b' AND operation_id = 'claimed-op'",
        [],
    )
    .unwrap();
    let revision = bump_revision(&db);
    assert_eq!(revision, 41);
    cache.commit(revision, SidebarChange::Run("live-b".into()));
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert!(!run_by_id(&snapshot, "live-b").has_unresolved_attempts);

    db.execute(
        "UPDATE workflow_operations SET status = 'failed'
         WHERE run_id = 'live-a' AND id = 'new-op'",
        [],
    )
    .unwrap();
    super::insert_operation(&db, "live-b", "blocked-op", 100, "agent", "running");
    let revision = bump_revision(&db);
    assert_eq!(revision, 42);
    cache.commit(revision, SidebarChange::Unclassified);
    assert!(cache.entries.is_empty());
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    let live_a = run_by_id(&snapshot, "live-a");
    assert_eq!(live_a.attention.running, 1);
    assert_eq!(live_a.attention.failed, 3);
    assert_eq!(run_by_id(&snapshot, "live-b").attention.running, 1);
    assert_eq!(cache.entries.len(), 8);

    db.execute(
        "UPDATE execution_state SET updated_at = '2026-01-01T00:00:20.000Z', name = 'Renamed live-b'
         WHERE id = 'live-b'",
        [],
    )
    .unwrap();
    let revision = bump_revision(&db);
    assert_eq!(revision, 43);
    cache.commit(revision, SidebarChange::Run("live-b".into()));
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(snapshot.runs[0].run_id, "live-b");
    assert_eq!(snapshot.runs[0].name, "Renamed live-b");
    assert_eq!(snapshot.runs[0].journal_version, 0);
}

#[test]
fn revision_gap_and_unreported_changes_recompute() {
    let db = super::database();
    super::insert_simple(&db, "run-a", "active", "2026-01-01T00:00:02.000Z", false);
    super::insert_simple(&db, "run-b", "active", "2026-01-01T00:00:01.000Z", false);
    super::insert_operation(&db, "run-a", "op-a", 1, "agent", "completed");
    super::insert_operation(&db, "run-b", "op-b", 1, "agent", "completed");
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let first = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(first.revision, 38);
    assert_eq!(cache.revision, Some(38));
    assert_eq!(cache.entries.len(), 2);

    super::insert_operation(&db, "run-a", "op-a2", 2, "agent", "running");
    super::insert_operation(&db, "run-b", "op-b2", 2, "agent", "failed");
    let revision = bump_revision(&db);
    assert_eq!(revision, 39);
    let revision = bump_revision(&db);
    assert_eq!(revision, 40);
    cache.commit(revision, SidebarChange::Run("run-a".into()));
    assert!(cache.entries.is_empty());
    assert_eq!(cache.revision, Some(40));
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(run_by_id(&snapshot, "run-a").attention.running, 1);
    assert_eq!(run_by_id(&snapshot, "run-b").attention.failed, 1);
    assert_eq!(cache.entries.len(), 2);

    super::insert_operation(&db, "run-b", "op-b3", 3, "agent", "running");
    let revision = bump_revision(&db);
    assert_eq!(revision, 41);
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(run_by_id(&snapshot, "run-b").attention.running, 1);
    assert_eq!(cache.revision, Some(41));

    super::insert_operation(&db, "run-a", "op-a3", 3, "agent", "failed");
    let revision = bump_revision(&db);
    assert_eq!(revision, 42);
    cache.commit(revision, SidebarChange::Run("run-a".into()));
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(run_by_id(&snapshot, "run-a").attention.failed, 1);
    assert_eq!(cache.entries.len(), 2);

    let mut early = SidebarCache::default();
    let revision = bump_revision(&db);
    assert_eq!(revision, 43);
    early.commit(revision, SidebarChange::Run("run-a".into()));
    assert_eq!(early.revision, Some(43));
    assert!(early.entries.is_empty());
    let snapshot = assert_matches_uncached(&db, &mut early, &signal);
    assert_eq!(snapshot.revision, 43);
    assert_eq!(early.entries.len(), 2);

    let empty = super::database();
    let mut empty_cache = SidebarCache::default();
    let snapshot = assert_matches_uncached(&empty, &mut empty_cache, &signal);
    assert_eq!(snapshot.revision, 38);
    assert!(snapshot.runs.is_empty());
    assert!(empty_cache.entries.is_empty());
    assert_eq!(empty_cache.revision, Some(38));
}

#[test]
fn committed_summary_refreshes_same_timestamp_metadata() {
    let db = super::database();
    super::insert_simple(&db, "run-a", "active", "2026-01-01T00:00:02.000Z", false);
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(snapshot.runs[0].journal_version, 0);
    assert!(cache.projected);

    db.execute(
        "UPDATE execution_state SET name='Renamed',journal_version=9 WHERE id='run-a'",
        [],
    )
    .unwrap();
    let summary = crate::workflows::store::files::project(&db, "run-a", None).unwrap();
    cache.update_summary(&summary);
    assert!(!cache.projected);
    cache.commit(bump_revision(&db), SidebarChange::Unchanged);
    assert!(cache.complete);
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert!(cache.projected);
    assert_eq!(snapshot.revision, 39);
    assert_eq!(snapshot.runs[0].name, "Renamed");
    assert_eq!(snapshot.runs[0].journal_version, 9);
    assert_eq!(snapshot.runs[0].updated_at, summary.updated_at);
}

#[test]
fn cache_tracks_new_and_archived_runs() {
    let db = super::database();
    super::insert_simple(&db, "live", "active", "2026-01-01T00:00:00.000Z", false);
    for index in 0..50u32 {
        super::insert_simple(
            &db,
            &format!("term-{index:02}"),
            "completed",
            &format!("2026-01-01T00:00:{index:02}.000Z"),
            false,
        );
    }
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(snapshot.runs.len(), 51);
    assert!(!snapshot.has_more_terminal);
    assert_eq!(cache.entries.len(), 51);
    assert!(cache.contains_run("term-00"));

    super::insert_simple(
        &db,
        "term-new",
        "completed",
        "2026-01-01T00:00:59.000Z",
        false,
    );
    let revision = bump_revision(&db);
    assert_eq!(revision, 39);
    cache.commit(revision, SidebarChange::Run("term-new".into()));
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(snapshot.runs.len(), 52);
    assert!(!snapshot.has_more_terminal);
    assert!(snapshot.runs.iter().any(|run| run.run_id == "term-00"));
    assert_eq!(cache.entries.len(), 52);
    assert!(cache.contains_run("term-00"));
    assert!(cache.contains_run("term-new"));

    db.execute(
        "UPDATE execution_state SET archived = 1, archived_json = ? WHERE id = 'term-49'",
        [r#"{"actor":"actor","at":"t0"}"#],
    )
    .unwrap();
    let revision = bump_revision(&db);
    assert_eq!(revision, 40);
    cache.commit(revision, SidebarChange::Run("term-49".into()));
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(snapshot.runs.len(), 52);
    assert!(!snapshot.has_more_terminal);
    assert!(run_by_id(&snapshot, "term-49").is_archived);
    assert_eq!(cache.entries.len(), 52);
    assert!(cache.contains_run("term-49"));
    assert!(cache.contains_run("term-00"));
}

#[test]
fn summaries_reuse_unchanged_rows_and_refresh_only_the_changed_run() {
    let mut db = super::database();
    for index in 0..300 {
        super::insert_simple(&db, &format!("run-{index:03}"), "completed", "t0", false);
    }
    super::project_runs(&db).unwrap();
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let first = summaries(&db, &signal, &mut cache).unwrap();
    assert_eq!(first.runs.len(), 300);
    assert!(!first.has_more_terminal);
    db.execute(
        "UPDATE workflow_runs SET summary_json='invalid',links_json='invalid'
         WHERE id IN ('run-001','run-299')",
        [],
    )
    .unwrap();
    assert_eq!(summaries(&db, &signal, &mut cache).unwrap(), first);

    super::insert_operation(&db, "run-000", "op", 1, "agent", "completed");
    insert_confirmed_attempt(&db, "run-000", "op", 1, "succeeded", "chat");
    crate::workflows::store::files::project(&db, "run-000", None).unwrap();
    cache.commit(bump_revision(&db), SidebarChange::Run("run-000".into()));
    assert!(!cache.projected);
    let rows_read = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&rows_read);
    db.trace_v2(
        TraceEventCodes::SQLITE_TRACE_ROW,
        Some(move |event: TraceEvent<'_>| {
            if let TraceEvent::Row(statement) = event
                && statement.sql().contains("WHERE id=?")
            {
                observed.fetch_add(1, Ordering::Relaxed);
            }
        }),
    )
    .unwrap();
    let refreshed = summaries(&db, &signal, &mut cache).unwrap();
    assert!(cache.projected);
    assert_eq!(rows_read.load(Ordering::Relaxed), 1);
    db.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)
        .unwrap();
    assert_eq!(refreshed.runs.len(), 300);
    assert_eq!(refreshed.runs[0].links[0].chat_id, "chat");
    assert_eq!(refreshed.runs[1..], first.runs[1..]);
}

#[test]
fn warm_summaries_read_only_the_revision() {
    let mut db = super::database();
    for index in 0..600 {
        super::insert_simple(&db, &format!("run-{index:03}"), "completed", "t0", false);
    }
    super::project_runs(&db).unwrap();
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let first = summaries(&db, &signal, &mut cache).unwrap();
    assert_eq!(first.runs.len(), 600);
    assert_eq!(first.runs[0].run_id, "run-000");
    assert_eq!(first.runs[599].run_id, "run-599");
    assert!(!first.has_more_terminal);
    db.execute(
        "UPDATE workflow_runs SET summary_json='invalid',links_json='invalid' WHERE id='run-599'",
        [],
    )
    .unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&reads);
    db.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(move |event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(_, _) = event {
                observed.fetch_add(1, Ordering::Relaxed);
            }
        }),
    )
    .unwrap();
    assert_eq!(summaries(&db, &signal, &mut cache).unwrap(), first);
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    db.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)
        .unwrap();
}

#[test]
fn warm_hits_reuse_admitted_links_until_mutation() {
    let db = super::database();
    super::insert_simple(&db, "run", "active", "t0", false);
    super::insert_operation(&db, "run", "op", 1, "agent", "completed");
    insert_confirmed_attempt(&db, "run", "op", 1, "succeeded", "chat");
    super::project_runs(&db).unwrap();
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let first = summaries(&db, &signal, &mut cache).unwrap();
    assert!(cache.projected);
    assert_eq!(first.runs[0].links.len(), 1);

    for entry in cache.entries.values_mut() {
        entry.links.links.clear();
        entry.links.has_more = false;
    }
    let warm = summaries(&db, &signal, &mut cache).unwrap();
    assert_eq!(warm, first);
    assert!(cache.projected);
    assert_ne!(warm.runs[0].links.as_ptr(), first.runs[0].links.as_ptr());

    cache.commit(bump_revision(&db), SidebarChange::Unchanged);
    assert!(!cache.projected);
    let refreshed = summaries(&db, &signal, &mut cache).unwrap();
    assert!(cache.projected);
    assert!(refreshed.runs[0].links.is_empty());
    assert!(!refreshed.runs[0].links_truncated);
}

#[test]
fn summary_cache_tracks_registered_membership_beyond_the_old_page_size() {
    let db = super::database();
    for index in 0..600 {
        super::insert_simple(&db, &format!("run-{index:03}"), "completed", "t0", false);
    }
    super::project_runs(&db).unwrap();
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let first = summaries(&db, &signal, &mut cache).unwrap();
    assert_eq!(first.runs.len(), 600);
    assert_eq!(cache.entries.len(), 600);

    db.execute("DELETE FROM workflow_runs WHERE id='run-599'", [])
        .unwrap();
    cache.commit(bump_revision(&db), SidebarChange::Run("run-599".into()));
    let deleted = summaries(&db, &signal, &mut cache).unwrap();
    assert_eq!(deleted.runs.len(), 599);
    assert!(!deleted.has_more_terminal);
    assert_eq!(cache.entries.len(), 599);
    assert!(!cache.contains_run("run-599"));

    super::insert_simple(&db, "new", "active", "t1", false);
    crate::workflows::store::files::project(&db, "new", None).unwrap();
    cache.commit(bump_revision(&db), SidebarChange::Run("new".into()));
    let inserted = summaries(&db, &signal, &mut cache).unwrap();
    assert_eq!(inserted.runs.len(), 600);
    assert_eq!(inserted.runs[0].run_id, "new");
    assert_eq!(cache.entries.len(), 600);
    assert!(!cache.contains_run("run-599"));
    for _ in 0..2 {
        assert_eq!(summaries(&db, &signal, &mut cache).unwrap(), inserted);
        assert_eq!(cache.entries.len(), 600);
    }
}

#[test]
fn fair_link_allocation_is_recomputed_from_cached_candidates() {
    let db = super::database();
    for index in 0..36u32 {
        let run_id = format!("run-{index:02}");
        let status = if index < 6 { "active" } else { "completed" };
        let updated_at = format!("2026-01-01T00:00:{index:02}.000Z");
        super::insert_simple(&db, &run_id, status, &updated_at, false);
        super::insert_operation(&db, &run_id, "op", 1, "agent", "completed");
        for slot in 1..=32u32 {
            let chat = format!("{run_id}-chat-{slot:02}");
            insert_confirmed_attempt(&db, &run_id, "op", slot, "succeeded", &chat);
        }
    }
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(snapshot.runs.len(), 36);
    let total: usize = snapshot.runs.iter().map(|run| run.links.len()).sum();
    assert_eq!(total, 1024);
    assert!(
        snapshot
            .runs
            .iter()
            .filter(|run| run.status == RunStatus::Active)
            .all(|run| run.links.len() == 29)
    );
    assert_eq!(run_by_id(&snapshot, "run-10").links.len(), 28);
    assert_eq!(cache.entries.len(), 36);

    db.execute(
        "UPDATE execution_state SET status = 'active' WHERE id = 'run-10'",
        [],
    )
    .unwrap();
    let revision = bump_revision(&db);
    assert_eq!(revision, 39);
    cache.commit(revision, SidebarChange::Run("run-10".into()));
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    let changed = run_by_id(&snapshot, "run-10");
    assert_eq!(changed.status, RunStatus::Active);
    assert_eq!(changed.links.len(), 29);
    let total: usize = snapshot.runs.iter().map(|run| run.links.len()).sum();
    assert_eq!(total, 1024);
    assert_eq!(cache.entries.len(), 36);
}

#[test]
fn cancellation_leaves_cache_unchanged() {
    let mut db = super::database();
    super::insert_simple(
        &db,
        "cancel-run",
        "active",
        "2026-01-01T00:00:02.000Z",
        false,
    );
    super::insert_simple(
        &db,
        "steady-run",
        "active",
        "2026-01-01T00:00:01.000Z",
        false,
    );
    super::insert_operation(&db, "cancel-run", "link-op", 1, "agent", "completed");
    super::insert_operation(&db, "cancel-run", "unknown-op", 2, "timer", "unknown");
    insert_unknown_attempt(&db, "cancel-run", "unknown-op", 1, None);
    for number in 1..=260u32 {
        insert_confirmed_attempt(&db, "cancel-run", "link-op", number, "succeeded", "chat");
    }
    let mut cache = SidebarCache::default();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let error = cached_summaries(&db, &cancelled, &mut cache).unwrap_err();
    assert!(matches!(
        error,
        Fault::Domain(error) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    assert_eq!(cache.revision, None);
    assert!(cache.entries.is_empty());

    let attempt_signal = CancellationToken::new();
    let (result, matched) = cancel_cached_on_sql_statement(
        &mut db,
        &mut cache,
        "SELECT revision FROM workflow_meta",
        &attempt_signal,
    );
    assert!(matched);
    assert!(matches!(
        result,
        Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    assert_eq!(cache.revision, None);
    assert!(cache.entries.is_empty());

    let fresh = CancellationToken::new();
    let snapshot = assert_matches_uncached(&db, &mut cache, &fresh);
    assert_eq!(snapshot.revision, 38);
    assert_eq!(cache.revision, Some(38));
    assert_eq!(cache.entries.len(), 2);
    let cancel_run = run_by_id(&snapshot, "cancel-run");
    assert!(cancel_run.has_unresolved_attempts);
    assert_eq!(cancel_run.links.len(), 1);
    assert_eq!(cancel_run.links[0].attempt_count, 260);

    super::insert_operation(&db, "cancel-run", "extra-op", 3, "agent", "completed");
    insert_confirmed_attempt(&db, "cancel-run", "extra-op", 1, "succeeded", "chat-extra");
    let revision = bump_revision(&db);
    assert_eq!(revision, 39);
    cache.commit(revision, SidebarChange::Run("cancel-run".into()));
    assert_eq!(cache.revision, Some(39));
    assert!(cache.contains_run("cancel-run"));
    assert!(cache.contains_run("steady-run"));
    assert_eq!(cache.entries.len(), 2);
    assert!(cache.dirty.contains("cancel-run"));

    let link_signal = CancellationToken::new();
    let (result, matched) = cancel_cached_on_sql_statement(
        &mut db,
        &mut cache,
        "SELECT summary_json,links_json,unresolved,id,updated_at FROM workflow_runs",
        &link_signal,
    );
    assert!(matched);
    assert!(matches!(
        result,
        Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    assert_eq!(cache.revision, Some(39));
    assert!(cache.contains_run("cancel-run"));
    assert!(cache.contains_run("steady-run"));
    assert_eq!(cache.entries.len(), 2);
    assert!(cache.dirty.contains("cancel-run"));

    let snapshot = assert_matches_uncached(&db, &mut cache, &fresh);
    assert_eq!(snapshot.revision, 39);
    assert_eq!(cache.revision, Some(39));
    assert_eq!(cache.entries.len(), 2);
    let cancel_run = run_by_id(&snapshot, "cancel-run");
    assert!(cancel_run.has_unresolved_attempts);
    assert_eq!(cancel_run.links.len(), 2);
    assert_eq!(cancel_run.links[0].chat_id, "chat-extra");
    assert_eq!(cancel_run.links[1].chat_id, "chat");
    assert_eq!(cancel_run.links[1].attempt_count, 260);
    assert!(cache.projected);

    let error = cached_summaries(&db, &cancelled, &mut cache).unwrap_err();
    assert!(matches!(
        error,
        Fault::Domain(error) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    assert_eq!(cache.revision, Some(39));
    assert_eq!(cache.entries.len(), 2);
    assert!(!cache.projected);
    let recovered = cached_summaries(&db, &fresh, &mut cache).unwrap();
    assert_eq!(recovered, snapshot);
    assert!(cache.projected);
}

#[test]
fn failed_reads_leave_cache_unchanged() {
    let db = super::database();
    super::insert_simple(&db, "run-a", "active", "2026-01-01T00:00:02.000Z", false);
    super::insert_simple(&db, "run-b", "active", "2026-01-01T00:00:01.000Z", false);
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(snapshot.revision, 38);
    assert_eq!(cache.entries.len(), 2);

    db.execute(
        "UPDATE workflow_runs SET summary_json='invalid' WHERE id='run-a'",
        [],
    )
    .unwrap();
    let revision = bump_revision(&db);
    assert_eq!(revision, 39);
    cache.commit(revision, SidebarChange::Run("run-a".into()));
    let error = summaries(&db, &signal, &mut cache).unwrap_err();
    assert!(matches!(error, Fault::Storage(_)));
    assert_eq!(cache.revision, Some(39));
    assert!(cache.complete);
    assert!(cache.contains_run("run-a"));
    assert!(cache.contains_run("run-b"));
    assert_eq!(cache.entries.len(), 2);
    assert!(cache.dirty.contains("run-a"));
    assert!(!cache.projected);

    super::project_runs(&db).unwrap();
    let revision = bump_revision(&db);
    assert_eq!(revision, 40);
    cache.commit(revision, SidebarChange::Run("run-a".into()));
    let recovered = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(recovered.revision, 40);
    assert_eq!(cache.entries.len(), 2);
    assert!(cache.projected);
}

#[test]
fn summaries_larger_than_two_mib_are_returned_in_full() {
    let db = super::database();
    super::insert_simple(&db, "run-a", "active", "2026-01-01T00:00:02.000Z", false);
    super::insert_simple(&db, "run-b", "completed", "2026-01-01T00:00:01.000Z", false);
    let name = "x".repeat(2 * 1024 * 1024 + 1);
    db.execute(
        "UPDATE execution_state SET name = ? WHERE id = 'run-a'",
        [&name],
    )
    .unwrap();
    let signal = CancellationToken::new();
    let mut cache = SidebarCache::default();
    let snapshot = assert_matches_uncached(&db, &mut cache, &signal);
    assert_eq!(snapshot.runs.len(), 2);
    assert!(!snapshot.has_more_terminal);
    assert_eq!(run_by_id(&snapshot, "run-a").name, name);
    assert!(serde_json::to_vec(&snapshot).unwrap().len() > 2 * 1024 * 1024);
}
