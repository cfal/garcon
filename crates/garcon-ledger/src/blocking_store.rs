mod open_job;
#[cfg(test)]
mod tests;

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    fmt, io,
    rc::Rc,
    sync::Arc,
};

use garcon_base::panic_containment::test_fault::{self, Reached};
use tokio::sync::{Notify, Semaphore, oneshot};
use tokio_util::task::TaskTracker;

use crate::{
    connection_entry::{ConnectionCloseAttempt, ConnectionEntry},
    connection_setup::{CloseStaging, LedgerSynchronous},
    directories::ensure_ledger_root_directory,
    fault_points,
};

pub(crate) use open_job::OpenFailure;
use open_job::OpenRequest;
pub use open_job::ProbeFailure;

const SIMULTANEOUS_OPENS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChatIncarnation(Arc<str>);

impl ChatIncarnation {
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LedgerKey {
    pub epoch: u64,
    pub chat_id: Arc<str>,
    pub incarnation: ChatIncarnation,
}

impl LedgerKey {
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenMode {
    ProbeExisting,
    AcquireOrCreate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct OpenTicket(u64);

#[expect(
    clippy::large_enum_variant,
    reason = "moved once per open or close and never stored, so boxing would only add an allocation"
)]
pub enum OpenOutcome {
    Opened(ConnectionEntry),
    Missing,
    ProbeFailed(ProbeFailure),
    Failed(OpenFailure),
    Abandoned,
}

pub(crate) trait OpenInstaller {
    fn wants(&self, ticket: OpenTicket, key: &LedgerKey) -> bool;
    fn complete(&self, ticket: OpenTicket, key: &LedgerKey, outcome: OpenOutcome)
    -> InstallOutcome;
    fn stale_close_failed(&self, ticket: OpenTicket, key: &LedgerKey, failure: &OpenFailure);
}

#[expect(
    clippy::large_enum_variant,
    reason = "moved once per open or close and never stored, so boxing would only add an allocation"
)]
pub(crate) enum InstallOutcome {
    Accepted,
    Stale(Option<ConnectionEntry>),
}

#[derive(Debug, Clone)]
pub(crate) enum FlightResult {
    Installed,
    Missing,
    ProbeFailed(ProbeFailure),
    Failed,
    Stale,
    StaleCloseFailed(OpenFailure),
    Abandoned,
}

#[expect(
    clippy::large_enum_variant,
    reason = "moved once per open or close and never stored, so boxing would only add an allocation"
)]
pub(crate) enum CloseOutcome {
    Closed,
    ClosedCheckpointFailed(OpenFailure),
    CloseFailed {
        entry: ConnectionEntry,
        failure: OpenFailure,
    },
    Lost(OpenFailure),
}

#[must_use]
#[derive(Debug)]
pub(crate) enum DrainOutcome {
    Clean,
    Retained(Vec<RetainedConnection>),
}

#[derive(Debug)]
pub(crate) struct RetainedConnection {
    pub key: LedgerKey,
    pub failure: OpenFailure,
    pub handle: RetainedHandle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetainedHandle {
    LeftOpen,
    Unknown,
}

pub(crate) struct CloseFlight {
    opener: Rc<LedgerOpener>,
    key: LedgerKey,
    receiver: oneshot::Receiver<CloseOutcome>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub(crate) enum LedgerOpenerError {
    #[error("Transcript ledger opener is closed")]
    Sealed,
    #[error("Chat ID is not a safe ledger directory name")]
    InvalidChatId,
    #[error("Transcript ledger holds a connection that failed to close")]
    HeldFailedClose,
}

pub(crate) struct LedgerOpener {
    root_directory: String,
    synchronous: LedgerSynchronous,
    open_permits: Semaphore,
    work: TaskTracker,
    next_ticket: Cell<u64>,
    sealed: Cell<bool>,
    failed_closes: RefCell<Vec<(LedgerKey, ConnectionEntry)>>,
    left_open: RefCell<Vec<(LedgerKey, OpenFailure)>>,
    lost_closes: RefCell<Vec<(LedgerKey, OpenFailure)>>,
    #[cfg(test)]
    probes: tests::Probes,
}

#[derive(Clone)]
pub(crate) struct OpenFlight {
    ticket: OpenTicket,
    key: Rc<LedgerKey>,
    settled: Rc<Settled>,
}

#[derive(Default)]
struct Settled {
    value: RefCell<Option<FlightResult>>,
    notify: Notify,
}

impl LedgerOpener {
    pub(crate) fn new(
        root_directory: &str,
        synchronous: LedgerSynchronous,
    ) -> io::Result<Rc<Self>> {
        Ok(Rc::new(Self {
            root_directory: ensure_ledger_root_directory(root_directory)?,
            synchronous,
            open_permits: Semaphore::new(SIMULTANEOUS_OPENS),
            work: TaskTracker::new(),
            next_ticket: Cell::new(0),
            sealed: Cell::new(false),
            failed_closes: RefCell::default(),
            left_open: RefCell::default(),
            lost_closes: RefCell::default(),
            #[cfg(test)]
            probes: tests::Probes::default(),
        }))
    }

    pub(crate) fn start(
        self: &Rc<Self>,
        key: LedgerKey,
        mode: OpenMode,
        retained_staging: HashSet<String>,
        installer: Rc<dyn OpenInstaller>,
    ) -> Result<OpenFlight, LedgerOpenerError> {
        if self.sealed.get() {
            return Err(LedgerOpenerError::Sealed);
        }
        if !is_chat_directory_name(&key.chat_id) {
            return Err(LedgerOpenerError::InvalidChatId);
        }
        if self
            .failed_closes
            .borrow()
            .iter()
            .any(|(held, _)| held.chat_id == key.chat_id)
        {
            return Err(LedgerOpenerError::HeldFailedClose);
        }
        let ticket = OpenTicket(self.next_ticket.get() + 1);
        self.next_ticket.set(ticket.0);
        let flight = OpenFlight {
            ticket,
            key: Rc::new(key),
            settled: Rc::new(Settled::default()),
        };
        let request = OpenRequest {
            root_directory: self.root_directory.clone(),
            chat_id: flight.key.chat_id.to_string(),
            synchronous: self.synchronous,
            create: mode == OpenMode::AcquireOrCreate,
            retained_staging,
            #[cfg(test)]
            probes: self.probes.for_open(&flight.key.chat_id),
        };
        let opener = self.clone();
        let running = flight.clone();
        self.work
            .spawn_local(async move { opener.run(running, request, installer).await });
        Ok(flight)
    }

    pub(crate) fn close_off_loop(
        self: &Rc<Self>,
        key: LedgerKey,
        entry: ConnectionEntry,
    ) -> CloseFlight {
        self.close_with_staging_off_loop(key, entry, CloseStaging::Preserve)
    }

    pub(crate) fn close_with_staging_off_loop(
        self: &Rc<Self>,
        key: LedgerKey,
        entry: ConnectionEntry,
        staging: CloseStaging,
    ) -> CloseFlight {
        let (deliver, receiver) = oneshot::channel();
        let opener = self.clone();
        let flight = CloseFlight {
            opener: self.clone(),
            key: key.clone(),
            receiver,
        };
        self.work.spawn_local(async move {
            let outcome = opener.close_on_pool(&key, entry, staging).await;
            if let Err(CloseOutcome::CloseFailed { entry, .. }) = deliver.send(outcome) {
                opener.failed_closes.borrow_mut().push((key, entry));
            }
        });
        flight
    }

    pub(crate) fn holds_failed_close(&self, key: &LedgerKey) -> bool {
        self.failed_closes
            .borrow()
            .iter()
            .any(|(held, _)| held == key)
    }

    pub(crate) fn take_failed_close(&self, key: &LedgerKey) -> Option<ConnectionEntry> {
        let mut held = self.failed_closes.borrow_mut();
        let index = held.iter().position(|(held, _)| held == key)?;
        Some(held.remove(index).1)
    }

    pub(crate) fn seal(&self) {
        self.sealed.set(true);
    }

    pub(crate) async fn drain(&self) -> DrainOutcome {
        self.seal();
        self.work.close();
        self.work.wait().await;
        while let Some((key, entry)) = self.pop_failed_close() {
            self.retry_at_shutdown(key, entry).await;
        }
        let left_open = self.left_open.borrow();
        let lost = self.lost_closes.borrow();
        let retained: Vec<_> = left_open
            .iter()
            .map(|held| (held, RetainedHandle::LeftOpen))
            .chain(lost.iter().map(|held| (held, RetainedHandle::Unknown)))
            .map(|((key, failure), handle)| RetainedConnection {
                key: key.clone(),
                failure: failure.clone(),
                handle,
            })
            .collect();
        if retained.is_empty() {
            DrainOutcome::Clean
        } else {
            DrainOutcome::Retained(retained)
        }
    }

    fn pop_failed_close(&self) -> Option<(LedgerKey, ConnectionEntry)> {
        self.failed_closes.borrow_mut().pop()
    }

    async fn retry_at_shutdown(&self, key: LedgerKey, entry: ConnectionEntry) {
        let interrupted = OpenFailure::interrupted_close();
        self.lost_closes
            .borrow_mut()
            .push((key.clone(), interrupted.clone()));
        let closed = tokio::task::spawn_blocking(move || {
            test_fault::reach_blocking(fault_points::SHUTDOWN_CLOSE, &entry.directory);
            open_job::close_at_shutdown(entry)
        })
        .await;
        self.lost_closes
            .borrow_mut()
            .retain(|(_, failure)| !failure.is_same_failure(&interrupted));
        match closed {
            Ok(None) => {}
            Ok(Some(failure)) => self.left_open.borrow_mut().push((key, failure)),
            Err(error) => self
                .lost_closes
                .borrow_mut()
                .push((key, open_job::lost_close(&error))),
        }
    }

    async fn close_on_pool(
        &self,
        key: &LedgerKey,
        entry: ConnectionEntry,
        staging: CloseStaging,
    ) -> CloseOutcome {
        let outcome = tokio::task::spawn_blocking(move || {
            test_fault::reach_blocking(fault_points::CLOSE, &entry.directory);
            open_job::close(entry, staging)
        })
        .await
        .unwrap_or_else(|error| CloseOutcome::Lost(open_job::lost_close(&error)));
        if let CloseOutcome::Lost(failure) = &outcome {
            self.lost_closes
                .borrow_mut()
                .push((key.clone(), failure.clone()));
        }
        outcome
    }

    async fn run(
        self: Rc<Self>,
        flight: OpenFlight,
        request: OpenRequest,
        installer: Rc<dyn OpenInstaller>,
    ) {
        let permit = self.open_permits.acquire().await.ok();
        let wanted =
            permit.is_some() && !self.sealed.get() && installer.wants(flight.ticket, &flight.key);
        let outcome = if wanted {
            #[cfg(test)]
            self.probes.submitted();
            #[cfg(feature = "test-support")]
            {
                use crate::storage_gate::{InlineIoKind, is_inline_io_armed};
                use std::path::Path;

                let directory =
                    garcon_js::path::native::join(&[&request.root_directory, &request.chat_id]);
                let path = crate::directories::resolve_ledger_file(&directory)
                    .map(|file| file.path)
                    .unwrap_or_else(|_| {
                        crate::directories::ledger_file_path(
                            &directory,
                            crate::directories::LedgerFormat::V4,
                        )
                    });
                if is_inline_io_armed(InlineIoKind::ColdOpen, Path::new(&path)) {
                    request.run()
                } else {
                    tokio::task::spawn_blocking(move || request.run())
                        .await
                        .unwrap_or_else(OpenOutcome::lost)
                }
            }
            #[cfg(not(feature = "test-support"))]
            {
                tokio::task::spawn_blocking(move || request.run())
                    .await
                    .unwrap_or_else(OpenOutcome::lost)
            }
        } else {
            OpenOutcome::Abandoned
        };
        let result = match &outcome {
            OpenOutcome::Opened(_) => FlightResult::Installed,
            OpenOutcome::Missing => FlightResult::Missing,
            OpenOutcome::ProbeFailed(failure) => FlightResult::ProbeFailed(failure.clone()),
            OpenOutcome::Failed(_) => FlightResult::Failed,
            OpenOutcome::Abandoned => FlightResult::Abandoned,
        };
        let result = match installer.complete(flight.ticket, &flight.key, outcome) {
            InstallOutcome::Accepted => result,
            InstallOutcome::Stale(None) => FlightResult::Stale,
            InstallOutcome::Stale(Some(entry)) => {
                match self
                    .close_on_pool(&flight.key, entry, CloseStaging::Preserve)
                    .await
                {
                    CloseOutcome::Closed | CloseOutcome::ClosedCheckpointFailed(_) => {
                        FlightResult::Stale
                    }
                    CloseOutcome::CloseFailed { entry, failure } => {
                        self.failed_closes
                            .borrow_mut()
                            .push(((*flight.key).clone(), entry));
                        installer.stale_close_failed(flight.ticket, &flight.key, &failure);
                        FlightResult::StaleCloseFailed(failure)
                    }
                    CloseOutcome::Lost(failure) => {
                        installer.stale_close_failed(flight.ticket, &flight.key, &failure);
                        FlightResult::StaleCloseFailed(failure)
                    }
                }
            }
        };
        drop(permit);
        flight.settled.settle(result);
    }
}

impl Drop for LedgerOpener {
    fn drop(&mut self) {
        for (_, entry) in self.failed_closes.get_mut().drain(..) {
            open_job::leak_undrained(entry);
        }
    }
}

impl fmt::Debug for LedgerOpener {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LedgerOpener")
            .finish_non_exhaustive()
    }
}

impl OpenFlight {
    pub(crate) fn ticket(&self) -> OpenTicket {
        self.ticket
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.settled.value.borrow().is_some()
    }

    pub(crate) async fn settled(&self) -> FlightResult {
        self.settled.wait().await
    }
}

impl Settled {
    fn settle(&self, value: FlightResult) {
        *self.value.borrow_mut() = Some(value);
        self.notify.notify_waiters();
    }

    async fn wait(&self) -> FlightResult {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(value) = self.value.borrow().clone() {
                return value;
            }
            notified.await;
        }
    }
}

impl CloseFlight {
    pub(crate) async fn outcome(mut self) -> CloseOutcome {
        (&mut self.receiver)
            .await
            .unwrap_or_else(|_| CloseOutcome::Lost(OpenFailure::lost_delivery()))
    }
}

impl Drop for CloseFlight {
    fn drop(&mut self) {
        if let Ok(CloseOutcome::CloseFailed { entry, .. }) = self.receiver.try_recv() {
            self.opener
                .failed_closes
                .borrow_mut()
                .push((self.key.clone(), entry));
        }
    }
}

impl CloseOutcome {
    pub(crate) fn into_close_attempt(self) -> Result<ConnectionCloseAttempt, OpenFailure> {
        match self {
            Self::Closed => Ok(ConnectionCloseAttempt::Closed {
                checkpoint_failure: None,
            }),
            Self::ClosedCheckpointFailed(failure) => Ok(ConnectionCloseAttempt::Closed {
                checkpoint_failure: Some(failure.to_error()),
            }),
            Self::CloseFailed { entry, failure } => Ok(ConnectionCloseAttempt::Failed {
                entry: Box::new(entry),
                failure: failure.to_sqlite_error(),
            }),
            Self::Lost(failure) => Err(failure),
        }
    }
}

fn is_chat_directory_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}
