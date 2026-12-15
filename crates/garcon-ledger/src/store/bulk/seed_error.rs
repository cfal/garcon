use std::{convert::Infallible, error::Error};

use garcon_js::clock::InvalidTimeValue;
use tokio::task::JoinError;

use crate::{
    blocking_store::LedgerOpenerError,
    errors::{LedgerCodecError, LedgerError},
    failure_fences::StoreAccessError,
    sqlite_operations::StorageError,
    staging_views::{DraftError, StagingAbandoned},
    store::{
        CurrentViewError, LedgerAdmissionError, LegacyUpgradeRefusal, PinAcquireError,
        ProbeFailure, StoreClosed, WritablePinError,
    },
};

#[derive(Debug)]
pub enum SeedError<E = Infallible> {
    Caller(E),
    Aborted(Box<dyn Error>),
    Closed,
    Admission(LedgerAdmissionError),
    Fenced {
        chat_id: String,
        cause: Box<dyn Error>,
    },
    Abandoned {
        chat_id: String,
    },
    NotInitialized {
        chat_id: String,
    },
    StaleView {
        chat_id: String,
        requested_view_id: String,
        current_view_id: String,
    },
    ProbeFailed(ProbeFailure),
    InvalidChatId,
    Codec(LedgerCodecError),
    Clock(InvalidTimeValue),
    LegacyUpgrade(LegacyUpgradeRefusal),
    Lost(JoinError),
    Draft(DraftError),
    Work(StorageError),
}

impl SeedError<Infallible> {
    pub(crate) fn widen<E>(self) -> SeedError<E> {
        match self {
            Self::Aborted(reason) => SeedError::Aborted(reason),
            Self::Closed => SeedError::Closed,
            Self::Admission(error) => SeedError::Admission(error),
            Self::Fenced { chat_id, cause } => SeedError::Fenced { chat_id, cause },
            Self::Abandoned { chat_id } => SeedError::Abandoned { chat_id },
            Self::NotInitialized { chat_id } => SeedError::NotInitialized { chat_id },
            Self::StaleView {
                chat_id,
                requested_view_id,
                current_view_id,
            } => SeedError::StaleView {
                chat_id,
                requested_view_id,
                current_view_id,
            },
            Self::ProbeFailed(failure) => SeedError::ProbeFailed(failure),
            Self::InvalidChatId => SeedError::InvalidChatId,
            Self::Codec(error) => SeedError::Codec(error),
            Self::Clock(error) => SeedError::Clock(error),
            Self::LegacyUpgrade(refusal) => SeedError::LegacyUpgrade(refusal),
            Self::Lost(error) => SeedError::Lost(error),
            Self::Draft(error) => SeedError::Draft(error),
            Self::Work(error) => SeedError::Work(error),
        }
    }
}

impl<W: Into<StorageError>, E> From<StoreAccessError<W>> for SeedError<E> {
    fn from(error: StoreAccessError<W>) -> Self {
        match error {
            StoreAccessError::Closed => Self::Closed,
            StoreAccessError::Admission(error) => Self::Admission(error),
            StoreAccessError::Fenced { chat_id, cause } => Self::Fenced { chat_id, cause },
            StoreAccessError::Work(error) => Self::Work(error.into()),
        }
    }
}

impl<E> From<LedgerError> for SeedError<E> {
    fn from(error: LedgerError) -> Self {
        Self::Work(error.into())
    }
}

impl<E> From<LedgerAdmissionError> for SeedError<E> {
    fn from(error: LedgerAdmissionError) -> Self {
        Self::Admission(error)
    }
}

impl<E> From<StagingAbandoned> for SeedError<E> {
    fn from(abandoned: StagingAbandoned) -> Self {
        Self::Abandoned {
            chat_id: abandoned.chat_id,
        }
    }
}

impl<E> From<PinAcquireError> for SeedError<E> {
    fn from(error: PinAcquireError) -> Self {
        match error {
            PinAcquireError::Admission(error) => Self::Admission(error),
            PinAcquireError::Fenced { chat_id, cause } => Self::Fenced { chat_id, cause },
            PinAcquireError::ProbeFailed(failure) => Self::ProbeFailed(failure),
            PinAcquireError::InvalidChatId => Self::InvalidChatId,
        }
    }
}

impl<E> From<CurrentViewError> for SeedError<E> {
    fn from(error: CurrentViewError) -> Self {
        match error {
            CurrentViewError::InvalidDirectoryName(error) => Self::Codec(error),
            CurrentViewError::StoreClosed => Self::Closed,
            CurrentViewError::Admission(error) => Self::Admission(error),
            CurrentViewError::Fenced { chat_id, cause } => Self::Fenced { chat_id, cause },
        }
    }
}

impl<E> From<WritablePinError> for SeedError<E> {
    fn from(error: WritablePinError) -> Self {
        match error {
            WritablePinError::Acquire(error) => error.into(),
            WritablePinError::View(error) => error.into(),
            WritablePinError::LegacyUpgrade(refusal) => Self::LegacyUpgrade(refusal),
        }
    }
}

impl<E> From<LedgerCodecError> for SeedError<E> {
    fn from(error: LedgerCodecError) -> Self {
        Self::Codec(error)
    }
}

impl<E> From<InvalidTimeValue> for SeedError<E> {
    fn from(error: InvalidTimeValue) -> Self {
        Self::Clock(error)
    }
}

impl<E: Into<Box<dyn Error>>> From<SeedError<E>> for Box<dyn Error> {
    fn from(error: SeedError<E>) -> Self {
        match error {
            SeedError::Caller(error) => error.into(),
            SeedError::Aborted(reason) => reason,
            SeedError::Closed => StoreClosed.into(),
            SeedError::Admission(error) => error.into(),
            SeedError::Fenced { chat_id, cause } => {
                Box::new(LedgerError::Fenced { chat_id, cause })
            }
            SeedError::Abandoned { chat_id } => StagingAbandoned { chat_id }.into(),
            SeedError::NotInitialized { chat_id } => {
                LedgerError::ViewNotInitialized { chat_id }.into()
            }
            SeedError::StaleView {
                chat_id,
                requested_view_id,
                current_view_id,
            } => LedgerError::StaleView {
                chat_id,
                requested_view_id,
                current_view_id,
            }
            .into(),
            SeedError::ProbeFailed(failure) => failure.into(),
            SeedError::InvalidChatId => LedgerOpenerError::InvalidChatId.into(),
            SeedError::Codec(error) => error.into(),
            SeedError::Clock(error) => error.into(),
            SeedError::LegacyUpgrade(refusal) => refusal.into(),
            SeedError::Lost(error) => error.into(),
            SeedError::Draft(error) => error.into(),
            SeedError::Work(error) => error.into(),
        }
    }
}
