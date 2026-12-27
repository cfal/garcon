use std::fmt;

use crate::error::StoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkflowStoreErrorKind {
    Unavailable,
    IncompatibleSchema,
    UnreadableRun,
    NotFound,
    Conflict,
    StaleVersion,
    IdempotencyConflict,
    LimitReached,
    Invalid,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowStoreError {
    pub kind: WorkflowStoreErrorKind,
    pub message: String,
}

impl WorkflowStoreError {
    pub fn new(kind: WorkflowStoreErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn incompatible_schema() -> Self {
        Self::new(
            WorkflowStoreErrorKind::IncompatibleSchema,
            "Incompatible workflows.sqlite schema. Keep this workspace intact and use a fresh development workspace. Deletion is blocked because workflow references are unknown.",
        )
    }

    pub fn unavailable() -> Self {
        Self::new(
            WorkflowStoreErrorKind::Unavailable,
            "Workflow storage is unavailable. Restart the server or restore a valid database.",
        )
    }

    pub(crate) fn cancelled() -> Self {
        Self::new(
            WorkflowStoreErrorKind::Cancelled,
            "The workflow request was cancelled.",
        )
    }
}

impl fmt::Display for WorkflowStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for WorkflowStoreError {}

pub type WorkflowResult<T> = Result<T, WorkflowStoreError>;

#[derive(Debug)]
pub(crate) enum Fault {
    Domain(WorkflowStoreError),
    Storage(StoreError),
}

pub(crate) type FaultResult<T> = Result<T, Fault>;

impl From<WorkflowStoreError> for Fault {
    fn from(error: WorkflowStoreError) -> Self {
        Self::Domain(error)
    }
}

impl From<rusqlite::Error> for Fault {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error.into())
    }
}

impl From<serde_json::Error> for Fault {
    fn from(error: serde_json::Error) -> Self {
        Self::Storage(error.into())
    }
}

impl From<StoreError> for Fault {
    fn from(error: StoreError) -> Self {
        Self::Storage(error)
    }
}

impl From<garcon_js::InvalidTimeValue> for Fault {
    fn from(error: garcon_js::InvalidTimeValue) -> Self {
        Self::Storage(error.into())
    }
}

pub(crate) fn not_found(message: impl Into<String>) -> Fault {
    WorkflowStoreError::new(WorkflowStoreErrorKind::NotFound, message).into()
}

pub(crate) fn conflict(message: impl Into<String>) -> Fault {
    WorkflowStoreError::new(WorkflowStoreErrorKind::Conflict, message).into()
}

pub(crate) fn invalid(message: impl Into<String>) -> Fault {
    WorkflowStoreError::new(WorkflowStoreErrorKind::Invalid, message).into()
}

pub(crate) fn limit_reached(message: impl Into<String>) -> Fault {
    WorkflowStoreError::new(WorkflowStoreErrorKind::LimitReached, message).into()
}

pub(crate) fn stale_version(expected: u64, current: u64) -> Fault {
    WorkflowStoreError::new(
        WorkflowStoreErrorKind::StaleVersion,
        format!("The run journal is at version {current}, not {expected}."),
    )
    .into()
}

pub(crate) fn idempotency_conflict() -> Fault {
    WorkflowStoreError::new(
        WorkflowStoreErrorKind::IdempotencyConflict,
        "This operation ID was already used for a different request.",
    )
    .into()
}

pub(crate) fn cancelled() -> Fault {
    WorkflowStoreError::cancelled().into()
}

pub fn duplicate_name(ids: &[String]) -> Option<String> {
    match ids {
        [] => None,
        [id] => Some(format!(
            "A workflow with this name already exists. Use update_saved_workflow with ID {id}."
        )),
        _ => Some(format!(
            "Several workflows have this name. Use update_saved_workflow with one of these IDs: {}.",
            ids.join(", ")
        )),
    }
}
