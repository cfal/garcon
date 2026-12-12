use garcon_contract::workflows::{WorkflowOperationKind, WorkflowOperationStatus};
use rusqlite::{Row, types::Type};

use super::records::{AttemptStatus, OperationOrigin, RunStatus};

pub(crate) fn run_status(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Active => "active",
        RunStatus::Completed => "completed",
        RunStatus::Failed => "failed",
        RunStatus::Blocked => "blocked",
        RunStatus::Stopped => "stopped",
        RunStatus::Abandoned => "abandoned",
    }
}

pub(crate) fn operation_status(status: WorkflowOperationStatus) -> &'static str {
    match status {
        WorkflowOperationStatus::Pending => "pending",
        WorkflowOperationStatus::Running => "running",
        WorkflowOperationStatus::Completed => "completed",
        WorkflowOperationStatus::Failed => "failed",
        WorkflowOperationStatus::Unknown => "unknown",
        WorkflowOperationStatus::Stopped => "stopped",
        WorkflowOperationStatus::BudgetLimited => "budget-limited",
    }
}

pub(crate) fn operation_kind(kind: WorkflowOperationKind) -> &'static str {
    match kind {
        WorkflowOperationKind::Agent => "agent",
        WorkflowOperationKind::StartAgent => "start-agent",
        WorkflowOperationKind::Shell => "shell",
        WorkflowOperationKind::UserDecision => "user_decision",
        WorkflowOperationKind::Fork => "fork",
        WorkflowOperationKind::Timer => "timer",
        WorkflowOperationKind::Workspace => "workspace",
    }
}

pub(crate) fn operation_origin(origin: OperationOrigin) -> &'static str {
    match origin {
        OperationOrigin::Program => "program",
        OperationOrigin::RunOnly => "run-only",
    }
}

pub(crate) fn attempt_status(status: AttemptStatus) -> &'static str {
    match status {
        AttemptStatus::Claimed => "claimed",
        AttemptStatus::Succeeded => "succeeded",
        AttemptStatus::Failed => "failed",
        AttemptStatus::Unknown => "unknown",
    }
}

fn parse<T: Copy>(
    row: &Row<'_>,
    index: usize,
    values: &[T],
    text: fn(T) -> &'static str,
) -> rusqlite::Result<T> {
    let stored: String = row.get(index)?;
    values
        .iter()
        .copied()
        .find(|value| text(*value) == stored)
        .ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                Type::Text,
                format!("unrecognized workflow code {stored:?}").into(),
            )
        })
}

pub(crate) fn read_run_status(row: &Row<'_>, index: usize) -> rusqlite::Result<RunStatus> {
    parse(
        row,
        index,
        &[
            RunStatus::Active,
            RunStatus::Completed,
            RunStatus::Failed,
            RunStatus::Blocked,
            RunStatus::Stopped,
            RunStatus::Abandoned,
        ],
        run_status,
    )
}

pub(crate) fn read_operation_status(
    row: &Row<'_>,
    index: usize,
) -> rusqlite::Result<WorkflowOperationStatus> {
    parse(
        row,
        index,
        &[
            WorkflowOperationStatus::Pending,
            WorkflowOperationStatus::Running,
            WorkflowOperationStatus::Completed,
            WorkflowOperationStatus::Failed,
            WorkflowOperationStatus::Unknown,
            WorkflowOperationStatus::Stopped,
            WorkflowOperationStatus::BudgetLimited,
        ],
        operation_status,
    )
}

pub(crate) fn read_operation_kind(
    row: &Row<'_>,
    index: usize,
) -> rusqlite::Result<WorkflowOperationKind> {
    parse(
        row,
        index,
        &[
            WorkflowOperationKind::Agent,
            WorkflowOperationKind::StartAgent,
            WorkflowOperationKind::Shell,
            WorkflowOperationKind::UserDecision,
            WorkflowOperationKind::Fork,
            WorkflowOperationKind::Timer,
            WorkflowOperationKind::Workspace,
        ],
        operation_kind,
    )
}

pub(crate) fn read_attempt_status(row: &Row<'_>, index: usize) -> rusqlite::Result<AttemptStatus> {
    parse(
        row,
        index,
        &[
            AttemptStatus::Claimed,
            AttemptStatus::Succeeded,
            AttemptStatus::Failed,
            AttemptStatus::Unknown,
        ],
        attempt_status,
    )
}

pub(crate) fn read_operation_origin(
    row: &Row<'_>,
    index: usize,
) -> rusqlite::Result<OperationOrigin> {
    parse(
        row,
        index,
        &[OperationOrigin::Program, OperationOrigin::RunOnly],
        operation_origin,
    )
}
