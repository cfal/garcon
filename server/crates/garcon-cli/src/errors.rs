use std::{error::Error, fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliErrorPhase {
    Arguments,
    Discovery,
    RuntimeVerification,
    Authentication,
    CatalogResolution,
    ResumeAdmission,
    ChatDiscovery,
    ChatSearch,
    ChatRead,
    Tickets,
    Executors,
    Schedules,
    ChatStatus,
    Export,
    HandoffArtifact,
    NativeSessionLookup,
    Submission,
    TitleUpdate,
    ReceiptPolling,
    TransportRecovery,
}

impl fmt::Display for CliErrorPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Arguments => "arguments",
            Self::Discovery => "discovery",
            Self::RuntimeVerification => "runtime verification",
            Self::Authentication => "authentication",
            Self::CatalogResolution => "catalog resolution",
            Self::ResumeAdmission => "resume admission",
            Self::ChatDiscovery => "chat discovery",
            Self::ChatSearch => "chat search",
            Self::ChatRead => "chat read",
            Self::Tickets => "tickets",
            Self::Executors => "executors",
            Self::Schedules => "schedules",
            Self::ChatStatus => "chat status",
            Self::Export => "export",
            Self::HandoffArtifact => "handoff artifact",
            Self::NativeSessionLookup => "native session lookup",
            Self::Submission => "submission",
            Self::TitleUpdate => "title update",
            Self::ReceiptPolling => "receipt polling",
            Self::TransportRecovery => "transport recovery",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CliExitCode {
    Failure = 1,
    InvalidArguments = 2,
    ConnectionFailure = 3,
    OperationFailure = 4,
    Interrupted = 130,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct CliError {
    pub phase: CliErrorPhase,
    pub message: String,
    pub exit_code: CliExitCode,
    #[source]
    pub cause: Option<Box<dyn Error>>,
}

impl CliError {
    pub fn new(phase: CliErrorPhase, message: impl Into<String>, exit_code: CliExitCode) -> Self {
        Self {
            phase,
            message: message.into(),
            exit_code,
            cause: None,
        }
    }

    pub fn with_cause(mut self, cause: impl Into<Box<dyn Error>>) -> Self {
        self.cause = Some(cause.into());
        self
    }
}

pub fn argument_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::Arguments,
        message,
        CliExitCode::InvalidArguments,
    )
}
