use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::{
    error_codes::ErrorCode,
    js_safe_u64::JsSafeU64,
    workflows::{
        SidebarAttemptLink, WorkflowAction, WorkflowActionKind, WorkflowBudget,
        WorkflowBudgetUsage, WorkflowDefinition, WorkflowObservationKind, WorkflowOperationKind,
        WorkflowOperationStatus, WorkflowPendingFixture, WorkflowPublishedIdentity, WorkflowRun,
        WorkflowRunAdditions, WorkflowRunDetail, WorkflowRunOutstanding, WorkflowRunStatus,
        WorkflowSettings, WorkflowSidebarAttention, WorkflowSidebarRun, WorkflowTraceAttempt,
        WorkflowTraceOperation, WorkflowTurnReceipt, WorkflowTurnResult,
        validate_workflow_sidebar_runs,
    },
};
use garcon_http::routes::chats::WorkflowSidebarSummaries;
use garcon_interface::{domain_error::DomainError, resources::ExecutorResult};
use garcon_stores::{
    settings::SettingsStore,
    workflows::{
        WorkflowJournal,
        errors::WorkflowStoreError,
        identity::checkpoint_source,
        records::{
            AttemptRecord, AttemptStatus, BudgetUsage, Cursor, DefinitionSummary, JournalEvent,
            JournalEventKind, LinkedOperation, OperationRecord, PendingDecision, PublishedRevision,
            RunAttention, RunOutstanding, RunPageRecord, RunStatus, RunSummary, RunTerminal,
            SidebarLink, SidebarRun, SidebarSnapshot,
        },
    },
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

const MAX_CURSOR_DIGITS: usize = 16;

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
        saved_by_chat_id: revision
            .published_by
            .strip_prefix("chat:")
            .map(str::to_owned),
        definition_id: revision.definition_id.clone(),
        name: revision.name.clone(),
        revision: revision.revision,
        bundle_digest: revision.bundle_digest.clone(),
    }
}

pub(crate) fn definition_summary_view(summary: &DefinitionSummary) -> WorkflowDefinition {
    WorkflowDefinition {
        saved_by_chat_id: None,
        definition_id: summary.id.clone(),
        name: summary.name.clone(),
        revision: summary.head_revision,
        bundle_digest: summary.bundle_digest.clone(),
    }
}

pub(crate) fn run_view(summary: &RunSummary) -> WorkflowRun {
    WorkflowRun {
        run_id: summary.id.clone(),
        origin: summary.origin.clone(),
        published: summary.definition_id.clone().zip(summary.revision).map(
            |(definition_id, revision)| WorkflowPublishedIdentity {
                definition_id,
                revision,
            },
        ),
        name: summary.name.clone(),
        status: run_status(summary.status, &summary.attention),
        archived: summary.archived_at.is_some(),
        bundle_digest: summary.bundle_digest.clone(),
        journal_version: JsSafeU64::saturating_from_u64(summary.journal_version),
        is_unsaved: summary.definition_id.is_none(),
        created_at: summary.created_at.clone(),
        updated_at: summary.updated_at.clone(),
    }
}

pub(crate) fn outstanding_view(outstanding: &RunOutstanding) -> WorkflowRunOutstanding {
    WorkflowRunOutstanding {
        claimed_attempts: outstanding.claimed_attempts,
        unknown_attempts: outstanding.unknown_attempts,
        can_archive: outstanding.can_archive,
        can_abandon: outstanding.can_abandon,
    }
}

pub(crate) fn budget_view(usage: &BudgetUsage) -> WorkflowBudgetUsage {
    WorkflowBudgetUsage {
        launches_used: usage.launches_used,
        max_launches: usage.launch_limit,
    }
}

pub(crate) fn run_page_view(page: RunPageRecord) -> WorkflowRunDetail {
    let RunPageRecord {
        detail,
        mut operations,
        pending_decisions: decisions,
        pending_truncated,
        next_cursor,
    } = page;
    let summary = &detail.summary;
    let admitting = summary.status == RunStatus::Active && summary.archived_at.is_none();
    let (pending, additions) = if admitting {
        let actions = detail.snapshot.program.actions;
        let pending = pending_decisions(decisions, &actions, detail.pending_bypass);
        (pending, Some(run_additions(actions, &mut operations)))
    } else {
        (Vec::new(), None)
    };
    let (diagnostic, result) = match detail.terminal {
        Some(RunTerminal::Failed { diagnostic }) => (Some(diagnostic), None),
        Some(RunTerminal::Completed { result }) => (None, Some(result)),
        None => (None, None),
    };
    WorkflowRunDetail {
        run: run_view(summary),
        launch_target: detail.snapshot.target,
        launch_budget: WorkflowBudget {
            max_launches: detail.snapshot.budget.launches,
        },
        budget: budget_view(&summary.budget),
        outstanding: outstanding_view(&detail.outstanding),
        diagnostic,
        inputs: detail.snapshot.inputs,
        trace: operations.into_iter().map(trace_operation).collect(),
        pending,
        pending_truncated: admitting && pending_truncated,
        additions,
        next_cursor: next_cursor.map(encode_cursor),
        result,
    }
}

fn run_additions(
    actions: Vec<WorkflowAction>,
    operations: &mut [LinkedOperation],
) -> WorkflowRunAdditions {
    WorkflowRunAdditions {
        action_ids: actions
            .into_iter()
            .filter(|action| super::runs::run_only_kind(action).is_some())
            .map(|action| action.id)
            .collect(),
        open_signals: operations
            .iter_mut()
            .filter(|linked| !linked.open_signals.is_empty())
            .map(|linked| {
                (
                    linked.record.id.clone(),
                    std::mem::take(&mut linked.open_signals),
                )
            })
            .collect(),
    }
}

fn run_status(status: RunStatus, attention: &RunAttention) -> WorkflowRunStatus {
    match status {
        RunStatus::Completed => WorkflowRunStatus::Completed,
        RunStatus::Failed => WorkflowRunStatus::Failed,
        RunStatus::Stopped => WorkflowRunStatus::Stopped,
        RunStatus::Abandoned => WorkflowRunStatus::Abandoned,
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

pub(crate) struct WorkflowSidebarReader {
    pub journal: Option<Rc<WorkflowJournal>>,
    pub unavailable: ErrorCode,
    pub registry: Rc<garcon_chats::store::ChatRegistry>,
    pub settings: Rc<SettingsStore>,
}

#[async_trait(?Send)]
impl WorkflowSidebarSummaries for WorkflowSidebarReader {
    async fn sidebar_summaries(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<Vec<WorkflowSidebarRun>> {
        let Some(journal) = &self.journal else {
            let error = if self.unavailable == ErrorCode::WORKFLOW_SCHEMA_INCOMPATIBLE {
                super::errors::incompatible_schema()
            } else {
                super::errors::store_error(WorkflowStoreError::unavailable())
            };
            return Err(error.into());
        };
        let snapshot = journal
            .sidebar_summaries(signal)
            .await
            .map_err(super::errors::store_error)?;
        let mut runs = sidebar_view(snapshot)?;
        decorate_sidebar_runs(&mut runs, &self.registry, &self.settings.snapshot());
        Ok(runs)
    }
}

fn decorate_sidebar_runs(
    runs: &mut [WorkflowSidebarRun],
    registry: &garcon_chats::store::ChatRegistry,
    settings: &Rc<garcon_stores::settings::ProjectSettings>,
) {
    let snapshot = registry.snapshot();
    let pinned = registry.pinned_chat_ids(settings);
    for run in runs {
        if let Some(entry) = snapshot.workflow_runs.get(run.run_id.as_str()) {
            run.parent_chat_id.clone_from(&entry.parent_chat_id);
            run.executor_id.clone_from(&entry.executor_id);
            run.project_path.clone_from(&entry.project_path);
        }
        run.is_pinned = pinned.contains(&run.run_id);
        run.owned_chat_ids = registry.workflow_owned_branch(&run.run_id);
        run.child_chat_ids = run
            .owned_chat_ids
            .iter()
            .filter(|id| snapshot.workflow_parents.contains_key(*id))
            .cloned()
            .collect();
    }
}

pub(crate) fn sidebar_view(
    snapshot: SidebarSnapshot,
) -> Result<Vec<WorkflowSidebarRun>, DomainError> {
    let runs = snapshot
        .runs
        .into_iter()
        .map(sidebar_run_view)
        .collect::<Vec<_>>();
    if validate_workflow_sidebar_runs(&runs).is_err() {
        Err(DomainError::new(
            ErrorCode::INTERNAL_ERROR,
            "The workflow sidebar snapshot is not valid.",
            500,
            false,
        ))
    } else {
        Ok(runs)
    }
}

fn sidebar_run_view(run: SidebarRun) -> WorkflowSidebarRun {
    let SidebarRun {
        is_archived,
        run_id,
        name,
        status,
        origin,
        definition_id,
        updated_at,
        journal_version,
        attention,
        has_unresolved_attempts,
        links,
        links_truncated,
    } = run;
    WorkflowSidebarRun {
        parent_chat_id: None,
        project_path: Default::default(),
        executor_id: Default::default(),
        is_pinned: Default::default(),
        is_archived,
        child_chat_ids: Default::default(),
        owned_chat_ids: Default::default(),
        run_id,
        name,
        status: run_status(status, &attention),
        origin,
        definition_id,
        updated_at,
        journal_version: JsSafeU64::saturating_from_u64(journal_version),
        attention: WorkflowSidebarAttention {
            running: attention.running,
            awaiting_decision: attention.awaiting_decision,
            failed: attention.failed,
            unknown: attention.unknown,
            budget_limited: attention.budget_limited,
        },
        has_unresolved_attempts,
        links: links.into_iter().map(sidebar_link_view).collect(),
        links_truncated,
    }
}

fn sidebar_link_view(link: SidebarLink) -> SidebarAttemptLink {
    let SidebarLink {
        operation_id,
        attempt,
        chat_id,
        attempt_count,
        active,
    } = link;
    SidebarAttemptLink {
        operation_id,
        attempt,
        chat_id,
        attempt_count,
        active,
    }
}

fn trace_operation(linked: LinkedOperation) -> WorkflowTraceOperation {
    let LinkedOperation {
        record: operation,
        mut attempts,
        result: evidence,
        ..
    } = linked;
    attempts.sort_by_key(|attempt| attempt.number);
    let latest = attempts.last();
    let resolved_settings = latest.and_then(|attempt| attempt.resolved_settings.clone());
    let receipt = match operation.kind {
        WorkflowOperationKind::GetTurn => operation
            .data
            .get("receipt")
            .and_then(|value| WorkflowTurnReceipt::deserialize(value).ok()),
        _ => latest.and_then(|attempt| attempt.receipt.clone()),
    };
    let failed_turn = failed_observation(&operation, latest, evidence.as_ref());
    let answered_by = evidence.as_ref().and_then(|event| match &event.event {
        JournalEventKind::Decided {
            actor,
            operation_id,
            ..
        } if operation_id == &operation.id
            && Some(event.sequence) == operation.result_sequence
            && operation.status == WorkflowOperationStatus::Completed =>
        {
            Some(actor.clone())
        }
        _ => None,
    });
    let result = operation_result(&operation, &attempts, evidence);
    let turn = failed_turn
        .or_else(|| match operation.kind {
            WorkflowOperationKind::Agent
            | WorkflowOperationKind::Shell
            | WorkflowOperationKind::ResumeAgent
            | WorkflowOperationKind::GetTurn
            | WorkflowOperationKind::Fork => WorkflowTurnResult::deserialize(result.as_ref()?).ok(),
            _ => None,
        })
        .or_else(|| {
            if operation.kind == WorkflowOperationKind::GetTurn || receipt.is_none() {
                return None;
            }
            latest.and_then(|attempt| attempt.turn.clone())
        })
        .filter(|turn| {
            receipt
                .as_ref()
                .is_none_or(|receipt| turn.matches_receipt(receipt))
        });
    WorkflowTraceOperation {
        answered_by,
        resolved_settings,
        receipt,
        turn,
        id: operation.id,
        kind: operation.kind,
        branch_path: operation.branch_path,
        action_id: operation.action_id,
        occurrence: operation.occurrence,
        status: operation.status,
        data: operation.data,
        result,
        attempts: attempts
            .into_iter()
            .map(|attempt| WorkflowTraceAttempt {
                number: attempt.number,
                status: attempt_status(attempt.status),
                can_retry: attempt.can_retry,
                can_abandon: attempt.can_abandon,
                outstanding_unknown: Some(attempt.outstanding_unknown),
                chat_id: attempt
                    .reservation
                    .filter(|_| attempt.chat_confirmed)
                    .and_then(|reservation| reservation.chat_id),
                reason: attempt.reason,
            })
            .collect(),
        causes: operation.causes,
        fork_from: operation
            .fork_source
            .as_deref()
            .and_then(checkpoint_source)
            .map(|(source, _)| source.to_owned()),
        source: operation.source,
    }
}

fn failed_observation(
    operation: &OperationRecord,
    latest: Option<&AttemptRecord>,
    evidence: Option<&JournalEvent>,
) -> Option<WorkflowTurnResult> {
    let event = evidence.filter(|event| Some(event.sequence) == operation.result_sequence)?;
    let (operation_id, attempt, turn) = match (&event.event, operation.status) {
        (
            JournalEventKind::Failed {
                operation_id,
                attempt,
                turn,
                ..
            },
            WorkflowOperationStatus::Failed,
        )
        | (
            JournalEventKind::Unknown {
                operation_id,
                attempt,
                turn,
                ..
            },
            WorkflowOperationStatus::Unknown,
        ) => (operation_id, attempt, turn),
        _ => return None,
    };
    if operation_id != &operation.id || latest?.number != *attempt {
        return None;
    }
    turn.clone()
}

fn operation_result(
    operation: &OperationRecord,
    attempts: &[AttemptRecord],
    evidence: Option<JournalEvent>,
) -> Option<Value> {
    match operation.status {
        WorkflowOperationStatus::Completed => match evidence
            .filter(|event| Some(event.sequence) == operation.result_sequence)?
            .event
        {
            JournalEventKind::Succeeded {
                operation_id,
                result,
                ..
            } if operation_id == operation.id => Some(result),
            JournalEventKind::TimerFired {
                operation_id,
                due_at_ms,
            } if operation_id == operation.id => Some(json!({ "dueAtMs": due_at_ms })),
            JournalEventKind::Decided {
                operation_id,
                choice_id,
                fields,
                ..
            } if operation_id == operation.id => {
                let mut answer = Map::new();
                if !choice_id.is_empty() {
                    answer.insert("choice".to_owned(), Value::String(choice_id));
                }
                answer.extend(fields);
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
    pending: Vec<PendingDecision>,
    actions: &[WorkflowAction],
    mut bypass: std::collections::BTreeMap<String, WorkflowSettings>,
) -> Vec<WorkflowPendingFixture> {
    pending
        .into_iter()
        .filter_map(|decision| {
            let action = actions
                .iter()
                .find(|action| action.id == decision.action_id)?;
            let pending_bypass = bypass.remove(&decision.operation_id);
            if action.kind != WorkflowActionKind::UserDecision && pending_bypass.is_none() {
                return None;
            }
            Some(WorkflowPendingFixture {
                prompt: decision.prompt.or_else(|| action.prompt.clone()),
                pending_bypass,
                operation_id: decision.operation_id,
                branch_path: decision.branch_path,
                action_id: decision.action_id,
                occurrence: decision.occurrence,
                kind: WorkflowOperationKind::UserDecision,
                choices: action.choices.clone(),
                accepts: vec![WorkflowObservationKind::Decision],
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
