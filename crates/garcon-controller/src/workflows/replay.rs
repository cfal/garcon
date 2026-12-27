use std::collections::{BTreeMap, BTreeSet};

use garcon_contract::{
    chat_id::ChatId,
    workflows::{
        WorkflowDiagnostic, WorkflowObservation, WorkflowOperationKind, WorkflowOperationStatus,
        WorkflowSeverity,
    },
};
use garcon_stores::workflows::records::{
    JournalCommit, JournalEvent, JournalEventKind, NewDelivery, NewOperation, NewSubscription,
    OperationOrigin, OperationRecord, RunTerminal, SignalSource,
};
use garcon_workflows::{
    CheckpointOrigin, Domain, EvaluatedOperation, Evaluation, EvaluationStatus, IntentDigest,
    JournalEntry, OperationKey, ReplayPrefix,
};
use serde_json::Value;

pub(super) struct History<'a> {
    pub(super) prefix: ReplayPrefix,
    pub(super) pending_with_receipt: BTreeSet<String>,
    pub(super) approved_commands: BTreeSet<String>,
    recorded: BTreeMap<OperationKey, &'a OperationRecord>,
    manual_pending: bool,
    fenced: bool,
}

impl History<'_> {
    pub(super) fn recorded_attempts(&self, key: &OperationKey) -> Option<u32> {
        self.recorded.get(key).map(|operation| operation.attempts)
    }
}

fn mismatch(reason: &str) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: WorkflowSeverity::Error,
        code: "workflow-history-mismatch".into(),
        message: reason.into(),
        source: None,
    }
}

fn key(op: &OperationRecord) -> OperationKey {
    OperationKey {
        branch_path: op.branch_path.clone(),
        sequence: op.sequence,
    }
}

pub(super) fn history<'a>(
    domain: &Domain,
    operations: &'a [OperationRecord],
    events: &[JournalEvent],
) -> Result<History<'a>, WorkflowDiagnostic> {
    if !matches!(domain, Domain::Live { .. }) {
        return Err(mismatch("A live journal requires a live run identity."));
    }
    let manual: BTreeSet<_> = events
        .iter()
        .filter_map(|e| match &e.event {
            JournalEventKind::OperationAdded { operation_id, .. } => Some(operation_id.as_str()),
            _ => None,
        })
        .collect();
    let mut by_id = BTreeMap::new();
    let mut recorded = BTreeMap::new();
    let mut prefix = ReplayPrefix::default();
    let mut manual_pending = false;
    for op in operations {
        let position = key(op);
        if domain.operation_id(&position) != op.id || by_id.insert(op.id.as_str(), op).is_some() {
            return Err(mismatch(
                "The recorded operation has a different run or replay position.",
            ));
        }
        if manual.contains(op.id.as_str()) != (op.origin == OperationOrigin::RunOnly) {
            return Err(mismatch(
                "The recorded operation origin conflicts with its admission.",
            ));
        }
        if op.origin == OperationOrigin::RunOnly {
            manual_pending |= op.status != WorkflowOperationStatus::Completed;
            continue;
        }
        if recorded.insert(position.clone(), op).is_some() {
            return Err(mismatch("Two operations occupy the same replay position."));
        }
        prefix
            .intents
            .insert(position, IntentDigest(op.intent_digest.clone()));
    }
    let mut confirmed = BTreeMap::new();
    let mut pending_with_receipt = BTreeSet::new();
    let mut approved_commands = BTreeSet::new();
    let mut fenced = false;
    let mut previous_version = 0;
    for (index, row) in events.iter().enumerate() {
        if row.sequence != index as u64 + 1 || row.version <= previous_version {
            return Err(mismatch(
                "The workflow event history is incomplete or out of order.",
            ));
        }
        previous_version = row.version;
        let lookup = |id: &str| {
            by_id
                .get(id)
                .copied()
                .ok_or_else(|| mismatch("Evidence refers to a missing operation."))
        };
        let (op, attempt, observation, checkpoint, occurrence_id) = match &row.event {
            JournalEventKind::TurnConfirmed {
                operation_id,
                attempt,
                receipt,
            } => {
                let op = lookup(operation_id)?;
                if !op.kind.launches()
                    || confirmed
                        .insert((op.id.as_str(), *attempt), receipt)
                        .is_some()
                {
                    return Err(mismatch("The submission has conflicting receipt evidence."));
                }
                if op.status == WorkflowOperationStatus::Pending {
                    pending_with_receipt.insert(op.id.clone());
                }
                continue;
            }
            JournalEventKind::BypassApproved { operation_id, .. } => {
                lookup(operation_id)?;
                continue;
            }
            JournalEventKind::Succeeded {
                operation_id,
                attempt,
                result,
                checkpoint_id,
                ..
            } => {
                let op = lookup(operation_id)?;
                (
                    op,
                    *attempt,
                    success(op.kind, result, checkpoint_id.is_some())?,
                    checkpoint_id.clone(),
                    None,
                )
            }
            JournalEventKind::Failed {
                operation_id,
                attempt,
                reason,
                turn,
                ..
            } => (
                lookup(operation_id)?,
                *attempt,
                match turn {
                    Some(result) => WorkflowObservation::Turn {
                        result: result.clone(),
                    },
                    None if lookup(operation_id)?.kind.launches() => WorkflowObservation::Refused {
                        message: reason.clone(),
                    },
                    None => WorkflowObservation::Failure {
                        message: reason.clone(),
                    },
                },
                None,
                None,
            ),
            JournalEventKind::Unknown {
                operation_id,
                attempt,
                reason,
                turn,
                ..
            } => (
                lookup(operation_id)?,
                *attempt,
                match turn {
                    Some(result) => WorkflowObservation::Turn {
                        result: result.clone(),
                    },
                    None => WorkflowObservation::Unknown {
                        message: reason.clone(),
                    },
                },
                None,
                None,
            ),
            JournalEventKind::Decided {
                operation_id,
                choice_id,
                fields,
                ..
            } => (
                lookup(operation_id)?,
                1,
                WorkflowObservation::Decision {
                    choice: choice_id.clone(),
                    fields: fields.clone(),
                },
                None,
                None,
            ),
            JournalEventKind::TimerFired {
                operation_id,
                due_at_ms,
            } => (
                lookup(operation_id)?,
                1,
                WorkflowObservation::TimerFired {
                    due_at_ms: *due_at_ms,
                },
                None,
                None,
            ),
            JournalEventKind::Signal {
                producer_operation_id,
                signal_id,
                item_key,
                occurrence_id,
                data,
                source,
                ..
            } => {
                let attempt = match source {
                    SignalSource::Attempt { number } => *number,
                    SignalSource::Manual {
                        producer_attempt, ..
                    } => *producer_attempt,
                };
                (
                    lookup(producer_operation_id)?,
                    attempt,
                    WorkflowObservation::Signal {
                        signal_id: signal_id.clone(),
                        key: item_key.clone(),
                        data: data.clone(),
                    },
                    None,
                    Some(occurrence_id.clone()),
                )
            }
            JournalEventKind::IntakeClosed {
                producer_operation_id,
                signal_id,
                attempt,
                ..
            } => (
                lookup(producer_operation_id)?,
                *attempt,
                WorkflowObservation::Close {
                    signal_id: signal_id.clone(),
                },
                None,
                None,
            ),
            JournalEventKind::Stopped { .. } | JournalEventKind::Abandoned { .. } => {
                fenced = true;
                continue;
            }
            JournalEventKind::OperationAdded {
                operation_id,
                cause_operation_id,
                ..
            } => {
                lookup(operation_id)?;
                lookup(cause_operation_id)?;
                continue;
            }
            JournalEventKind::RetryAdmitted {
                operation_id,
                approved_command_attempt,
                ..
            } => {
                let op = lookup(operation_id)?;
                if op.status == WorkflowOperationStatus::Pending
                    && approved_command_attempt
                        .is_some_and(|number| op.attempts.checked_add(1) == Some(number))
                {
                    approved_commands.insert(op.id.clone());
                }
                continue;
            }
            JournalEventKind::BudgetExtended { .. } => continue,
        };
        if op.origin == OperationOrigin::Program {
            let receipt = confirmed.get(&(op.id.as_str(), attempt)).copied();
            match &observation {
                WorkflowObservation::Receipt { receipt: recorded } if receipt != Some(recorded) => {
                    return Err(mismatch(
                        "The admission differs from the confirmed receipt.",
                    ));
                }
                WorkflowObservation::Turn { result }
                    if op.kind != WorkflowOperationKind::GetTurn
                        && !receipt.is_some_and(|r| result.matches_receipt(r)) =>
                {
                    return Err(mismatch("The result differs from its confirmed turn."));
                }
                _ => {}
            }
            let (agent_chat_id, admitted_turn_id) = if let Some(receipt) = receipt {
                (
                    Some(
                        ChatId::parse_str(&receipt.chat_id)
                            .map_err(|_| mismatch("Invalid receipt chat."))?,
                    ),
                    Some(receipt.turn_id.clone()),
                )
            } else if let JournalEventKind::Succeeded { result, .. } = &row.event
                && matches!(observation, WorkflowObservation::Agent { .. })
            {
                (
                    result
                        .get("chat_id")
                        .map(|v| serde_json::from_value(v.clone()))
                        .transpose()
                        .map_err(|_| mismatch("Invalid agent chat."))?,
                    result
                        .get("turn_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                )
            } else {
                (None, None)
            };
            prefix.journal.push(JournalEntry {
                operation: key(op),
                intent: IntentDigest(op.intent_digest.clone()),
                attempt,
                observation,
                agent_chat_id,
                admitted_turn_id,
                checkpoint,
                occurrence_id,
            });
        }
    }
    Ok(History {
        prefix,
        pending_with_receipt,
        approved_commands,
        recorded,
        manual_pending,
        fenced,
    })
}

fn success(
    kind: WorkflowOperationKind,
    value: &Value,
    checkpoint: bool,
) -> Result<WorkflowObservation, WorkflowDiagnostic> {
    match kind {
        WorkflowOperationKind::Agent | WorkflowOperationKind::Fork if checkpoint => {
            let text = value
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| mismatch("The managed attempt has no successful text capture."))?;
            Ok(WorkflowObservation::Agent { text: text.into() })
        }
        WorkflowOperationKind::StartAgent | WorkflowOperationKind::ResumeAgent
            if !checkpoint && value.get("receiptId").is_some() =>
        {
            Ok(WorkflowObservation::Receipt {
                receipt: serde_json::from_value(value.clone())
                    .map_err(|_| mismatch("Invalid turn receipt."))?,
            })
        }
        WorkflowOperationKind::ResumeAgent
        | WorkflowOperationKind::GetTurn
        | WorkflowOperationKind::Agent
        | WorkflowOperationKind::Shell
            if !checkpoint =>
        {
            Ok(WorkflowObservation::Turn {
                result: serde_json::from_value(value.clone())
                    .map_err(|_| mismatch("Invalid turn observation."))?,
            })
        }
        WorkflowOperationKind::Workspace => {
            use garcon_contract::workflow_workspace::{
                WorkflowChatAddress, WorkflowWorkspaceResult,
            };
            let result: WorkflowWorkspaceResult<WorkflowChatAddress> =
                serde_json::from_value(value.clone())
                    .map_err(|_| mismatch("The recorded workspace result has the wrong shape."))?;
            if result
                .targets()
                .any(|address| matches!(address, WorkflowChatAddress::Simulated(_)))
            {
                return Err(mismatch(
                    "The recorded workspace result names a simulated chat.",
                ));
            }
            Ok(WorkflowObservation::Workspace { result })
        }
        _ => Err(mismatch(
            "The recorded success has the wrong kind, checkpoint or completion evidence.",
        )),
    }
}

fn fork_reference<'a>(
    op: &'a EvaluatedOperation,
    domain: &Domain,
) -> Result<Option<&'a str>, WorkflowDiagnostic> {
    match (&op.request.fork_source, domain) {
        (None, _) if op.request.kind != WorkflowOperationKind::Fork => Ok(None),
        (Some(checkpoint), Domain::Live { run_id, .. })
            if op.request.kind == WorkflowOperationKind::Fork =>
        {
            match &checkpoint.origin {
                CheckpointOrigin::Live {
                    run_id: owner,
                    reference,
                } if owner == run_id => Ok(Some(reference)),
                _ => Err(mismatch("The fork checkpoint is not owned by this run.")),
            }
        }
        _ => Err(mismatch("The operation cannot use this fork source.")),
    }
}

pub(super) fn commit_frontier(
    domain: &Domain,
    version: u64,
    history: &History<'_>,
    evaluation: &Evaluation,
) -> Result<Option<JournalCommit>, WorkflowDiagnostic> {
    if history.fenced || evaluation.status == EvaluationStatus::Cancelled {
        return Ok(None);
    }
    if matches!(
        evaluation.status,
        EvaluationStatus::Invalid | EvaluationStatus::Error | EvaluationStatus::BudgetLimited
    ) {
        return Err(evaluation
            .diagnostics
            .first()
            .cloned()
            .unwrap_or_else(|| mismatch("Evaluation cannot admit further workflow operations.")));
    }
    if let Some(limited) = evaluation
        .operations
        .iter()
        .find(|op| op.trace.status == WorkflowOperationStatus::BudgetLimited)
    {
        return Err(evaluation
            .diagnostics
            .iter()
            .find(|diagnostic| {
                diagnostic.code == garcon_workflows::DiagnosticCode::OperationBudget.as_str()
            })
            .cloned()
            .unwrap_or_else(|| WorkflowDiagnostic {
                severity: WorkflowSeverity::Error,
                code: "workflow-operation-limit".into(),
                message: format!(
                    "The run reached its budget of {} operations.",
                    garcon_workflows::Limits::SERVER.max_operations
                ),
                source: limited.trace.source.clone(),
            }));
    }
    if evaluation.applied != history.prefix.journal.len() {
        return Err(mismatch("Evaluation did not match all recorded evidence."));
    }
    let mut matched = BTreeSet::new();
    let mut operations = Vec::new();
    let mut subscriptions = Vec::new();
    let mut deliveries = Vec::new();
    let mut seen_deliveries = BTreeSet::new();
    for op in &evaluation.operations {
        let id = domain.operation_id(&op.key);
        let fork = fork_reference(op, domain)?;
        if id != op.trace.id || !matched.insert(&op.key) {
            return Err(mismatch(
                "Evaluation repeated or changed a replay position.",
            ));
        }
        if let Some(index) = op.delivery {
            let delivery = evaluation
                .deliveries
                .get(index)
                .ok_or_else(|| mismatch("The consumer refers to a missing signal delivery."))?;
            if !op.key.branch_path.starts_with(&delivery.branch_path) {
                return Err(mismatch(
                    "The consumer is outside the signal delivery's branch.",
                ));
            }
            if seen_deliveries.insert(index) && !history.recorded.contains_key(&op.key) {
                deliveries.push(NewDelivery {
                    producer_operation_id: domain.operation_id(&delivery.producer),
                    signal_id: delivery.signal_id.clone(),
                    item_key: delivery.item_key.clone(),
                    subscription_id: delivery.subscriber.clone(),
                    operation_id: id.clone(),
                });
            }
        }
        if let Some(previous) = history.recorded.get(&op.key) {
            if previous.intent_digest != op.intent.as_str()
                || previous.id != id
                || previous.data != op.request.data
                || previous.action_id != op.request.action_id
                || previous.occurrence != op.request.occurrence
                || previous.kind != op.request.kind
                || previous.fork_source.as_deref() != fork
                || previous.causes != op.trace.causes
            {
                return Err(mismatch(
                    "A previously committed operation changed during evaluation.",
                ));
            }
            continue;
        }
        if let Some(subscription) = &op.request.subscription {
            subscriptions.extend(subscription.subscribers.iter().map(|name| NewSubscription {
                producer_operation_id: id.clone(),
                signal_id: subscription.signal_id.clone(),
                subscription_id: name.clone(),
            }));
        }
        operations.push(NewOperation {
            id,
            branch_path: op.key.branch_path.clone(),
            sequence: op.key.sequence,
            action_id: op.request.action_id.clone(),
            occurrence: op.request.occurrence,
            kind: op.request.kind,
            intent_digest: op.intent.0.clone(),
            data: op.request.data.clone(),
            fork_source: fork.map(str::to_owned),
            causes: op.trace.causes.clone(),
            source: op.trace.source.clone(),
        });
    }
    if history.recorded.keys().any(|k| !matched.contains(k)) {
        return Err(mismatch(
            "A previously committed call is missing from evaluation.",
        ));
    }
    let terminal = (evaluation.status == EvaluationStatus::Completed && !history.manual_pending)
        .then(|| RunTerminal::Completed {
            result: evaluation.result.clone().unwrap_or(Value::Null),
        });
    if operations.is_empty() && terminal.is_none() {
        return Ok(None);
    }
    Ok(Some(JournalCommit {
        expected_version: version,
        operations,
        subscriptions,
        deliveries,
        terminal,
    }))
}

#[cfg(test)]
mod tests;
