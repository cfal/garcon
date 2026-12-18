use std::error::Error;

use garcon_base::errors::NamedError;
use garcon_interface::domain_error::{DomainError, TranscriptHistoryUnavailableError};

use super::HistoryPinError;
use crate::{
    errors::{LedgerCodecError, LedgerError},
    failure_fences::StoreAccessError,
    sqlite_operations::StorageError,
    store::{
        AnchorReadError, CurrentViewError, LedgerKeyError, LedgerOperationError, PinAcquireError,
    },
};

pub type HistoryReadResult<T> = Result<T, TranscriptHistoryReadError>;

#[derive(Debug)]
pub enum TranscriptHistoryReadError {
    Ledger(LedgerError),
    Unavailable(Box<TranscriptHistoryUnavailableError>),
    Operation(LedgerOperationError),
    View(CurrentViewError),
    Pin(HistoryPinError),
    Key(LedgerKeyError),
    Domain(DomainError),
    Invalid(NamedError),
    Codec(LedgerCodecError),
    Cancelled(Box<dyn Error>),
    Adoption(Box<dyn Error>),
    Resend(Box<dyn Error>),
}

impl TranscriptHistoryReadError {
    pub fn from_adoption(error: Box<dyn Error>) -> Self {
        match Self::from_port(error, Self::Adoption) {
            Self::Ledger(error) => error.into(),
            error => error,
        }
    }

    pub fn from_resend(error: Box<dyn Error>) -> Self {
        Self::from_port(error, Self::Resend)
    }

    fn from_port(error: Box<dyn Error>, port: fn(Box<dyn Error>) -> Self) -> Self {
        let error = match error.downcast::<LedgerError>() {
            Ok(error) => return Self::Ledger(*error),
            Err(error) => error,
        };
        let error = match error.downcast::<TranscriptHistoryUnavailableError>() {
            Ok(error) => return Self::Unavailable(error),
            Err(error) => error,
        };
        match error.downcast::<DomainError>() {
            Ok(error) => Self::Domain(*error),
            Err(error) => port(error),
        }
    }

    fn fenced(cause: Box<dyn Error>) -> Self {
        Self::Unavailable(Box::new(TranscriptHistoryUnavailableError::new(
            "LEDGER_FENCED",
            false,
            Some(cause),
        )))
    }
}

impl From<LedgerError> for TranscriptHistoryReadError {
    fn from(error: LedgerError) -> Self {
        match error {
            LedgerError::Fenced { .. } => Self::fenced(error.into()),
            error => Self::Ledger(error),
        }
    }
}

impl From<LedgerOperationError> for TranscriptHistoryReadError {
    fn from(error: LedgerOperationError) -> Self {
        match error {
            StoreAccessError::Fenced { .. } => Self::fenced(error.into()),
            StoreAccessError::Work(StorageError::Ledger(error)) => error.into(),
            error => Self::Operation(error),
        }
    }
}

impl From<CurrentViewError> for TranscriptHistoryReadError {
    fn from(error: CurrentViewError) -> Self {
        match error {
            CurrentViewError::Fenced { .. } => Self::fenced(error.into()),
            error => Self::View(error),
        }
    }
}

impl From<HistoryPinError> for TranscriptHistoryReadError {
    fn from(error: HistoryPinError) -> Self {
        match error {
            HistoryPinError(fenced @ PinAcquireError::Fenced { .. }) => Self::fenced(fenced.into()),
            error => Self::Pin(error),
        }
    }
}

impl From<LedgerKeyError> for TranscriptHistoryReadError {
    fn from(error: LedgerKeyError) -> Self {
        Self::Key(error)
    }
}

impl From<DomainError> for TranscriptHistoryReadError {
    fn from(error: DomainError) -> Self {
        Self::Domain(error)
    }
}

impl From<TranscriptHistoryReadError> for Box<dyn Error> {
    fn from(error: TranscriptHistoryReadError) -> Self {
        use TranscriptHistoryReadError::*;
        match error {
            Ledger(error) => error.into(),
            Unavailable(error) => error,
            Operation(error) => error.into(),
            View(error) => error.into(),
            Pin(error) => error.into(),
            Key(error) => error.into(),
            Domain(error) => error.into(),
            Invalid(error) => error.into(),
            Codec(error) => error.into(),
            Cancelled(error) | Adoption(error) | Resend(error) => error,
        }
    }
}

impl From<AnchorReadError> for TranscriptHistoryReadError {
    fn from(error: AnchorReadError) -> Self {
        match error {
            AnchorReadError::Cancelled(error) => Self::Cancelled(error),
            AnchorReadError::Ledger(error) => error.into(),
            AnchorReadError::View(error) => error.into(),
            AnchorReadError::Operation(error) => error.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::LedgerAdmissionError;

    #[test]
    fn unavailable_history_preserves_the_original_error_through_erasure() {
        let original = Box::new(TranscriptHistoryUnavailableError::new(
            "LEDGER_FENCED",
            false,
            Some(std::io::Error::other("cause").into()),
        ));
        let identity = std::ptr::from_ref(original.as_ref());
        let erased: Box<dyn Error> = TranscriptHistoryReadError::from_adoption(original).into();
        let restored = erased
            .downcast_ref::<TranscriptHistoryUnavailableError>()
            .unwrap();
        assert_eq!(std::ptr::from_ref(restored), identity);
        assert!(restored.source().unwrap().is::<std::io::Error>());
    }

    #[test]
    fn erased_history_errors_retain_the_concrete_diagnostic_cause() {
        let error = TranscriptHistoryReadError::from(StoreAccessError::Admission(
            LedgerAdmissionError::Retired,
        ));
        let erased: Box<dyn Error> = error.into();
        assert_eq!(erased.downcast_ref(), Some(&LedgerAdmissionError::Retired));
        let error = TranscriptHistoryReadError::from(StoreAccessError::Work(StorageError::Io(
            std::io::Error::from_raw_os_error(2),
        )));
        let erased: Box<dyn Error> = error.into();
        assert_eq!(
            erased
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .raw_os_error(),
            Some(2)
        );
    }

    #[test]
    fn matching_text_does_not_turn_a_port_failure_into_an_interruption() {
        let abandoned = LedgerError::BulkOperationAbandoned {
            chat_id: "chat".into(),
        };
        let message = abandoned.to_string();
        assert!(matches!(
            TranscriptHistoryReadError::from_resend(abandoned.into()),
            TranscriptHistoryReadError::Ledger(LedgerError::BulkOperationAbandoned { .. })
        ));
        assert!(matches!(
            TranscriptHistoryReadError::from_resend(LedgerError::Schema(message.clone()).into()),
            TranscriptHistoryReadError::Ledger(LedgerError::Schema(_))
        ));
        assert!(matches!(
            TranscriptHistoryReadError::from_resend(std::io::Error::other(message).into()),
            TranscriptHistoryReadError::Resend(_)
        ));
    }
}
