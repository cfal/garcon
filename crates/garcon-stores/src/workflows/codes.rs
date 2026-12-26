use garcon_contract::workflows::{WorkflowOperationKind, WorkflowOperationStatus};
use rusqlite::{Row, types::Type};

use super::records::{AttemptStatus, OperationOrigin, RunStatus};

pub(crate) fn run_status(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Active => "active",
        RunStatus::Completed => "completed",
        RunStatus::Failed => "failed",
        RunStatus::Stopped => "stopped",
        RunStatus::Abandoned => "abandoned",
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
    if row.get_ref(index)?.as_str().ok() == Some("blocked") {
        return Ok(RunStatus::Failed);
    }
    parse(
        row,
        index,
        &[
            RunStatus::Active,
            RunStatus::Completed,
            RunStatus::Failed,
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
        WorkflowOperationStatus::as_str,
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
            WorkflowOperationKind::ResumeAgent,
            WorkflowOperationKind::GetTurn,
            WorkflowOperationKind::Shell,
            WorkflowOperationKind::UserDecision,
            WorkflowOperationKind::Fork,
            WorkflowOperationKind::Timer,
            WorkflowOperationKind::Workspace,
        ],
        WorkflowOperationKind::as_str,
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
