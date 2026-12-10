use std::error::Error;
use std::path::Path;

use garcon_base::{
    chat_board_error::ChatBoardDomainError,
    domain_error::{DomainError, TranscriptHistoryUnavailableError},
    errors::{
        NamedError, SharedDiagnosticError, abort_error, error_metadata, share_error, timeout_error,
    },
    executor_disconnect::ExecutorSessionLostError,
    http_body::MalformedJsonError,
    json_file_store::{
        AtomicJsonWriteError, CorruptStateFileError, JsonFileStore, JsonWriteOptions,
        ReadJsonStateError, WriteFileError,
    },
    keyed_lock::LockAborted,
    path_boundary::{ProjectBoundaryError, ProjectPathError},
    stored_json::{MalformedStoredJsonError, parse_stored_json},
    ticket_error::TicketDomainError,
    workspace_lease::{
        AcquireWorkspaceLeaseError, LockHeldError, WorkspaceInUseError, WorkspaceLeaseCompromised,
        WorkspaceLeaseOptions, acquire_workspace_lease,
    },
};
use garcon_contract::{
    chat_id::{InvalidChatIdError, parse_chat_id},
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
use serde_json::json;
use tokio::task::LocalSet;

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
    let shared: SharedDiagnosticError = share_error(Box::new(LockHeldError));
    let malformed: MalformedStoredJsonError = parse_stored_json("{", "fixture.json").unwrap_err();
    let invalid_chat: InvalidChatIdError = parse_chat_id(&json!(1)).unwrap_err();
    let serialize =
        serde_json::to_vec(&std::collections::HashMap::from([(vec![0u8], 0)])).unwrap_err();
    vec![
        (
            "MalformedStoredJsonError",
            Box::new(malformed),
            "MalformedStoredJsonError",
            None,
        ),
        (
            "InvalidChatIdError",
            Box::new(invalid_chat),
            "InvalidChatIdError",
            None,
        ),
        (
            "WriteFileError::Json",
            Box::new(WriteFileError::from(serialize)),
            "TypeError",
            None,
        ),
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
            Box::new(shared),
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

fn lease_options() -> WorkspaceLeaseOptions {
    WorkspaceLeaseOptions {
        retries: Some(0),
        stale_ms: Some(2_000),
        update_ms: Some(1_000),
        ..Default::default()
    }
}

async fn read_corrupt(root: &Path) -> ReadJsonStateError {
    let path = root.join("corrupt.json");
    std::fs::write(&path, "{").unwrap();
    JsonFileStore::default()
        .read_json_state_file(path.to_str().unwrap(), || (), |_| Ok(()))
        .await
        .unwrap_err()
}

async fn write_onto_directory(root: &Path) -> WriteFileError {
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

async fn failures(root: &Path) -> Vec<Case> {
    let workspace = root.join("workspace");
    let held = acquire_workspace_lease(&workspace, lease_options())
        .await
        .unwrap();
    let acquire_in_use: AcquireWorkspaceLeaseError =
        acquire_workspace_lease(&workspace, lease_options())
            .await
            .err()
            .unwrap();
    let in_use: WorkspaceInUseError =
        match acquire_workspace_lease(&workspace, lease_options()).await {
            Err(AcquireWorkspaceLeaseError::InUse(error)) => error,
            _ => panic!("a held workspace refuses a second lease"),
        };
    held.release().await.unwrap();
    let read_state_corrupt = read_corrupt(root).await;
    let ReadJsonStateError::Corrupt(corrupt) = read_corrupt(root).await else {
        panic!("invalid JSON reads as a corrupt state file");
    };
    let corrupt: CorruptStateFileError = corrupt;
    let write_atomic = write_onto_directory(root).await;
    let WriteFileError::Atomic(atomic) = write_onto_directory(root).await else {
        panic!("an occupied directory fails the atomic rename");
    };
    let atomic: AtomicJsonWriteError = atomic;
    vec![
        (
            "AcquireWorkspaceLeaseError::InUse",
            Box::new(acquire_in_use),
            "WorkspaceInUseError",
            Some("WORKSPACE_IN_USE"),
        ),
        (
            "WorkspaceInUseError",
            Box::new(in_use),
            "WorkspaceInUseError",
            Some("WORKSPACE_IN_USE"),
        ),
        (
            "ReadJsonStateError::Corrupt",
            Box::new(read_state_corrupt),
            "CorruptStateFileError",
            None,
        ),
        (
            "CorruptStateFileError",
            Box::new(corrupt),
            "CorruptStateFileError",
            None,
        ),
        (
            "WriteFileError::Atomic",
            Box::new(write_atomic),
            "AtomicJsonWriteError",
            None,
        ),
        (
            "AtomicJsonWriteError",
            Box::new(atomic),
            "AtomicJsonWriteError",
            None,
        ),
    ]
}

#[cfg(unix)]
async fn operating_system_failures(root: &Path) -> Vec<Case> {
    let blocked = root.join("file");
    std::fs::write(&blocked, "").unwrap();
    let acquire_io: AcquireWorkspaceLeaseError =
        acquire_workspace_lease(blocked.join("child"), lease_options())
            .await
            .err()
            .unwrap();
    vec![
        (
            "io::Error",
            Box::new(missing_file()),
            "Error",
            Some("ENOENT"),
        ),
        (
            "AcquireWorkspaceLeaseError::Io",
            Box::new(acquire_io),
            "Error",
            Some("ENOTDIR"),
        ),
        (
            "ReadJsonStateError::Io",
            Box::new(ReadJsonStateError::from(missing_file())),
            "Error",
            Some("ENOENT"),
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
    ]
}

#[tokio::test]
async fn every_error_garcon_base_resolves_keeps_its_name_and_code_once_erased() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut cases = constructed();
            cases.extend(failures(root.path()).await);
            #[cfg(unix)]
            cases.extend(operating_system_failures(root.path()).await);
            assert_resolves(&cases);
        })
        .await;
}
