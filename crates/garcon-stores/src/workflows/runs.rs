use garcon_contract::workflows::{
    WorkflowRunOrigin, WorkflowRunOriginKind, WorkflowSemanticsVersion,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{
    codes::{read_run_status, run_status},
    definitions::{page, put_bundle, revision, upper},
    errors::{FaultResult, conflict, invalid, limit_reached, not_found, stale_version},
    limits::{MAX_LIVE_RUNS, MAX_SNAPSHOT_BYTES},
    receipts::with_receipt,
    records::{
        AbandonRequest, AbandonedRun, ArchiveRequest, ArchivedRun, AttemptRef, BudgetExtended,
        BudgetUsage, Cursor, ExtendBudgetRequest, JournalEventKind, Page, RenameRunRequest,
        RenamedRun, RunBudget, RunDetail, RunFilter, RunMark, RunOutstanding, RunSnapshot,
        RunSource, RunStatus, RunSummary, StartRunRequest, StartedRun, StopRequest, StoppedRun,
    },
    store::{
        Changes, RESERVATION_COLUMNS, append_event, json_column, optional_json_column, reservation,
        rows, uint,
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
             FROM execution_state WHERE id = ?",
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
    for (field, id) in [
        ("targetExecutorId", &snapshot.target.executor_id),
        ("targetAgentId", &snapshot.target.agent_id),
    ] {
        if !id.is_empty() {
            validation::id(field, id)?;
        }
    }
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
    Ok(())
}

pub(crate) fn start_run(
    db: &Connection,
    changes: &mut Changes,
    request: &StartRunRequest,
    now: &str,
) -> FaultResult<StartedRun> {
    with_receipt(db, &request.receipt, || {
        let origin = match &request.snapshot.chat_rights {
            Some(rights) => WorkflowRunOrigin::Chat {
                chat_id: rights.chat_id.clone(),
            },
            None => WorkflowRunOrigin::Manual,
        };
        insert_run(db, changes, request, &origin, now)
    })
}

pub(super) const COUNT_ACTIVE: &str = "SELECT count(*) FROM workflow_runs
    WHERE status IN ('active','blocked') AND status='active'";

pub(super) fn insert_run(
    db: &Connection,
    changes: &mut Changes,
    request: &StartRunRequest,
    origin: &WorkflowRunOrigin,
    now: &str,
) -> FaultResult<StartedRun> {
    validation::id("runId", &request.run_id)?;
    let snapshot = validate_snapshot(&request.snapshot)?;
    let live: u64 = db.query_row(COUNT_ACTIVE, [], |row| uint(row, 0))?;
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
        RunSource::Unsaved { bundle } => {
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
    db.execute(
        "INSERT INTO frozen_source SELECT digest,bundle_json FROM workflow_bundles WHERE digest=?",
        [&bundle_digest],
    )?;
    let origin_kind = origin.kind();
    let origin_json = (origin_kind != WorkflowRunOriginKind::Manual)
        .then(|| serde_json::to_string(origin))
        .transpose()?;
    db.prepare_cached(
        "INSERT INTO execution_state (id, name, status, definition_id, revision, bundle_digest,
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
    let executors = request
        .snapshot
        .executor_targets()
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
    super::selections::retain(db, changes, &request.run_id, &targets.selections)?;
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
    if garcon_contract::chat_id::chat_id_created_at(&request.run_id).is_ok() {
        db.execute(
            "UPDATE workflow_meta SET highest_run_id = max(highest_run_id, CAST(? AS INTEGER))
             WHERE singleton = 1",
            [&request.run_id],
        )?;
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
            attention: super::sidebar::attention::run_attention(db, &id)?,
            pending_dispatch: db.prepare_cached(
                "SELECT 1 FROM workflow_operations WHERE run_id=? AND status='pending'
                 AND kind NOT IN ('user_decision','timer') AND id NOT IN (SELECT operation_id FROM bypass_scopes WHERE approved=0) LIMIT 1"
            )?.exists([&id])?,
            budget: budget_usage(db, &id)?,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
            archived_at: archived.map(|mark| mark.at),
            id,
        },
    ))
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
        "SELECT {SUMMARY_COLUMNS} FROM execution_state WHERE id = ?"
    ))?
    .query_row([run_id], |row| summary(db, row).map(|(_, summary)| summary))
    .optional()?
    .ok_or_else(|| not_found("The workflow run does not exist."))
}

pub(crate) fn run_detail(db: &Connection, run_id: &str) -> FaultResult<Option<RunDetail>> {
    let found = db
        .prepare_cached(&format!(
            "SELECT {SUMMARY_COLUMNS}, snapshot_json, terminal_json, stopped_json, abandoned_json
             FROM execution_state WHERE id = ?"
        ))?
        .query_row([run_id], |row| {
            let (_, summary) = summary(db, row)?;
            Ok(RunDetail {
                approved_scopes: Vec::new(),
                pending_bypass: Default::default(),
                summary,
                snapshot: json_column(row, 12)?,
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
    detail.snapshot.targets.selections =
        super::selections::accumulated(db, detail.snapshot.targets.selections)?;
    for (id, settings, approved) in super::store::rows(
        db,
        "SELECT operation_id,settings,approved FROM bypass_scopes ORDER BY operation_id",
        [],
        |r| Ok((r.get(0)?, json_column(r, 1)?, r.get::<_, bool>(2)?)),
    )? {
        if approved {
            detail.approved_scopes.push(settings);
        } else {
            detail.pending_bypass.insert(id, settings);
        }
    }
    detail.outstanding = outstanding(
        db,
        run_id,
        detail.summary.status,
        detail.summary.archived_at.is_some(),
    )?;
    Ok(Some(detail))
}

pub(super) fn pending_stop(db: &Connection, run_id: &str, status: RunStatus) -> FaultResult<bool> {
    Ok(matches!(status, RunStatus::Stopped | RunStatus::Failed)
        && db
            .prepare_cached(
                "SELECT 1 FROM turn_evidence t INDEXED BY unresolved_turns
                 CROSS JOIN workflow_attempts a INDEXED BY turn_subscribers
                 WHERE t.outcome IS NULL AND t.detached=0
                   AND t.chat_id=a.chat_id AND t.turn_id=a.accepted_turn
                   AND a.run_id=?
                   AND json_extract(a.receipt_json,'$.delivery')='started' LIMIT 1",
            )?
            .exists([run_id])?)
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
    let unknown = count(UNRESOLVED)?;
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
            && !pending_stop(db, run_id, status)?
            && claimed == 0
            && (status == RunStatus::Abandoned || unknown == 0),
        can_abandon: db
            .prepare_cached(&format!(
                "SELECT 1 FROM workflow_attempts WHERE run_id=? AND ({}) LIMIT 1",
                can_abandon_sql()
            ))?
            .exists([run_id])?,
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
            "SELECT sequence,summary_json FROM workflow_runs WHERE archived = ?1 AND sequence < ?2{clause}
             ORDER BY sequence DESC LIMIT ?3"
        ),
        &parameters[..if origin.is_some() { 4 } else { 3 }],
        |row| Ok((uint(row,0)?,json_column(row,1)?)),
    )?;
    Ok(page(items))
}

pub(crate) fn claimed_attempts(db: &Connection, run_id: &str) -> FaultResult<Vec<AttemptRef>> {
    run_attempts(db, run_id, "status = 'claimed'")
}

fn outstanding_unknown_attempts(db: &Connection, run_id: &str) -> FaultResult<Vec<AttemptRef>> {
    run_attempts(db, run_id, OUTSTANDING_UNKNOWN)
}

pub(super) const UNRESOLVED: &str = "((status='unknown' AND late_outcome_json IS NULL)
    OR EXISTS(SELECT 1 FROM turn_evidence t
        WHERE t.chat_id=workflow_attempts.chat_id AND t.turn_id=accepted_turn AND t.uncertain=1))";

pub(super) fn can_abandon_sql() -> String {
    format!(
        "EXISTS(SELECT 1 FROM execution_state e WHERE e.id=workflow_attempts.run_id
        AND e.archived=0 AND e.status IN ('active','stopped','completed','failed','blocked'))
        AND ({UNRESOLVED} OR (status='failed' AND EXISTS(SELECT 1 FROM workflow_operations o
            WHERE o.id=workflow_attempts.operation_id AND o.kind='get_turn'
              AND o.status='failed' AND o.attempts=workflow_attempts.number)))"
    )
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
        &format!(
            "UPDATE execution_state SET report_claimed=CASE WHEN status='active' THEN 0 ELSE report_claimed END, status = ?, {column} = ?, updated_at = ? WHERE id = ?"
        ),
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
            RunStatus::Active | RunStatus::Failed => {
                let status = if state.status == RunStatus::Failed {
                    if outstanding(db, &request.run_id, state.status, false)?.can_archive {
                        return Err(conflict("The run has already settled."));
                    }
                    RunStatus::Failed
                } else {
                    RunStatus::Stopped
                };
                let mark = RunMark {
                    actor: request.receipt.actor.clone(),
                    at: now.to_owned(),
                };
                set_status(db, &request.run_id, status, "stopped_json", &mark)?;
                fence_pending(db, &request.run_id)?;
                super::journal::turns::detach(db, &request.run_id, RunStatus::Stopped, now)?;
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
            RunStatus::Completed | RunStatus::Abandoned => {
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
        if state.journal_version != request.expected_version {
            return Err(stale_version(
                request.expected_version,
                state.journal_version,
            ));
        }
        let outstanding = db
            .prepare_cached(&format!(
                "SELECT 1 FROM workflow_attempts
                 WHERE run_id = ? AND operation_id = ? AND number = ? AND ({})",
                can_abandon_sql()
            ))?
            .exists(params![
                request.run_id,
                request.operation_id,
                request.attempt
            ])?;
        if !outstanding {
            return Err(conflict("The attempt is not eligible for abandonment."));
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
        super::journal::turns::detach(db, &request.run_id, RunStatus::Abandoned, now)?;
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
    children: Option<Vec<String>>,
    now: &str,
) -> FaultResult<ArchivedRun> {
    with_receipt(db, &request.receipt, || {
        let state = run_state(db, &request.run_id)?;
        let outstanding = outstanding(db, &request.run_id, state.status, state.archived)?;
        if !outstanding.can_archive {
            return Err(conflict(if state.archived {
                "The run is already archived."
            } else if state.status == RunStatus::Active {
                "Stop the run before archiving it."
            } else if outstanding.claimed_attempts > 0 {
                "A live workflow attempt must settle before the run can be archived."
            } else {
                "Reconcile or abandon attempts with unknown outcomes before archiving the run."
            }));
        }
        mark_archived(db, changes, &request.run_id, &request.receipt.actor, now)?;
        Ok(ArchivedRun {
            pending_archive: children.map(|ids| (request.run_id.clone(), ids)),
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

pub(super) fn mark_archived(
    db: &Connection,
    changes: &mut Changes,
    run_id: &str,
    actor: &str,
    now: &str,
) -> FaultResult<()> {
    let mark = RunMark {
        actor: actor.to_owned(),
        at: now.to_owned(),
    };
    db.prepare_cached(
        "UPDATE execution_state SET archived = 1, archived_json = ?, updated_at = ? WHERE id = ?",
    )?
    .execute(params![serde_json::to_string(&mark)?, now, run_id])?;
    changes.references(db, run_id)?;
    Ok(())
}

pub(crate) fn rename_run(db: &Connection, request: &RenameRunRequest) -> FaultResult<RenamedRun> {
    with_receipt(db, &request.receipt, || {
        validation::id("runId", &request.run_id)?;
        let name = request.name.trim();
        validation::name("name", name)?;
        let current: String = db
            .prepare_cached("SELECT name FROM execution_state WHERE id = ?1")?
            .query_row([request.run_id.as_str()], |row| row.get(0))
            .optional()?
            .ok_or_else(|| not_found("The workflow run does not exist."))?;
        if current != name {
            db.prepare_cached("UPDATE execution_state SET name = ?1 WHERE id = ?2")?
                .execute(params![name, request.run_id])?;
        }
        Ok(RenamedRun {
            name: name.to_owned(),
        })
    })
}
