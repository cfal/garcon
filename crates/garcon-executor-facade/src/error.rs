use std::{error::Error, fmt, io, rc::Rc, sync::Arc};

use garcon_base::{
    domain_error::{DomainError, DomainErrorKind},
    errors::{DiagnosticError, ErrorMetadata, NamedError, SharedDiagnosticError, error_metadata},
    executor_disconnect::ExecutorSessionLostError,
    keyed_lock::LockAborted,
    path_boundary::{ProjectBoundaryError, ProjectPathError},
    ticket_error::TicketDomainError,
};
use garcon_contract::{
    error_codes::ErrorCode,
    git_error::GitServiceError,
    terminal_error::TerminalError,
    tickets::{Ticket, TicketComment, TicketErrorCode},
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationError},
    model_discovery_error::ModelDiscoveryUnavailableError,
};

/// Carries the operation's error, without carrying its thread-affine sources.
#[derive(Debug)]
pub struct OwnedExecutorError(Box<dyn Error + Send + Sync>);

impl OwnedExecutorError {
    pub fn from_local(error: Box<dyn Error>) -> Self {
        macro_rules! retain {
            ($error:expr, $ty:ty) => {
                match $error.downcast::<$ty>() {
                    Ok(error) => return Self(error),
                    Err(error) => error,
                }
            };
        }
        let error = match error.downcast::<DomainError>() {
            Ok(error) => {
                let DomainError {
                    code,
                    message,
                    status,
                    retryable,
                    kind,
                    cause,
                } = *error;
                return Self(Box::new(OwnedDomain {
                    code,
                    message,
                    status,
                    retryable,
                    kind,
                    cause: cause.map(Self::from_local),
                }));
            }
            Err(error) => error,
        };
        let error = match error.downcast::<TicketDomainError>() {
            Ok(error) => {
                return Self(Box::new(OwnedTicket {
                    message: error.message.clone(),
                    code: error.code,
                    current_ticket: error.current_ticket,
                    current_comment: error.current_comment,
                }));
            }
            Err(error) => error,
        };
        let error = retain!(error, AgentCallError);
        let error = retain!(error, AgentIntegrationError);
        let error = retain!(error, ExecutorSessionLostError);
        let error = retain!(error, NamedError);
        let error = retain!(error, LockAborted);
        let error = retain!(error, ModelDiscoveryUnavailableError);
        let error = retain!(error, ProjectBoundaryError);
        let error = retain!(error, ProjectPathError);
        let error = retain!(error, GitServiceError);
        let error = retain!(error, TerminalError);
        let error = retain!(error, io::Error);
        if let Some(shared) = error.downcast_ref::<SharedDiagnosticError>()
            && let Some(source) = shared.source()
        {
            if let Some(cause) = source.downcast_ref::<SharedCause>() {
                return Self(Box::new(SharedCause(cause.0.clone())));
            }
            if let Some(named) = source.downcast_ref::<NamedError>() {
                let metadata = shared.diagnostic_metadata();
                if metadata.name == named.name && metadata.code == named.code.as_deref() {
                    return Self(Box::new(SharedCause(Arc::new(Self(Box::new(copy_named(
                        named,
                    )))))));
                }
            }
        }
        Self(Box::new(DiagnosticSnapshot::capture(error.as_ref(), 16)))
    }

    /// Restores concrete errors used by the existing service and HTTP mappings.
    pub fn into_local(self) -> Box<dyn Error> {
        let error = match self.0.downcast::<OwnedDomain>() {
            Ok(error) => {
                let OwnedDomain {
                    code,
                    message,
                    status,
                    retryable,
                    kind,
                    cause,
                } = *error;
                return Box::new(DomainError {
                    code,
                    message,
                    status,
                    retryable,
                    kind,
                    cause: cause.map(Self::into_local),
                });
            }
            Err(error) => error,
        };
        let error = match error.downcast::<OwnedTicket>() {
            Ok(error) => {
                let OwnedTicket {
                    message,
                    code,
                    current_ticket,
                    current_comment,
                } = *error;
                return Box::new(TicketDomainError::new(
                    code,
                    message,
                    current_ticket,
                    current_comment,
                ));
            }
            Err(error) => error,
        };
        let error = match error.downcast::<SharedCause>() {
            Ok(cause) => return Box::new(cause.0.shared_reason()),
            Err(error) => error,
        };
        match error.downcast::<DiagnosticSnapshot>() {
            Ok(error) => Box::new(SharedDiagnosticError::from_diagnostic(*error)),
            Err(error) => error,
        }
    }

    pub fn delivery(outcome: AgentDeliveryOutcome, message: impl Into<String>) -> Self {
        Self(Box::new(AgentCallError::new(outcome, message)))
    }

    /// Rebuilds a thread-affine diagnostic on the thread that will consume it.
    pub fn shared_reason(self: &Arc<Self>) -> SharedDiagnosticError {
        let error = self.0.as_ref();
        let metadata = if let Some(error) = error.downcast_ref::<OwnedDomain>() {
            ErrorMetadata::coded(error.kind.name(), error.code.as_str())
        } else if let Some(error) = error.downcast_ref::<OwnedTicket>() {
            ErrorMetadata::coded(
                TicketDomainError::NAME,
                ErrorCode::from(error.code).as_str(),
            )
        } else if let Some(error) = error.downcast_ref::<DiagnosticSnapshot>() {
            error.diagnostic_metadata()
        } else {
            error_metadata(error)
        };
        let source: Rc<dyn Error> = match error.downcast_ref::<NamedError>() {
            Some(error) => Rc::new(copy_named(error)),
            None => Rc::new(SharedCause(self.clone())),
        };
        SharedDiagnosticError::new(source, metadata)
    }
}

fn copy_named(error: &NamedError) -> NamedError {
    NamedError {
        name: error.name.clone(),
        code: error.code.clone(),
        message: error.message.clone(),
    }
}

impl fmt::Display for OwnedExecutorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl Error for OwnedExecutorError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.0.source()
    }
}

#[derive(Debug)]
struct SharedCause(Arc<OwnedExecutorError>);

impl fmt::Display for SharedCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl Error for SharedCause {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_ref().0.as_ref())
    }
}

#[derive(Debug)]
struct OwnedDomain {
    code: ErrorCode,
    message: String,
    status: u16,
    retryable: bool,
    kind: DomainErrorKind,
    cause: Option<OwnedExecutorError>,
}

#[derive(Debug)]
struct OwnedTicket {
    message: String,
    code: TicketErrorCode,
    current_ticket: Option<Ticket>,
    current_comment: Option<TicketComment>,
}

#[derive(Debug)]
struct DiagnosticSnapshot {
    named: NamedError,
    cause: Option<Box<Self>>,
}

impl DiagnosticSnapshot {
    fn capture(error: &(dyn Error + 'static), depth: u8) -> Self {
        let metadata = error_metadata(error);
        Self {
            named: NamedError {
                name: metadata.name.into(),
                code: metadata.code.map(str::to_owned),
                message: error.to_string(),
            },
            cause: (depth > 0)
                .then(|| error.source())
                .flatten()
                .map(|cause| Box::new(Self::capture(cause, depth - 1))),
        }
    }
}

impl fmt::Display for DiagnosticSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.named.fmt(f)
    }
}
impl Error for DiagnosticSnapshot {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.cause.as_deref().map(|error| error as &dyn Error)
    }
}
impl DiagnosticError for DiagnosticSnapshot {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        self.named.diagnostic_metadata()
    }
}

macro_rules! message_error {
    ($type:ty) => {
        impl fmt::Display for $type {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.message)
            }
        }
    };
}
message_error!(OwnedDomain);
message_error!(OwnedTicket);
impl Error for OwnedDomain {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.cause
            .as_ref()
            .map(|cause| cause.0.as_ref() as &dyn Error)
    }
}
impl Error for OwnedTicket {}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_base::executor_disconnect::as_agent_call_error;
    use garcon_contract::{
        agents::AgentModelOption,
        git_error::GitServiceErrorCode,
        project_resolution::ProjectUnavailableReason,
        terminal::TerminalErrorCode,
        tickets::{TicketActor, TicketPriority, TicketStatus},
    };

    fn round_trip(error: impl Error + 'static) -> Box<dyn Error> {
        OwnedExecutorError::from_local(Box::new(error)).into_local()
    }

    #[test]
    fn ticket_conflicts_keep_the_current_ticket_and_comment() {
        let actor = TicketActor::Executor {
            executor_id: "fixture".into(),
            declared_chat_id: None,
        };
        let at = "2030-01-02T09:00:00Z";
        let ticket = Ticket {
            id: "fixture-ticket".into(),
            number: 1,
            revision: 2,
            title: "Current title".into(),
            description: "Fixture".into(),
            project: "test".into(),
            status: TicketStatus::Open,
            resolution: None,
            priority: TicketPriority::P2,
            labels: Vec::new(),
            assignee: None,
            parent_id: None,
            created_at: at.into(),
            updated_at: at.into(),
            created_by: actor.clone(),
        };
        let comment = TicketComment {
            id: "fixture-comment".into(),
            ticket_id: ticket.id.clone(),
            sequence: 1,
            revision: 2,
            body: Some("Current comment".into()),
            deleted_at: None,
            author: actor,
            created_at: at.into(),
            updated_at: at.into(),
        };
        let code = TicketErrorCode::try_from(ErrorCode::TICKET_COMMENT_REVISION_CONFLICT).unwrap();
        let actual = round_trip(TicketDomainError::new(
            code,
            "Fixture conflict",
            Some(ticket.clone()),
            Some(comment.clone()),
        ));
        let actual = actual.downcast_ref::<TicketDomainError>().unwrap();
        assert_eq!(
            (actual.code, actual.status, actual.retryable),
            (code, 409, false)
        );
        assert_eq!(actual.message, "Fixture conflict");
        assert_eq!(actual.current_ticket.as_ref(), Some(&ticket));
        assert_eq!(actual.current_comment.as_ref(), Some(&comment));
    }

    #[test]
    fn terminal_errors_keep_their_concrete_class_and_status() {
        let original = TerminalError::with_status(
            TerminalErrorCode::TERMINAL_BACKPRESSURE,
            "Fixture budget exhausted",
            429,
        );
        let actual = round_trip(original.clone());
        assert_eq!(actual.downcast_ref::<TerminalError>(), Some(&original));
    }

    #[test]
    fn a_cancelled_lock_keeps_its_concrete_abort_type() {
        let actual = round_trip(LockAborted);
        assert_eq!(actual.downcast_ref::<LockAborted>(), Some(&LockAborted));
        assert_eq!(error_metadata(actual.as_ref()).name, LockAborted::NAME);
    }

    #[test]
    fn git_rejections_and_unknown_mutations_keep_their_class_and_status() {
        for (code, status) in [
            (GitServiceErrorCode::GIT_STALE_DOCUMENT, 409),
            (GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN, 503),
        ] {
            let actual = round_trip(GitServiceError::new(code, "fixture"));
            let actual = actual.downcast_ref::<GitServiceError>().unwrap();
            assert_eq!(
                (actual.code, actual.status, actual.message.as_str()),
                (code, status, "fixture")
            );
        }
    }

    #[test]
    fn pi_model_discovery_keeps_the_stale_models_and_diagnostics() {
        let original = ModelDiscoveryUnavailableError::new(
            "Pi discovery unavailable",
            vec![AgentModelOption {
                value: "fixture-model".into(),
                label: "Fixture model".into(),
                supports_images: Some(true),
                thinking_modes: None,
                is_local: None,
                api_provider_id: None,
                endpoint_id: None,
                raw_model: None,
                protocol: None,
            }],
        )
        .with_diagnostic("PiModelDiscoveryUnavailableError", "EPIPE");
        let actual = round_trip(original.clone());
        assert_eq!(
            actual.downcast_ref::<ModelDiscoveryUnavailableError>(),
            Some(&original)
        );
    }

    #[test]
    fn lost_session_and_unknown_local_dispatch_are_distinct() {
        let lost_session = round_trip(ExecutorSessionLostError::new(
            AgentDeliveryOutcome::Unknown,
            "failed",
        ));
        let local_dispatch =
            OwnedExecutorError::delivery(AgentDeliveryOutcome::Unknown, "failed").into_local();
        assert!(lost_session.is::<ExecutorSessionLostError>());
        assert!(!local_dispatch.is::<ExecutorSessionLostError>());
        assert_eq!(
            as_agent_call_error(lost_session.as_ref()),
            as_agent_call_error(local_dispatch.as_ref())
        );
    }

    #[test]
    fn domain_errors_keep_http_status_subtype_and_their_named_cause() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<OwnedExecutorError>();
        for status in [404, 409, 413, 422] {
            let mut error = DomainError::new_project_unavailable(
                "/checkout",
                ProjectUnavailableReason::NotFound,
            );
            error.status = status;
            error.retryable = status == 409;
            let kind = error.kind.clone();
            let message = error.message.clone();
            let error = error.with_cause(Box::new(NamedError {
                name: "AbortError".into(),
                code: Some("USER_STOP".into()),
                message: "Stopped".into(),
            }));
            let error = OwnedExecutorError::from_local(Box::new(error)).into_local();
            let error = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(
                (error.code, error.status, error.retryable),
                (ErrorCode::PROJECT_UNAVAILABLE, status, status == 409)
            );
            assert_eq!(
                (error.message.as_str(), &error.kind),
                (message.as_str(), &kind)
            );
            let cause = error
                .source()
                .unwrap()
                .downcast_ref::<NamedError>()
                .unwrap();
            assert_eq!(
                (
                    cause.name.as_str(),
                    cause.code.as_deref(),
                    cause.message.as_str()
                ),
                ("AbortError", Some("USER_STOP"), "Stopped")
            );
        }
    }
}
