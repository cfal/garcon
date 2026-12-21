use std::error::Error;

use garcon_base::{errors::SharedDiagnosticError, workspace_lease::LockHeldError};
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
    diagnostics::{error_metadata, share_error},
    domain_error::{DomainError, TranscriptHistoryUnavailableError},
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
        executor_disconnect::ExecutorSessionLostError,
    },
    model_discovery_error::ModelDiscoveryUnavailableError,
    ticket_error::TicketDomainError,
};
use serde_json::json;

type Case = (
    &'static str,
    Box<dyn Error>,
    &'static str,
    Option<&'static str>,
);

fn constructed() -> Vec<Case> {
    let ticket_not_found = TicketErrorCode::try_from(ErrorCode::TICKET_NOT_FOUND).unwrap();
    let shared: SharedDiagnosticError = share_error(Box::new(LockHeldError));
    let invalid_chat: InvalidChatIdError = parse_chat_id(&json!(1)).unwrap_err();
    vec![
        (
            "InvalidChatIdError",
            Box::new(invalid_chat),
            "InvalidChatIdError",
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
            "ExecutorSessionLostError",
            Box::new(ExecutorSessionLostError::new(
                AgentDeliveryOutcome::Unknown,
                "Lost",
            )),
            "AgentCallError",
            Some("OUTCOME_UNKNOWN"),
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
    ]
}

fn assert_resolves(cases: &[Case]) {
    for (label, error, name, code) in cases {
        let metadata = error_metadata(error.as_ref());
        assert_eq!((metadata.name, metadata.code), (*name, *code), "{label}");
    }
}

#[test]
fn every_error_garcon_interface_resolves_keeps_its_name_and_code_once_erased() {
    assert_resolves(&constructed());
}
