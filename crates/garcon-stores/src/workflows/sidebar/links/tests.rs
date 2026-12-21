use garcon_contract::workflows::WorkflowRunOrigin;
use rusqlite::{Connection, params};
use tokio_util::sync::CancellationToken;

use super::super::super::{
    errors::{Fault, FaultResult, WorkflowStoreErrorKind},
    records::{RunAttention, RunStatus, SidebarRun, SidebarSnapshot},
    schema::JOURNAL_SCHEMA,
};
use super::super::check_cancelled;
use super::{
    MAX_LINKS_PER_RUN, MAX_SIDEBAR_BYTES, RUN_LINKS_SQL, RunLinkCandidates,
    SNAPSHOT_ENVELOPE_BYTES, admit_links, apply_admitted, collect_run_links, reserve_link_bytes,
    summary_bound,
};

fn database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    db.execute_batch(&JOURNAL_SCHEMA.join(";\n")).unwrap();
    db.execute("INSERT INTO frozen_source VALUES ('bundle', '{}')", [])
        .unwrap();
    db
}

fn ensure_run(db: &Connection, run_id: &str) {
    db.execute(
        "INSERT INTO execution_state (id, name, status, definition_id, revision, bundle_digest,
             snapshot_version, evaluator_version, snapshot_json, journal_version, journal_bytes,
             last_event, archived, created_at, updated_at, origin_kind, origin_json)
         VALUES (?, ?, 'active', NULL, NULL, 'bundle', 1, 'garcon-workflows/4 monty-1.7.0', '{}',
             0, 0, 0, 0, 't0', 't0', 'manual', NULL)
         ON CONFLICT(id) DO NOTHING",
        params![run_id, format!("Run {run_id}")],
    )
    .unwrap();
}

fn insert_checkpoint_source(
    db: &Connection,
    run_id: &str,
    source_id: &str,
    checkpoint_id: &str,
    ordinal: u32,
) {
    let source_ordinal = ordinal.saturating_add(1_000_000);
    db.execute(
        "INSERT INTO workflow_operations (run_id, id, ordinal, branch_key, sequence, action_id,
             occurrence, kind, origin, status, intent_digest, data_json, fork_source, causes_json,
             source_json, attempts, result_sequence, created_version)
         VALUES (?, ?, ?, ?, ?, 'action', 0, 'workspace', 'program', 'completed', 'intent', '{}',
             NULL, '[]', NULL, 0, NULL, 0)",
        params![
            run_id,
            source_id,
            source_ordinal,
            format!("checkpoint-source-{source_ordinal}"),
            source_ordinal
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO workflow_attempts (run_id, operation_id, number, status, executor_id,
             chat_id, request_id, turn_id, client_message_id, chat_confirmed, claimed_at,
             settled_at, reason, late_outcome_json)
         VALUES (?, ?, 1, 'succeeded', NULL, NULL, NULL, NULL, NULL, 0, 't0', 't1', NULL, NULL)",
        params![run_id, source_id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO workflow_checkpoints (run_id, id, operation_id, attempt, executor_id,
             chat_id, view_id, ordinal, source_turn_id, anchor_ordinal, agent_ownership_epoch, route)
         VALUES (?, ?, ?, 1, 'executor', 'checkpoint-chat', 'view', 0, 'turn', 0, 'epoch', '{\"agentId\":\"test\",\"selection\":{\"model\":\"model\"}}')",
        params![run_id, checkpoint_id, source_id],
    )
    .unwrap();
}

fn insert_operation(db: &Connection, run_id: &str, id: &str, ordinal: u32, kind: &str) {
    ensure_run(db, run_id);
    let fork_source = if kind == "fork" {
        let source_id = format!("{id}/source");
        let checkpoint_id = format!("{id}/checkpoint");
        insert_checkpoint_source(db, run_id, &source_id, &checkpoint_id, ordinal);
        Some(checkpoint_id)
    } else {
        None
    };
    db.execute(
        "INSERT INTO workflow_operations (run_id, id, ordinal, branch_key, sequence, action_id,
             occurrence, kind, origin, status, intent_digest, data_json, fork_source, causes_json,
             source_json, attempts, result_sequence, created_version)
         VALUES (?, ?, ?, ?, ?, 'action', 0, ?, 'program', 'completed', 'intent', '{}', ?, '[]',
             NULL, 0, NULL, 0)",
        params![
            run_id,
            id,
            ordinal,
            format!("branch-{ordinal}"),
            ordinal,
            kind,
            fork_source.as_deref()
        ],
    )
    .unwrap();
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
            attempt.late_outcome_json
        ],
    )
    .unwrap();
}

fn sidebar_run(run_id: &str, status: RunStatus) -> SidebarRun {
    SidebarRun {
        is_archived: false,
        run_id: run_id.to_owned(),
        name: "Run".to_owned(),
        status,
        origin: WorkflowRunOrigin::Manual,
        definition_id: None,
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
        journal_version: 0,
        attention: RunAttention::default(),
        has_unresolved_attempts: false,
        links: Vec::new(),
        links_truncated: false,
    }
}

fn plan(db: &Connection, sql: &str, parameters: impl rusqlite::Params) -> String {
    let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let details = statement
        .query_map(parameters, |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    details.join("\n")
}

fn live(status: RunStatus) -> bool {
    matches!(status, RunStatus::Active | RunStatus::Blocked)
}

fn populate(
    db: &Connection,
    signal: &CancellationToken,
    runs: &mut [SidebarRun],
) -> FaultResult<()> {
    check_cancelled(signal)?;
    let mut remaining_bytes = reserve_link_bytes(runs)?;
    let mut candidates: Vec<RunLinkCandidates> = Vec::with_capacity(runs.len());
    for run in runs.iter() {
        check_cancelled(signal)?;
        candidates.push(collect_run_links(db, signal, &run.run_id)?);
    }
    check_cancelled(signal)?;
    let refs: Vec<&RunLinkCandidates> = candidates.iter().collect();
    let admitted = admit_links(runs, &refs, &mut remaining_bytes);
    check_cancelled(signal)?;
    for (run, (candidate, admitted)) in runs.iter_mut().zip(candidates.iter().zip(admitted)) {
        apply_admitted(run, candidate, admitted);
    }
    Ok(())
}

#[test]
fn confirmed_launch_links_exclude_other_operations_and_unconfirmed_attempts() {
    let db = database();
    insert_operation(&db, "run", "op-agent", 1, "agent");
    insert_operation(&db, "run", "op-start", 2, "start-agent");
    insert_operation(&db, "run", "op-shell", 3, "shell");
    insert_operation(&db, "run", "op-fork", 4, "fork");
    insert_operation(&db, "run", "op-workspace", 5, "workspace");
    insert_operation(&db, "run", "op-decision", 6, "user_decision");
    insert_operation(&db, "run", "op-timer", 7, "timer");
    insert_operation(&db, "run", "op-reserved", 8, "agent");
    insert_operation(&db, "run", "op-no-chat", 9, "agent");
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "op-agent",
            number: 1,
            status: "succeeded",
            executor_id: Some("executor"),
            chat_id: Some("chat-agent"),
            chat_confirmed: true,
            late_outcome_json: None,
        },
    );
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "op-start",
            number: 1,
            status: "failed",
            executor_id: Some("executor"),
            chat_id: Some("chat-start"),
            chat_confirmed: true,
            late_outcome_json: None,
        },
    );
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "op-shell",
            number: 1,
            status: "succeeded",
            executor_id: Some("executor"),
            chat_id: Some("chat-shell"),
            chat_confirmed: true,
            late_outcome_json: None,
        },
    );
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "op-fork",
            number: 1,
            status: "succeeded",
            executor_id: Some("executor"),
            chat_id: Some("chat-fork"),
            chat_confirmed: true,
            late_outcome_json: None,
        },
    );
    for (operation, chat) in [
        ("op-workspace", "chat-workspace"),
        ("op-decision", "chat-decision"),
        ("op-timer", "chat-timer"),
    ] {
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: operation,
                number: 1,
                status: "succeeded",
                executor_id: Some("executor"),
                chat_id: Some(chat),
                chat_confirmed: true,
                late_outcome_json: None,
            },
        );
    }
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "op-reserved",
            number: 1,
            status: "claimed",
            executor_id: Some("executor"),
            chat_id: Some("chat-reserved"),
            chat_confirmed: false,
            late_outcome_json: None,
        },
    );
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "op-no-chat",
            number: 1,
            status: "succeeded",
            executor_id: Some("executor"),
            chat_id: None,
            chat_confirmed: true,
            late_outcome_json: None,
        },
    );
    let mut runs = vec![sidebar_run("run", RunStatus::Active)];
    populate(&db, &CancellationToken::new(), &mut runs).unwrap();
    let links = &runs[0].links;
    assert_eq!(links.len(), 4);
    assert_eq!(
        links
            .iter()
            .map(|link| (link.operation_id.as_str(), link.chat_id.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("op-fork", "chat-fork"),
            ("op-shell", "chat-shell"),
            ("op-start", "chat-start"),
            ("op-agent", "chat-agent"),
        ]
    );
    assert!(
        links
            .iter()
            .all(|link| link.attempt == 1 && link.attempt_count == 1)
    );
    assert!(!runs[0].links_truncated);
}

#[test]
fn counts_all_retries_for_a_retained_chat() {
    let db = database();
    insert_operation(&db, "run", "op", 1, "agent");
    for number in 1..=300u32 {
        let status = if number.is_multiple_of(2) {
            "succeeded"
        } else {
            "failed"
        };
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: "op",
                number,
                status,
                executor_id: Some("executor"),
                chat_id: Some("chat"),
                chat_confirmed: true,
                late_outcome_json: None,
            },
        );
    }
    let mut runs = vec![sidebar_run("run", RunStatus::Active)];
    populate(&db, &CancellationToken::new(), &mut runs).unwrap();
    let links = &runs[0].links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].operation_id, "op");
    assert_eq!(links[0].attempt, 300);
    assert_eq!(links[0].chat_id, "chat");
    assert_eq!(links[0].attempt_count, 300);
    assert!(!runs[0].links_truncated);
}

#[test]
fn deduplicates_before_caps_and_counts_all_retained_attempts() {
    let db = database();
    insert_operation(&db, "run", "op", 1, "agent");
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "op",
            number: 33,
            status: "unknown",
            executor_id: None,
            chat_id: None,
            chat_confirmed: false,
            late_outcome_json: None,
        },
    );
    for number in 1..=16u32 {
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: "op",
                number,
                status: "succeeded",
                executor_id: Some("executor"),
                chat_id: Some("chat-a"),
                chat_confirmed: true,
                late_outcome_json: None,
            },
        );
    }
    for index in 1..=32u32 {
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: "op",
                number: 100 + index,
                status: "succeeded",
                executor_id: Some("executor"),
                chat_id: Some(&format!("chat-b-{index}")),
                chat_confirmed: true,
                late_outcome_json: None,
            },
        );
    }
    for number in 17..=32u32 {
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: "op",
                number,
                status: "succeeded",
                executor_id: Some("executor"),
                chat_id: Some("chat-a"),
                chat_confirmed: true,
                late_outcome_json: None,
            },
        );
    }
    assert!(
        collect_run_links(&db, &CancellationToken::new(), "run")
            .unwrap()
            .has_unresolved_attempts
    );
    let mut runs = vec![sidebar_run("run", RunStatus::Active)];
    populate(&db, &CancellationToken::new(), &mut runs).unwrap();
    let links = &runs[0].links;
    assert_eq!(links.len(), 32);
    assert_eq!(links[0].chat_id, "chat-a");
    assert_eq!(links[0].attempt, 32);
    assert_eq!(links[0].attempt_count, 32);
    assert_eq!(links[1].chat_id, "chat-b-32");
    assert_eq!(links[31].chat_id, "chat-b-2");
    assert!(links.iter().all(|link| link.chat_id != "chat-b-1"));
    assert!(runs[0].links_truncated);
}

#[test]
fn repeated_reads_and_late_resolution_keep_confirmed_links() {
    let db = database();
    insert_operation(&db, "run", "op", 1, "agent");
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "op",
            number: 1,
            status: "unknown",
            executor_id: Some("executor"),
            chat_id: Some("chat"),
            chat_confirmed: true,
            late_outcome_json: None,
        },
    );
    let mut runs = vec![sidebar_run("run", RunStatus::Active)];
    let signal = CancellationToken::new();
    populate(&db, &signal, &mut runs).unwrap();
    assert_eq!(runs[0].links.len(), 1);
    assert_eq!(runs[0].links[0].attempt_count, 1);
    populate(&db, &signal, &mut runs).unwrap();
    assert_eq!(runs[0].links.len(), 1);
    assert_eq!(runs[0].links[0].chat_id, "chat");
    db.execute(
        "UPDATE workflow_attempts SET late_outcome_json = '{}' WHERE run_id = 'run'",
        [],
    )
    .unwrap();
    populate(&db, &signal, &mut runs).unwrap();
    assert_eq!(runs[0].links.len(), 1);
    assert_eq!(runs[0].links[0].operation_id, "op");
    assert_eq!(runs[0].links[0].attempt, 1);
    assert_eq!(runs[0].links[0].chat_id, "chat");
    assert_eq!(runs[0].links[0].attempt_count, 1);
    assert!(!runs[0].links_truncated);
}

#[test]
fn fair_cap_prioritizes_live_runs_and_spreads_links() {
    let db = database();
    let mut runs = Vec::new();
    for index in 0..50u32 {
        let status = if index % 5 < 2 {
            if index.is_multiple_of(2) {
                RunStatus::Active
            } else {
                RunStatus::Blocked
            }
        } else {
            RunStatus::Completed
        };
        let run_id = format!("run-{index:02}");
        insert_operation(&db, &run_id, "op", 1, "agent");
        for slot in 1..=32u32 {
            insert_attempt(
                &db,
                &AttemptSpec {
                    run_id: &run_id,
                    operation_id: "op",
                    number: slot,
                    status: "succeeded",
                    executor_id: Some("executor"),
                    chat_id: Some(&format!("{run_id}-chat-{slot:02}")),
                    chat_confirmed: true,
                    late_outcome_json: None,
                },
            );
        }
        runs.push(sidebar_run(&run_id, status));
    }
    populate(&db, &CancellationToken::new(), &mut runs).unwrap();
    let priority = runs
        .iter()
        .enumerate()
        .filter(|(_, run)| live(run.status))
        .map(|(index, _)| index)
        .chain(
            runs.iter()
                .enumerate()
                .filter(|(_, run)| !live(run.status))
                .map(|(index, _)| index),
        )
        .collect::<Vec<_>>();
    assert_eq!(priority.len(), 50);
    let mut total = 0usize;
    for (position, &index) in priority.iter().enumerate() {
        let expected = if position < 24 { 21 } else { 20 };
        let run = &runs[index];
        assert_eq!(run.links.len(), expected, "run {index}");
        assert!(run.links_truncated, "run {index}");
        assert_eq!(
            run.links[0].chat_id,
            format!("run-{index:02}-chat-32"),
            "run {index}"
        );
        total += expected;
    }
    assert_eq!(total, 1024);
}

#[test]
fn exactly_thirty_two_distinct_chats_are_not_truncated() {
    let db = database();
    insert_operation(&db, "run", "op", 1, "agent");
    for slot in 1..=32u32 {
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: "op",
                number: slot,
                status: "succeeded",
                executor_id: Some("executor"),
                chat_id: Some(&format!("chat-{slot:02}")),
                chat_confirmed: true,
                late_outcome_json: None,
            },
        );
    }
    let mut runs = vec![sidebar_run("run", RunStatus::Active)];
    populate(&db, &CancellationToken::new(), &mut runs).unwrap();
    let links = &runs[0].links;
    assert_eq!(links.len(), 32);
    assert_eq!(links[0].chat_id, "chat-32");
    assert_eq!(links[31].chat_id, "chat-01");
    assert!(!runs[0].links_truncated);
}

#[test]
fn sparse_confirmed_links_survive_newer_unconfirmed_attempts() {
    let db = database();
    insert_operation(&db, "run", "op", 1, "agent");
    for number in 1..=3u32 {
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: "op",
                number,
                status: "succeeded",
                executor_id: Some("executor"),
                chat_id: Some("old-chat"),
                chat_confirmed: true,
                late_outcome_json: None,
            },
        );
    }
    for number in 4..=603u32 {
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: "op",
                number,
                status: "failed",
                executor_id: Some("executor"),
                chat_id: Some("reserved-chat"),
                chat_confirmed: false,
                late_outcome_json: None,
            },
        );
    }
    let mut runs = vec![sidebar_run("run", RunStatus::Active)];
    populate(&db, &CancellationToken::new(), &mut runs).unwrap();
    let links = &runs[0].links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].operation_id, "op");
    assert_eq!(links[0].attempt, 3);
    assert_eq!(links[0].chat_id, "old-chat");
    assert_eq!(links[0].attempt_count, 3);
    assert!(!runs[0].links_truncated);
}

fn max_run(index: usize) -> SidebarRun {
    let run_id = format!("{index:03}{}", "\"".repeat(253));
    let id = "\"".repeat(256);
    SidebarRun {
        is_archived: false,
        run_id,
        name: "\u{0001}".repeat(512),
        status: if index.is_multiple_of(2) {
            RunStatus::Active
        } else {
            RunStatus::Completed
        },
        origin: WorkflowRunOrigin::Schedule {
            schedule_id: id.clone(),
            slot_utc: "2026-01-01T00:00:00.000Z".into(),
        },
        definition_id: Some(id),
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
        journal_version: u64::MAX,
        attention: RunAttention {
            running: u32::MAX,
            awaiting_decision: u32::MAX,
            failed: u32::MAX,
            unknown: u32::MAX,
            budget_limited: u32::MAX,
        },
        has_unresolved_attempts: false,
        links: Vec::new(),
        links_truncated: false,
    }
}

#[test]
fn worst_case_summaries_fit_and_curtail_links_within_two_mib() {
    let db = database();
    let operation_id = "\"".repeat(256);
    let chat_id = "\"".repeat(256);
    let mut runs = Vec::new();
    for index in 0..350usize {
        let run = max_run(index);
        insert_operation(&db, &run.run_id, &operation_id, 1, "agent");
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: &run.run_id,
                operation_id: &operation_id,
                number: 1,
                status: "succeeded",
                executor_id: Some("executor"),
                chat_id: Some(&chat_id),
                chat_confirmed: true,
                late_outcome_json: None,
            },
        );
        runs.push(run);
    }
    let reserved = runs.iter().fold(SNAPSHOT_ENVELOPE_BYTES, |total, run| {
        total.saturating_add(summary_bound(run))
    });
    assert!(reserved <= MAX_SIDEBAR_BYTES);
    for run in runs.iter() {
        let mut value = serde_json::to_value(run).unwrap();
        value["status"] = serde_json::Value::String("awaiting-decision".to_owned());
        assert!(summary_bound(run) >= serde_json::to_vec(&value).unwrap().len());
    }
    populate(&db, &CancellationToken::new(), &mut runs).unwrap();
    let live_count = runs.iter().filter(|run| live(run.status)).count();
    let linked_live = runs
        .iter()
        .filter(|run| live(run.status) && run.links.len() == 1)
        .count();
    let linked_terminal = runs
        .iter()
        .filter(|run| !live(run.status) && run.links.len() == 1)
        .count();
    let unlinked_terminal = runs
        .iter()
        .filter(|run| !live(run.status) && run.links.is_empty())
        .count();
    assert_eq!(linked_live, live_count);
    assert!(linked_terminal > 0);
    assert!(unlinked_terminal > 0);
    assert!(linked_live + linked_terminal <= 1024);
    assert!(
        runs.iter()
            .all(|run| run.links.len() <= 1 && run.links_truncated == run.links.is_empty())
    );
    for run in runs.iter() {
        assert_eq!(run.run_id.len(), 256);
        assert_eq!(run.name.len(), 512);
        assert_eq!(run.definition_id.as_ref().unwrap().len(), 256);
        assert_eq!(run.updated_at, "2026-01-01T00:00:00.000Z");
        assert_eq!(run.journal_version, u64::MAX);
        assert_eq!(run.attention.budget_limited, u32::MAX);
        assert!(matches!(run.origin, WorkflowRunOrigin::Schedule { .. }));
    }
    let snapshot = SidebarSnapshot {
        revision: u64::MAX,
        runs,
        has_more_terminal: false,
    };
    let encoded = serde_json::to_vec(&snapshot).unwrap();
    assert!(encoded.len() <= MAX_SIDEBAR_BYTES);
}

#[test]
fn oversized_summaries_fail_instead_of_omitting_runs() {
    let db = database();
    let mut run = sidebar_run("run", RunStatus::Active);
    run.name = "x".repeat(MAX_SIDEBAR_BYTES);
    let mut runs = vec![run];
    let error = populate(&db, &CancellationToken::new(), &mut runs).unwrap_err();
    assert!(matches!(
        error,
        Fault::Domain(error) if error.kind == WorkflowStoreErrorKind::LimitReached
    ));
    assert!(runs[0].links.is_empty());
    assert!(!runs[0].links_truncated);
}

#[test]
fn cancelled_signal_returns_cancelled_domain_fault_without_links() {
    let db = database();
    insert_operation(&db, "run", "op", 1, "agent");
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "op",
            number: 1,
            status: "succeeded",
            executor_id: Some("executor"),
            chat_id: Some("chat"),
            chat_confirmed: true,
            late_outcome_json: None,
        },
    );
    let mut runs = vec![sidebar_run("run", RunStatus::Active)];
    let signal = CancellationToken::new();
    signal.cancel();
    let error = populate(&db, &signal, &mut runs).unwrap_err();
    assert!(matches!(
        error,
        Fault::Domain(error) if error.kind == WorkflowStoreErrorKind::Cancelled
    ));
    assert!(runs[0].links.is_empty());
    assert!(!runs[0].links_truncated);
}

#[test]
fn link_projection_cost_stays_bounded_as_unrelated_history_grows() {
    use rusqlite::StatementStatus;
    let db = database();
    let details = plan(&db, RUN_LINKS_SQL, params!["run", MAX_LINKS_PER_RUN]);
    for index in [
        "confirmed_recent",
        "workflow_attempts_claimed",
        "turn_subscribers",
        "unresolved_turns",
    ] {
        assert!(details.contains(index), "{details}");
    }
    let measure = || {
        let mut query = db.prepare(RUN_LINKS_SQL).unwrap();
        let mut rows = query.query(params!["run", MAX_LINKS_PER_RUN]).unwrap();
        let mut chats = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            assert!(row.get::<_, bool>(6).unwrap());
            chats.push(row.get::<_, String>(3).unwrap());
        }
        drop(rows);
        assert_eq!(chats.len(), usize::try_from(MAX_LINKS_PER_RUN).unwrap());
        assert_eq!(chats.last().unwrap(), "chat-0");
        query.get_status(StatementStatus::VmStep)
    };
    let append = |range: std::ops::Range<u32>| {
        for index in range {
            let op = format!("op-{index}");
            insert_operation(&db, "run", &op, index + 1, "agent");
            insert_attempt(
                &db,
                &AttemptSpec {
                    run_id: "run",
                    operation_id: &op,
                    number: 1,
                    status: "succeeded",
                    executor_id: Some("executor"),
                    chat_id: Some(&format!("chat-{index}")),
                    chat_confirmed: true,
                    late_outcome_json: None,
                },
            );
        }
    };
    append(0..64);
    db.execute_batch("UPDATE workflow_attempts SET accepted_turn='turn',receipt_json='{}' WHERE operation_id='op-0';
        INSERT INTO turn_evidence(chat_id,turn_id) VALUES ('chat-0','turn')").unwrap();
    let small = measure();
    append(64..4096);
    let large = measure();
    assert!(
        large <= small * 2,
        "VM steps grew from {small} to {large}: {details}"
    );
}

#[test]
fn repeated_resume_projection_keeps_exact_counts_with_bounded_vm_steps() {
    use crate::workflows::{journal::confirm_link, records::ConfirmLinkRequest, store::Changes};
    use rusqlite::StatementStatus;

    let db = database();
    let confirm = |number: u32, chat: &str| {
        confirm_link(
            &db,
            &mut Changes::default(),
            &ConfirmLinkRequest {
                run_id: "run".into(),
                operation_id: format!("resume-{number}"),
                attempt: 1,
                chat_id: chat.into(),
            },
        )
    };
    let append = |numbers: std::ops::RangeInclusive<u32>| {
        for number in numbers {
            let op = format!("resume-{number}");
            insert_operation(&db, "run", &op, number, "resume_agent");
            insert_attempt(
                &db,
                &AttemptSpec {
                    run_id: "run",
                    operation_id: &op,
                    number: 1,
                    status: "claimed",
                    executor_id: Some("executor"),
                    chat_id: Some("external"),
                    chat_confirmed: false,
                    late_outcome_json: None,
                },
            );
            if number != 1 {
                confirm(number, "external").unwrap();
            }
            db.execute(
                "UPDATE workflow_attempts SET status='succeeded',settled_at='t1'
                WHERE run_id='run' AND operation_id=? AND number=1",
                [&op],
            )
            .unwrap();
        }
    };
    let measure = |count: u32| {
        let mut query = db.prepare(RUN_LINKS_SQL).unwrap();
        let mut rows = query.query(params!["run", MAX_LINKS_PER_RUN]).unwrap();
        let row = rows.next().unwrap().unwrap();
        assert_eq!(row.get::<_, String>(1).unwrap(), format!("resume-{count}"));
        assert_eq!(row.get::<_, u32>(5).unwrap(), count);
        assert!(!row.get::<_, bool>(6).unwrap());
        assert!(rows.next().unwrap().is_none());
        drop(rows);
        query.get_status(StatementStatus::VmStep)
    };
    append(1..=64);
    confirm(1, "external").unwrap();
    confirm(1, "external").unwrap();
    assert!(
        matches!(confirm(1, "other"), Err(Fault::Domain(error)) if error.kind == WorkflowStoreErrorKind::Conflict)
    );
    let small = measure(64);
    db.execute_batch("SAVEPOINT resume").unwrap();
    append(65..=65);
    db.execute_batch("ROLLBACK TO resume; RELEASE resume")
        .unwrap();
    measure(64);
    append(65..=4096);
    let large = measure(4096);
    assert!(large <= small * 2, "VM steps grew from {small} to {large}");
}

fn projection_database() -> Connection {
    let db = database();
    db.execute_batch(&crate::workflows::schema::WORKFLOW_SCHEMA.join(";"))
        .unwrap();
    ensure_run(&db, "run");
    db.execute("INSERT INTO workflow_budgets VALUES ('run','',4,0)", [])
        .unwrap();
    db
}

fn projected(db: &Connection) -> RunLinkCandidates {
    crate::workflows::store::files::project(db, "run", None).unwrap();
    super::super::tests::read_links(db, "run").unwrap()
}

#[test]
fn external_resumes_count_both_deliveries_and_keep_older_activity_without_ownership() {
    use crate::workflows::{journal::turns, store::Changes};
    use garcon_contract::workflows::{
        WorkflowDelivery, WorkflowTurnKind, WorkflowTurnReceipt, WorkflowTurnResult,
        WorkflowTurnStatus,
    };

    let db = projection_database();
    insert_operation(&db, "run", "resume", 1, "resume_agent");
    for number in 1..=257 {
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: "resume",
                number,
                status: "succeeded",
                executor_id: Some("executor"),
                chat_id: Some("external"),
                chat_confirmed: true,
                late_outcome_json: None,
            },
        );
    }
    db.execute_batch(
        "UPDATE workflow_attempts SET settings_json='{}',
        accepted_turn=CASE WHEN number=1 THEN 'first' ELSE 'later' END,
        receipt_json=json_object('delivery',CASE WHEN number=1 THEN 'started' ELSE 'steered' END);
        INSERT INTO turn_evidence(chat_id,turn_id,outcome) VALUES
          ('external','first',NULL),('external','later','{}')",
    )
    .unwrap();
    let receipt = WorkflowTurnReceipt {
        receipt_id: "request".into(),
        chat_id: "external".into(),
        turn_id: "first".into(),
        kind: WorkflowTurnKind::Chat,
        delivery: WorkflowDelivery::Started,
    };
    db.execute(
        "UPDATE workflow_attempts SET turn_reserved=1, receipt_json=? WHERE number=1",
        [serde_json::to_string(&receipt).unwrap()],
    )
    .unwrap();
    let initial = projected(&db);
    assert_eq!(initial.links.len(), 1);
    let link = &initial.links[0];
    assert_eq!(link.chat_id, "external");
    assert_eq!(link.attempt, 257);
    assert_eq!(link.attempt_count, 257);
    assert!(link.active);
    assert!(super::link_bytes(link) >= serde_json::to_vec(link).unwrap().len());
    assert!(!initial.has_unresolved_attempts);
    turns::detach(&db, "run", RunStatus::Completed, "t2").unwrap();
    assert!(!projected(&db).links[0].active);
    turns::detach(&db, "run", RunStatus::Stopped, "t3").unwrap();
    assert!(projected(&db).links[0].active);
    assert!(turns::owned(&db, "external").unwrap().is_none());
    db.execute("UPDATE execution_state SET status='stopped'", [])
        .unwrap();
    assert!(projected(&db).has_unresolved_attempts);
    turns::recover(&db).unwrap();
    let recovered = projected(&db);
    assert!(recovered.has_unresolved_attempts);
    assert!(!recovered.links[0].active);
    let interrupted = WorkflowTurnResult::Chat {
        chat_id: receipt.chat_id.clone(),
        turn_id: receipt.turn_id.clone(),
        delivery: receipt.delivery,
        status: WorkflowTurnStatus::Interrupted,
        error: Some("Stopped".into()),
        text: None,
        checkpoint: None,
    };
    turns::save(
        &db,
        &mut Changes::default(),
        "run",
        &receipt,
        interrupted,
        None,
        "t4",
    )
    .unwrap();
    let settled = projected(&db);
    assert!(!settled.has_unresolved_attempts);
    assert!(!settled.links[0].active);
}

#[test]
fn read_claims_and_unknown_resolution_refresh_flags_without_invalidating_links() {
    let db = projection_database();
    insert_operation(&db, "run", "launch", 1, "agent");
    insert_attempt(
        &db,
        &AttemptSpec {
            run_id: "run",
            operation_id: "launch",
            number: 1,
            status: "claimed",
            executor_id: Some("executor"),
            chat_id: Some("chat"),
            chat_confirmed: true,
            late_outcome_json: None,
        },
    );
    assert!(projected(&db).links[0].active);
    db.execute(
        "UPDATE workflow_attempts SET status='succeeded',settled_at='t1'",
        [],
    )
    .unwrap();
    let settled = projected(&db);
    assert!(!settled.links[0].active);
    for (ordinal, id, check) in [(2, "unchecked", false), (3, "checked", true)] {
        insert_operation(&db, "run", id, ordinal, "get_turn");
        db.execute(
            "UPDATE workflow_operations SET data_json=? WHERE id=?",
            params![serde_json::json!({"check":check}).to_string(), id],
        )
        .unwrap();
        insert_attempt(
            &db,
            &AttemptSpec {
                run_id: "run",
                operation_id: id,
                number: 1,
                status: "claimed",
                executor_id: None,
                chat_id: None,
                chat_confirmed: false,
                late_outcome_json: None,
            },
        );
        let verify = |claimed: bool, pending| {
            assert!(
                !db.prepare("SELECT 1 FROM changed_attempts")
                    .unwrap()
                    .exists([])
                    .unwrap()
            );
            let current = projected(&db);
            assert_eq!(current.has_unresolved_attempts, pending);
            assert_eq!(
                db.query_row(
                    "SELECT claimed FROM workflow_runs WHERE id='run'",
                    [],
                    |row| row.get::<_, bool>(0)
                )
                .unwrap(),
                claimed
            );
            assert_eq!(current.links, settled.links);
        };
        verify(true, true);
        db.execute(
            "UPDATE workflow_attempts SET status=?,settled_at='t1' WHERE operation_id=?",
            params![if check { "unknown" } else { "succeeded" }, id],
        )
        .unwrap();
        verify(false, check);
        if check {
            db.execute(
                "UPDATE workflow_attempts SET late_outcome_json='{}' WHERE operation_id=?",
                [id],
            )
            .unwrap();
            verify(false, false);
        }
    }
}
