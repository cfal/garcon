pub(super) mod turns;
use std::collections::{HashMap, HashSet};

use garcon_contract::{
    garcon_workflow_signal::{
        WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES, WORKFLOW_SIGNALS_PER_MESSAGE_MAX, is_item_key,
        is_signal_name,
    },
    workflow_workspace::{WORKFLOW_SCHEDULE_ACTION_ID, WORKFLOW_STOP_ACTION_ID},
    workflows::{
        WORKFLOW_INPUT_JSON_MAX_BYTES, WorkflowAction, WorkflowActionKind, WorkflowCause,
        WorkflowData, WorkflowDiagnostic, WorkflowOperationKind, WorkflowOperationStatus,
        WorkflowSeverity, check_workflow_record, validate_workflow_decision, workflow_data_digest,
    },
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    codes::{
        attempt_status, operation_origin, read_attempt_status, read_operation_kind,
        read_operation_origin, read_operation_status, run_status,
    },
    definitions::{lower, page},
    errors::{FaultResult, conflict, invalid, limit_reached, not_found, stale_version},
    identity::{branch_key, checkpoint_id, occurrence_id, operation_id},
    limits::{
        JOURNAL_PAGE_BYTES, JOURNAL_PAGE_ROWS, MAX_ATTEMPT_SIGNAL_BYTES,
        MAX_ATTEMPTS_PER_OPERATION, MAX_BRANCH_DEPTH, MAX_COMMIT_ENTRIES, MAX_PENDING_BYTES,
        MAX_RUN_OPERATIONS, MAX_RUN_SIGNALS, PAGE_SIZE, PENDING_ENTRY_BYTES,
    },
    receipts::with_receipt,
    records::{
        AddItemRequest, AddOperationRequest, AttemptOutcome, AttemptRecord, AttemptRef,
        AttemptReservation, AttemptStatus, BudgetProbe, Checkpoint, CheckpointCapture,
        CheckpointSource, ClaimOutcome, ClaimRequest, CloseIntakeRequest, CommitOutcome,
        ConfirmLinkRequest, Cursor, DecideRequest, Decided, IntakeClosed, JournalCommit,
        JournalEvent, JournalEventKind, JournalPage, LinkedOperation, NewDelivery, NewOperation,
        OperationAdded, OperationOrigin, OperationRecord, Page, PendingDecision, ReconcileRequest,
        RetryAdmitted, RetryRequest, RunPageRecord, RunStatus, RunTerminal, SettleOutcome,
        SettleRequest, Settlement, SignalBatchRequest, SignalOutcome, SignalRequest, SignalSource,
        WorkspaceAttemptRef, WorkspaceClaimOutcome, WorkspaceSettlementRequest,
    },
    runs::{RunState, TOTAL_SCOPE, fence_pending, run_state},
    store::{
        Changes, Int, RESERVATION_COLUMNS, append_event, json_column, optional_json_column,
        optional_reservation, optional_uint, reservation, rows, stored_json, uint,
    },
    timers, validation, workspace,
};

struct OperationState {
    kind: WorkflowOperationKind,
    status: WorkflowOperationStatus,
    action_id: String,
    attempts: u32,
}

impl OperationState {
    fn uses_launch_budget(&self) -> bool {
        self.kind.launches()
            || (self.kind == WorkflowOperationKind::Workspace
                && self.action_id == WORKFLOW_SCHEDULE_ACTION_ID)
    }

    fn next_attempt(&self) -> FaultResult<u32> {
        if self.attempts >= MAX_ATTEMPTS_PER_OPERATION {
            return Err(limit_reached(format!(
                "An operation is limited to {MAX_ATTEMPTS_PER_OPERATION} attempts."
            )));
        }
        Ok(self.attempts + 1)
    }
}

fn operation_state(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
) -> FaultResult<OperationState> {
    db.prepare_cached(
        "SELECT kind, status, action_id, attempts FROM workflow_operations WHERE run_id = ? AND id = ?",
    )?
    .query_row([run_id, operation_id], |row| {
        Ok(OperationState {
            kind: read_operation_kind(row, 0)?,
            status: read_operation_status(row, 1)?,
            action_id: row.get(2)?,
            attempts: row.get(3)?,
        })
    })
    .optional()?
    .ok_or_else(|| not_found("The workflow operation does not exist."))
}

pub(super) fn set_operation_status(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    status: WorkflowOperationStatus,
) -> FaultResult<()> {
    let changed = db.prepare_cached("UPDATE workflow_operations SET status = ?1 WHERE run_id = ?2 AND id = ?3 AND status<>?1")?
        .execute(params![status.as_str(), run_id, operation_id])?;
    if changed != 0
        && matches!(
            status,
            WorkflowOperationStatus::Failed
                | WorkflowOperationStatus::Unknown
                | WorkflowOperationStatus::BudgetLimited
        )
    {
        db.execute("UPDATE execution_state SET report_claimed=0 WHERE id=? AND status='active' AND report_claimed=1",[run_id])?;
    }
    Ok(())
}

fn attempt_state(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    number: u32,
) -> FaultResult<AttemptStatus> {
    db.prepare_cached(
        "SELECT status FROM workflow_attempts WHERE run_id = ? AND operation_id = ? AND number = ?",
    )?
    .query_row(params![run_id, operation_id, number], |row| {
        read_attempt_status(row, 0)
    })
    .optional()?
    .ok_or_else(|| not_found("The workflow attempt does not exist."))
}

enum Recorded {
    Same,
    Differs,
    Absent,
}

fn recorded_operation(
    db: &Connection,
    run_id: &str,
    operation: &NewOperation,
    encoded: &EncodedOperation,
) -> FaultResult<Recorded> {
    let existing: Option<(String, String, u32, String, String, Option<String>)> = db
        .prepare_cached(
            "SELECT id, action_id, occurrence, kind, intent_digest,
               CASE WHEN kind IN ('timer','workspace') THEN data_json END FROM workflow_operations
             WHERE run_id = ? AND branch_key = ? AND sequence = ?",
        )?
        .query_row(
            params![
                run_id,
                branch_key(&operation.branch_path),
                operation.sequence
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    Ok(match existing {
        None => Recorded::Absent,
        Some((id, action, occurrence, kind, digest, data))
            if id == operation.id
                && action == operation.action_id
                && occurrence == operation.occurrence
                && kind == operation.kind.as_str()
                && digest == operation.intent_digest
                && data.as_deref().is_none_or(|data| data == encoded.data) =>
        {
            Recorded::Same
        }
        Some(_) => Recorded::Differs,
    })
}

fn validate_operation(run_id: &str, operation: &NewOperation) -> FaultResult<EncodedOperation> {
    if operation.branch_path.len() > MAX_BRANCH_DEPTH {
        return Err(limit_reached(format!(
            "A branch path is limited to {MAX_BRANCH_DEPTH} segments."
        )));
    }
    for segment in &operation.branch_path {
        validation::branch_segment(segment)?;
    }
    validation::id("actionId", &operation.action_id)?;
    validation::id("intentDigest", &operation.intent_digest)?;
    if operation.id != operation_id(run_id, &operation.branch_path, operation.sequence) {
        return Err(invalid(
            "The operation ID does not match its run and replay position.",
        ));
    }
    if (operation.kind == WorkflowOperationKind::Fork) != operation.fork_source.is_some() {
        return Err(invalid("Only a fork operation names a checkpoint source."));
    }
    Ok(EncodedOperation {
        data: validation::data("data", &operation.data)?,
        causes: validation::payload("causes", &operation.causes)?,
        source: operation
            .source
            .as_ref()
            .map(|source| validation::payload("source", source))
            .transpose()?,
    })
}

struct EncodedOperation {
    data: String,
    causes: String,
    source: Option<String>,
}

impl EncodedOperation {
    fn bytes(&self) -> u64 {
        (self.data.len() + self.causes.len() + self.source.as_ref().map_or(0, String::len)) as u64
    }
}

pub(crate) fn commit(
    db: &Connection,
    run_id: &str,
    commit: &JournalCommit,
    now: &str,
) -> FaultResult<CommitOutcome> {
    let state = run_state(db, run_id)?;
    state.require_admitting()?;
    if state.journal_version != commit.expected_version {
        return Err(stale_version(
            commit.expected_version,
            state.journal_version,
        ));
    }
    if commit.operations.len() + commit.subscriptions.len() + commit.deliveries.len()
        > MAX_COMMIT_ENTRIES
    {
        return Err(limit_reached(format!(
            "A journal commit is limited to {MAX_COMMIT_ENTRIES} entries."
        )));
    }
    let mut positions = HashSet::new();
    let mut fresh = Vec::new();
    for operation in &commit.operations {
        let encoded = validate_operation(run_id, operation)?;
        if !positions.insert((branch_key(&operation.branch_path), operation.sequence)) {
            return Err(invalid("A commit names the same replay position twice."));
        }
        match recorded_operation(db, run_id, operation, &encoded)? {
            Recorded::Same => {}
            Recorded::Differs => return fail_on_mismatch(db, run_id, &operation.id, now),
            Recorded::Absent => fresh.push((operation, encoded)),
        }
    }
    let mut deliveries = Vec::with_capacity(commit.deliveries.len());
    let mut named = HashMap::new();
    for delivery in &commit.deliveries {
        let key = (
            &delivery.producer_operation_id,
            &delivery.signal_id,
            &delivery.item_key,
            &delivery.subscription_id,
        );
        match named.insert(key, &delivery.operation_id) {
            Some(previous) if previous == &delivery.operation_id => continue,
            Some(_) => {
                return Err(invalid("A commit assigns one delivery to two operations."));
            }
            None => {}
        }
        match assigned_delivery(db, run_id, delivery)? {
            Some(assigned) if assigned == delivery.operation_id => {
                deliveries.push((delivery, true))
            }
            Some(_) => return fail_on_mismatch(db, run_id, &delivery.operation_id, now),
            None => deliveries.push((delivery, false)),
        }
    }
    let mut bytes: u64 = db.query_row(
        "SELECT journal_bytes FROM execution_state WHERE id = ?",
        [run_id],
        |row| uint(row, 0),
    )?;
    let (count, mut ordinal): (u64, u64) = db.query_row(
        "SELECT count(*), coalesce(max(ordinal), 0) FROM workflow_operations WHERE run_id = ?",
        [run_id],
        |row| Ok((uint(row, 0)?, uint(row, 1)?)),
    )?;
    if count + fresh.len() as u64 > MAX_RUN_OPERATIONS {
        return Err(limit_reached(format!(
            "A run is limited to {MAX_RUN_OPERATIONS} operations."
        )));
    }
    let version = state.journal_version + 1;
    let mut admitted = Vec::new();
    for (operation, encoded) in fresh {
        ordinal += 1;
        bytes += encoded.bytes();
        insert_operation(
            db,
            run_id,
            operation,
            encoded,
            ordinal,
            version,
            OperationOrigin::Program,
        )?;
        admitted.push(operation.id.clone());
    }
    let mut changed = !admitted.is_empty();
    for subscription in &commit.subscriptions {
        validation::id("signalId", &subscription.signal_id)?;
        validation::id("subscriptionId", &subscription.subscription_id)?;
        if db
            .prepare_cached(
                "SELECT 1 FROM workflow_subscriptions WHERE run_id = ? AND producer_operation_id = ?
                 AND signal_id = ? AND subscription_id = ?",
            )?
            .exists(params![
                run_id,
                subscription.producer_operation_id,
                subscription.signal_id,
                subscription.subscription_id
            ])?
        {
            continue;
        }
        let producer = operation_state(db, run_id, &subscription.producer_operation_id)?;
        if matches!(
            producer.kind,
            WorkflowOperationKind::Timer
                | WorkflowOperationKind::Workspace
                | WorkflowOperationKind::StartAgent
                | WorkflowOperationKind::GetTurn
                | WorkflowOperationKind::ResumeAgent
        ) {
            return Err(invalid(
                "Only managed producers can have signal subscriptions.",
            ));
        }
        if producer.attempts != 0 || producer.status != WorkflowOperationStatus::Pending {
            return Err(conflict(
                "Subscriptions must be registered before their producer is dispatched.",
            ));
        }
        db.prepare_cached(
            "INSERT OR IGNORE INTO workflow_intakes (run_id, producer_operation_id, signal_id) VALUES (?, ?, ?)",
        )?
        .execute(params![
            run_id,
            subscription.producer_operation_id,
            subscription.signal_id
        ])?;
        db.prepare_cached("INSERT INTO workflow_subscriptions VALUES (?, ?, ?, ?)")?
            .execute(params![
                run_id,
                subscription.producer_operation_id,
                subscription.signal_id,
                subscription.subscription_id
            ])?;
        changed = true;
    }
    for (delivery, assigned) in deliveries {
        if assigned {
            continue;
        }
        let signal_known = db
            .prepare_cached(
                "SELECT 1 FROM workflow_signals WHERE run_id = ? AND producer_operation_id = ?
                 AND signal_id = ? AND item_key = ?",
            )?
            .exists(params![
                run_id,
                delivery.producer_operation_id,
                delivery.signal_id,
                delivery.item_key
            ])?;
        let subscribed = db
            .prepare_cached(
                "SELECT 1 FROM workflow_subscriptions WHERE run_id = ? AND producer_operation_id = ?
                 AND signal_id = ? AND subscription_id = ?",
            )?
            .exists(params![
                run_id,
                delivery.producer_operation_id,
                delivery.signal_id,
                delivery.subscription_id
            ])?;
        if !signal_known || !subscribed {
            return Err(invalid(
                "A delivery must name an accepted signal and a registered subscription.",
            ));
        }
        operation_state(db, run_id, &delivery.operation_id)?;
        db.prepare_cached("INSERT INTO workflow_deliveries VALUES (?, ?, ?, ?, ?, ?)")?
            .execute(params![
                run_id,
                delivery.producer_operation_id,
                delivery.signal_id,
                delivery.item_key,
                delivery.subscription_id,
                delivery.operation_id
            ])?;
        changed = true;
    }
    if !admitted.is_empty() {
        validation::journal_bytes(bytes)?;
    }
    let mut status = RunStatus::Active;
    if let Some(terminal) = &commit.terminal {
        if matches!(terminal, RunTerminal::Completed { .. }) && run_only_unsettled(db, run_id)? {
            return Err(conflict(
                "The run cannot finish while run-only operations are unsettled.",
            ));
        }
        let text = validation::payload("terminal", terminal)?;
        bytes += text.len() as u64;
        status = match terminal {
            RunTerminal::Completed { .. } => RunStatus::Completed,
            RunTerminal::Failed { .. } => RunStatus::Failed,
        };
        db.prepare_cached(
            "UPDATE execution_state SET report_claimed=0, terminal_json = ? WHERE id = ?",
        )?
        .execute(params![text, run_id])?;
        fence_pending(db, run_id)?;
        turns::detach(db, run_id, status, now)?;
        changed = true;
    }
    if !changed {
        return Ok(CommitOutcome::Committed {
            version: state.journal_version,
            admitted,
        });
    }
    db.prepare_cached(
        "UPDATE execution_state SET status = ?, journal_version = ?, journal_bytes = ?, updated_at = ?
         WHERE id = ?",
    )?
    .execute(params![run_status(status), Int(version), Int(bytes), now, run_id])?;
    Ok(CommitOutcome::Committed { version, admitted })
}

fn assigned_delivery(
    db: &Connection,
    run_id: &str,
    delivery: &NewDelivery,
) -> FaultResult<Option<String>> {
    Ok(db
        .prepare_cached(
            "SELECT operation_id FROM workflow_deliveries WHERE run_id = ? AND producer_operation_id = ?
             AND signal_id = ? AND item_key = ? AND subscription_id = ?",
        )?
        .query_row(
            params![
                run_id,
                delivery.producer_operation_id,
                delivery.signal_id,
                delivery.item_key,
                delivery.subscription_id
            ],
            |row| row.get(0),
        )
        .optional()?)
}

fn run_only_unsettled(db: &Connection, run_id: &str) -> FaultResult<bool> {
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM workflow_operations WHERE run_id = ? AND origin = 'run-only'
             AND status IN ('pending','running','unknown','budget-limited') LIMIT 1",
        )?
        .exists([run_id])?)
}

fn insert_operation(
    db: &Connection,
    run_id: &str,
    operation: &NewOperation,
    encoded: EncodedOperation,
    ordinal: u64,
    version: u64,
    origin: OperationOrigin,
) -> FaultResult<()> {
    if operation.kind == WorkflowOperationKind::Workspace {
        workspace::call(&operation.action_id, &encoded.data)?;
    }
    if let Some(source) = &operation.fork_source
        && checkpoint(db, run_id, source)?.is_none()
    {
        return Err(invalid("The fork source is not a checkpoint of this run."));
    }
    db.prepare_cached(
        "INSERT INTO workflow_operations (run_id, id, ordinal, branch_key, sequence, action_id,
           occurrence, kind, origin, status, intent_digest, data_json, fork_source, causes_json,
           source_json, attempts, created_version)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, ?, 0, ?)",
    )?
    .execute(params![
        run_id,
        operation.id,
        Int(ordinal),
        branch_key(&operation.branch_path),
        operation.sequence,
        operation.action_id,
        operation.occurrence,
        operation.kind.as_str(),
        operation_origin(origin),
        operation.intent_digest,
        encoded.data,
        operation.fork_source,
        encoded.causes,
        encoded.source,
        Int(version)
    ])?;
    if operation.kind == WorkflowOperationKind::Timer {
        timers::register(db, run_id, &operation.id, timers::intent(&operation.data)?)?;
    }
    Ok(())
}

pub(crate) fn add_operation(
    db: &Connection,
    request: &AddOperationRequest,
    now: &str,
) -> FaultResult<OperationAdded> {
    with_receipt(db, &request.receipt, || {
        let state = run_state(db, &request.run_id)?;
        state.require_admitting()?;
        let cause = operation_state(db, &request.run_id, &request.cause_operation_id)?;
        if cause.status != WorkflowOperationStatus::Completed {
            return Err(conflict(
                "A run-only operation must follow a completed operation.",
            ));
        }
        let operation = &request.operation;
        if matches!(
            operation.kind,
            WorkflowOperationKind::Timer
                | WorkflowOperationKind::Workspace
                | WorkflowOperationKind::StartAgent
                | WorkflowOperationKind::GetTurn
                | WorkflowOperationKind::ResumeAgent
        ) {
            return Err(invalid("This operation must come from the pinned program."));
        }
        let cited = WorkflowCause::Completion {
            operation_id: request.cause_operation_id.clone(),
        };
        if !operation.causes.contains(&cited) {
            return Err(invalid(
                "A run-only operation must cite its causal operation.",
            ));
        }
        let encoded = validate_operation(&request.run_id, operation)?;
        if !matches!(
            recorded_operation(db, &request.run_id, operation, &encoded)?,
            Recorded::Absent
        ) {
            return Err(conflict("This replay position is already recorded."));
        }
        let (count, ordinal): (u64, u64) = db.query_row(
            "SELECT count(*), coalesce(max(ordinal), 0) FROM workflow_operations WHERE run_id = ?",
            [&request.run_id],
            |row| Ok((uint(row, 0)?, uint(row, 1)?)),
        )?;
        if count >= MAX_RUN_OPERATIONS {
            return Err(limit_reached(format!(
                "A run is limited to {MAX_RUN_OPERATIONS} operations."
            )));
        }
        if operation.kind == WorkflowOperationKind::Shell
            && encoded.data.len() > WORKFLOW_INPUT_JSON_MAX_BYTES
        {
            return Err(limit_reached(format!(
                "Shell input exceeds {WORKFLOW_INPUT_JSON_MAX_BYTES} UTF-8 bytes of JSON."
            )));
        }
        let charged = encoded.bytes();
        insert_operation(
            db,
            &request.run_id,
            operation,
            encoded,
            ordinal + 1,
            state.journal_version + 1,
            OperationOrigin::RunOnly,
        )?;
        db.prepare_cached(
            "UPDATE execution_state SET journal_bytes = journal_bytes + ? WHERE id = ?",
        )?
        .execute(params![Int(charged), request.run_id])?;
        let (sequence, version) = append_event(
            db,
            &request.run_id,
            now,
            Some(&operation.id),
            &JournalEventKind::OperationAdded {
                operation_id: operation.id.clone(),
                cause_operation_id: request.cause_operation_id.clone(),
                actor: request.receipt.actor.clone(),
            },
            true,
        )?;
        Ok(OperationAdded {
            operation_id: operation.id.clone(),
            sequence,
            version,
        })
    })
}

fn fail_on_mismatch(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    now: &str,
) -> FaultResult<CommitOutcome> {
    let terminal = RunTerminal::Failed {
        diagnostic: WorkflowDiagnostic {
            severity: WorkflowSeverity::Error,
            code: "journal-mismatch".into(),
            message: "Re-evaluation produced a different operation at a recorded position.".into(),
            source: None,
        },
    };
    fence_pending(db, run_id)?;
    db.prepare_cached(
        "UPDATE execution_state SET report_claimed=0, status = 'failed', terminal_json = ?,
           journal_version = journal_version + 1, updated_at = ? WHERE id = ?",
    )?
    .execute(params![serde_json::to_string(&terminal)?, now, run_id])?;
    turns::detach(db, run_id, RunStatus::Failed, now)?;
    Ok(CommitOutcome::Mismatch {
        version: run_state(db, run_id)?.journal_version,
        operation_id: operation_id.to_owned(),
    })
}

fn budget_scopes(
    db: &Connection,
    run_id: &str,
    action_id: &str,
) -> FaultResult<Vec<(String, u32, u32)>> {
    rows(
        db,
        "SELECT scope, launch_limit, used FROM workflow_budgets WHERE run_id = ? AND scope IN (?, ?)",
        [run_id, TOTAL_SCOPE, action_id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, u32>(2)?,
            ))
        },
    )
}

fn exhausted(scopes: &[(String, u32, u32)]) -> bool {
    scopes.iter().any(|(_, limit, used)| used >= limit)
}

fn charge(db: &Connection, run_id: &str, action_id: &str) -> FaultResult<bool> {
    let scopes = budget_scopes(db, run_id, action_id)?;
    if exhausted(&scopes) {
        return Ok(false);
    }
    for (scope, ..) in scopes {
        db.prepare_cached(
            "UPDATE workflow_budgets SET used = used + 1 WHERE run_id = ? AND scope = ?",
        )?
        .execute([run_id, &scope])?;
    }
    Ok(true)
}

pub(crate) fn limit_if_exhausted(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
) -> FaultResult<BudgetProbe> {
    run_state(db, run_id)?.require_admitting()?;
    let operation = operation_state(db, run_id, operation_id)?;
    if !operation.uses_launch_budget() {
        return Err(invalid("Only managed launches use the launch budget."));
    }
    if !matches!(
        operation.status,
        WorkflowOperationStatus::Pending | WorkflowOperationStatus::BudgetLimited
    ) {
        return Ok(BudgetProbe::Moved {
            operation_id: operation_id.to_owned(),
            status: operation.status,
        });
    }
    let limited = exhausted(&budget_scopes(db, run_id, &operation.action_id)?);
    let status = if limited {
        WorkflowOperationStatus::BudgetLimited
    } else {
        WorkflowOperationStatus::Pending
    };
    if operation.status != status {
        set_operation_status(db, run_id, operation_id, status)?;
    }
    let operation_id = operation_id.to_owned();
    Ok(if limited {
        BudgetProbe::Limited { operation_id }
    } else {
        BudgetProbe::Available { operation_id }
    })
}

fn claim_attempt(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    operation: &OperationState,
    reservation: Option<&AttemptReservation>,
    now: &str,
) -> FaultResult<Option<u32>> {
    if operation.status != WorkflowOperationStatus::Pending {
        return Err(conflict("The operation is not waiting for dispatch."));
    }
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM bypass_scopes WHERE operation_id=? AND approved=0)",
        [operation_id],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(conflict("Waiting for bypass approval."));
    }
    let number = operation.next_attempt()?;
    if operation.uses_launch_budget() && !charge(db, run_id, &operation.action_id)? {
        set_operation_status(
            db,
            run_id,
            operation_id,
            WorkflowOperationStatus::BudgetLimited,
        )?;
        return Ok(None);
    }
    db.prepare_cached(
        "INSERT INTO workflow_attempts (run_id, operation_id, number, status, executor_id, chat_id,
           request_id, turn_id, client_message_id, chat_confirmed, claimed_at)
         VALUES (?, ?, ?, 'claimed', ?, ?, ?, ?, ?, 0, ?)",
    )?
    .execute(params![
        run_id,
        operation_id,
        number,
        reservation.map(|r| &r.executor_id),
        reservation.and_then(|r| r.chat_id.as_deref()),
        reservation.map(|r| &r.request_id),
        reservation.map(|r| &r.turn_id),
        reservation.map(|r| &r.client_message_id),
        now
    ])?;
    db.prepare_cached(
        "UPDATE workflow_operations SET status = 'running', attempts = ? WHERE run_id = ? AND id = ?",
    )?
    .execute(params![number, run_id, operation_id])?;
    Ok(Some(number))
}

pub(crate) fn refuse_operation(
    db: &Connection,
    changes: &mut Changes,
    run_id: &str,
    operation_id: &str,
    reason: String,
    now: &str,
) -> FaultResult<()> {
    run_state(db, run_id)?.require_admitting()?;
    let operation = operation_state(db, run_id, operation_id)?;
    if !operation.kind.launches() && operation.kind != WorkflowOperationKind::GetTurn {
        return Err(invalid("Expected a managed launch or turn read."));
    }
    if let Some(attempt) = claim_attempt(db, run_id, operation_id, &operation, None, now)? {
        record_settlement(
            db,
            changes,
            SettlementTarget {
                key: (run_id, operation_id, attempt),
                kind: operation.kind,
                fenced: false,
            },
            &Settlement::Failed { reason },
            SettlementSource::Refusal,
            now,
        )?;
    }
    Ok(())
}

pub(crate) fn claim(
    db: &Connection,
    changes: &mut Changes,
    request: &ClaimRequest,
    now: &str,
) -> FaultResult<ClaimOutcome> {
    run_state(db, &request.run_id)?.require_admitting()?;
    validation::id("executorId", &request.reservation.executor_id)?;
    validation::id("requestId", &request.reservation.request_id)?;
    validation::id("turnId", &request.reservation.turn_id)?;
    validation::id("clientMessageId", &request.reservation.client_message_id)?;
    if let Some(chat) = &request.reservation.chat_id {
        validation::id("chatId", chat)?;
    }
    let operation = operation_state(db, &request.run_id, &request.operation_id)?;
    if !operation.kind.launches() {
        return Err(invalid("The operation does not dispatch a managed launch."));
    }
    let Some(number) = claim_attempt(
        db,
        &request.run_id,
        &request.operation_id,
        &operation,
        Some(&request.reservation),
        now,
    )?
    else {
        return Ok(ClaimOutcome::BudgetLimited {
            operation_id: request.operation_id.clone(),
        });
    };
    changes.references(db, &request.run_id)?;
    Ok(ClaimOutcome::Claimed {
        attempt: AttemptRef {
            run_id: request.run_id.clone(),
            operation_id: request.operation_id.clone(),
            number,
            reservation: request.reservation.clone(),
        },
    })
}

pub(crate) fn confirm_link(
    db: &Connection,
    changes: &mut Changes,
    request: &ConfirmLinkRequest,
) -> FaultResult<()> {
    validation::id("chatId", &request.chat_id)?;
    if !operation_state(db, &request.run_id, &request.operation_id)?
        .kind
        .launches()
    {
        return Err(invalid("Only a managed launch can confirm a chat link."));
    }
    attempt_state(db, &request.run_id, &request.operation_id, request.attempt)?;
    let reserved: Option<String> = db
        .prepare_cached(
            "SELECT chat_id FROM workflow_attempts WHERE run_id = ? AND operation_id = ? AND number = ?",
        )?
        .query_row(
            params![request.run_id, request.operation_id, request.attempt],
            |row| row.get(0),
        )?;
    if reserved
        .as_ref()
        .is_some_and(|chat| chat != &request.chat_id)
    {
        return Err(conflict("The attempt reserved a different chat."));
    }
    db.prepare_cached(
        "UPDATE workflow_attempts SET chat_id = ?, chat_confirmed = 1
         WHERE run_id = ? AND operation_id = ? AND number = ?",
    )?
    .execute(params![
        request.chat_id,
        request.run_id,
        request.operation_id,
        request.attempt
    ])?;
    if reserved.is_none() {
        changes.references(db, &request.run_id)?;
    }
    Ok(())
}

pub(crate) fn claim_workspace(
    db: &Connection,
    run_id: String,
    operation_id: String,
    expected_action_id: &str,
    now: &str,
) -> FaultResult<WorkspaceClaimOutcome> {
    run_state(db, &run_id)?.require_admitting()?;
    let operation = operation_state(db, &run_id, &operation_id)?;
    if operation.kind != WorkflowOperationKind::Workspace {
        return Err(invalid("The operation is not a controller workspace call."));
    }
    if operation.action_id != expected_action_id {
        return Err(invalid(
            "The workspace claim does not match the recorded action.",
        ));
    }
    let Some(number) = claim_attempt(db, &run_id, &operation_id, &operation, None, now)? else {
        return Ok(WorkspaceClaimOutcome::BudgetLimited);
    };
    Ok(WorkspaceClaimOutcome::Claimed(WorkspaceAttemptRef {
        run_id,
        operation_id,
        number,
    }))
}

pub(crate) fn settle_workspace(
    db: &Connection,
    changes: &mut Changes,
    request: &WorkspaceSettlementRequest,
    now: &str,
) -> FaultResult<SettleOutcome> {
    let state = run_state(db, &request.run_id)?;
    let key = (
        request.run_id.as_str(),
        request.operation_id.as_str(),
        request.attempt,
    );
    let operation = operation_state(db, key.0, key.1)?;
    if operation.kind != WorkflowOperationKind::Workspace {
        return Err(invalid("The operation is not a controller workspace call."));
    }
    let status = attempt_state(db, key.0, key.1, key.2)?;
    if !matches!(status, AttemptStatus::Claimed | AttemptStatus::Unknown) {
        return Ok(SettleOutcome::AlreadySettled { status });
    }
    let encoded: String = db
        .prepare_cached("SELECT data_json FROM workflow_operations WHERE run_id = ? AND id = ?")?
        .query_row([key.0, key.1], |row| row.get(0))?;
    let call = workspace::call(&operation.action_id, &encoded)?;
    if let Some(actual) = request.result.ticket_store_id() {
        let expected: Option<String> = db.prepare_cached(
            "SELECT json_extract(snapshot_json, '$.ticketStoreId') FROM execution_state WHERE id=?",
        )?.query_row([key.0], |row| row.get(0))?;
        if expected.as_deref() != Some(actual) {
            return Err(invalid(
                "The ticket result does not match the run's pinned ticket store.",
            ));
        }
    }
    let settlement = workspace::settlement(&call, request)?;
    let target = SettlementTarget {
        key,
        kind: operation.kind,
        fenced: state.archived || state.status != RunStatus::Active,
    };
    if request.result.has_uncertain_effect() {
        if status == AttemptStatus::Unknown {
            return Ok(SettleOutcome::AlreadySettled { status });
        }
        let reason = "The workspace effect is uncertain.";
        finish_attempt(db, key, AttemptStatus::Unknown, Some(reason), now)?;
        let operation_status = if target.fenced {
            WorkflowOperationStatus::Stopped
        } else {
            WorkflowOperationStatus::Unknown
        };
        set_operation_status(db, key.0, key.1, operation_status)?;
        let (_, version) = append_event(
            db,
            key.0,
            now,
            Some(key.1),
            &JournalEventKind::Unknown {
                turn: None,
                operation_id: key.1.into(),
                attempt: key.2,
                reason: reason.into(),
                workspace_result: Some(request.result.clone()),
            },
            false,
        )?;
        return if target.fenced {
            Ok(SettleOutcome::RecordedLate)
        } else {
            Ok(SettleOutcome::Recorded {
                version,
                checkpoint_id: None,
            })
        };
    }
    if status == AttemptStatus::Unknown {
        return reconcile_settlement(db, changes, target, &settlement, now);
    }
    if target.fenced {
        return record_fenced_settlement(db, key, &AttemptOutcome::Settled { settlement }, now);
    }
    record_settlement(
        db,
        changes,
        target,
        &settlement,
        SettlementSource::Report,
        now,
    )
}

fn attempt_reservation(
    db: &Connection,
    (run_id, operation_id, number): (&str, &str, u32),
) -> rusqlite::Result<(bool, AttemptReservation)> {
    db.prepare_cached(&format!(
        "SELECT chat_confirmed, {RESERVATION_COLUMNS} FROM workflow_attempts
         WHERE run_id = ? AND operation_id = ? AND number = ?"
    ))?
    .query_row(params![run_id, operation_id, number], |row| {
        Ok((row.get(0)?, reservation(row, 1)?))
    })
}

fn agent_result(
    db: &Connection,
    key: (&str, &str, u32),
    result: &serde_json::Value,
    checkpoint: Option<&CheckpointCapture>,
) -> FaultResult<serde_json::Value> {
    let (confirmed, reserved) = attempt_reservation(db, key)?;
    let chat = reserved
        .chat_id
        .as_deref()
        .filter(|_| confirmed)
        .ok_or_else(|| {
            invalid("A successful workflow agent result requires the exact confirmed chat.")
        })?;
    let capture = checkpoint.ok_or_else(|| {
        invalid("A successful workflow agent result requires the exact checkpoint.")
    })?;
    if capture.chat_id != chat
        || capture.executor_id != reserved.executor_id
        || capture.source_turn_id != reserved.turn_id
        || capture.anchor_ordinal >= capture.ordinal
    {
        return Err(invalid(
            "The checkpoint does not match the confirmed attempt.",
        ));
    }
    let mut fields = result
        .as_object()
        .cloned()
        .ok_or_else(|| invalid("A successful workflow agent result must be a record."))?;
    fields.insert("chat_id".into(), serde_json::Value::String(chat.into()));
    Ok(serde_json::Value::Object(fields))
}

struct SettlementTarget<'a> {
    key: (&'a str, &'a str, u32),
    kind: WorkflowOperationKind,
    fenced: bool,
}

fn settlement_target<'a>(
    db: &Connection,
    state: &RunState,
    key: (&'a str, &'a str, u32),
    settlement: Option<&Settlement>,
) -> FaultResult<SettlementTarget<'a>> {
    let kind = operation_state(db, key.0, key.1)?.kind;
    if kind == WorkflowOperationKind::Workspace
        && matches!(settlement, Some(Settlement::Succeeded { .. }))
    {
        return Err(invalid("Workspace success requires a typed settlement."));
    }
    if let Some(Settlement::Succeeded { result, checkpoint }) = settlement {
        turns::validate_success(db, key, kind, result, checkpoint.as_ref())?;
    }
    let requires_active = matches!(
        kind,
        WorkflowOperationKind::Workspace | WorkflowOperationKind::StartAgent
    );
    let fenced = state.archived
        || state.status == RunStatus::Abandoned
        || (requires_active && state.status != RunStatus::Active);
    Ok(SettlementTarget { key, kind, fenced })
}

enum SettlementSource {
    Refusal,
    Report,
    Reconciliation,
}

fn record_settlement(
    db: &Connection,
    changes: &mut Changes,
    target: SettlementTarget<'_>,
    settlement: &Settlement,
    source: SettlementSource,
    now: &str,
) -> FaultResult<SettleOutcome> {
    let reconciled = matches!(source, SettlementSource::Reconciliation);
    let (run_id, operation_id, number) = target.key;
    let (status, operation, event, reason, checkpoint_id) = match settlement {
        Settlement::Succeeded { result, checkpoint } => {
            validation::payload("result", result)?;
            let result = if turns::confirmed(db, target.key)?.is_none()
                && matches!(
                    target.kind,
                    WorkflowOperationKind::Agent | WorkflowOperationKind::Fork
                ) {
                agent_result(db, target.key, result, checkpoint.as_ref())?
            } else {
                result.clone()
            };
            let checkpoint_id = checkpoint
                .as_ref()
                .map(|capture| mint_checkpoint(db, changes, &target, capture))
                .transpose()?;
            (
                AttemptStatus::Succeeded,
                WorkflowOperationStatus::Completed,
                JournalEventKind::Succeeded {
                    operation_id: operation_id.to_owned(),
                    attempt: number,
                    result,
                    checkpoint_id: checkpoint_id.clone(),
                    reconciled,
                },
                None,
                checkpoint_id,
            )
        }
        Settlement::Failed { reason } => {
            validation::reason(reason)?;
            (
                AttemptStatus::Failed,
                WorkflowOperationStatus::Failed,
                JournalEventKind::Failed {
                    turn: match source {
                        SettlementSource::Refusal => None,
                        _ => turns::observation(db, target.key, target.kind)?,
                    },
                    operation_id: operation_id.to_owned(),
                    attempt: number,
                    reason: reason.clone(),
                    reconciled,
                },
                Some(reason.as_str()),
                None,
            )
        }
    };
    finish_attempt(db, target.key, status, reason, now)?;
    set_operation_status(db, run_id, operation_id, operation)?;
    let (sequence, version) = append_event(db, run_id, now, Some(operation_id), &event, false)?;
    if status == AttemptStatus::Succeeded
        || matches!(event, JournalEventKind::Failed { turn: Some(_), .. })
    {
        db.prepare_cached(
            "UPDATE workflow_operations SET result_sequence = ? WHERE run_id = ? AND id = ?",
        )?
        .execute(params![Int(sequence), run_id, operation_id])?;
    }
    Ok(SettleOutcome::Recorded {
        version,
        checkpoint_id,
    })
}

fn mint_checkpoint(
    db: &Connection,
    changes: &mut Changes,
    target: &SettlementTarget<'_>,
    capture: &CheckpointCapture,
) -> FaultResult<String> {
    let (run_id, operation_id, attempt) = target.key;
    if !matches!(
        target.kind,
        WorkflowOperationKind::Agent
            | WorkflowOperationKind::StartAgent
            | WorkflowOperationKind::ResumeAgent
            | WorkflowOperationKind::Fork
            | WorkflowOperationKind::Workspace
    ) {
        return Err(invalid(
            "Only an agent turn or a workspace capture can supply a checkpoint.",
        ));
    }
    validate_capture(capture)?;
    let id = checkpoint_id(operation_id, attempt);
    db.prepare_cached(
        "INSERT INTO workflow_checkpoints VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )?
    .execute(params![
        run_id,
        id,
        operation_id,
        attempt,
        capture.executor_id,
        capture.chat_id,
        capture.view_id,
        Int(capture.ordinal),
        capture.source_turn_id,
        Int(capture.anchor_ordinal),
        capture.agent_ownership_epoch,
        serde_json::to_string(&capture.route)?
    ])?;
    changes.references(db, run_id)?;
    Ok(id)
}

fn finish_attempt(
    db: &Connection,
    attempt: (&str, &str, u32),
    status: AttemptStatus,
    reason: Option<&str>,
    now: &str,
) -> FaultResult<()> {
    db.prepare_cached(
        "UPDATE workflow_attempts SET status = ?, settled_at = ?, reason = ?
         WHERE run_id = ? AND operation_id = ? AND number = ?",
    )?
    .execute(params![
        attempt_status(status),
        now,
        reason,
        attempt.0,
        attempt.1,
        attempt.2
    ])?;
    Ok(())
}

pub(crate) fn settle(
    db: &Connection,
    changes: &mut Changes,
    request: &SettleRequest,
    now: &str,
) -> FaultResult<SettleOutcome> {
    let state = run_state(db, &request.run_id)?;
    let key = (
        request.run_id.as_str(),
        request.operation_id.as_str(),
        request.attempt,
    );
    let status = attempt_state(db, key.0, key.1, key.2)?;
    if status != AttemptStatus::Claimed {
        return Ok(SettleOutcome::AlreadySettled { status });
    }
    let target = settlement_target(db, &state, key, request.outcome.settlement())?;
    if target.fenced {
        return record_fenced_settlement(db, key, &request.outcome, now);
    }
    match &request.outcome {
        AttemptOutcome::Settled { settlement } => record_settlement(
            db,
            changes,
            target,
            settlement,
            SettlementSource::Report,
            now,
        ),
        AttemptOutcome::Unknown { reason } => {
            validation::reason(reason)?;
            finish_attempt(db, key, AttemptStatus::Unknown, Some(reason), now)?;
            set_operation_status(db, key.0, key.1, WorkflowOperationStatus::Unknown)?;
            let turn = turns::observation(db, key, target.kind)?;
            let (sequence, version) = append_event(
                db,
                key.0,
                now,
                Some(key.1),
                &JournalEventKind::Unknown {
                    turn: turn.clone(),
                    operation_id: key.1.to_owned(),
                    attempt: key.2,
                    reason: reason.clone(),
                    workspace_result: None,
                },
                false,
            )?;
            if turn.is_some() {
                db.execute(
                    "UPDATE workflow_operations SET result_sequence=? WHERE id=?",
                    params![Int(sequence), key.1],
                )?;
            }
            Ok(SettleOutcome::Recorded {
                version,
                checkpoint_id: None,
            })
        }
    }
}

fn late_outcome(outcome: &AttemptOutcome) -> FaultResult<String> {
    match outcome {
        AttemptOutcome::Settled {
            settlement: Settlement::Succeeded { result, checkpoint },
        } => {
            validation::payload("result", result)?;
            if let Some(capture) = checkpoint {
                validate_capture(capture)?;
            }
        }
        AttemptOutcome::Settled {
            settlement: Settlement::Failed { reason },
        }
        | AttemptOutcome::Unknown { reason } => validation::reason(reason)?,
    }
    Ok(serde_json::to_string(outcome)?)
}

fn validate_capture(capture: &CheckpointCapture) -> FaultResult<()> {
    if capture.ordinal > i64::MAX as u64 || capture.anchor_ordinal > i64::MAX as u64 {
        return Err(invalid(
            "Checkpoint ordinals are outside the journal range.",
        ));
    }
    validation::id("executorId", &capture.executor_id)?;
    validation::id("chatId", &capture.chat_id)?;
    validation::id("viewId", &capture.view_id)?;
    validation::id("sourceTurnId", &capture.source_turn_id)?;
    validation::id("agentId", &capture.route.agent_id)?;
    validation::id("agentOwnershipEpoch", &capture.agent_ownership_epoch)
}

fn record_fenced_settlement(
    db: &Connection,
    key: (&str, &str, u32),
    outcome: &AttemptOutcome,
    now: &str,
) -> FaultResult<SettleOutcome> {
    let late = late_outcome(outcome)?;
    let (status, reason) = match outcome {
        AttemptOutcome::Settled {
            settlement: Settlement::Succeeded { .. },
        } => (AttemptStatus::Succeeded, None),
        AttemptOutcome::Settled {
            settlement: Settlement::Failed { reason },
        } => (AttemptStatus::Failed, Some(reason.as_str())),
        AttemptOutcome::Unknown { reason } => (AttemptStatus::Unknown, Some(reason.as_str())),
    };
    finish_attempt(db, key, status, reason, now)?;
    if status != AttemptStatus::Unknown {
        db.prepare_cached(
            "UPDATE workflow_attempts SET late_outcome_json = ?
             WHERE run_id = ? AND operation_id = ? AND number = ?",
        )?
        .execute(params![late, key.0, key.1, key.2])?;
    }
    set_operation_status(db, key.0, key.1, WorkflowOperationStatus::Stopped)?;
    Ok(SettleOutcome::RecordedLate)
}

pub(crate) fn reconcile(
    db: &Connection,
    changes: &mut Changes,
    request: &ReconcileRequest,
    now: &str,
) -> FaultResult<SettleOutcome> {
    let state = run_state(db, &request.run_id)?;
    let key = (
        request.run_id.as_str(),
        request.operation_id.as_str(),
        request.attempt,
    );
    match attempt_state(db, key.0, key.1, key.2)? {
        AttemptStatus::Unknown => {}
        AttemptStatus::Claimed => {
            return Err(conflict(
                "The attempt has not been marked unknown; settle it instead.",
            ));
        }
        status => return Ok(SettleOutcome::AlreadySettled { status }),
    }
    let target = settlement_target(db, &state, key, Some(&request.settlement))?;
    reconcile_settlement(db, changes, target, &request.settlement, now)
}

fn reconcile_settlement(
    db: &Connection,
    changes: &mut Changes,
    target: SettlementTarget<'_>,
    settlement: &Settlement,
    now: &str,
) -> FaultResult<SettleOutcome> {
    if target.fenced {
        let key = target.key;
        let late = AttemptOutcome::Settled {
            settlement: settlement.clone(),
        };
        let text = late_outcome(&late)?;
        let updated = db
            .prepare_cached(
                "UPDATE workflow_attempts SET late_outcome_json = ?
                 WHERE run_id = ? AND operation_id = ? AND number = ? AND late_outcome_json IS NULL",
            )?
            .execute(params![text, key.0, key.1, key.2])?;
        if updated == 0 {
            let recorded: Option<AttemptOutcome> = db
                .prepare_cached(
                    "SELECT late_outcome_json FROM workflow_attempts
                     WHERE run_id = ? AND operation_id = ? AND number = ?",
                )?
                .query_row(params![key.0, key.1, key.2], |row| {
                    optional_json_column(row, 0)
                })?;
            if recorded.as_ref() != Some(&late) {
                return Err(conflict("A different late outcome was already recorded."));
            }
        }
        return Ok(SettleOutcome::RecordedLate);
    }
    record_settlement(
        db,
        changes,
        target,
        settlement,
        SettlementSource::Reconciliation,
        now,
    )
}

pub(crate) fn retry(
    db: &Connection,
    request: &RetryRequest,
    approved_command: bool,
    now: &str,
) -> FaultResult<RetryAdmitted> {
    with_receipt(db, &request.receipt, || {
        run_state(db, &request.run_id)?.require_admitting()?;
        let operation = operation_state(db, &request.run_id, &request.operation_id)?;
        let next_attempt = operation.next_attempt()?;
        if request.receipt.actor.starts_with("chat:")
            && let Some(reason) =
                chat_retry_refusal(db, &request.run_id, &request.operation_id, &operation)?
        {
            return Err(conflict(reason));
        }
        if !db.prepare_cached(&format!(
            "SELECT 1 FROM workflow_attempts WHERE run_id=? AND operation_id=? AND number=? AND ({})",
            can_retry_sql()
        ))?.exists(params![request.run_id,request.operation_id,request.attempt])? {
            return Err(conflict("The attempt is not eligible for retry."));
        }
        db.execute(
            "UPDATE workflow_operations SET result_sequence=NULL WHERE id=?",
            [&request.operation_id],
        )?;

        set_operation_status(
            db,
            &request.run_id,
            &request.operation_id,
            WorkflowOperationStatus::Pending,
        )?;
        let (_, version) = append_event(
            db,
            &request.run_id,
            now,
            Some(&request.operation_id),
            &JournalEventKind::RetryAdmitted {
                approved_command_attempt: (approved_command
                    && is_command(db, &request.run_id, &operation)?)
                .then_some(next_attempt),
                operation_id: request.operation_id.clone(),
                actor: request.receipt.actor.clone(),
            },
            true,
        )?;
        Ok(RetryAdmitted {
            operation_id: request.operation_id.clone(),
            next_attempt,
            version,
        })
    })
}

fn pinned_action(
    db: &Connection,
    run_id: &str,
    action_id: &str,
) -> FaultResult<Option<WorkflowAction>> {
    let encoded: Option<String> = db
        .prepare_cached(
            "SELECT action.value FROM execution_state AS run,
               json_each(run.snapshot_json, '$.program.actions') AS action
             WHERE run.id = ? AND json_extract(action.value, '$.id') = ?",
        )?
        .query_row([run_id, action_id], |row| row.get(0))
        .optional()?;
    Ok(encoded.map(|encoded| stored_json(&encoded)).transpose()?)
}

pub(crate) fn decide(
    db: &Connection,
    changes: &mut Changes,
    request: &DecideRequest,
    now: &str,
) -> FaultResult<Decided> {
    with_receipt(db, &request.receipt, || {
        if request.approve_bypass {
            run_state(db, &request.run_id)?.require_admitting()?;
            if !request.selections.is_empty() {
                return Err(invalid("Bypass approval cannot select new destinations."));
            }
            return turns::approve(db, request, now);
        }
        if request.bypass_settings.is_some() {
            return Err(invalid("Bypass settings require explicit approval."));
        }
        if !request.choice_id.is_empty() {
            validation::id("choiceId", &request.choice_id)?;
        }
        validation::data("fields", &request.fields)?;
        let operation = operation_state(db, &request.run_id, &request.operation_id)?;
        if operation.kind != WorkflowOperationKind::UserDecision {
            return Err(invalid("The operation is not a user decision."));
        }
        if operation.status != WorkflowOperationStatus::Pending {
            return Err(conflict("This decision was already recorded."));
        }
        run_state(db, &request.run_id)?.require_admitting()?;
        let action = pinned_action(db, &request.run_id, &operation.action_id)?
            .filter(|action| action.kind == WorkflowActionKind::UserDecision)
            .ok_or_else(|| invalid("The pinned program does not declare this decision."))?;
        validate_workflow_decision(&action, &request.choice_id, &request.fields)
            .map_err(invalid)?;
        super::selections::validate_decision(&action, request)?;
        super::selections::retain(db, changes, &request.run_id, &request.selections)?;
        set_operation_status(
            db,
            &request.run_id,
            &request.operation_id,
            WorkflowOperationStatus::Completed,
        )?;
        let (sequence, version) = append_event(
            db,
            &request.run_id,
            now,
            Some(&request.operation_id),
            &JournalEventKind::Decided {
                approve_bypass: false,
                operation_id: request.operation_id.clone(),
                choice_id: request.choice_id.clone(),
                fields: request.fields.clone(),
                actor: request.receipt.actor.clone(),
            },
            true,
        )?;
        db.prepare_cached(
            "UPDATE workflow_operations SET result_sequence = ? WHERE run_id = ? AND id = ?",
        )?
        .execute(params![Int(sequence), request.run_id, request.operation_id])?;
        Ok(Decided { sequence, version })
    })
}

struct Occurrence<'a> {
    run_id: &'a str,
    producer_operation_id: &'a str,
    signal_id: &'a str,
    item_key: &'a str,
    data: &'a garcon_contract::workflows::WorkflowData,
    supplied_digest: Option<&'a str>,
    source: SignalSource,
}

fn accept_occurrence(
    db: &Connection,
    occurrence: Occurrence<'_>,
    now: &str,
) -> FaultResult<SignalOutcome> {
    validation::id("signalId", occurrence.signal_id)?;
    validation::id("itemKey", occurrence.item_key)?;
    if let Some(supplied) = occurrence.supplied_digest {
        validation::id("digest", supplied)?;
    }
    let digest = workflow_data_digest(occurrence.data);
    if occurrence
        .supplied_digest
        .is_some_and(|supplied| supplied != digest)
    {
        return Err(invalid("The signal digest does not match its data."));
    }
    let identity = occurrence_id(
        occurrence.producer_operation_id,
        occurrence.signal_id,
        occurrence.item_key,
    );
    let closed: Option<Option<u64>> = db
        .prepare_cached(
            "SELECT closed_sequence FROM workflow_intakes WHERE run_id = ? AND producer_operation_id = ?
             AND signal_id = ?",
        )?
        .query_row(
            [
                occurrence.run_id,
                occurrence.producer_operation_id,
                occurrence.signal_id,
            ],
            |row| optional_uint(row, 0),
        )
        .optional()?;
    let recorded: Option<(String, u64)> = db
        .prepare_cached(
            "SELECT digest, event_sequence FROM workflow_signals WHERE run_id = ?
             AND producer_operation_id = ? AND signal_id = ? AND item_key = ?",
        )?
        .query_row(
            [
                occurrence.run_id,
                occurrence.producer_operation_id,
                occurrence.signal_id,
                occurrence.item_key,
            ],
            |row| Ok((row.get(0)?, uint(row, 1)?)),
        )
        .optional()?;
    match (closed, recorded) {
        (_, Some((recorded_digest, sequence))) if recorded_digest == digest => {
            return Ok(SignalOutcome::Duplicate {
                occurrence_id: identity,
                sequence,
            });
        }
        (_, Some(_)) => {
            return Err(conflict(
                "This item key was already accepted with different content.",
            ));
        }
        (None, None) => return Err(not_found("No subscription is registered for this signal.")),
        (Some(Some(_)), None) => return Err(conflict("Signal intake is already closed.")),
        (Some(None), None) => {}
    }
    let accepted: u64 = db.query_row(
        "SELECT count(*) FROM workflow_signals WHERE run_id = ?",
        [occurrence.run_id],
        |row| uint(row, 0),
    )?;
    if accepted >= MAX_RUN_SIGNALS {
        return Err(limit_reached(format!(
            "A run is limited to {MAX_RUN_SIGNALS} signal items."
        )));
    }
    validation::data("data", occurrence.data)?;
    let (sequence, version) = append_event(
        db,
        occurrence.run_id,
        now,
        Some(occurrence.producer_operation_id),
        &JournalEventKind::Signal {
            occurrence_id: identity.clone(),
            producer_operation_id: occurrence.producer_operation_id.to_owned(),
            signal_id: occurrence.signal_id.to_owned(),
            item_key: occurrence.item_key.to_owned(),
            data: occurrence.data.clone(),
            digest: digest.clone(),
            source: occurrence.source,
        },
        true,
    )?;
    db.prepare_cached("INSERT INTO workflow_signals VALUES (?, ?, ?, ?, ?, ?)")?
        .execute(params![
            occurrence.run_id,
            occurrence.producer_operation_id,
            occurrence.signal_id,
            occurrence.item_key,
            digest,
            Int(sequence)
        ])?;
    Ok(SignalOutcome::Recorded {
        occurrence_id: identity,
        sequence,
        version,
    })
}

pub(crate) fn record_signal(
    db: &Connection,
    request: &SignalRequest,
    now: &str,
) -> FaultResult<SignalOutcome> {
    let producer = live_signal_producer(
        db,
        &request.run_id,
        &request.producer_operation_id,
        request.attempt,
    )?;
    let occurrence = Occurrence {
        run_id: &request.run_id,
        producer_operation_id: &request.producer_operation_id,
        signal_id: &request.signal_id,
        item_key: &request.item_key,
        data: &request.data,
        supplied_digest: Some(&request.digest),
        source: SignalSource::Attempt {
            number: request.attempt,
        },
    };

    let action = producer_signal_action(db, &request.run_id, &producer)?;
    let bytes = signal_item_bytes(
        &action,
        occurrence.signal_id,
        occurrence.item_key,
        occurrence.data,
    )?;
    accept_counted_signal(db, occurrence, request.attempt, bytes, now)
}

fn live_signal_producer(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    attempt: u32,
) -> FaultResult<OperationState> {
    let run = run_state(db, run_id)?;
    run.require_admitting()?;
    let attempt_status = attempt_state(db, run_id, operation_id, attempt)?;
    let producer = operation_state(db, run_id, operation_id)?;
    if !producer.kind.launches()
        || producer.status != WorkflowOperationStatus::Running
        || producer.attempts != attempt
        || attempt_status != AttemptStatus::Claimed
    {
        return Err(conflict(
            "Only the producer's live attempt can emit signals.",
        ));
    }
    Ok(producer)
}

fn producer_signal_action(
    db: &Connection,
    run_id: &str,
    producer: &OperationState,
) -> FaultResult<WorkflowAction> {
    pinned_action(db, run_id, &producer.action_id)?
        .filter(|action| {
            matches!(
                action.kind,
                WorkflowActionKind::Agent | WorkflowActionKind::Shell
            )
        })
        .ok_or_else(|| invalid("The producer is not declared in the pinned program."))
}

fn signal_item_bytes(
    action: &WorkflowAction,
    signal: &str,
    key: &str,
    data: &WorkflowData,
) -> FaultResult<usize> {
    if !is_signal_name(signal) || !is_item_key(key) {
        return Err(invalid("Signal name or item key is invalid."));
    }
    let schema = action
        .signals
        .get(signal)
        .ok_or_else(|| invalid("The pinned producer does not declare this signal."))?;
    check_workflow_record(schema, data, "The signal payload").map_err(invalid)?;
    let bytes = validation::data("signal payload", data)?.len();
    if bytes > WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES {
        return Err(limit_reached(format!(
            "A producer signal is limited to {WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES} payload bytes."
        )));
    }
    Ok(signal.len() + key.len() + bytes)
}

fn accept_counted_signal(
    db: &Connection,
    occurrence: Occurrence<'_>,
    attempt: u32,
    bytes: usize,
    now: &str,
) -> FaultResult<SignalOutcome> {
    let run = occurrence.run_id;
    let producer = occurrence.producer_operation_id;
    let outcome = accept_occurrence(db, occurrence, now)?;
    if matches!(outcome, SignalOutcome::Recorded { .. }) {
        let changed = db
            .prepare_cached(
                "INSERT INTO workflow_attempt_signal_usage VALUES (?, ?, ?, 1, ?)
             ON CONFLICT (run_id, operation_id, attempt) DO UPDATE SET
               items = items + 1, bytes = bytes + excluded.bytes
             WHERE items < ? AND bytes + excluded.bytes <= ?",
            )?
            .execute(params![
                run,
                producer,
                attempt,
                bytes as i64,
                Int(MAX_RUN_SIGNALS),
                MAX_ATTEMPT_SIGNAL_BYTES as i64
            ])?;
        if changed == 0 {
            return Err(limit_reached(format!(
                "This producer attempt exhausted its signal budget of {MAX_ATTEMPT_SIGNAL_BYTES} bytes."
            )));
        }
    }
    Ok(outcome)
}

pub(crate) fn record_signal_batch(
    db: &Connection,
    request: &SignalBatchRequest,
    now: &str,
) -> FaultResult<Vec<SignalOutcome>> {
    if request.items.len() > WORKFLOW_SIGNALS_PER_MESSAGE_MAX {
        return Err(limit_reached(format!(
            "A signal batch is limited to {WORKFLOW_SIGNALS_PER_MESSAGE_MAX} items."
        )));
    }
    let producer = live_signal_producer(
        db,
        &request.run_id,
        &request.producer_operation_id,
        request.attempt,
    )?;
    let action = producer_signal_action(db, &request.run_id, &producer)?;
    let mut total_bytes = 0;
    request
        .items
        .iter()
        .map(|item| {
            let bytes = signal_item_bytes(&action, &item.signal_id, &item.item_key, &item.data)?;
            total_bytes += bytes;
            if total_bytes > MAX_ATTEMPT_SIGNAL_BYTES {
                return Err(limit_reached(format!(
                    "The signal batch exceeds the producer byte limit of {MAX_ATTEMPT_SIGNAL_BYTES} bytes."
                )));
            }
            accept_counted_signal(
                db,
                Occurrence {
                    run_id: &request.run_id,
                    producer_operation_id: &request.producer_operation_id,
                    signal_id: &item.signal_id,
                    item_key: &item.item_key,
                    data: &item.data,
                    supplied_digest: None,
                    source: SignalSource::Attempt {
                        number: request.attempt,
                    },
                },
                request.attempt,
                bytes,
                now,
            )
        })
        .collect()
}

pub(crate) fn add_item(
    db: &Connection,
    request: &AddItemRequest,
    now: &str,
) -> FaultResult<SignalOutcome> {
    with_receipt(db, &request.receipt, || {
        run_state(db, &request.run_id)?.require_admitting()?;
        let producer = operation_state(db, &request.run_id, &request.producer_operation_id)?;
        if producer.attempts == 0
            || attempt_state(
                db,
                &request.run_id,
                &request.producer_operation_id,
                producer.attempts,
            )? != AttemptStatus::Claimed
        {
            return Err(conflict(
                "Items can only be added while the producer's attempt is live.",
            ));
        }
        accept_occurrence(
            db,
            Occurrence {
                run_id: &request.run_id,
                producer_operation_id: &request.producer_operation_id,
                signal_id: &request.signal_id,
                item_key: &request.item_key,
                data: &request.data,
                supplied_digest: Some(&request.digest),
                source: SignalSource::Manual {
                    actor: request.receipt.actor.clone(),
                    producer_attempt: producer.attempts,
                },
            },
            now,
        )
    })
}

pub(crate) fn close_intake(
    db: &Connection,
    request: &CloseIntakeRequest,
    now: &str,
) -> FaultResult<IntakeClosed> {
    let state = run_state(db, &request.run_id)?;
    let key = [
        request.run_id.as_str(),
        request.producer_operation_id.as_str(),
        request.signal_id.as_str(),
    ];
    let closed: Option<u64> = db
        .prepare_cached(
            "SELECT closed_sequence FROM workflow_intakes WHERE run_id = ? AND producer_operation_id = ?
             AND signal_id = ?",
        )?
        .query_row(key, |row| optional_uint(row, 0))
        .optional()?
        .ok_or_else(|| not_found("No subscription is registered for this signal."))?;
    let items: u32 = db
        .prepare_cached(
            "SELECT count(*) FROM workflow_signals WHERE run_id = ? AND producer_operation_id = ?
             AND signal_id = ?",
        )?
        .query_row(key, |row| row.get(0))?;
    if let Some(sequence) = closed {
        return Ok(IntakeClosed {
            sequence,
            version: state.journal_version,
            items,
        });
    }
    state.require_admitting()?;
    let settled = attempt_state(
        db,
        &request.run_id,
        &request.producer_operation_id,
        request.attempt,
    )?;
    if settled != AttemptStatus::Succeeded
        || operation_state(db, &request.run_id, &request.producer_operation_id)?.attempts
            != request.attempt
    {
        return Err(conflict(
            "Only the producer's latest successful attempt can close its intake.",
        ));
    }
    let (sequence, version) = append_event(
        db,
        &request.run_id,
        now,
        Some(&request.producer_operation_id),
        &JournalEventKind::IntakeClosed {
            producer_operation_id: request.producer_operation_id.clone(),
            attempt: request.attempt,
            signal_id: request.signal_id.clone(),
            items,
        },
        false,
    )?;
    db.prepare_cached(
        "UPDATE workflow_intakes SET closed_sequence = ?, closed_attempt = ?
         WHERE run_id = ? AND producer_operation_id = ? AND signal_id = ?",
    )?
    .execute(params![
        Int(sequence),
        request.attempt,
        key[0],
        key[1],
        key[2]
    ])?;
    Ok(IntakeClosed {
        sequence,
        version,
        items,
    })
}

pub(crate) fn events(
    db: &Connection,
    run_id: &str,
    after: Option<Cursor>,
) -> FaultResult<JournalPage> {
    let version = run_state(db, run_id)?.journal_version;
    let mut statement = db.prepare_cached(
        "SELECT sequence, version, at, payload_json FROM workflow_events
         WHERE run_id = ? AND sequence > ? ORDER BY sequence LIMIT ?",
    )?;
    let mut selected =
        statement.query(params![run_id, lower(after), JOURNAL_PAGE_ROWS as i64 + 1])?;
    let (mut events, mut bytes, mut more) = (Vec::new(), 0usize, false);
    while let Some(row) = selected.next()? {
        let payload: String = row.get(3)?;
        if events.len() == JOURNAL_PAGE_ROWS
            || (!events.is_empty() && bytes + payload.len() > JOURNAL_PAGE_BYTES)
        {
            more = true;
            break;
        }
        bytes += payload.len();
        events.push(JournalEvent {
            sequence: uint(row, 0)?,
            version: uint(row, 1)?,
            at: row.get(2)?,
            event: stored_json(&payload)?,
        });
    }
    Ok(JournalPage {
        version,
        next_cursor: more
            .then(|| events.last().map(|event| event.sequence))
            .flatten(),
        events,
    })
}

const OPERATION_COLUMNS: &str = "ordinal, id, branch_key, sequence, action_id, occurrence, kind,
    status, intent_digest, data_json, fork_source, causes_json, attempts, result_sequence,
    created_version, origin, source_json,
    length(CAST(data_json AS BLOB)) + length(CAST(causes_json AS BLOB))
      + coalesce(length(CAST(source_json AS BLOB)), 0)";
const OPERATION_BYTES: usize = 17;

fn operation_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<(u64, OperationRecord)> {
    Ok((
        uint(row, 0)?,
        OperationRecord {
            id: row.get(1)?,
            origin: read_operation_origin(row, 15)?,
            branch_path: json_column(row, 2)?,
            sequence: row.get(3)?,
            action_id: row.get(4)?,
            occurrence: row.get(5)?,
            kind: read_operation_kind(row, 6)?,
            status: read_operation_status(row, 7)?,
            intent_digest: row.get(8)?,
            data: json_column(row, 9)?,
            fork_source: row.get(10)?,
            causes: json_column(row, 11)?,
            source: optional_json_column(row, 16)?,
            attempts: row.get(12)?,
            result_sequence: optional_uint(row, 13)?,
            created_version: uint(row, 14)?,
        },
    ))
}

pub(crate) fn check_chat_retry(db: &Connection, run: &str, id: &str) -> FaultResult<()> {
    if let Some(reason) = chat_retry_refusal(db, run, id, &operation_state(db, run, id)?)? {
        return Err(conflict(reason));
    }
    Ok(())
}

fn is_command(db: &Connection, run: &str, op: &OperationState) -> FaultResult<bool> {
    match op.kind {
        WorkflowOperationKind::Shell => Ok(true),
        WorkflowOperationKind::StartAgent => Ok(pinned_action(db, run, &op.action_id)?
            .is_some_and(|a| a.kind == WorkflowActionKind::Shell)),
        _ => Ok(false),
    }
}

fn chat_retry_refusal(
    db: &Connection,
    run: &str,
    id: &str,
    op: &OperationState,
) -> FaultResult<Option<&'static str>> {
    if !op.kind.launches() {
        return Ok(Some("Only a person can retry this step in the run view."));
    }
    if is_command(db, run, op)?
        && !db
            .prepare_cached(
                "SELECT 1 FROM workflow_attempts WHERE operation_id=? AND number=?
         AND json_extract(settings_json,'$.executorId') IS NOT NULL
         AND json_extract(settings_json,'$.projectPath') IS NOT NULL",
            )?
            .exists(params![id, op.attempts])?
    {
        return Ok(Some(
            "A person must check the command and destination in the run view.",
        ));
    }
    if chat_retry_limit(db, id)? {
        return Ok(Some(
            "A chat can retry a step only twice. A person can retry it in the run view.",
        ));
    }
    Ok(None)
}

fn chat_retry_limit(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    db.prepare_cached(
        "SELECT 1 FROM workflow_events WHERE kind='retry-admitted' AND operation_id=?
         AND json_extract(payload_json,'$.actor') LIKE 'chat:%' LIMIT 1 OFFSET 1",
    )?
    .exists([id])
}

pub(crate) fn attention_steps(
    db: &Connection,
    run: &str,
) -> FaultResult<Vec<garcon_contract::script::WorkflowStep>> {
    let mut query = db.prepare_cached(&format!(
        "SELECT o.id,o.status,o.attempts,json_extract(o.source_json,'$.line'),
         (SELECT substr(reason,1,512) FROM workflow_attempts WHERE operation_id=o.id AND number=o.attempts),
         EXISTS(SELECT 1 FROM workflow_attempts WHERE operation_id=o.id AND number=o.attempts AND ({}))
         FROM workflow_operations o WHERE o.run_id=? AND o.status IN ('failed','unknown','budget-limited')
         ORDER BY o.ordinal LIMIT 16", can_retry_sql()
    ))?;
    let mut rows = query.query([run])?;
    let mut steps = Vec::new();
    while let Some(row) = rows.next()? {
        let step_id: String = row.get(0)?;
        steps.push(garcon_contract::script::WorkflowStep {
            can_retry: row.get::<_, bool>(5)?
                && chat_retry_refusal(db, run, &step_id, &operation_state(db, run, &step_id)?)?
                    .is_none(),
            step_id,
            status: read_operation_status(row, 1)?,
            attempt: row.get(2)?,
            line: row.get(3)?,
            error: row.get(4)?,
        });
    }
    Ok(steps)
}

fn can_retry_sql() -> String {
    format!("status='failed' AND number < {MAX_ATTEMPTS_PER_OPERATION}
        AND EXISTS(SELECT 1 FROM execution_state e WHERE e.id=workflow_attempts.run_id
            AND e.archived=0 AND e.status='active')
        AND EXISTS(SELECT 1 FROM workflow_operations o WHERE o.id=workflow_attempts.operation_id
            AND o.status='failed' AND o.attempts=workflow_attempts.number AND o.kind<>'get_turn'
            AND (o.kind<>'resume_agent' OR workflow_attempts.chat_id IS NOT NULL)
            AND NOT (o.kind='workspace' AND o.action_id='{WORKFLOW_STOP_ACTION_ID}'))
        AND NOT EXISTS(SELECT 1 FROM workflow_signals s WHERE s.producer_operation_id=workflow_attempts.operation_id)
        AND (receipt_json IS NULL OR (json_extract(receipt_json,'$.delivery')='started'
            AND EXISTS(SELECT 1 FROM turn_evidence t WHERE t.chat_id=workflow_attempts.chat_id
                AND t.turn_id=accepted_turn AND json_extract(t.outcome,'$.status') IN ('failed','interrupted'))))")
}

fn attempt_columns() -> String {
    format!("sequence, operation_id, number, status, chat_confirmed, claimed_at,
    settled_at, reason, late_outcome_json, executor_id, chat_id, request_id, turn_id,
    client_message_id, settings_json,receipt_json,
    (SELECT outcome FROM turn_evidence t WHERE t.chat_id=workflow_attempts.chat_id AND t.turn_id=accepted_turn),
    coalesce((SELECT length(CAST(outcome AS BLOB)) FROM turn_evidence t WHERE t.chat_id=workflow_attempts.chat_id AND t.turn_id=accepted_turn),0)+coalesce(length(CAST(settings_json AS BLOB)),0)+coalesce(length(CAST(receipt_json AS BLOB)),0)+ coalesce(length(CAST(reason AS BLOB)), 0)
      + coalesce(length(CAST(late_outcome_json AS BLOB)), 0),
    ({}), ({}), ({})",can_retry_sql(),super::runs::can_abandon_sql(),super::runs::UNRESOLVED)
}
const ATTEMPT_BYTES: usize = 17;

fn attempt_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<(u64, AttemptRecord)> {
    let receipt: Option<garcon_contract::workflows::WorkflowTurnReceipt> =
        optional_json_column(row, 15)?;
    let mut turn = optional_json_column(row, 16)?;
    use garcon_contract::workflows::WorkflowTurnResult;
    if let (
        Some(r),
        Some(
            WorkflowTurnResult::Chat { delivery, .. } | WorkflowTurnResult::Shell { delivery, .. },
        ),
    ) = (&receipt, &mut turn)
    {
        *delivery = r.delivery;
    }
    Ok((
        uint(row, 0)?,
        AttemptRecord {
            can_retry: row.get(18)?,
            can_abandon: row.get(19)?,
            outstanding_unknown: row.get(20)?,
            turn,
            resolved_settings: optional_json_column(row, 14)?,
            receipt,
            operation_id: row.get(1)?,
            number: row.get(2)?,
            status: read_attempt_status(row, 3)?,
            chat_confirmed: row.get(4)?,
            claimed_at: row.get(5)?,
            settled_at: row.get(6)?,
            reason: row.get(7)?,
            late_outcome: optional_json_column(row, 8)?,
            reservation: optional_reservation(row, 9)?,
        },
    ))
}

pub(crate) fn operations(
    db: &Connection,
    run_id: &str,
    after: Option<Cursor>,
) -> FaultResult<Page<OperationRecord>> {
    run_state(db, run_id)?;
    bounded_page(
        db,
        &format!(
            "SELECT {OPERATION_COLUMNS} FROM workflow_operations
             WHERE run_id = ? AND ordinal > ? ORDER BY ordinal LIMIT ?"
        ),
        params![run_id, lower(after), PAGE_SIZE as i64 + 1],
        OPERATION_BYTES,
        operation_record,
    )
}

pub(crate) fn attempts(
    db: &Connection,
    run_id: &str,
    after: Option<Cursor>,
) -> FaultResult<Page<AttemptRecord>> {
    run_state(db, run_id)?;
    bounded_page(
        db,
        &format!(
            "SELECT {} FROM workflow_attempts
             WHERE run_id = ? AND sequence > ? ORDER BY sequence LIMIT ?",
            attempt_columns()
        ),
        params![run_id, lower(after), PAGE_SIZE as i64 + 1],
        ATTEMPT_BYTES,
        attempt_record,
    )
}

fn link(
    db: &Connection,
    run_id: &str,
    record: OperationRecord,
    record_bytes: u64,
) -> FaultResult<(LinkedOperation, u64)> {
    let mut bytes = record_bytes;
    let mut attempts = Vec::new();
    for (attempt, size) in rows(
        db,
        &format!(
            "SELECT {} FROM workflow_attempts
             WHERE run_id = ? AND operation_id = ? ORDER BY number",
            attempt_columns()
        ),
        [run_id, record.id.as_str()],
        |row| Ok((attempt_record(row)?.1, uint(row, ATTEMPT_BYTES)?)),
    )? {
        bytes = bytes.saturating_add(size);
        attempts.push(attempt);
    }
    let result = match record.result_sequence {
        Some(sequence) => db
            .prepare_cached(
                "SELECT sequence, version, at, payload_json FROM workflow_events
                 WHERE run_id = ? AND sequence = ?",
            )?
            .query_row(params![run_id, Int(sequence)], |row| {
                Ok((
                    uint(row, 0)?,
                    uint(row, 1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .optional()?
            .map(
                |(sequence, version, at, payload)| -> FaultResult<JournalEvent> {
                    bytes = bytes.saturating_add(payload.len() as u64);
                    Ok(JournalEvent {
                        sequence,
                        version,
                        at,
                        event: stored_json(&payload)?,
                    })
                },
            )
            .transpose()?,
        None => None,
    };
    let open_signals = if record.status == WorkflowOperationStatus::Running {
        rows(
            db,
            "SELECT signal_id FROM workflow_intakes
             WHERE run_id = ? AND producer_operation_id = ? AND closed_sequence IS NULL
             ORDER BY signal_id",
            [run_id, record.id.as_str()],
            |row| row.get(0),
        )?
    } else {
        Vec::new()
    };
    Ok((
        LinkedOperation {
            record,
            attempts,
            result,
            open_signals,
        },
        bytes,
    ))
}

pub(crate) fn operation(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
) -> FaultResult<Option<LinkedOperation>> {
    let found = db
        .prepare_cached(&format!(
            "SELECT {OPERATION_COLUMNS} FROM workflow_operations WHERE run_id = ? AND id = ?"
        ))?
        .query_row([run_id, operation_id], |row| {
            Ok((operation_record(row)?.1, uint(row, OPERATION_BYTES)?))
        })
        .optional()?;
    match found {
        Some((record, bytes)) => Ok(Some(link(db, run_id, record, bytes)?.0)),
        None => Ok(None),
    }
}

pub(super) fn encoded_len(value: &impl serde::Serialize) -> serde_json::Result<usize> {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

fn pending_decisions(
    db: &Connection,
    run_id: &str,
    actions: &[WorkflowAction],
) -> FaultResult<(Vec<PendingDecision>, bool)> {
    let mut statement = db.prepare_cached(
        "SELECT id, branch_key, action_id, occurrence,json_extract(data_json,'$.prompt') FROM workflow_operations
         WHERE run_id = ? AND status = 'pending' AND (kind = 'user_decision' OR id IN (SELECT operation_id FROM bypass_scopes WHERE approved=0))
         ORDER BY ordinal LIMIT ?",
    )?;
    let mut selected = statement.query(params![run_id, PAGE_SIZE as i64 + 1])?;
    let mut choice_bytes: HashMap<String, usize> = HashMap::new();
    let (mut pending, mut remaining) = (Vec::new(), MAX_PENDING_BYTES);
    while let Some(row) = selected.next()? {
        let (operation_id, branch_key, action_id): (String, String, String) =
            (row.get(0)?, row.get(1)?, row.get(2)?);
        let shared = match choice_bytes.get(&action_id) {
            Some(bytes) => *bytes,
            None => {
                let bytes = actions
                    .iter()
                    .find(|action| action.id == action_id)
                    .map_or(Ok(0), |action| encoded_len(&action.choices))?;
                choice_bytes.insert(action_id.clone(), bytes);
                bytes
            }
        };
        let prompt: Option<String> = row.get(4)?;
        let cost = PENDING_ENTRY_BYTES
            .saturating_add(encoded_len(&prompt)?)
            .saturating_add(operation_id.len())
            .saturating_add(branch_key.len())
            .saturating_add(action_id.len())
            .saturating_add(shared);
        if pending.len() == PAGE_SIZE || cost > remaining {
            return Ok((pending, true));
        }
        remaining -= cost;
        pending.push(PendingDecision {
            prompt,
            operation_id,
            branch_path: garcon_js::json::from_str(&branch_key)?,
            action_id,
            occurrence: row.get(3)?,
        });
    }
    Ok((pending, false))
}

pub(crate) fn run_page(
    db: &Connection,
    run_id: &str,
    after: Option<Cursor>,
) -> FaultResult<Option<RunPageRecord>> {
    let Some(detail) = super::runs::run_detail(db, run_id)? else {
        return Ok(None);
    };
    let mut statement = db.prepare_cached(&format!(
        "SELECT {OPERATION_COLUMNS} FROM workflow_operations
         WHERE run_id = ? AND ordinal > ? ORDER BY ordinal LIMIT ?"
    ))?;
    let mut selected = statement.query(params![run_id, lower(after), PAGE_SIZE as i64 + 1])?;
    let (mut operations, mut bytes, mut last, mut next_cursor) = (Vec::new(), 0u64, None, None);
    while let Some(row) = selected.next()? {
        let record_bytes = uint(row, OPERATION_BYTES)?;
        if operations.len() == PAGE_SIZE
            || (!operations.is_empty()
                && bytes.saturating_add(record_bytes) > JOURNAL_PAGE_BYTES as u64)
        {
            next_cursor = last;
            break;
        }
        let (ordinal, record) = operation_record(row)?;
        let (linked, size) = link(db, run_id, record, record_bytes)?;
        if !operations.is_empty() && bytes.saturating_add(size) > JOURNAL_PAGE_BYTES as u64 {
            next_cursor = last;
            break;
        }
        bytes = bytes.saturating_add(size);
        last = Some(ordinal);
        operations.push(linked);
    }
    let (pending_decisions, pending_truncated) =
        pending_decisions(db, run_id, &detail.snapshot.program.actions)?;
    Ok(Some(RunPageRecord {
        detail,
        operations,
        pending_truncated,
        pending_decisions,
        next_cursor,
    }))
}

fn bounded_page<T>(
    db: &Connection,
    sql: &str,
    parameters: impl rusqlite::Params,
    bytes_column: usize,
    convert: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<(u64, T)>,
) -> FaultResult<Page<T>> {
    let mut statement = db.prepare_cached(sql)?;
    let mut selected = statement.query(parameters)?;
    let (mut items, mut bytes, mut last, mut next_cursor) = (Vec::new(), 0u64, None, None);
    while let Some(row) = selected.next()? {
        let size = uint(row, bytes_column)?;
        if items.len() == PAGE_SIZE
            || (!items.is_empty() && bytes.saturating_add(size) > JOURNAL_PAGE_BYTES as u64)
        {
            next_cursor = last;
            break;
        }
        let (cursor, item) = convert(row)?;
        bytes = bytes.saturating_add(size);
        last = Some(cursor);
        items.push(item);
    }
    Ok(Page { items, next_cursor })
}

pub(crate) fn checkpoint(
    db: &Connection,
    run_id: &str,
    id: &str,
) -> FaultResult<Option<Checkpoint>> {
    Ok(db
        .prepare_cached(
            "SELECT operation_id, attempt, executor_id, chat_id, view_id, ordinal, source_turn_id,
                    anchor_ordinal, agent_ownership_epoch, route
             FROM workflow_checkpoints WHERE run_id = ? AND id = ?",
        )?
        .query_row([run_id, id], |row| {
            Ok(Checkpoint {
                id: id.to_owned(),
                run_id: run_id.to_owned(),
                operation_id: row.get(0)?,
                attempt: row.get(1)?,
                capture: CheckpointCapture {
                    executor_id: row.get(2)?,
                    chat_id: row.get(3)?,
                    view_id: row.get(4)?,
                    ordinal: uint(row, 5)?,
                    source_turn_id: row.get(6)?,
                    anchor_ordinal: uint(row, 7)?,
                    agent_ownership_epoch: row.get(8)?,
                    route: json_column(row, 9)?,
                },
            })
        })
        .optional()?)
}

pub(crate) fn checkpoint_source(
    db: &Connection,
    run_id: &str,
    id: &str,
    expected_version: u64,
) -> FaultResult<Option<CheckpointSource>> {
    let state = run_state(db, run_id)?;
    if state.journal_version != expected_version {
        return Err(stale_version(expected_version, state.journal_version));
    }
    state.require_admitting()?;
    let Some(checkpoint) = checkpoint(db, run_id, id)? else {
        return Ok(None);
    };
    let attempt = db
        .prepare_cached(&format!(
            "SELECT {} FROM workflow_attempts WHERE run_id = ? AND operation_id = ? AND number = ?",
            attempt_columns()
        ))?
        .query_row(
            params![run_id, checkpoint.operation_id, checkpoint.attempt],
            |row| Ok(attempt_record(row)?.1),
        )
        .optional()?;
    Ok(Some(CheckpointSource {
        checkpoint,
        attempt,
    }))
}

pub(crate) fn outstanding_unknown_attempts(
    db: &Connection,
    after: Option<Cursor>,
) -> FaultResult<Page<AttemptRef>> {
    let items = rows(
        db,
        &format!(
            "SELECT sequence, run_id, operation_id, number, {RESERVATION_COLUMNS}
             FROM unresolved_attempts WHERE sequence > ? ORDER BY sequence LIMIT ?"
        ),
        params![lower(after), PAGE_SIZE as i64 + 1],
        |row| {
            Ok((
                uint(row, 0)?,
                AttemptRef {
                    run_id: row.get(1)?,
                    operation_id: row.get(2)?,
                    number: row.get(3)?,
                    reservation: reservation(row, 4)?,
                },
            ))
        },
    )?;
    Ok(page(items))
}
