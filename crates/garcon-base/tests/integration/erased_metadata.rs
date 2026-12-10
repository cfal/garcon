use std::error::Error;

use garcon_base::{
    chat_board_error::ChatBoardDomainError,
    domain_error::{DomainError, TranscriptHistoryUnavailableError},
    errors::{NamedError, abort_error, error_metadata, share_error, timeout_error},
    executor_disconnect::ExecutorSessionLostError,
    http_body::MalformedJsonError,
    json_file_store::ReadJsonStateError,
    keyed_lock::LockAborted,
    path_boundary::{ProjectBoundaryError, ProjectPathError},
    ticket_error::TicketDomainError,
    workspace_lease::{LockHeldError, WorkspaceLeaseCompromised},
};
use garcon_contract::{
    error_codes::ErrorCode,
    git_error::{GitServiceError, GitServiceErrorCode},
    project_resolution::ProjectUnavailableReason,
    server_runtime::ServerRuntimeContractError,
    terminal::TerminalErrorCode,
    terminal_error::TerminalError,
    ticket_validation::TicketValidationError,
    tickets::TicketErrorCode,
};
use garcon_interface::{
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
    model_discovery_error::ModelDiscoveryUnavailableError,
};
use garcon_js::InvalidTimeValue;

type Case = (
    &'static str,
    Box<dyn Error>,
    &'static str,
    Option<&'static str>,
);

fn missing_file() -> std::io::Error {
    std::fs::read("/nonexistent-garcon-erased-metadata").unwrap_err()
}

fn constructed() -> Vec<Case> {
    let ticket_not_found = TicketErrorCode::try_from(ErrorCode::TICKET_NOT_FOUND).unwrap();
    vec![
        (
            "DomainError",
            Box::new(DomainError::new(
                ErrorCode::SESSION_NOT_FOUND,
                "Missing",
                404,
                false,
            )),
            "DomainError",
            Some("SESSION_NOT_FOUND"),
        ),
        (
            "DomainError validation",
            Box::new(DomainError::new_validation("Invalid")),
            "ValidationDomainError",
            Some("VALIDATION_FAILED"),
        ),
        (
            "DomainError project unavailable",
            Box::new(DomainError::new_project_unavailable(
                "/project",
                ProjectUnavailableReason::NotFound,
            )),
            "ProjectUnavailableError",
            Some("PROJECT_UNAVAILABLE"),
        ),
        (
            "DomainError ownership transfer pending",
            Box::new(DomainError::new_ownership_transfer_pending()),
            "OwnershipTransferPendingError",
            Some("OWNERSHIP_TRANSFER_PENDING"),
        ),
        (
            "DomainError carryover history unavailable",
            Box::new(DomainError::new_carry_over_history_unavailable()),
            "CarryOverHistoryUnavailableError",
            Some("CARRYOVER_HISTORY_UNAVAILABLE"),
        ),
        (
            "TicketDomainError",
            Box::new(TicketDomainError::new(
                ticket_not_found,
                "Missing",
                None,
                None,
            )),
            "TicketDomainError",
            Some("TICKET_NOT_FOUND"),
        ),
        (
            "TranscriptHistoryUnavailableError",
            Box::new(TranscriptHistoryUnavailableError::new(
                "SYNTHETIC",
                true,
                None,
            )),
            "DomainError",
            Some("TRANSCRIPT_UNAVAILABLE"),
        ),
        (
            "ChatBoardDomainError",
            Box::new(ChatBoardDomainError::new(
                "CHAT_BOARD_NOT_FOUND",
                "Missing",
                404,
                false,
            )),
            "ChatBoardDomainError",
            Some("CHAT_BOARD_NOT_FOUND"),
        ),
        (
            "ExecutorSessionLostError",
            Box::new(ExecutorSessionLostError::new(
                AgentDeliveryOutcome::Unknown,
                "Lost",
            )),
            "AgentCallError",
            Some("OUTCOME_UNKNOWN"),
        ),
        (
            "LockHeldError",
            Box::new(LockHeldError),
            "Error",
            Some("ELOCKED"),
        ),
        (
            "WorkspaceLeaseCompromised",
            Box::new(WorkspaceLeaseCompromised {
                cause: missing_file(),
            }),
            "Error",
            Some("ECOMPROMISED"),
        ),
        (
            "ProjectPathError::Boundary",
            Box::new(ProjectPathError::from(ProjectBoundaryError::default())),
            "ProjectBoundaryError",
            None,
        ),
        (
            "ProjectBoundaryError",
            Box::new(ProjectBoundaryError::default()),
            "ProjectBoundaryError",
            None,
        ),
        (
            "ReadJsonStateError::Clock",
            Box::new(ReadJsonStateError::from(InvalidTimeValue)),
            "RangeError",
            None,
        ),
        (
            "MalformedJsonError::Syntax",
            Box::new(MalformedJsonError::Syntax),
            "MalformedJsonError",
            None,
        ),
        (
            "MalformedJsonError::LoneSurrogate",
            Box::new(MalformedJsonError::LoneSurrogate),
            "MalformedJsonError",
            None,
        ),
        ("LockAborted", Box::new(LockAborted), "AbortError", None),
        ("abort_error", abort_error(), "AbortError", None),
        ("timeout_error", timeout_error(), "TimeoutError", None),
        (
            "NamedError",
            Box::new(NamedError {
                name: "FixtureError".into(),
                message: "Fixture".into(),
                code: Some("FIXTURE".into()),
            }),
            "FixtureError",
            Some("FIXTURE"),
        ),
        (
            "SharedDiagnosticError",
            Box::new(share_error(Box::new(LockHeldError))),
            "Error",
            Some("ELOCKED"),
        ),
        (
            "AgentCallError",
            Box::new(AgentCallError::with_code(
                AgentDeliveryOutcome::NotDispatched,
                "Busy",
                AgentIntegrationErrorCode::EXECUTOR_BUSY,
            )),
            "AgentCallError",
            Some("EXECUTOR_BUSY"),
        ),
        (
            "AgentIntegrationError",
            Box::new(AgentIntegrationError::new(
                AgentIntegrationErrorCode::PROVIDER_FAILURE,
                "Failed",
                false,
                None,
            )),
            "AgentIntegrationError",
            Some("PROVIDER_FAILURE"),
        ),
        (
            "ModelDiscoveryUnavailableError",
            Box::new(ModelDiscoveryUnavailableError::new(
                "Unavailable",
                Vec::new(),
            )),
            "ModelDiscoveryUnavailableError",
            None,
        ),
        (
            "ModelDiscoveryUnavailableError with diagnostic",
            Box::new(
                ModelDiscoveryUnavailableError::new("Unavailable", Vec::new())
                    .with_diagnostic("TimeoutError", "DISCOVERY_TIMEOUT"),
            ),
            "TimeoutError",
            Some("DISCOVERY_TIMEOUT"),
        ),
        (
            "GitServiceError",
            Box::new(GitServiceError::new(
                GitServiceErrorCode::GIT_NOT_REPO,
                "Not a repository",
            )),
            "GitServiceError",
            Some("GIT_NOT_REPO"),
        ),
        (
            "TerminalError",
            Box::new(TerminalError::new(
                TerminalErrorCode::TERMINAL_NOT_FOUND,
                "Missing",
            )),
            "TerminalError",
            Some("terminal-not-found"),
        ),
        (
            "ServerRuntimeContractError",
            Box::new(ServerRuntimeContractError::new("Invalid")),
            "ServerRuntimeContractError",
            None,
        ),
        (
            "TicketValidationError",
            Box::new(TicketValidationError::new("Invalid")),
            "TicketValidationError",
            None,
        ),
        (
            "InvalidTimeValue",
            Box::new(InvalidTimeValue),
            "RangeError",
            None,
        ),
        (
            "an unrecognized error",
            Box::new(std::fmt::Error),
            "Error",
            None,
        ),
    ]
}

fn assert_resolves(cases: &[Case]) {
    for (label, error, name, code) in cases {
        let metadata = error_metadata(error.as_ref());
        assert_eq!((metadata.name, metadata.code), (*name, *code), "{label}");
    }
}

#[test]
fn every_constructed_error_garcon_base_resolves_keeps_its_name_and_code_once_erased() {
    assert_resolves(&constructed());
}

#[cfg(unix)]
mod real_failures {
    use std::path::Path;

    use garcon_base::{
        json_file_store::{JsonFileStore, JsonWriteOptions, WriteFileError},
        stored_json::parse_stored_json,
        workspace_lease::{
            AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease,
        },
    };
    use garcon_contract::chat_id::parse_chat_id;
    use serde_json::json;
    use tokio::task::LocalSet;

    use super::*;

    fn lease_options() -> WorkspaceLeaseOptions {
        WorkspaceLeaseOptions {
            retries: Some(0),
            stale_ms: Some(2_000),
            update_ms: Some(1_000),
            ..Default::default()
        }
    }

    async fn failed_reads(root: &Path) -> (ReadJsonStateError, ReadJsonStateError) {
        let corrupt = root.join("corrupt.json");
        std::fs::write(&corrupt, "{").unwrap();
        let corrupt = JsonFileStore::default()
            .read_json_state_file(corrupt.to_str().unwrap(), || (), |_| Ok(()))
            .await
            .unwrap_err();
        (ReadJsonStateError::from(missing_file()), corrupt)
    }

    async fn failed_atomic_write(root: &Path) -> WriteFileError {
        let target = root.join("occupied");
        std::fs::create_dir_all(target.join("child")).unwrap();
        JsonFileStore::default()
            .write_json_file_atomic(
                target.to_str().unwrap(),
                &json!({}),
                JsonWriteOptions::default(),
            )
            .await
            .unwrap_err()
    }

    async fn real_failures(root: &Path) -> Vec<Case> {
        let workspace = root.join("workspace");
        let held = acquire_workspace_lease(&workspace, lease_options())
            .await
            .unwrap();
        let in_use = acquire_workspace_lease(&workspace, lease_options())
            .await
            .err()
            .unwrap();
        let second_in_use = match acquire_workspace_lease(&workspace, lease_options()).await {
            Err(AcquireWorkspaceLeaseError::InUse(error)) => error,
            _ => panic!("a held workspace refuses a second lease"),
        };
        held.release().await.unwrap();
        let blocked = root.join("file");
        std::fs::write(&blocked, "").unwrap();
        let lease_io = acquire_workspace_lease(blocked.join("child"), lease_options())
            .await
            .err()
            .unwrap();
        let (read_io, corrupt) = failed_reads(root).await;
        let ReadJsonStateError::Corrupt(corrupt_file) = failed_reads(root).await.1 else {
            panic!("invalid JSON reads as a corrupt state file");
        };
        let atomic = failed_atomic_write(root).await;
        let WriteFileError::Atomic(atomic_error) = failed_atomic_write(root).await else {
            panic!("a missing directory fails the atomic write");
        };
        let serialize =
            serde_json::to_vec(&std::collections::HashMap::from([(vec![0u8], 0)])).unwrap_err();
        vec![
            (
                "io::Error",
                Box::new(missing_file()),
                "Error",
                Some("ENOENT"),
            ),
            (
                "AcquireWorkspaceLeaseError::InUse",
                Box::new(in_use),
                "WorkspaceInUseError",
                Some("WORKSPACE_IN_USE"),
            ),
            (
                "AcquireWorkspaceLeaseError::Io",
                Box::new(lease_io),
                "Error",
                Some("ENOTDIR"),
            ),
            (
                "WorkspaceInUseError",
                Box::new(second_in_use),
                "WorkspaceInUseError",
                Some("WORKSPACE_IN_USE"),
            ),
            (
                "ReadJsonStateError::Io",
                Box::new(read_io),
                "Error",
                Some("ENOENT"),
            ),
            (
                "ReadJsonStateError::Corrupt",
                Box::new(corrupt),
                "CorruptStateFileError",
                None,
            ),
            (
                "CorruptStateFileError",
                Box::new(corrupt_file),
                "CorruptStateFileError",
                None,
            ),
            (
                "WriteFileError::Atomic",
                Box::new(atomic),
                "AtomicJsonWriteError",
                None,
            ),
            (
                "AtomicJsonWriteError",
                Box::new(atomic_error),
                "AtomicJsonWriteError",
                None,
            ),
            (
                "WriteFileError::Io",
                Box::new(WriteFileError::from(missing_file())),
                "Error",
                Some("ENOENT"),
            ),
            (
                "ProjectPathError::Io",
                Box::new(ProjectPathError::from(missing_file())),
                "Error",
                Some("ENOENT"),
            ),
            (
                "WriteFileError::Json",
                Box::new(WriteFileError::from(serialize)),
                "TypeError",
                None,
            ),
            (
                "MalformedStoredJsonError",
                Box::new(parse_stored_json("{", "fixture.json").unwrap_err()),
                "MalformedStoredJsonError",
                None,
            ),
            (
                "InvalidChatIdError",
                Box::new(parse_chat_id(&json!(1)).unwrap_err()),
                "InvalidChatIdError",
                None,
            ),
        ]
    }

    #[tokio::test]
    async fn errors_from_real_failing_calls_keep_their_name_and_code_once_erased() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                assert_resolves(&real_failures(root.path()).await);
            })
            .await;
    }
}
