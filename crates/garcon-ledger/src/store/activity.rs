use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    error::Error,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use garcon_base::{
    errors::{DiagnosticError, NamedError},
    panic_containment::test_fault::{self, Reached},
};
use garcon_contract::{chat_activity::ChatRunOutcome, error_codes::ErrorCode};
use garcon_interface::domain_error::DomainError;
use garcon_js::json::from_str;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::value::RawValue;
use tokio::sync::{Semaphore, oneshot};
use tokio_util::sync::CancellationToken;

use crate::{
    contracts::TranscriptViewId,
    directories::LedgerFormat,
    errors::{LedgerError, UNDECODABLE_LEDGER_ROW},
    fault_points, off_loop_connection,
    sqlite_operations::{LedgerResult, SqliteError, bind_ordinal},
};

use super::{TranscriptLedgerStore, assert_current};

const MAX_ACTIVITY_READS: usize = 9;
const ACTIVITY_PAGE_ROWS: u32 = 256;

pub(super) struct ActivityReads {
    active: RefCell<Vec<Rc<ActivityJob>>>,
    retiring: RefCell<Vec<Rc<str>>>,
    sealed: Cell<bool>,
    worker: Arc<Semaphore>,
}

impl Default for ActivityReads {
    fn default() -> Self {
        Self {
            active: RefCell::default(),
            retiring: RefCell::default(),
            sealed: Cell::default(),
            worker: Arc::new(Semaphore::new(1)),
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum ActivityAdmissionError {
    #[error("Ledger activity is closed")]
    Closed,
    #[error("Ledger activity read was retired")]
    Retired,
}

impl ActivityReads {
    fn require_admission_open(&self, chat_id: &str) -> Result<(), ActivityAdmissionError> {
        if self.sealed.get() {
            return Err(ActivityAdmissionError::Closed);
        }
        if self
            .retiring
            .borrow()
            .iter()
            .any(|id| id.as_ref() == chat_id)
        {
            return Err(ActivityAdmissionError::Retired);
        }
        Ok(())
    }

    fn admit(&self, chat_id: &str) -> Result<ActivityRead, DomainError> {
        let mut active = self.active.borrow_mut();
        active.retain(|job| {
            !job.cancel.is_cancelled()
                || job
                    .joined
                    .borrow()
                    .as_ref()
                    .is_some_and(|done| !done.is_cancelled())
        });
        if active.len() >= MAX_ACTIVITY_READS {
            return Err(DomainError::new(
                ErrorCode::TRANSCRIPT_WORK_BUSY,
                "Ledger activity capacity is full. Try again later.",
                503,
                true,
            ));
        }
        let job = Rc::new(ActivityJob {
            chat_id: chat_id.into(),
            cancel: CancellationToken::new(),
            joined: RefCell::default(),
        });
        active.push(job.clone());
        Ok(ActivityRead(job))
    }

    pub(super) fn retire(&self, chat_id: &str) {
        for job in self.active.borrow().iter() {
            if job.chat_id == chat_id {
                job.cancel.cancel();
            }
        }
    }

    pub(super) fn close(&self) {
        for job in self.active.borrow().iter() {
            job.cancel.cancel();
        }
    }

    async fn drain(&self, chat_id: Option<&str>) {
        let workers: Vec<_> = self
            .active
            .borrow()
            .iter()
            .filter(|job| chat_id.is_none_or(|id| job.chat_id == id))
            .filter_map(|job| job.joined.borrow().clone())
            .collect();
        for done in workers {
            done.cancelled().await;
        }
    }
}

struct ActivityJob {
    chat_id: String,
    cancel: CancellationToken,
    joined: RefCell<Option<CancellationToken>>,
}

struct ActivityRead(Rc<ActivityJob>);

impl Drop for ActivityRead {
    fn drop(&mut self) {
        self.0.cancel.cancel();
    }
}

struct ActivityRetirement<'a> {
    reads: &'a ActivityReads,
    fence: Rc<str>,
}

impl Drop for ActivityRetirement<'_> {
    fn drop(&mut self) {
        self.reads
            .retiring
            .borrow_mut()
            .retain(|fence| !Rc::ptr_eq(fence, &self.fence));
    }
}

impl TranscriptLedgerStore {
    #[must_use = "hold the retirement guard through the protected operation"]
    pub async fn retire_activity_readers<'a>(&'a self, chat_id: &str) -> impl Drop + use<'a> {
        let reads = &self.activity_reads;
        let fence = Rc::from(chat_id);
        reads.retiring.borrow_mut().push(Rc::clone(&fence));
        let guard = ActivityRetirement { reads, fence };
        reads.retire(chat_id);
        reads.drain(Some(chat_id)).await;
        guard
    }

    pub async fn seal_activity_readers(&self) {
        self.activity_reads.sealed.set(true);
        self.activity_reads.close();
        self.activity_reads.drain(None).await;
    }

    pub async fn last_run_outcome(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
    ) -> LedgerResult<Option<ChatRunOutcome>> {
        self.activity_reads.require_admission_open(chat_id)?;
        let epoch = self.anchor_read_epoch.get();
        let generation = self.staging.generation(chat_id);
        let verify_exists = || -> LedgerResult<()> {
            self.existing_current_view(chat_id)?
                .map(|_| ())
                .ok_or_else(|| {
                    LedgerError::ViewNotInitialized {
                        chat_id: chat_id.into(),
                    }
                    .into()
                })
        };
        verify_exists()?;
        let (before_ordinal, path, format) = self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            Ok((entry.next_ordinal, entry.database_path(), entry.format))
        })?;
        let admission = self.activity_reads.admit(chat_id)?;
        let retired = || {
            if self.activity_reads.sealed.get() || epoch != self.anchor_read_epoch.get() {
                ActivityAdmissionError::Closed
            } else {
                ActivityAdmissionError::Retired
            }
        };
        let permit = tokio::select! {
            biased;
            () = admission.0.cancel.cancelled() => return Err(retired().into()),
            permit = self.activity_reads.worker.clone().acquire_owned() => permit?,
        };
        let view_name = view_id.as_str().to_owned();
        let token = admission.0.cancel.clone();
        let joined = CancellationToken::new();
        admission.0.joined.replace(Some(joined.clone()));
        #[cfg(feature = "test-support")]
        let (send_io, receive_io) = std::sync::mpsc::channel();
        let worker = tokio::task::spawn_blocking(move || {
            let outcome = if token.is_cancelled() {
                Err(ReadOutcomeError::Replaced)
            } else if test_fault::reach_blocking(fault_points::ACTIVITY_READ, &path)
                == Reached::Fail
            {
                Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                    Some("Injected activity reader contention".into()),
                )
                .into())
            } else {
                read_ledger_run_outcome(
                    &path,
                    format,
                    &view_name,
                    before_ordinal,
                    &token,
                    #[cfg(feature = "test-support")]
                    |db| {
                        use crate::storage_gate::{IoKind, enter_db_io};
                        let _ = send_io.send(enter_db_io(IoKind::ActivityBetweenPages, db));
                    },
                )
            };
            (outcome, path)
        });
        let (send, receive) = oneshot::channel();
        tokio::spawn(async move {
            let result = worker.await;
            #[cfg(feature = "test-support")]
            for operation in receive_io.try_iter() {
                operation.finish(true);
            }
            drop(permit);
            joined.cancel();
            let _ = send.send(result);
        });
        let result = receive.await?;
        if admission.0.cancel.is_cancelled() {
            return Err(retired().into());
        }
        let (result, path) = result?;
        if test_fault::reach_cancellable(
            fault_points::ACTIVITY_READ_JOINED,
            &path,
            &admission.0.cancel,
        )
        .await
        .is_none()
        {
            return Err(retired().into());
        }
        if epoch != self.anchor_read_epoch.get() {
            return Err(LedgerError::BulkOperationAbandoned {
                chat_id: chat_id.into(),
            }
            .into());
        }
        self.staging.assert_generation(chat_id, generation)?;
        verify_exists()?;
        self.read(chat_id, |entry| {
            assert_current(entry, view_id)
                .map(|_| ())
                .map_err(Into::into)
        })?;
        match result {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                let error = error.into_worker_error();
                if error.code.as_deref().is_some_and(|code| {
                    matches!(
                        code,
                        UNDECODABLE_LEDGER_ROW | "SQLITE_NOTADB" | "SQLITE_CORRUPT"
                    ) || code.starts_with("SQLITE_CORRUPT_")
                }) {
                    return self.read(chat_id, |_| Err(error.into()));
                }
                Err(error.into())
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum ReadOutcomeError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("Stored transcript row is invalid")]
    Undecodable,
    #[error("Transcript activity view was replaced")]
    Replaced,
}

impl ReadOutcomeError {
    fn into_worker_error(self) -> NamedError {
        let (message, code) = match self {
            Self::Sqlite(error) => {
                let error = SqliteError::new(error);
                (
                    error.to_string(),
                    error.diagnostic_metadata().code.map(str::to_owned),
                )
            }
            Self::Undecodable => (self.to_string(), Some(UNDECODABLE_LEDGER_ROW.to_owned())),
            Self::Replaced => (self.to_string(), None),
        };
        NamedError {
            name: "Error".into(),
            message,
            code,
        }
    }
}

fn read_ledger_run_outcome(
    path: &std::path::Path,
    format: LedgerFormat,
    view_id: &str,
    before_ordinal: u64,
    token: &CancellationToken,
    #[cfg(feature = "test-support")] between_pages: impl FnMut(&Connection),
) -> Result<Option<ChatRunOutcome>, ReadOutcomeError> {
    let mut db = off_loop_connection::open(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    #[cfg(feature = "test-support")]
    crate::storage_gate::track_handle(&mut db);
    db.busy_timeout(Duration::from_millis(5000))?;
    let cancel = token.clone();
    db.progress_handler(1000, Some(move || cancel.is_cancelled()))?;
    let outcome = scan_run_outcome(
        &db,
        path,
        format,
        view_id,
        before_ordinal,
        token,
        #[cfg(feature = "test-support")]
        between_pages,
    );
    db.close().map_err(|(_, error)| error)?;
    outcome
}

fn scan_run_outcome(
    db: &Connection,
    path: &std::path::Path,
    format: LedgerFormat,
    view_id: &str,
    before_ordinal: u64,
    token: &CancellationToken,
    #[cfg(feature = "test-support")] mut between_pages: impl FnMut(&Connection),
) -> Result<Option<ChatRunOutcome>, ReadOutcomeError> {
    let current: Option<String> = db
        .query_row(
            "SELECT view_id FROM transcript_views WHERE status = 'current'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if current.as_deref() != Some(view_id) {
        return Err(ReadOutcomeError::Replaced);
    }
    let mut before = before_ordinal;
    let mut marked = None;
    loop {
        if token.is_cancelled() {
            return Err(ReadOutcomeError::Replaced);
        }
        if let Some(outcome) = marked {
            return Ok(outcome);
        }
        match format {
            LedgerFormat::V4 => {
                marked = Some(read_marked_run_outcome(db, view_id, before_ordinal)?);
            }
            LedgerFormat::Legacy => match read_outcome_page(db, view_id, before)? {
                OutcomePage::Done(outcome) => return Ok(outcome),
                OutcomePage::More(cursor) => before = cursor,
            },
        }
        #[cfg(feature = "test-support")]
        between_pages(db);
        test_fault::reach_blocking(fault_points::ACTIVITY_BETWEEN_PAGES, path);
    }
}

pub(crate) fn run_outcome_before(
    db: &Connection,
    format: LedgerFormat,
    view_id: &str,
    before_ordinal: u64,
) -> LedgerResult<Option<ChatRunOutcome>> {
    let outcome = if format == LedgerFormat::V4 {
        read_marked_run_outcome(db, view_id, before_ordinal)
    } else {
        let mut before = before_ordinal;
        loop {
            match read_outcome_page(db, view_id, before) {
                Ok(OutcomePage::More(cursor)) => before = cursor,
                Ok(OutcomePage::Done(outcome)) => break Ok(outcome),
                Err(error) => break Err(error),
            }
        }
    };
    outcome.map_err(|error| match error {
        ReadOutcomeError::Sqlite(error) => Box::new(SqliteError::new(error)) as Box<dyn Error>,
        ReadOutcomeError::Undecodable => Box::new(crate::errors::UndecodableLedgerRowError {
            cause: crate::errors::LedgerCodecError::Type(error.to_string()),
        }),
        ReadOutcomeError::Replaced => Box::new(error),
    })
}

fn read_marked_run_outcome(
    db: &Connection,
    view_id: &str,
    before_ordinal: u64,
) -> Result<Option<ChatRunOutcome>, ReadOutcomeError> {
    let marker: Option<Option<String>> = db
        .prepare_cached(
            "SELECT markers.outcome
             FROM transcript_activity_markers AS markers
             JOIN transcript_views AS views ON views.view_seq = markers.view_seq
             WHERE views.view_id = ? AND markers.ordinal < ?
             ORDER BY markers.ordinal DESC LIMIT 1",
        )?
        .query_row(params![view_id, bind_ordinal(before_ordinal)], |row| {
            row.get(0)
        })
        .optional()?;
    match marker.flatten().as_deref() {
        None => Ok(None),
        Some("finished") => Ok(Some(ChatRunOutcome::Finished)),
        Some("failed") => Ok(Some(ChatRunOutcome::Failed)),
        Some("interrupted") => Ok(Some(ChatRunOutcome::Interrupted)),
        Some(_) => Err(ReadOutcomeError::Undecodable),
    }
}

enum OutcomePage {
    Done(Option<ChatRunOutcome>),
    More(u64),
}

fn read_outcome_page(
    db: &Connection,
    view_id: &str,
    before: u64,
) -> Result<OutcomePage, ReadOutcomeError> {
    let mut query = db.prepare_cached(
        "
        SELECT ordinal, kind,
          CASE WHEN kind IN ('run-ended', 'provider-row') AND NOT json_valid(payload_json)
            THEN payload_json END,
          CASE WHEN kind = 'run-ended' AND json_valid(payload_json)
            THEN json_extract(payload_json, '$.value.outcome') END,
          CASE WHEN kind = 'provider-row' AND json_valid(payload_json)
            THEN json_extract(payload_json, '$.value.type') END
        FROM transcript_rows WHERE view_id = ? AND ordinal < ?
        ORDER BY ordinal DESC LIMIT ?
    ",
    )?;
    let mut rows = query.query(params![view_id, bind_ordinal(before), ACTIVITY_PAGE_ROWS])?;
    let mut count = 0;
    let mut cursor = before;
    while let Some(row) = rows.next()? {
        use rusqlite::types::ValueRef;
        count += 1;
        cursor = u64::try_from(row.get::<_, i64>(0)?).map_err(|_| ReadOutcomeError::Undecodable)?;
        let kind = row.get_ref(1)?.as_str().unwrap_or_default();
        if kind == "user-input" {
            return Ok(OutcomePage::Done(None));
        }
        let carrier = match kind {
            "provider-row" => ("type", 4),
            "run-ended" => ("outcome", 3),
            _ => continue,
        };
        let field = match row.get_ref(2)? {
            ValueRef::Text(raw) => {
                let raw = std::str::from_utf8(raw).map_err(|_| ReadOutcomeError::Undecodable)?;
                read_deep_activity_field(raw, carrier.0)?.map(Cow::Owned)
            }
            _ => match row.get_ref(carrier.1)? {
                ValueRef::Text(text) => std::str::from_utf8(text).ok().map(Cow::Borrowed),
                _ => None,
            },
        };
        if kind == "provider-row" {
            if field.as_deref() == Some("user-message") {
                return Ok(OutcomePage::Done(None));
            }
            continue;
        }
        return match field.as_deref() {
            Some("finished") => Ok(OutcomePage::Done(Some(ChatRunOutcome::Finished))),
            Some("failed") => Ok(OutcomePage::Done(Some(ChatRunOutcome::Failed))),
            Some("interrupted") => Ok(OutcomePage::Done(Some(ChatRunOutcome::Interrupted))),
            _ => Err(ReadOutcomeError::Undecodable),
        };
    }
    Ok(if count == ACTIVITY_PAGE_ROWS && cursor > 1 {
        OutcomePage::More(cursor)
    } else {
        OutcomePage::Done(None)
    })
}

fn read_deep_activity_field(raw: &str, field: &str) -> Result<Option<String>, ReadOutcomeError> {
    type Object = std::collections::HashMap<String, Box<RawValue>>;
    let root: Box<RawValue> = from_str(raw).map_err(|_| ReadOutcomeError::Undecodable)?;
    if !root.get().starts_with('{') {
        return Ok(None);
    }
    let mut root: Object = from_str(root.get()).map_err(|_| ReadOutcomeError::Undecodable)?;
    let Some(value) = root
        .remove("value")
        .filter(|value| value.get().starts_with('{'))
    else {
        return Ok(None);
    };
    let mut value: Object = from_str(value.get()).map_err(|_| ReadOutcomeError::Undecodable)?;
    value
        .remove(field)
        .filter(|value| value.get().starts_with('"'))
        .map(|value| from_str(value.get()).map_err(|_| ReadOutcomeError::Undecodable))
        .transpose()
}

#[cfg(test)]
mod tests;
