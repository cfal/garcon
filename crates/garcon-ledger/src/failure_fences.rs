use std::{collections::HashMap, convert::Infallible, error::Error, fmt, rc::Rc};

use garcon_base::errors::DiagnosticError;

use crate::{
    blocking_store::OpenFailure,
    connection_entry::ConnectionEntry,
    errors::{LedgerCodecError, LedgerError, UndecodableLedgerRowError},
    sqlite_operations::{
        LedgerResult, QueryFailure, SqliteError, StorageError, TransactionFailure, TransactionStep,
        as_error, get_transaction_rollback_failure, is_query_failure,
    },
    store::{LedgerAdmissionError, StoreClosed},
};

#[derive(Debug, Clone)]
pub(crate) struct SharedLedgerFailure(Rc<Box<dyn Error>>);

impl SharedLedgerFailure {
    pub(crate) fn new(error: Box<dyn Error>) -> Self {
        Self(Rc::new(error))
    }

    pub(crate) fn fenced(&self, chat_id: &str) -> Box<dyn Error> {
        Box::new(LedgerError::Fenced {
            chat_id: chat_id.into(),
            cause: self.boxed_cause(),
        })
    }

    pub(crate) fn boxed_cause(&self) -> Box<dyn Error> {
        Box::new(self.clone())
    }
}

impl fmt::Display for SharedLedgerFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl Error for SharedLedgerFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_ref().as_ref())
    }
}

#[derive(Debug)]
pub enum StoreAccessError<E> {
    Closed,
    Admission(LedgerAdmissionError),
    Fenced {
        chat_id: String,
        cause: Box<dyn Error>,
    },
    Work(E),
}

impl<E: fmt::Display> fmt::Display for StoreAccessError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => StoreClosed.fmt(formatter),
            Self::Admission(error) => error.fmt(formatter),
            Self::Fenced { chat_id, .. } => {
                write!(formatter, "Transcript ledger is fenced for chat {chat_id}")
            }
            Self::Work(error) => error.fmt(formatter),
        }
    }
}

impl<E> StoreAccessError<E> {
    pub(crate) fn fenced(chat_id: &str, failure: &SharedLedgerFailure) -> Self {
        Self::Fenced {
            chat_id: chat_id.into(),
            cause: failure.boxed_cause(),
        }
    }
}

impl StoreAccessError<Infallible> {
    pub(crate) fn widen<E>(self) -> StoreAccessError<E> {
        match self {
            Self::Closed => StoreAccessError::Closed,
            Self::Admission(error) => StoreAccessError::Admission(error),
            Self::Fenced { chat_id, cause } => StoreAccessError::Fenced { chat_id, cause },
        }
    }
}

impl<E> From<StoreClosed> for StoreAccessError<E> {
    fn from(_: StoreClosed) -> Self {
        Self::Closed
    }
}

impl<E> From<LedgerAdmissionError> for StoreAccessError<E> {
    fn from(error: LedgerAdmissionError) -> Self {
        Self::Admission(error)
    }
}

impl<E: Into<Box<dyn Error>>> From<StoreAccessError<E>> for Box<dyn Error> {
    fn from(error: StoreAccessError<E>) -> Self {
        match error {
            StoreAccessError::Closed => StoreClosed.into(),
            StoreAccessError::Admission(error) => error.into(),
            StoreAccessError::Fenced { chat_id, cause } => {
                Box::new(LedgerError::Fenced { chat_id, cause })
            }
            StoreAccessError::Work(error) => error.into(),
        }
    }
}

pub struct FailureClass {
    domain: bool,
    read_unsafe: bool,
}

impl FailureClass {
    fn spares_reads(&self) -> bool {
        self.domain
    }

    fn spares_writes(&self, in_transaction: bool) -> bool {
        self.domain && !in_transaction
    }

    fn fences_reads_after_write(&self, in_transaction: bool) -> bool {
        self.read_unsafe || in_transaction
    }
}

pub trait FenceClass: Into<Box<dyn Error>> {
    fn normalized(self) -> Self;

    fn class(&self) -> FailureClass;
}

impl FenceClass for StorageError {
    fn normalized(self) -> Self {
        self
    }

    fn class(&self) -> FailureClass {
        let (domain, read_unsafe) = match self {
            Self::Ledger(_) => (true, false),
            Self::Codec(error) => (error.is_domain_error(), false),
            Self::Sqlite(error) => (false, sqlite_corrupt(error)),
            Self::Query(_) => (false, true),
            Self::Transaction(transaction) => {
                let cause = match &transaction.cause {
                    TransactionStep::Work(error) => error.class(),
                    TransactionStep::Begin(error) | TransactionStep::Commit(error) => {
                        FailureClass {
                            domain: false,
                            read_unsafe: sqlite_corrupt(error),
                        }
                    }
                };
                let Some(rollback) = &transaction.rollback_failure else {
                    return cause;
                };
                (false, cause.read_unsafe || sqlite_corrupt(rollback))
            }
            Self::Undecodable(_) | Self::BlockRead(_) | Self::Block(_) | Self::Io(_) => {
                (false, false)
            }
        };
        FailureClass {
            domain,
            read_unsafe,
        }
    }
}

impl FenceClass for Box<dyn Error> {
    fn normalized(self) -> Self {
        as_error(self)
    }

    fn class(&self) -> FailureClass {
        let error = self.as_ref();
        FailureClass {
            domain: is_domain_error(error),
            read_unsafe: is_read_unsafe_failure(error)
                || get_transaction_rollback_failure(error).is_some_and(is_read_unsafe_failure),
        }
    }
}

#[derive(Default)]
pub struct LedgerFailureFences {
    read_failures: HashMap<String, SharedLedgerFailure>,
    write_failures: HashMap<String, SharedLedgerFailure>,
}

impl LedgerFailureFences {
    pub fn has_read_failure(&self, chat_id: &str) -> bool {
        self.read_failures.contains_key(chat_id)
    }

    pub(crate) fn read_fence(&self, chat_id: &str) -> Option<&SharedLedgerFailure> {
        self.read_failures.get(chat_id)
    }

    pub(crate) fn write_failure(&self, chat_id: &str) -> Option<Box<dyn Error>> {
        self.write_fence(chat_id)
            .map(|failure| failure.fenced(chat_id))
    }

    pub(crate) fn write_fence(&self, chat_id: &str) -> Option<&SharedLedgerFailure> {
        self.read_failures
            .get(chat_id)
            .or_else(|| self.write_failures.get(chat_id))
    }

    pub fn read<'a, T, E: FenceClass>(
        &mut self,
        chat_id: &str,
        available: impl FnOnce() -> Result<&'a mut ConnectionEntry, StoreAccessError<Infallible>>,
        work: impl FnOnce(&mut ConnectionEntry) -> Result<T, E>,
    ) -> Result<T, StoreAccessError<E>> {
        if let Some(failure) = self.read_fence(chat_id) {
            return Err(StoreAccessError::fenced(chat_id, failure));
        }
        let entry = available().map_err(StoreAccessError::widen)?;
        let error = match work(entry) {
            Ok(result) => return Ok(result),
            Err(error) => error.normalized(),
        };
        if error.class().spares_reads() {
            return Err(StoreAccessError::Work(error));
        }
        let failure = SharedLedgerFailure::new(error.into());
        self.read_failures.insert(chat_id.into(), failure.clone());
        Err(StoreAccessError::fenced(chat_id, &failure))
    }

    pub fn write<'a, T, E: FenceClass>(
        &mut self,
        chat_id: &str,
        available: impl FnOnce() -> Result<&'a mut ConnectionEntry, StoreAccessError<Infallible>>,
        work: impl FnOnce(&mut ConnectionEntry) -> Result<T, E>,
        rehydrate: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<()>,
    ) -> Result<T, StoreAccessError<E>> {
        if let Some(failure) = self.write_fence(chat_id) {
            return Err(StoreAccessError::fenced(chat_id, failure));
        }
        let entry = available().map_err(StoreAccessError::widen)?;
        let error = match work(entry) {
            Ok(value) => return Ok(value),
            Err(error) => error.normalized(),
        };
        let Some(read) = classify_write_error(entry, &error, rehydrate) else {
            return Err(StoreAccessError::Work(error));
        };
        let failure = self.record_write_failure(chat_id, error.into(), read);
        Err(StoreAccessError::fenced(chat_id, &failure))
    }

    fn record_write_failure(
        &mut self,
        chat_id: &str,
        error: Box<dyn Error>,
        read: ReadFence<Box<dyn Error>>,
    ) -> SharedLedgerFailure {
        let failure = SharedLedgerFailure::new(error);
        self.write_failures.insert(chat_id.into(), failure.clone());
        match read {
            ReadFence::None => {}
            ReadFence::SameCause => {
                self.read_failures.insert(chat_id.into(), failure.clone());
            }
            ReadFence::Rehydrate(error) => {
                self.read_failures
                    .insert(chat_id.into(), SharedLedgerFailure::new(error));
            }
        }
        failure
    }

    pub(crate) fn settle_staged_write<T>(
        &mut self,
        chat_id: &str,
        result: Result<T, StagedWriteError>,
    ) -> Result<T, StoreAccessError<LedgerError>> {
        result.map_err(|error| match error {
            StagedWriteError::Schema(message) => {
                StoreAccessError::Work(LedgerError::Schema(message))
            }
            StagedWriteError::Storage { cause, read } => {
                let failure = self.record_write_failure(
                    chat_id,
                    cause.to_error(),
                    match read {
                        ReadFence::None => ReadFence::None,
                        ReadFence::SameCause => ReadFence::SameCause,
                        ReadFence::Rehydrate(error) => ReadFence::Rehydrate(error.to_error()),
                    },
                );
                StoreAccessError::fenced(chat_id, &failure)
            }
        })
    }
}

pub(crate) enum StagedWriteError {
    Schema(String),
    Storage {
        cause: OpenFailure,
        read: ReadFence<OpenFailure>,
    },
}

impl StagedWriteError {
    pub(crate) fn same_cause(cause: OpenFailure) -> Self {
        Self::Storage {
            cause,
            read: ReadFence::SameCause,
        }
    }
}

pub(crate) enum ReadFence<E> {
    None,
    SameCause,
    Rehydrate(E),
}

pub(crate) fn staged_write_error(
    entry: &mut ConnectionEntry,
    error: Box<dyn Error>,
    rehydrate: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<()>,
) -> StagedWriteError {
    let error = error.normalized();
    let read = match classify_write_error(entry, &error, rehydrate) {
        Some(read) => read,
        None => {
            if let Some(LedgerError::Schema(message)) = error.downcast_ref() {
                return StagedWriteError::Schema(message.clone());
            }
            ReadFence::SameCause
        }
    };
    StagedWriteError::Storage {
        cause: OpenFailure::capture(error),
        read: match read {
            ReadFence::None => ReadFence::None,
            ReadFence::SameCause => ReadFence::SameCause,
            ReadFence::Rehydrate(error) => ReadFence::Rehydrate(OpenFailure::capture(error)),
        },
    }
}

fn classify_write_error<E: FenceClass>(
    entry: &mut ConnectionEntry,
    error: &E,
    rehydrate: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<()>,
) -> Option<ReadFence<Box<dyn Error>>> {
    let class = error.class();
    let in_transaction = !entry.db.is_autocommit();
    if class.spares_writes(in_transaction) {
        return None;
    }
    Some(if class.fences_reads_after_write(in_transaction) {
        ReadFence::SameCause
    } else {
        match rehydrate(entry) {
            Ok(()) => ReadFence::None,
            Err(error) => ReadFence::Rehydrate(as_error(error)),
        }
    })
}

impl LedgerFailureFences {
    pub fn delete(&mut self, chat_id: &str) {
        self.read_failures.remove(chat_id);
        self.write_failures.remove(chat_id);
    }

    pub fn clear(&mut self) {
        self.read_failures.clear();
        self.write_failures.clear();
    }
}

pub(crate) fn compromises_storage(error: &(dyn Error + 'static)) -> bool {
    if let Some(QueryFailure(cause)) = error.downcast_ref::<QueryFailure>() {
        return compromises_storage(cause.as_ref());
    }
    is_sqlite_corruption_failure(error)
        || get_transaction_rollback_failure(error).is_some()
        || error.is::<UndecodableLedgerRowError>()
}

fn is_read_unsafe_failure(error: &(dyn Error + 'static)) -> bool {
    is_query_failure(error) || is_sqlite_corruption_failure(error)
}

fn is_sqlite_corruption_failure(error: &(dyn Error + 'static)) -> bool {
    if let Some(error) = error.downcast_ref::<TransactionFailure>() {
        return is_sqlite_corruption_failure(error.cause.as_ref());
    }
    if let Some(QueryFailure(cause)) = error.downcast_ref::<QueryFailure>() {
        return is_sqlite_corruption_failure(cause.as_ref());
    }
    error
        .downcast_ref::<SqliteError>()
        .is_some_and(sqlite_corrupt)
}

fn sqlite_corrupt(error: &SqliteError) -> bool {
    error
        .diagnostic_metadata()
        .code
        .is_some_and(|code| code == "SQLITE_CORRUPT" || code.starts_with("SQLITE_CORRUPT_"))
}

fn is_domain_error(error: &(dyn Error + 'static)) -> bool {
    error.is::<LedgerError>()
        || error
            .downcast_ref::<LedgerCodecError>()
            .is_some_and(LedgerCodecError::is_domain_error)
}

#[cfg(test)]
mod tests;
