use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    error::Error,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use garcon_base::{
    domain_error::DomainError,
    errors::{DiagnosticError, NamedError},
};
use garcon_contract::{chat_activity::ChatRunOutcome, error_codes::ErrorCode};
use garcon_js::json::from_str;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::value::RawValue;
use tokio::sync::{Semaphore, oneshot};
use tokio_util::sync::CancellationToken;

use crate::{
    contracts::TranscriptViewId,
    errors::{LedgerError, UNDECODABLE_LEDGER_ROW},
    off_loop_connection,
    sqlite_operations::{LedgerResult, SqliteError, bind_ordinal},
};

use super::{TranscriptLedgerStore, assert_current};

const MAX_ACTIVITY_READS: usize = 9; // One running, eight queued.
const ACTIVITY_PAGE_ROWS: u32 = 256;

pub(super) struct ActivityReads {
    active: RefCell<Vec<Rc<ActivityJob>>>,
    retiring: RefCell<Vec<Rc<str>>>,
    sealed: Cell<bool>,
    worker: Arc<Semaphore>,
    #[cfg(feature = "test-support")]
    fault: RefCell<Option<ActivityReadFault>>,
}

impl Default for ActivityReads {
    fn default() -> Self {
        Self {
            active: RefCell::default(),
            retiring: RefCell::default(),
            sealed: Cell::default(),
            worker: Arc::new(Semaphore::new(1)),
            #[cfg(feature = "test-support")]
            fault: RefCell::default(),
        }
    }
}

impl ActivityReads {
    fn require_admission_open(&self, chat_id: &str) -> LedgerResult<()> {
        if self.sealed.get() {
            return Err("Ledger activity is closed".into());
        }
        if self
            .retiring
            .borrow()
            .iter()
            .any(|id| id.as_ref() == chat_id)
        {
            return Err("Ledger activity read was retired".into());
        }
        Ok(())
    }

    fn admit(&self, chat_id: &str) -> LedgerResult<ActivityRead> {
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
            )
            .into());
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
    /// Cancels and joins this chat's readers. Hold the guard through the
    /// protected checkpoint, close, or delete so no new reader can enter.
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

    /// Permanently stops activity admission and joins all readers before shutdown.
    pub async fn seal_activity_readers(&self) {
        self.activity_reads.sealed.set(true);
        self.activity_reads.close();
        self.activity_reads.drain(None).await;
    }

    #[cfg(feature = "test-support")]
    pub fn fault_next_activity_read(&self, fault: ActivityReadFault) {
        assert!(self.activity_reads.fault.replace(Some(fault)).is_none());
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
        let (before_ordinal, path) = self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            Ok((
                entry.next_ordinal,
                std::path::Path::new(&entry.directory).join("ledger.sqlite"),
            ))
        })?;
        let admission = self.activity_reads.admit(chat_id)?;
        let retired = || -> Box<dyn Error> {
            if self.activity_reads.sealed.get() || epoch != self.anchor_read_epoch.get() {
                "Ledger activity is closed".into()
            } else {
                "Ledger activity read was retired".into()
            }
        };
        let permit = tokio::select! {
            biased;
            () = admission.0.cancel.cancelled() => return Err(retired()),
            permit = self.activity_reads.worker.clone().acquire_owned() => permit?,
        };
        let view_name = view_id.as_str().to_owned();
        let token = admission.0.cancel.clone();
        #[cfg(feature = "test-support")]
        let fault = self.activity_reads.fault.borrow_mut().take();
        #[cfg(feature = "test-support")]
        let (busy, hold, between_pages) = match fault {
            Some(ActivityReadFault::Busy { attempted }) => (Some(attempted), None, None),
            Some(ActivityReadFault::HoldAfterRead { read, release }) => {
                (None, Some((read, release)), None)
            }
            Some(ActivityReadFault::HoldBetweenPages { entered, release }) => {
                (None, None, Some((entered, release)))
            }
            None => (None, None, None),
        };
        let joined = CancellationToken::new();
        admission.0.joined.replace(Some(joined.clone()));
        #[cfg(feature = "test-support")]
        let (send_io, receive_io) = std::sync::mpsc::channel();
        let worker = tokio::task::spawn_blocking(move || {
            if token.is_cancelled() {
                return Err(ReadOutcomeError::Replaced);
            }
            #[cfg(feature = "test-support")]
            if let Some(attempted) = busy {
                let _ = attempted.send(());
                return Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                    Some("Injected activity reader contention".into()),
                )
                .into());
            }
            #[cfg(feature = "test-support")]
            let mut between_pages = between_pages;
            read_ledger_run_outcome(
                &path,
                &view_name,
                before_ordinal,
                &token,
                #[cfg(feature = "test-support")]
                |db| {
                    use crate::storage_gate::{IoKind, enter_io};
                    if let Some(operation) = enter_io(IoKind::ActivityBetweenPages, db) {
                        let _ = send_io.send(operation);
                    }
                    if let Some((entered, release)) = between_pages.take() {
                        let _ = entered.send(());
                        let _ = release.blocking_recv();
                    }
                },
            )
        });
        // The join belongs to the store's drain, not to the request polling it.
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
            return Err(retired());
        }
        let result = result?;
        #[cfg(feature = "test-support")]
        if let Some((read, release)) = hold {
            let _ = read.send(());
            tokio::select! {
                biased;
                () = admission.0.cancel.cancelled() => return Err(retired()),
                result = release => result?,
            }
        }
        if epoch != self.anchor_read_epoch.get() {
            return Err(LedgerError::BulkOperationAbandoned {
                chat_id: chat_id.into(),
            }
            .into());
        }
        self.staging.assert_generation(chat_id, generation)?;
        verify_exists()?;
        self.read(chat_id, |entry| assert_current(entry, view_id).map(|_| ()))?;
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

#[cfg(feature = "test-support")]
pub enum ActivityReadFault {
    Busy {
        attempted: tokio::sync::oneshot::Sender<()>,
    },
    HoldAfterRead {
        read: tokio::sync::oneshot::Sender<()>,
        release: tokio::sync::oneshot::Receiver<()>,
    },
    HoldBetweenPages {
        entered: oneshot::Sender<()>,
        release: oneshot::Receiver<()>,
    },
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
        // TaskWorker transfers only the message and code, not the error class.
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
        view_id,
        before_ordinal,
        token,
        #[cfg(feature = "test-support")]
        between_pages,
    );
    // The worker retires its handle before it returns, so a joined reader owns no connection.
    db.close().map_err(|(_, error)| error)?;
    outcome
}

fn scan_run_outcome(
    db: &Connection,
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
    loop {
        if token.is_cancelled() {
            return Err(ReadOutcomeError::Replaced);
        }
        match read_outcome_page(db, view_id, before)? {
            OutcomePage::Done(outcome) => return Ok(outcome),
            OutcomePage::More(cursor) => before = cursor,
        }
        #[cfg(feature = "test-support")]
        between_pages(db);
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
    // RawValue validates nested JSON iteratively without building a recursive Value.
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
mod tests {
    use std::{
        future::{Future, poll_fn},
        rc::Rc,
        task::Poll,
    };

    use super::*;
    use crate::{
        contracts::{LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome},
        store::{InitializeViewInput, TranscriptLedgerStoreOptions},
    };

    #[tokio::test]
    async fn activity_captures_the_ordinal_before_queueing_and_close_retires_pending_reads() {
        tokio::task::LocalSet::new()
            .run_until(check_close_retires_pending_reads())
            .await;
    }

    async fn check_close_retires_pending_reads() {
        let root = tempfile::tempdir().unwrap();
        let store = managed(&root);
        let pin = store.pin_chat_for_test("chat").await.unwrap();
        let terminal = |outcome| LedgerRowDraft {
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::RunEnded {
                outcome,
                origin: RunOrigin::Provider,
                error: None,
            },
        };
        let view = store
            .initialize_current_view(
                "chat",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[terminal(RunOutcome::Finished)],
                },
            )
            .unwrap()
            .view_id;
        let worker = store.activity_reads.worker.acquire().await.unwrap();
        let mut outcome = std::pin::pin!(store.last_run_outcome("chat", &view));
        poll_fn(|cx| {
            assert!(outcome.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        store
            .append("chat", &view, &[terminal(RunOutcome::Failed)])
            .unwrap();
        drop(worker);
        assert_eq!(outcome.await.unwrap(), Some(ChatRunOutcome::Finished));
        assert_eq!(
            store.last_run_outcome("chat", &view).await.unwrap(),
            Some(ChatRunOutcome::Failed)
        );

        let worker = store.activity_reads.worker.acquire().await.unwrap();
        let mut retired = std::pin::pin!(store.last_run_outcome("chat", &view));
        poll_fn(|cx| {
            assert!(retired.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(pin);
        let mut close = Box::pin(store.close_chat_for_test("chat"));
        let _ = futures::poll!(close.as_mut());
        assert_eq!(
            retired.await.unwrap_err().to_string(),
            "Ledger activity read was retired"
        );
        drop(worker);
        close.await.unwrap();
        let _pin = store.pin_chat_for_test("chat").await.unwrap();
        assert_eq!(
            store.last_run_outcome("chat", &view).await.unwrap(),
            Some(ChatRunOutcome::Failed)
        );
    }

    fn managed(root: &tempfile::TempDir) -> Rc<TranscriptLedgerStore> {
        Rc::new(
            TranscriptLedgerStore::new_managed(
                root.path().to_str().unwrap(),
                TranscriptLedgerStoreOptions::default(),
            )
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn bounds_activity_read_admission_and_reuses_a_dropped_slot() {
        tokio::task::LocalSet::new()
            .run_until(check_bounded_admission())
            .await;
    }

    async fn check_bounded_admission() {
        let root = tempfile::tempdir().unwrap();
        let store = managed(&root);
        let _pin = store.pin_chat_for_test("chat").await.unwrap();
        let view = store
            .initialize_current_view(
                "chat",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap()
            .view_id;
        let worker = store.activity_reads.worker.acquire().await.unwrap();
        let mut pending = Vec::new();
        for _ in 0..9 {
            let mut read = Box::pin(store.last_run_outcome("chat", &view));
            assert!(futures::poll!(read.as_mut()).is_pending());
            pending.push(read);
        }

        let mut replacement = std::pin::pin!(store.last_run_outcome("chat", &view));
        for replace_dropped_read in [false, true] {
            if replace_dropped_read {
                drop(pending.pop().unwrap());
                assert!(futures::poll!(replacement.as_mut()).is_pending());
            }
            let mut excess = std::pin::pin!(store.last_run_outcome("chat", &view));
            let Poll::Ready(result) = futures::poll!(excess.as_mut()) else {
                panic!(
                    "the tenth read must reject before joining the queue (replaced: {replace_dropped_read})"
                );
            };
            let error = result.unwrap_err().downcast::<DomainError>().unwrap();
            assert_eq!(error.code, ErrorCode::TRANSCRIPT_WORK_BUSY);
            assert_eq!(error.status, 503);
            assert!(error.retryable);
        }
        drop(pending);
        drop(worker);
        assert_eq!(replacement.await.unwrap(), None);
    }

    #[cfg(feature = "test-support")]
    async fn paged_activity_fixture() -> (
        tempfile::TempDir,
        Rc<TranscriptLedgerStore>,
        TranscriptViewId,
        crate::store::LedgerPin,
    ) {
        let root = tempfile::tempdir().unwrap();
        let store = managed(&root);
        let pin = store.pin_chat_for_test("chat").await.unwrap();
        let row = LedgerRowDraft {
            at: "2026-01-01T00:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: "Synthetic notice".into(),
                detail: crate::contracts::LedgerNoticeDetail::Other(serde_json::json!({}).into()),
            },
        };
        let rows = vec![row; ACTIVITY_PAGE_ROWS as usize + 1];
        let view = store
            .initialize_current_view(
                "chat",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &rows,
                },
            )
            .unwrap()
            .view_id;
        (root, store, view, pin)
    }

    #[cfg(feature = "test-support")]
    fn hold_activity_between_pages(
        store: &TranscriptLedgerStore,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, held) = oneshot::channel();
        let (resume, release) = oneshot::channel();
        store.fault_next_activity_read(ActivityReadFault::HoldBetweenPages { entered, release });
        (held, resume)
    }

    #[cfg(feature = "test-support")]
    const ACTIVITY_TEST_TIMEOUT: Duration = Duration::from_secs(10);

    #[cfg(feature = "test-support")]
    async fn wait_until_activity_holds(
        held: oneshot::Receiver<()>,
        mut read: std::pin::Pin<&mut impl Future>,
    ) {
        tokio::select! {
            result = tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, held) => {
                result.expect("activity reader did not reach its page boundary").unwrap();
            }
            _ = &mut read => panic!("activity reader settled before its held page boundary"),
        }
    }

    #[cfg(feature = "test-support")]
    fn finished_draft() -> LedgerRowDraft {
        LedgerRowDraft {
            at: "2026-01-01T00:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::RunEnded {
                outcome: RunOutcome::Finished,
                origin: RunOrigin::Provider,
                error: None,
            },
        }
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn activity_scan_releases_its_snapshot_between_pages() {
        tokio::task::LocalSet::new()
            .run_until(check_scan_releases_snapshot())
            .await;
    }

    #[cfg(feature = "test-support")]
    async fn check_scan_releases_snapshot() {
        let (_root, store, view, pin) = paged_activity_fixture().await;
        let (held, resume) = hold_activity_between_pages(&store);
        let mut read = std::pin::pin!(store.last_run_outcome("chat", &view));
        wait_until_activity_holds(held, read.as_mut()).await;
        store.append("chat", &view, &[finished_draft()]).unwrap();
        let busy: i64 = store
            .read("chat", |entry| {
                entry.db.busy_timeout(Duration::ZERO)?;
                Ok(entry
                    .db
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(
            store.high_watermark("chat").unwrap().ordinal,
            u64::from(ACTIVITY_PAGE_ROWS) + 2
        );
        resume.send(()).unwrap();
        assert_eq!(busy, 0, "an activity page must not pin the WAL snapshot");
        assert_eq!(
            tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, read)
                .await
                .expect("activity reader did not finish after releasing its page")
                .unwrap(),
            None,
            "uses the captured high watermark"
        );
        assert_eq!(
            store.last_run_outcome("chat", &view).await.unwrap(),
            Some(ChatRunOutcome::Finished)
        );
        drop(pin);
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn retiring_activity_waits_for_handle_close_before_delete_and_recreate() {
        tokio::task::LocalSet::new()
            .run_until(check_retirement_before_delete())
            .await;
    }

    #[cfg(feature = "test-support")]
    async fn check_retirement_before_delete() {
        let (root, store, view, pin) = paged_activity_fixture().await;
        let (held, resume) = hold_activity_between_pages(&store);
        let mut read = Box::pin(store.last_run_outcome("chat", &view));
        wait_until_activity_holds(held, read.as_mut()).await;
        let mut retire = Box::pin(store.retire_activity_readers("chat"));
        assert!(
            futures::poll!(&mut retire).is_pending(),
            "drain must join the reader"
        );
        assert!(
            futures::poll!(read.as_mut()).is_pending(),
            "cancellation must join the reader"
        );
        drop(read);
        assert!(
            futures::poll!(&mut retire).is_pending(),
            "dropping the requester must not release retirement"
        );
        assert_eq!(
            store
                .last_run_outcome("chat", &view)
                .await
                .unwrap_err()
                .to_string(),
            "Ledger activity read was retired"
        );
        let _other_pin = store.pin_chat_for_test("other").await.unwrap();
        let other_view = store
            .initialize_current_view(
                "other",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap()
            .view_id;
        let mut queued = std::pin::pin!(store.last_run_outcome("other", &other_view));
        assert!(futures::poll!(queued.as_mut()).is_pending());
        store
            .append("other", &other_view, &[finished_draft()])
            .unwrap();
        assert_eq!(store.high_watermark("other").unwrap().ordinal, 1);

        resume.send(()).unwrap();
        let guard = tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, retire)
            .await
            .expect("retirement did not finish after releasing its reader");
        let other_guard = store.retire_activity_readers("chat").await;
        drop(guard);
        assert_eq!(
            store
                .last_run_outcome("chat", &view)
                .await
                .unwrap_err()
                .to_string(),
            "Ledger activity read was retired",
            "the second retirement still fences admission"
        );
        assert_eq!(
            queued.await.unwrap(),
            None,
            "other chat keeps its captured head"
        );
        drop(pin);
        store.close_chat_for_test("chat").await.unwrap();
        assert!(
            !root.path().join("chat/ledger.sqlite-wal").exists(),
            "no SQLite handle remains"
        );
        store.delete_chat_for_test("chat").await.unwrap();
        assert!(!root.path().join("chat").exists());
        assert!(store.last_run_outcome("chat", &view).await.is_err());
        assert!(
            !root.path().join("chat").exists(),
            "a fenced read cannot reopen storage"
        );
        drop(other_guard);

        let _pin = store.pin_chat_for_test("chat").await.unwrap();
        store
            .initialize_current_view(
                "chat",
                InitializeViewInput {
                    view_id: Some(view.clone()),
                    content_start_ordinal: 1,
                    rows: &[finished_draft()],
                },
            )
            .unwrap();
        assert_eq!(
            store.last_run_outcome("chat", &view).await.unwrap(),
            Some(ChatRunOutcome::Finished)
        );
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn sealing_activity_joins_dropped_reads_even_after_a_dropped_seal_waiter() {
        tokio::task::LocalSet::new()
            .run_until(check_seal_joins_dropped_reads())
            .await;
    }

    #[cfg(feature = "test-support")]
    async fn check_seal_joins_dropped_reads() {
        let (root, store, view, pin) = paged_activity_fixture().await;
        let (held, resume) = hold_activity_between_pages(&store);
        let mut read = Box::pin(store.last_run_outcome("chat", &view));
        wait_until_activity_holds(held, read.as_mut()).await;
        drop(read);

        let mut seal = Box::pin(store.seal_activity_readers());
        assert!(
            futures::poll!(&mut seal).is_pending(),
            "dropped read still owns a handle"
        );
        drop(seal);
        let mut seal = Box::pin(store.seal_activity_readers());
        assert!(
            futures::poll!(&mut seal).is_pending(),
            "dropped waiter must not lose the join"
        );
        assert_eq!(
            store
                .last_run_outcome("chat", &view)
                .await
                .unwrap_err()
                .to_string(),
            "Ledger activity is closed"
        );
        resume.send(()).unwrap();
        tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, seal)
            .await
            .expect("seal did not finish after releasing its reader");
        drop(pin);
        store.close_for_test().await.unwrap();
        assert!(!root.path().join("chat/ledger.sqlite-wal").exists());
    }

    #[cfg(all(feature = "test-support", target_os = "linux"))]
    fn open_ledger_descriptors(directory: &std::path::Path) -> usize {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .filter(|target| target.starts_with(directory))
            .count()
    }

    #[cfg(all(feature = "test-support", target_os = "linux"))]
    #[tokio::test]
    async fn sealing_joins_dropped_readers_only_after_their_connections_close() {
        tokio::task::LocalSet::new()
            .run_until(check_seal_waits_for_connections())
            .await;
    }

    #[cfg(all(feature = "test-support", target_os = "linux"))]
    async fn check_seal_waits_for_connections() {
        let (root, store, view, pin) = paged_activity_fixture().await;
        let ledger = std::fs::canonicalize(root.path().join("chat")).unwrap();
        let writer = open_ledger_descriptors(&ledger);
        let (held, resume) = hold_activity_between_pages(&store);
        let mut active = Box::pin(store.last_run_outcome("chat", &view));
        wait_until_activity_holds(held, active.as_mut()).await;
        assert!(open_ledger_descriptors(&ledger) > writer);
        // Neither requester survives: one owns a worker, the other still waits for a permit.
        let mut queued = Box::pin(store.last_run_outcome("chat", &view));
        assert!(futures::poll!(queued.as_mut()).is_pending());
        drop(queued);
        drop(active);

        let mut seal = Box::pin(store.seal_activity_readers());
        assert!(
            futures::poll!(&mut seal).is_pending(),
            "seal returned while the reader still owned a connection"
        );
        resume.send(()).unwrap();
        tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, seal)
            .await
            .expect("seal did not finish after releasing its reader");
        let after_seal = open_ledger_descriptors(&ledger);
        if after_seal != writer {
            // SQLite's Unix VFS can park the closed reader's database descriptor
            // while the writer holds POSIX locks. A live reader's fd is not reusable.
            assert_eq!(after_seal, writer + 1, "unexpected ledger descriptors");
            let _reopened = Connection::open_with_flags(
                ledger.join("ledger.sqlite"),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            assert_eq!(
                open_ledger_descriptors(&ledger),
                after_seal,
                "a joined reader still owns a connection"
            );
        }
        drop(pin);
        store.close_for_test().await.unwrap();
        assert_eq!(open_ledger_descriptors(&ledger), 0);
    }
}
