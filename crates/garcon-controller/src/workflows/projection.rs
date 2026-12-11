use std::collections::BTreeMap;

use garcon_base::domain_error::DomainError;
use garcon_contract::{
    error_codes::ErrorCode,
    js_safe_u64::JsSafeU64,
    workflows::{
        WorkflowAction, WorkflowActionKind, WorkflowBudgetUsage, WorkflowDefinition,
        WorkflowObservationKind, WorkflowOperationKind, WorkflowOperationStatus,
        WorkflowPendingFixture, WorkflowRun, WorkflowRunDetail, WorkflowRunStatus,
        WorkflowTraceAttempt, WorkflowTraceOperation,
    },
};
use garcon_stores::workflows::{
    identity::checkpoint_source,
    records::{
        AttemptRecord, AttemptStatus, BudgetUsage, Cursor, DefinitionSummary, JournalEvent,
        JournalEventKind, OperationRecord, PublishedRevision, RunDetail, RunStatus, RunSummary,
        RunTerminal,
    },
};
use serde_json::{Map, Value, json};

const MAX_CURSOR_DIGITS: usize = 16;

pub(crate) struct RunPage<'a> {
    pub detail: &'a RunDetail,
    pub operations: &'a [OperationRecord],
    pub attempts: &'a [AttemptRecord],
    pub events: &'a [JournalEvent],
    pub next_cursor: Option<Cursor>,
}

pub(crate) fn encode_cursor(cursor: Cursor) -> String {
    cursor.to_string()
}

pub(crate) fn decode_cursor(text: &str) -> Result<Cursor, DomainError> {
    let canonical = !text.is_empty()
        && text.len() <= MAX_CURSOR_DIGITS
        && !text.starts_with('0')
        && text.bytes().all(|byte| byte.is_ascii_digit());
    canonical
        .then(|| text.parse::<u64>().ok())
        .flatten()
        .filter(|cursor| *cursor <= JsSafeU64::MAX.get())
        .ok_or_else(|| {
            DomainError::new(
                ErrorCode::WORKFLOW_VALIDATION_FAILED,
                "The page cursor is not valid.",
                400,
                false,
            )
        })
}

pub(crate) fn definition_view(revision: &PublishedRevision) -> WorkflowDefinition {
    WorkflowDefinition {
        definition_id: revision.definition_id.clone(),
        name: revision.name.clone(),
        revision: revision.revision,
        bundle_digest: revision.bundle_digest.clone(),
    }
}

pub(crate) fn definition_summary_view(summary: &DefinitionSummary) -> WorkflowDefinition {
    WorkflowDefinition {
        definition_id: summary.id.clone(),
        name: summary.name.clone(),
        revision: summary.head_revision,
        bundle_digest: summary.bundle_digest.clone(),
    }
}

pub(crate) fn run_view(summary: &RunSummary) -> WorkflowRun {
    WorkflowRun {
        run_id: summary.id.clone(),
        name: summary.name.clone(),
        status: run_status(summary),
        archived: summary.archived_at.is_some(),
        bundle_digest: summary.bundle_digest.clone(),
        journal_version: JsSafeU64::saturating_from_u64(summary.journal_version),
        is_draft_test: summary.definition_id.is_none(),
        created_at: summary.created_at.clone(),
        updated_at: summary.updated_at.clone(),
    }
}

pub(crate) fn budget_view(usage: &BudgetUsage) -> WorkflowBudgetUsage {
    WorkflowBudgetUsage {
        launches_used: usage.launches_used,
        max_launches: usage.launch_limit,
    }
}

pub(crate) fn run_detail_view(page: RunPage<'_>) -> WorkflowRunDetail {
    let detail = page.detail;
    let summary = &detail.summary;
    let evidence: BTreeMap<u64, &JournalEventKind> = page
        .events
        .iter()
        .map(|event| (event.sequence, &event.event))
        .collect();
    let mut attempts: BTreeMap<&str, Vec<&AttemptRecord>> = BTreeMap::new();
    for attempt in page.attempts {
        attempts
            .entry(attempt.operation_id.as_str())
            .or_default()
            .push(attempt);
    }
    for grouped in attempts.values_mut() {
        grouped.sort_by_key(|attempt| attempt.number);
    }
    let trace = page
        .operations
        .iter()
        .map(|operation| {
            trace_operation(
                operation,
                attempts
                    .get(operation.id.as_str())
                    .map_or(&[][..], Vec::as_slice),
                &evidence,
            )
        })
        .collect();
    let accepting_decisions = summary.status == RunStatus::Active && summary.archived_at.is_none();
    let pending = if accepting_decisions {
        pending_decisions(page.operations, &detail.snapshot.program.actions)
    } else {
        Vec::new()
    };
    WorkflowRunDetail {
        run: run_view(summary),
        budget: budget_view(&summary.budget),
        diagnostic: match &detail.terminal {
            Some(RunTerminal::Blocked { diagnostic } | RunTerminal::Failed { diagnostic }) => {
                Some(diagnostic.clone())
            }
            Some(RunTerminal::Completed { .. }) | None => None,
        },
        inputs: detail.snapshot.inputs.clone(),
        trace,
        pending,
        next_cursor: page.next_cursor.map(encode_cursor),
        result: match &detail.terminal {
            Some(RunTerminal::Completed { result }) => Some(result.clone()),
            _ => None,
        },
    }
}

fn run_status(summary: &RunSummary) -> WorkflowRunStatus {
    let attention = &summary.attention;
    match summary.status {
        RunStatus::Completed => WorkflowRunStatus::Completed,
        RunStatus::Failed => WorkflowRunStatus::Failed,
        RunStatus::Stopped => WorkflowRunStatus::Stopped,
        RunStatus::Abandoned => WorkflowRunStatus::Abandoned,
        RunStatus::Blocked => WorkflowRunStatus::NeedsAttention,
        RunStatus::Active
            if attention.unknown > 0 || attention.failed > 0 || attention.budget_limited > 0 =>
        {
            WorkflowRunStatus::NeedsAttention
        }
        RunStatus::Active if attention.awaiting_decision > 0 && attention.running == 0 => {
            WorkflowRunStatus::AwaitingDecision
        }
        RunStatus::Active => WorkflowRunStatus::Running,
    }
}

fn trace_operation(
    operation: &OperationRecord,
    attempts: &[&AttemptRecord],
    evidence: &BTreeMap<u64, &JournalEventKind>,
) -> WorkflowTraceOperation {
    WorkflowTraceOperation {
        id: operation.id.clone(),
        kind: operation.kind,
        branch_path: operation.branch_path.clone(),
        action_id: operation.action_id.clone(),
        occurrence: operation.occurrence,
        status: operation.status,
        data: operation.data.clone(),
        result: operation_result(operation, attempts, evidence),
        attempts: attempts
            .iter()
            .map(|attempt| WorkflowTraceAttempt {
                number: attempt.number,
                status: attempt_status(attempt.status),
                chat_id: attempt
                    .chat_confirmed
                    .then(|| attempt.reservation.chat_id.clone())
                    .flatten(),
                reason: attempt.reason.clone(),
            })
            .collect(),
        causes: operation.causes.clone(),
        fork_from: operation
            .fork_source
            .as_deref()
            .and_then(checkpoint_source)
            .map(|(source, _)| source.to_owned()),
        source: None,
    }
}

fn operation_result(
    operation: &OperationRecord,
    attempts: &[&AttemptRecord],
    evidence: &BTreeMap<u64, &JournalEventKind>,
) -> Option<Value> {
    match operation.status {
        WorkflowOperationStatus::Completed => match evidence.get(&operation.result_sequence?)? {
            JournalEventKind::Succeeded {
                operation_id,
                result,
                ..
            } if *operation_id == operation.id => Some(result.clone()),
            JournalEventKind::Decided {
                operation_id,
                choice_id,
                fields,
                ..
            } if *operation_id == operation.id => {
                let mut answer = Map::new();
                answer.insert("choice".to_owned(), Value::String(choice_id.clone()));
                for (name, value) in fields {
                    answer.insert(name.clone(), value.clone());
                }
                Some(Value::Object(answer))
            }
            _ => None,
        },
        WorkflowOperationStatus::Failed | WorkflowOperationStatus::Unknown => attempts
            .last()
            .and_then(|attempt| attempt.reason.as_ref())
            .map(|message| json!({ "message": message })),
        WorkflowOperationStatus::Pending
        | WorkflowOperationStatus::Running
        | WorkflowOperationStatus::Stopped
        | WorkflowOperationStatus::BudgetLimited => None,
    }
}

fn attempt_status(status: AttemptStatus) -> WorkflowOperationStatus {
    match status {
        AttemptStatus::Claimed => WorkflowOperationStatus::Running,
        AttemptStatus::Succeeded => WorkflowOperationStatus::Completed,
        AttemptStatus::Failed => WorkflowOperationStatus::Failed,
        AttemptStatus::Unknown => WorkflowOperationStatus::Unknown,
    }
}

fn pending_decisions(
    operations: &[OperationRecord],
    actions: &[WorkflowAction],
) -> Vec<WorkflowPendingFixture> {
    operations
        .iter()
        .filter(|operation| {
            operation.kind == WorkflowOperationKind::UserDecision
                && operation.status == WorkflowOperationStatus::Pending
        })
        .filter_map(|operation| {
            let action = actions.iter().find(|action| {
                action.id == operation.action_id && action.kind == WorkflowActionKind::UserDecision
            })?;
            Some(WorkflowPendingFixture {
                operation_id: operation.id.clone(),
                branch_path: operation.branch_path.clone(),
                action_id: operation.action_id.clone(),
                occurrence: operation.occurrence,
                kind: operation.kind,
                choices: action.choices.clone(),
                accepts: vec![WorkflowObservationKind::Decision],
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
