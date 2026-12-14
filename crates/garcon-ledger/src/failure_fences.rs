use std::{collections::HashMap, error::Error, fmt, rc::Rc};

use garcon_base::errors::DiagnosticError;

use crate::{
    blocking_store::OpenFailure,
    connection_entry::ConnectionEntry,
    errors::{LedgerCodecError, LedgerError, UndecodableLedgerRowError},
    sqlite_operations::{
        LedgerResult, QueryFailure, SqliteError, TransactionFailure, as_error,
        get_transaction_rollback_failure, is_query_failure,
    },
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

#[derive(Default)]
pub struct LedgerFailureFences {
    read_failures: HashMap<String, SharedLedgerFailure>,
    write_failures: HashMap<String, SharedLedgerFailure>,
}

impl LedgerFailureFences {
    pub fn has_read_failure(&self, chat_id: &str) -> bool {
        self.read_failures.contains_key(chat_id)
    }

    pub(crate) fn read_failure(&self, chat_id: &str) -> Option<Box<dyn Error>> {
        self.read_fence(chat_id)
            .map(|failure| failure.fenced(chat_id))
    }

    pub(crate) fn read_fence(&self, chat_id: &str) -> Option<&SharedLedgerFailure> {
        self.read_failures.get(chat_id)
    }

    pub(crate) fn write_failure(&self, chat_id: &str) -> Option<Box<dyn Error>> {
        self.read_failures
            .get(chat_id)
            .or_else(|| self.write_failures.get(chat_id))
            .map(|failure| failure.fenced(chat_id))
    }

    pub fn read<'a, T>(
        &mut self,
        chat_id: &str,
        available: impl FnOnce() -> LedgerResult<&'a mut ConnectionEntry>,
        work: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        if let Some(failure) = self.read_failure(chat_id) {
            return Err(failure);
        }
        let entry = available()?;
        match work(entry) {
            Ok(result) => Ok(result),
            Err(error) if is_domain_error(error.as_ref()) && !is_query_failure(error.as_ref()) => {
                Err(error)
            }
            Err(error) => {
                let failure = SharedLedgerFailure::new(as_error(error));
                self.read_failures.insert(chat_id.into(), failure.clone());
                Err(failure.fenced(chat_id))
            }
        }
    }

    pub fn write<'a, T>(
        &mut self,
        chat_id: &str,
        available: impl FnOnce() -> LedgerResult<&'a mut ConnectionEntry>,
        work: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<T>,
        rehydrate: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<()>,
    ) -> LedgerResult<T> {
        if let Some(failure) = self.write_failure(chat_id) {
            return Err(failure);
        }
        let entry = available()?;
        let error = match work(entry) {
            Ok(value) => return Ok(value),
            Err(error) => as_error(error),
        };
        let (error, read) = classify_write_error(entry, error, rehydrate)?;
        Err(self.record_write_failure(chat_id, error, read))
    }

    fn record_write_failure(
        &mut self,
        chat_id: &str,
        error: Box<dyn Error>,
        read: ReadFence<Box<dyn Error>>,
    ) -> Box<dyn Error> {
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
        failure.fenced(chat_id)
    }

    pub(crate) fn settle_staged_write<T>(
        &mut self,
        chat_id: &str,
        result: Result<T, StagedWriteError>,
    ) -> LedgerResult<T> {
        result.map_err(|error| match error {
            StagedWriteError::Schema(message) => LedgerError::Schema(message).into(),
            StagedWriteError::Storage { cause, read } => self.record_write_failure(
                chat_id,
                cause.to_error(),
                match read {
                    ReadFence::None => ReadFence::None,
                    ReadFence::SameCause => ReadFence::SameCause,
                    ReadFence::Rehydrate(error) => ReadFence::Rehydrate(error.to_error()),
                },
            ),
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
    let (cause, read) = match classify_write_error(entry, as_error(error), rehydrate) {
        Ok(failure) => failure,
        Err(error) => {
            if let Some(LedgerError::Schema(message)) = error.downcast_ref() {
                return StagedWriteError::Schema(message.clone());
            }
            (error, ReadFence::SameCause)
        }
    };
    StagedWriteError::Storage {
        cause: OpenFailure::capture(cause),
        read: match read {
            ReadFence::None => ReadFence::None,
            ReadFence::SameCause => ReadFence::SameCause,
            ReadFence::Rehydrate(error) => ReadFence::Rehydrate(OpenFailure::capture(error)),
        },
    }
}

type WriteFailure = (Box<dyn Error>, ReadFence<Box<dyn Error>>);

fn classify_write_error(
    entry: &mut ConnectionEntry,
    error: Box<dyn Error>,
    rehydrate: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<()>,
) -> Result<WriteFailure, Box<dyn Error>> {
    let rollback = get_transaction_rollback_failure(error.as_ref());
    let read_unsafe =
        is_read_unsafe_failure(error.as_ref()) || rollback.is_some_and(is_read_unsafe_failure);
    let in_transaction = !entry.db.is_autocommit();
    if is_domain_error(error.as_ref()) && !read_unsafe && rollback.is_none() && !in_transaction {
        return Err(error);
    }
    let read = if read_unsafe || in_transaction {
        ReadFence::SameCause
    } else {
        match rehydrate(entry) {
            Ok(()) => ReadFence::None,
            Err(error) => ReadFence::Rehydrate(as_error(error)),
        }
    };
    Ok((error, read))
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
        .and_then(|error| error.diagnostic_metadata().code)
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
