use garcon_contract::workflows::{
    WorkflowOperationKind, WorkflowOperationStatus, WorkflowRunOrigin, WorkflowRunOriginKind,
    WorkflowSemanticsVersion,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{
    codes::{read_operation_kind, read_operation_status, read_run_status, run_status},
    definitions::{page, put_bundle, revision, upper},
    errors::{FaultResult, conflict, invalid, limit_reached, not_found, stale_version},
    limits::{MAX_LAUNCH_BUDGET, MAX_LIVE_RUNS, MAX_SNAPSHOT_BYTES},
    receipts::with_receipt,
    records::{
        AbandonRequest, AbandonedRun, ArchiveRequest, ArchivedRun, AttemptRef, BudgetExtended,
        BudgetUsage, Cursor, ExtendBudgetRequest, JournalEventKind, Page, RunAttention, RunBudget,
        RunDetail, RunFilter, RunMark, RunOutstanding, RunSnapshot, RunSource, RunStatus,
        RunSummary, StartRunRequest, StartedRun, StopRequest, StoppedRun,
    },
    store::{
        Changes, RESERVATION_COLUMNS, append_event, migrate_action_rules, optional_json_column,
        reservation, rows, stored_policy_column, uint,
    },
    validation,
};

pub(crate) const TOTAL_SCOPE: &str = "";

pub(crate) struct RunState {
    pub(crate) status: RunStatus,
    pub(crate) archived: bool,
    pub(crate) journal_version: u64,
}

impl RunState {
    pub(crate) fn require_admitting(&self) -> FaultResult<()> {
        if self.archived || self.status != RunStatus::Active {
            return Err(conflict("The run is not accepting new work."));
        }
        Ok(())
    }
}

pub(crate) fn run_state(db: &Connection, run_id: &str) -> FaultResult<RunState> {
    let (tag, run) = db
        .prepare_cached(
            "SELECT status, archived, journal_version, evaluator_version
             FROM workflow_runs WHERE id = ?",
        )?
        .query_row([run_id], |row| {
            Ok((
                row.get::<_, String>(3)?,
                RunState {
                    status: read_run_status(row, 0)?,
                    archived: row.get(1)?,
                    journal_version: uint(row, 2)?,
                },
            ))
        })
        .optional()?
        .ok_or_else(|| not_found("The workflow run does not exist."))?;
    if WorkflowSemanticsVersion::from_tag(&tag).is_none() {
        return Err(invalid("Unsupported workflow semantics."));
    }
    Ok(run)
}

fn validate_snapshot(snapshot: &RunSnapshot) -> FaultResult<String> {
    if let Some(store_id) = &snapshot.ticket_store_id {
        validation::id("ticketStoreId", store_id)?;
    }
    validation::id("evaluatorVersion", &snapshot.evaluator_version)?;
    validation::id("bundleDigest", &snapshot.bundle_digest)?;
    validation::id("targetExecutorId", &snapshot.target.executor_id)?;
    validation::id("targetAgentId", &snapshot.target.agent_id)?;
    validation::name("name", &snapshot.name)?;
    validation::id("inputsDigest", &snapshot.inputs_digest)?;
    validation::id("previewDigest", &snapshot.consent.preview_digest)?;
    validation::id("confirmedBy", &snapshot.consent.confirmed_by)?;
    if let Some(username) = &snapshot.consent.confirmed_username {
        validation::name("confirmedUsername", username)?;
    }
    for target in snapshot
        .targets
        .executors
        .iter()
        .chain(&snapshot.targets.api_providers)
    {
        validation::id("target", target)?;
    }
    validate_budget(&snapshot.budget)?;
    let text = serde_json::to_string(snapshot)?;
    if text.len() > MAX_SNAPSHOT_BYTES {
        return Err(limit_reached(format!(
            "A run snapshot is limited to {MAX_SNAPSHOT_BYTES} bytes."
        )));
    }
    Ok(text)
}

fn validate_budget(budget: &RunBudget) -> FaultResult<()> {
    for action in budget.per_action.keys() {
        validation::id("actionId", action)?;
    }
    for launches in std::iter::once(&budget.launches).chain(budget.per_action.values()) {
        if *launches > MAX_LAUNCH_BUDGET {
            return Err(limit_reached(format!(
                "A launch budget is limited to {MAX_LAUNCH_BUDGET}."
            )));
        }
    }
    Ok(())
}

pub(crate) fn start_run(
    db: &Connection,
    changes: &mut Changes,
    request: &StartRunRequest,
    now: &str,
) -> FaultResult<StartedRun> {
    with_receipt(db, &request.receipt, || {
        insert_run(db, changes, request, &WorkflowRunOrigin::Manual, now)
    })
}

pub(super) fn insert_run(
    db: &Connection,
    changes: &mut Changes,
    request: &StartRunRequest,
    origin: &WorkflowRunOrigin,
    now: &str,
) -> FaultResult<StartedRun> {
    validation::id("runId", &request.run_id)?;
    let snapshot = validate_snapshot(&request.snapshot)?;
    let live: u64 = db.query_row(
        "SELECT count(*) FROM workflow_runs WHERE status IN ('active','blocked')",
        [],
        |row| uint(row, 0),
    )?;
    if live >= MAX_LIVE_RUNS {
        return Err(limit_reached(format!(
            "At most {MAX_LIVE_RUNS} workflow runs can be live at once."
        )));
    }
    if db
        .prepare_cached("SELECT 1 FROM workflow_runs WHERE id = ?")?
        .exists([&request.run_id])?
    {
        return Err(conflict("A workflow run with this ID already exists."));
    }
    let (definition_id, revision_number, bundle_digest) = match &request.source {
        RunSource::Published {
            definition_id,
            revision: number,
        } => match revision(db, definition_id, *number)? {
            Some((_, true)) => return Err(conflict("This definition was deleted.")),
            Some((published, false)) => (
                Some(definition_id.clone()),
                Some(*number),
                published.bundle_digest,
            ),
            None => return Err(not_found("The published revision does not exist.")),
        },
        RunSource::Draft { bundle } => {
            put_bundle(db, bundle, now)?;
            (None, None, bundle.digest.clone())
        }
    };
    if request.snapshot.bundle_digest != bundle_digest {
        return Err(invalid(
            "The launch snapshot pins a different bundle than its source.",
        ));
    }
    let pinned_semantics: Option<String> = db.prepare_cached(
        "SELECT json_extract(bundle_json, '$.semanticsVersion') FROM workflow_bundles WHERE digest = ?",
    )?.query_row([&bundle_digest], |row| row.get(0))?;
    if pinned_semantics.as_deref() != Some(WorkflowSemanticsVersion::Monty.as_str())
        || request.snapshot.evaluator_version != WorkflowSemanticsVersion::Monty.as_str()
    {
        return Err(invalid(
            "The launch snapshot pins different semantics than its bundle.",
        ));
    }
    let origin_kind = origin.kind();
    let origin_json = (origin_kind != WorkflowRunOriginKind::Manual)
        .then(|| serde_json::to_string(origin))
        .transpose()?;
    db.prepare_cached(
        "INSERT INTO workflow_runs (id, name, status, definition_id, revision, bundle_digest,
               snapshot_version, evaluator_version, snapshot_json, journal_version, journal_bytes,
               last_event, archived, created_at, updated_at, origin_kind, origin_json)
             VALUES (?, ?, 'active', ?, ?, ?, ?, ?, ?, 0, 0, 0, 0, ?, ?, ?, ?)",
    )?
    .execute(params![
        request.run_id,
        request.snapshot.name,
        definition_id,
        revision_number,
        bundle_digest,
        request.snapshot.snapshot_version,
        request.snapshot.evaluator_version,
        snapshot,
        now,
        now,
        origin_kind.as_str(),
        origin_json,
    ])?;
    let targets = &request.snapshot.targets;
    let executors = targets
        .executors
        .iter()
        .chain([&request.snapshot.target.executor_id])
        .collect::<std::collections::BTreeSet<_>>();
    for (kind, ids) in [
        ("executor", executors),
        ("api-provider", targets.api_providers.iter().collect()),
    ] {
        for id in ids {
            db.prepare_cached("INSERT INTO workflow_run_targets VALUES (?, ?, ?)")?
                .execute(params![request.run_id, kind, id])?;
        }
    }
    let budget = &request.snapshot.budget;
    for (scope, limit) in std::iter::once((TOTAL_SCOPE, budget.launches)).chain(
        budget
            .per_action
            .iter()
            .map(|(action, limit)| (action.as_str(), *limit)),
    ) {
        db.prepare_cached("INSERT INTO workflow_budgets VALUES (?, ?, ?, 0)")?
            .execute(params![request.run_id, scope, limit])?;
    }
    changes.references(db, &request.run_id)?;
    Ok(StartedRun {
        run_id: request.run_id.clone(),
        bundle_digest,
        definition_id,
        revision: revision_number,
        journal_version: 0,
        created_at: now.to_owned(),
    })
}

const SUMMARY_COLUMNS: &str = "sequence, id, name, status, definition_id, revision, bundle_digest,
    journal_version, created_at, updated_at, archived_json, origin_json";

fn summary(db: &Connection, row: &Row<'_>) -> rusqlite::Result<(u64, RunSummary)> {
    let id: String = row.get(1)?;
    let archived: Option<RunMark> = optional_json_column(row, 10)?;
    Ok((
        uint(row, 0)?,
        RunSummary {
            name: row.get(2)?,
            status: read_run_status(row, 3)?,
            origin: optional_json_column(row, 11)?.unwrap_or_default(),
            definition_id: row.get(4)?,
            revision: row.get(5)?,
            bundle_digest: row.get(6)?,
            journal_version: uint(row, 7)?,
            attention: attention(db, &id)?,
            budget: budget_usage(db, &id)?,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
            archived_at: archived.map(|mark| mark.at),
            id,
        },
    ))
}

fn attention(db: &Connection, run_id: &str) -> rusqlite::Result<RunAttention> {
    let mut attention = RunAttention::default();
    let mut statement = db.prepare_cached(
        "SELECT status, kind, count(*) FROM workflow_operations WHERE run_id = ? GROUP BY status, kind",
    )?;
    let mut counts = statement.query([run_id])?;
    while let Some(row) = counts.next()? {
        let count: u32 = row.get(2)?;
        let slot = match (read_operation_status(row, 0)?, read_operation_kind(row, 1)?) {
            (WorkflowOperationStatus::Running, _) => &mut attention.running,
            (WorkflowOperationStatus::Pending, WorkflowOperationKind::UserDecision) => {
                &mut attention.awaiting_decision
            }
            (WorkflowOperationStatus::Failed, _) => &mut attention.failed,
            (WorkflowOperationStatus::Unknown, _) => &mut attention.unknown,
            (WorkflowOperationStatus::BudgetLimited, _) => &mut attention.budget_limited,
            _ => continue,
        };
        *slot += count;
    }
    Ok(attention)
}

pub(crate) fn budget_usage(db: &Connection, run_id: &str) -> rusqlite::Result<BudgetUsage> {
    db.prepare_cached(
        "SELECT launch_limit, used FROM workflow_budgets WHERE run_id = ? AND scope = ?",
    )?
    .query_row([run_id, TOTAL_SCOPE], |row| {
        Ok(BudgetUsage {
            launch_limit: row.get(0)?,
            launches_used: row.get(1)?,
        })
    })
}

pub(crate) fn run_summary(db: &Connection, run_id: &str) -> FaultResult<RunSummary> {
    db.prepare_cached(&format!(
        "SELECT {SUMMARY_COLUMNS} FROM workflow_runs WHERE id = ?"
    ))?
    .query_row([run_id], |row| summary(db, row).map(|(_, summary)| summary))
    .optional()?
    .ok_or_else(|| not_found("The workflow run does not exist."))
}

pub(crate) fn run_detail(db: &Connection, run_id: &str) -> FaultResult<Option<RunDetail>> {
    let found = db
        .prepare_cached(&format!(
            "SELECT {SUMMARY_COLUMNS}, snapshot_json, terminal_json, stopped_json, abandoned_json
             FROM workflow_runs WHERE id = ?"
        ))?
        .query_row([run_id], |row| {
            let (_, summary) = summary(db, row)?;
            Ok(RunDetail {
                summary,
                snapshot: stored_policy_column(row, 12, |snapshot| {
                    let mut changed = false;
                    if let Some(actions) = snapshot
                        .pointer_mut("/program/actions")
                        .and_then(serde_json::Value::as_array_mut)
                    {
                        for action in actions {
                            changed |= migrate_action_rules(action);
                        }
                    }
                    changed
                })?,
                terminal: optional_json_column(row, 13)?,
                stopped: optional_json_column(row, 14)?,
                abandoned: optional_json_column(row, 15)?,
                archived: optional_json_column(row, 10)?,
                outstanding: RunOutstanding::default(),
            })
        })
        .optional()?;
    let Some(mut detail) = found else {
        return Ok(None);
    };
    if WorkflowSemanticsVersion::from_tag(&detail.snapshot.evaluator_version).is_none() {
        return Err(invalid("Unsupported workflow snapshot semantics."));
    }
    detail.outstanding = outstanding(
        db,
        run_id,
        detail.summary.status,
        detail.summary.archived_at.is_some(),
    )?;
    Ok(Some(detail))
}

pub(crate) fn outstanding(
    db: &Connection,
    run_id: &str,
    status: RunStatus,
    archived: bool,
) -> FaultResult<RunOutstanding> {
    let count = |condition: &str| -> FaultResult<u32> {
        Ok(db
            .prepare_cached(&format!(
                "SELECT count(*) FROM workflow_attempts WHERE run_id = ? AND {condition}"
            ))?
            .query_row([run_id], |row| row.get(0))?)
    };
    let claimed = count("status = 'claimed'")?;
    let unknown = count(OUTSTANDING_UNKNOWN)?;
    Ok(RunOutstanding {
        claimed_attempts: claimed,
        unknown_attempts: unknown,
        can_archive: !archived
            && matches!(
                status,
                RunStatus::Completed
                    | RunStatus::Failed
                    | RunStatus::Stopped
                    | RunStatus::Abandoned
            )
            && claimed == 0
            && (status == RunStatus::Abandoned || unknown == 0),
        can_abandon: !archived
            && (matches!(
                status,
                RunStatus::Active | RunStatus::Blocked | RunStatus::Stopped
            ) || (status == RunStatus::Failed && super::pr_reviews::is_pr_run(db, run_id)?))
            && unknown > 0,
    })
}

pub(crate) fn runs(
    db: &Connection,
    filter: RunFilter,
    origin: Option<WorkflowRunOriginKind>,
    cursor: Option<Cursor>,
) -> FaultResult<Page<RunSummary>> {
    let clause = if origin.is_some() {
        " AND origin_kind = ?4"
    } else {
        ""
    };
    let archived = filter == RunFilter::Archived;
    let before = upper(cursor);
    let limit = super::limits::PAGE_SIZE as i64 + 1;
    let origin = origin.map(WorkflowRunOriginKind::as_str);
    let parameters = params![archived, before, limit, origin];
    let items = rows(
        db,
        &format!(
            "SELECT {SUMMARY_COLUMNS} FROM workflow_runs WHERE archived = ?1 AND sequence < ?2{clause}
             ORDER BY sequence DESC LIMIT ?3"
        ),
        &parameters[..if origin.is_some() { 4 } else { 3 }],
        |row| summary(db, row),
    )?;
    Ok(page(items))
}

pub(crate) fn claimed_attempts(db: &Connection, run_id: &str) -> FaultResult<Vec<AttemptRef>> {
    run_attempts(db, run_id, "status = 'claimed'")
}

fn outstanding_unknown_attempts(db: &Connection, run_id: &str) -> FaultResult<Vec<AttemptRef>> {
    run_attempts(db, run_id, OUTSTANDING_UNKNOWN)
}

pub(crate) const OUTSTANDING_UNKNOWN: &str = "status = 'unknown' AND late_outcome_json IS NULL";

fn run_attempts(db: &Connection, run_id: &str, condition: &str) -> FaultResult<Vec<AttemptRef>> {
    rows(
        db,
        &format!(
            "SELECT operation_id, number, {RESERVATION_COLUMNS} FROM workflow_attempts
             WHERE run_id = ? AND executor_id IS NOT NULL AND {condition} ORDER BY sequence"
        ),
        [run_id],
        |row| {
            Ok(AttemptRef {
                run_id: run_id.to_owned(),
                operation_id: row.get(0)?,
                number: row.get(1)?,
                reservation: reservation(row, 2)?,
            })
        },
    )
}

pub(crate) fn fence_pending(db: &Connection, run_id: &str) -> FaultResult<()> {
    db.prepare_cached(
        "UPDATE workflow_operations SET status = 'stopped'
         WHERE run_id = ? AND status IN ('pending','budget-limited')",
    )?
    .execute([run_id])?;
    db.prepare_cached("DELETE FROM workflow_pending_timers WHERE run_id = ?")?
        .execute([run_id])?;
    Ok(())
}

fn set_status(
    db: &Connection,
    run_id: &str,
    status: RunStatus,
    column: &str,
    mark: &RunMark,
) -> FaultResult<()> {
    db.execute(
        &format!("UPDATE workflow_runs SET status = ?, {column} = ?, updated_at = ? WHERE id = ?"),
        params![
            run_status(status),
            serde_json::to_string(mark)?,
            mark.at,
            run_id
        ],
    )?;
    Ok(())
}

pub(crate) fn stop(db: &Connection, request: &StopRequest, now: &str) -> FaultResult<StoppedRun> {
    with_receipt(db, &request.receipt, || {
        let state = run_state(db, &request.run_id)?;
        if state.archived {
            return Err(conflict("An archived run cannot be stopped."));
        }
        let version = match state.status {
            RunStatus::Active | RunStatus::Blocked => {
                let mark = RunMark {
                    actor: request.receipt.actor.clone(),
                    at: now.to_owned(),
                };
                set_status(
                    db,
                    &request.run_id,
                    RunStatus::Stopped,
                    "stopped_json",
                    &mark,
                )?;
                fence_pending(db, &request.run_id)?;
                append_event(
                    db,
                    &request.run_id,
                    now,
                    None,
                    &JournalEventKind::Stopped { actor: mark.actor },
                    false,
                )?
                .1
            }
            RunStatus::Stopped => state.journal_version,
            RunStatus::Completed | RunStatus::Failed | RunStatus::Abandoned => {
                return Err(conflict("The run has already settled."));
            }
        };
        Ok(StoppedRun {
            version,
            claimed: claimed_attempts(db, &request.run_id)?,
            unknown: outstanding_unknown_attempts(db, &request.run_id)?,
        })
    })
}

pub(crate) fn abandon(
    db: &Connection,
    request: &AbandonRequest,
    now: &str,
) -> FaultResult<AbandonedRun> {
    with_receipt(db, &request.receipt, || {
        let state = run_state(db, &request.run_id)?;
        if state.archived
            || !(matches!(
                state.status,
                RunStatus::Active | RunStatus::Blocked | RunStatus::Stopped
            ) || (state.status == RunStatus::Failed
                && super::pr_reviews::is_pr_run(db, &request.run_id)?))
        {
            return Err(conflict("The run can no longer be abandoned."));
        }
        if state.journal_version != request.expected_version {
            return Err(stale_version(
                request.expected_version,
                state.journal_version,
            ));
        }
        let outstanding = db
            .prepare_cached(&format!(
                "SELECT 1 FROM workflow_attempts
                 WHERE run_id = ? AND operation_id = ? AND number = ? AND {OUTSTANDING_UNKNOWN}"
            ))?
            .exists(params![
                request.run_id,
                request.operation_id,
                request.attempt
            ])?;
        if !outstanding {
            return Err(conflict("The attempt is no longer in an unknown state."));
        }
        let mark = RunMark {
            actor: request.receipt.actor.clone(),
            at: now.to_owned(),
        };
        set_status(
            db,
            &request.run_id,
            RunStatus::Abandoned,
            "abandoned_json",
            &mark,
        )?;
        fence_pending(db, &request.run_id)?;
        let (_, version) = append_event(
            db,
            &request.run_id,
            now,
            Some(&request.operation_id),
            &JournalEventKind::Abandoned {
                operation_id: request.operation_id.clone(),
                attempt: request.attempt,
                actor: mark.actor,
            },
            false,
        )?;
        Ok(AbandonedRun {
            version,
            claimed: claimed_attempts(db, &request.run_id)?,
        })
    })
}

pub(crate) fn archive(
    db: &Connection,
    changes: &mut Changes,
    request: &ArchiveRequest,
    now: &str,
) -> FaultResult<ArchivedRun> {
    with_receipt(db, &request.receipt, || {
        let state = run_state(db, &request.run_id)?;
        let outstanding = outstanding(db, &request.run_id, state.status, state.archived)?;
        if !outstanding.can_archive {
            return Err(conflict(if state.archived {
                "The run is already archived."
            } else if matches!(state.status, RunStatus::Active | RunStatus::Blocked) {
                "Stop the run before archiving it."
            } else if outstanding.claimed_attempts > 0 {
                "A live workflow attempt must settle before the run can be archived."
            } else {
                "Reconcile or abandon attempts with unknown outcomes before archiving the run."
            }));
        }
        let mark = RunMark {
            actor: request.receipt.actor.clone(),
            at: now.to_owned(),
        };
        db.prepare_cached(
            "UPDATE workflow_runs SET archived = 1, archived_json = ?, updated_at = ? WHERE id = ?",
        )?
        .execute(params![serde_json::to_string(&mark)?, now, request.run_id])?;
        changes.references(db, &request.run_id)?;
        Ok(ArchivedRun {
            archived_at: now.to_owned(),
        })
    })
}

pub(crate) fn extend_budget(
    db: &Connection,
    request: &ExtendBudgetRequest,
    now: &str,
) -> FaultResult<BudgetExtended> {
    with_receipt(db, &request.receipt, || {
        let state = run_state(db, &request.run_id)?;
        state.require_admitting()?;
        if state.journal_version != request.expected_version {
            return Err(stale_version(
                request.expected_version,
                state.journal_version,
            ));
        }
        validate_budget(&request.budget)?;
        validation::id("previewDigest", &request.consent.preview_digest)?;
        validation::id("confirmedBy", &request.consent.confirmed_by)?;
        if let Some(username) = &request.consent.confirmed_username {
            validation::name("confirmedUsername", username)?;
        }
        let budget = &request.budget;
        let mut raised = false;
        for (scope, limit) in std::iter::once((TOTAL_SCOPE, budget.launches)).chain(
            budget
                .per_action
                .iter()
                .map(|(action, limit)| (action.as_str(), *limit)),
        ) {
            let current: Option<u32> = db
                .prepare_cached(
                    "SELECT launch_limit FROM workflow_budgets WHERE run_id = ? AND scope = ?",
                )?
                .query_row([&request.run_id, scope], |row| row.get(0))
                .optional()?;
            match current {
                None => {
                    return Err(invalid(
                        "A budget extension can only raise existing limits.",
                    ));
                }
                Some(current) if limit < current => {
                    return Err(invalid("A budget extension cannot lower a limit."));
                }
                Some(current) => {
                    raised |= limit > current;
                    db.prepare_cached(
                        "UPDATE workflow_budgets SET launch_limit = ? WHERE run_id = ? AND scope = ?",
                    )?
                    .execute(params![limit, request.run_id, scope])?;
                }
            }
        }
        if !raised {
            return Err(invalid("A budget extension must raise at least one limit."));
        }
        let released: Vec<String> = rows(
            db,
            "SELECT id FROM workflow_operations WHERE run_id = ? AND status = 'budget-limited' ORDER BY ordinal",
            [&request.run_id],
            |row| row.get(0),
        )?;
        db.prepare_cached(
            "UPDATE workflow_operations SET status = 'pending' WHERE run_id = ? AND status = 'budget-limited'",
        )?
        .execute([&request.run_id])?;
        let (_, version) = append_event(
            db,
            &request.run_id,
            now,
            None,
            &JournalEventKind::BudgetExtended {
                budget: request.budget.clone(),
                consent: request.consent.clone(),
            },
            true,
        )?;
        Ok(BudgetExtended {
            version,
            budget: budget_usage(db, &request.run_id)?,
            released,
        })
    })
}
