//! Runs per-chat ledger opens and closes on the blocking pool for the
//! loop-owned store, so no SQLite or filesystem work runs on the loop.
//!
//! Each started open is one tracked loop task that owns it until it settles,
//! even when nothing waits for it. It takes one of a fixed number of permits,
//! runs the open on the blocking pool and hands the outcome, including the
//! hydrated connection, to the store's [`OpenInstaller`] on the loop. Its
//! flight settles only after the installer has returned. An entry the
//! installer refuses as stale is closed on the blocking pool first, under the
//! same permit, so a later open of the same chat never overlaps it. When
//! SQLite refuses that close, the opener keeps the handle, reports the failure
//! to the installer and never signals the key safe to reuse. Draining reports
//! every connection whose release the opener cannot prove.
//!
//! The opener keeps no installed connection, pin or staging state: the
//! store's chat slot is the single authority for a chat's flight and entry,
//! and joins concurrent requesters to one flight.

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

use tokio::sync::{Notify, Semaphore, oneshot};
use tokio_util::task::TaskTracker;

use crate::{
    connection_entry::{ConnectionCloseAttempt, ConnectionEntry},
    connection_setup::{CloseStaging, LedgerSynchronous},
    directories::ensure_ledger_root_directory,
};

use open_job::OpenRequest;
pub use open_job::{OpenFailure, ProbeFailure};

const SIMULTANEOUS_OPENS: usize = 4;

/// One lifetime of a chat ID: a deleted chat and a later chat with the same
/// ID have different incarnations. The caller captures it under its own
/// authority.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChatIncarnation(Arc<str>);

impl ChatIncarnation {
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }
}

/// The store epoch, chat and incarnation an open belongs to.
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
pub enum OpenMode {
    /// Opens only a ledger that exists and is not empty; never creates one.
    ProbeExisting,
    AcquireOrCreate,
}

/// Identifies one started open; the store accepts its outcome only into the
/// slot that recorded this ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OpenTicket(u64);

/// What one open produced, handed to the installer exactly once.
pub enum OpenOutcome {
    /// The hydrated connection: current view, next ordinal, and staging
    /// views outside the retained set already removed.
    Opened(ConnectionEntry),
    /// A probe found no ledger, or an empty one, and created nothing.
    Missing,
    /// A probe could not stat the ledger for a reason other than its absence.
    ProbeFailed(ProbeFailure),
    Failed(OpenFailure),
    /// The open was not run: the opener sealed or the store no longer wanted
    /// it when a permit became free.
    Abandoned,
}

/// The loop-owned side that consumes each open's outcome.
pub trait OpenInstaller {
    /// Reports whether `ticket` still names the open the store's slot is
    /// waiting for; checked once a permit is free, before any I/O.
    fn wants(&self, ticket: OpenTicket, key: &LedgerKey) -> bool;
    /// Takes the outcome into the slot that recorded `ticket`. Returns the
    /// entry of an `Opened` outcome the store no longer wants, for the opener
    /// to close.
    fn complete(&self, ticket: OpenTicket, key: &LedgerKey, outcome: OpenOutcome)
    -> InstallOutcome;
    /// Reports that the stale entry of `ticket` could not be closed: the
    /// opener holds it until [`LedgerOpener::take_failed_close`], and the key
    /// must stay fenced until then.
    fn stale_close_failed(&self, ticket: OpenTicket, key: &LedgerKey, failure: &OpenFailure);
}

#[expect(
    clippy::large_enum_variant,
    reason = "moved once per open or close and never stored, so boxing would only add an allocation"
)]
pub enum InstallOutcome {
    /// The store took the outcome, and any entry, into the matching slot,
    /// whether to serve or only to hand to a checkout in progress.
    Accepted,
    Stale(Option<ConnectionEntry>),
}

/// What a waiter learns when a flight settles. It never carries the entry.
#[derive(Debug, Clone)]
pub enum FlightResult {
    /// The store took the entry; whether it serves is the slot's state,
    /// which waiters recheck.
    Installed,
    Missing,
    ProbeFailed(ProbeFailure),
    Failed(OpenFailure),
    /// The store refused the outcome; any connection it opened has closed.
    Stale,
    /// The store refused the outcome and its connection could not be closed;
    /// the opener holds the handle.
    StaleCloseFailed(OpenFailure),
    Abandoned,
}

/// One physical close, as the loop receives it from the blocking pool.
#[expect(
    clippy::large_enum_variant,
    reason = "moved once per open or close and never stored, so boxing would only add an allocation"
)]
pub enum CloseOutcome {
    /// SQLite released the ledger's files.
    Closed,
    /// SQLite released the files; the passive checkpoint before the close
    /// failed, which is a diagnostic only.
    ClosedCheckpointFailed(OpenFailure),
    /// SQLite refused to close: the handle is returned, still open, for the
    /// caller to retain and fence.
    CloseFailed {
        entry: ConnectionEntry,
        failure: OpenFailure,
    },
    /// The close never returned: it panicked or its task was lost, and no
    /// handle remains. Whether SQLite released the files is unknown: the
    /// handle was dropped while unwinding, and a close SQLite refuses there
    /// leaves the connection open with nothing left to close it. The opener
    /// reports the key when it drains. A close whose outcome never reaches
    /// its flight also reads as `Lost`.
    Lost(OpenFailure),
}

/// How [`LedgerOpener::drain`] left the connections it closed or held.
#[must_use]
#[derive(Debug)]
pub enum DrainOutcome {
    /// SQLite released every connection the opener closed or held.
    Clean,
    /// Connections whose release is not proven; the ledger files may still
    /// be held until the process exits.
    Retained(Vec<RetainedConnection>),
}

#[derive(Debug)]
pub struct RetainedConnection {
    pub key: LedgerKey,
    pub failure: OpenFailure,
    pub handle: RetainedHandle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetainedHandle {
    /// SQLite refused the shutdown close. The handle is leaked rather than
    /// dropped, so no close runs on the loop; its files stay held until the
    /// process exits.
    LeftOpen,
    /// A close was lost (see [`CloseOutcome::Lost`]), or a drain was
    /// cancelled while the close ran.
    Unknown,
}

/// A tracked close. Dropping it does not stop the close; a handle SQLite
/// refuses to close stays in the opener's custody under its key, whether the
/// refusal arrives before or after the drop.
pub struct CloseFlight {
    opener: Rc<LedgerOpener>,
    key: LedgerKey,
    receiver: oneshot::Receiver<CloseOutcome>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum LedgerOpenerError {
    #[error("Transcript ledger opener is closed")]
    Sealed,
    #[error("Chat ID is not a safe ledger directory name")]
    InvalidChatId,
    /// The opener still holds a connection of this chat that SQLite refused
    /// to close; a second connection would bypass that handle's fence.
    #[error("Transcript ledger holds a connection that failed to close")]
    HeldFailedClose,
}

/// Starts ledger opens and closes on the blocking pool and tracks them until
/// they settle.
pub struct LedgerOpener {
    root_directory: String,
    synchronous: LedgerSynchronous,
    open_permits: Semaphore,
    work: TaskTracker,
    next_ticket: Cell<u64>,
    sealed: Cell<bool>,
    failed_closes: RefCell<Vec<(LedgerKey, ConnectionEntry)>>,
    // Both lists only grow: once release is unproven it stays unproven, so
    // every later drain reports it again.
    left_open: RefCell<Vec<(LedgerKey, OpenFailure)>>,
    lost_closes: RefCell<Vec<(LedgerKey, OpenFailure)>>,
    #[cfg(test)]
    probes: tests::Probes,
}

/// A started open. Every clone observes the same settlement.
#[derive(Clone)]
pub struct OpenFlight {
    ticket: OpenTicket,
    key: Rc<LedgerKey>,
    mode: OpenMode,
    settled: Rc<Settled>,
}

#[derive(Default)]
struct Settled {
    value: RefCell<Option<FlightResult>>,
    notify: Notify,
}

impl LedgerOpener {
    pub fn new(root_directory: &str, synchronous: LedgerSynchronous) -> io::Result<Rc<Self>> {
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

    /// Starts one tracked open of `key`. It runs to completion and hands its
    /// outcome to `installer` whether or not anything waits for the flight.
    /// `retained_staging` names the staging views its cleanup spares.
    pub fn start(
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
            mode,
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

    /// Closes `entry`, an entry of `key`, on the blocking pool and tracks the
    /// close. Closes take no open permit, so they progress while every
    /// permit is held, and the opener accepts them after it seals.
    pub fn close_off_loop(self: &Rc<Self>, key: LedgerKey, entry: ConnectionEntry) -> CloseFlight {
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

    /// Reports whether the opener holds an entry of `key` that SQLite
    /// refused to close.
    pub fn holds_failed_close(&self, key: &LedgerKey) -> bool {
        self.failed_closes
            .borrow()
            .iter()
            .any(|(held, _)| held == key)
    }

    /// Hands an entry of `key` that SQLite refused to close to the store's
    /// lifecycle, which owns closing it from then on.
    pub fn take_failed_close(&self, key: &LedgerKey) -> Option<ConnectionEntry> {
        let mut held = self.failed_closes.borrow_mut();
        let index = held.iter().position(|(held, _)| held == key)?;
        Some(held.remove(index).1)
    }

    /// Refuses later starts. Opens already holding a permit run; queued ones
    /// are abandoned without I/O.
    pub fn seal(&self) {
        self.sealed.set(true);
    }

    /// Seals the opener, waits without a deadline for every open and close it
    /// started, then closes, off the loop, every entry it still holds. Reports
    /// each connection whose release it cannot prove, so shutdown can keep
    /// the workspace fenced; a later drain reports them again.
    ///
    /// Cancelling a drain leaves the entries it has not reached in custody.
    pub async fn drain(&self) -> DrainOutcome {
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

    // Releases the borrow before the caller awaits, so a close that fails
    // into custody meanwhile can still record its handle.
    fn pop_failed_close(&self) -> Option<(LedgerKey, ConnectionEntry)> {
        self.failed_closes.borrow_mut().pop()
    }

    /// Closes one held entry at shutdown. A refused close leaks the handle on
    /// the blocking pool, so it never returns to the loop. Until the close
    /// returns, the key counts as of unknown release: a drain cancelled
    /// meanwhile can no longer reach the handle.
    async fn retry_at_shutdown(&self, key: LedgerKey, entry: ConnectionEntry) {
        let interrupted = OpenFailure::interrupted_close();
        self.lost_closes
            .borrow_mut()
            .push((key.clone(), interrupted.clone()));
        #[cfg(test)]
        let hold = self.probes.take_close_hold();
        let closed = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(hold) = hold {
                hold.hold();
            }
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

    /// Closes `entry` on the blocking pool, recording a lost close for drain.
    async fn close_on_pool(
        &self,
        key: &LedgerKey,
        entry: ConnectionEntry,
        staging: CloseStaging,
    ) -> CloseOutcome {
        #[cfg(test)]
        let planted_panic = self.probes.take_close_panic();
        let outcome = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            assert!(!planted_panic, "planted ledger close panic");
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
        // A stale connection is closed under this permit before it is released.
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

                let path = garcon_js::path::native::join(&[
                    &request.root_directory,
                    &request.chat_id,
                    "ledger.sqlite",
                ]);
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
            OpenOutcome::Failed(failure) => FlightResult::Failed(failure.clone()),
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
    // Dropping a held handle would close it here, on the loop.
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
    pub fn ticket(&self) -> OpenTicket {
        self.ticket
    }

    pub fn key(&self) -> &LedgerKey {
        &self.key
    }

    pub fn mode(&self) -> OpenMode {
        self.mode
    }

    pub fn is_settled(&self) -> bool {
        self.settled.value.borrow().is_some()
    }

    /// Resolves after the installer has taken the outcome and any stale
    /// connection has closed. Dropping the wait does not stop the open.
    pub async fn settled(&self) -> FlightResult {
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
    /// Resolves with the close's outcome. A handle SQLite refused to close
    /// comes back inside it, so the caller now holds that handle.
    pub async fn outcome(mut self) -> CloseOutcome {
        (&mut self.receiver)
            .await
            .unwrap_or_else(|_| CloseOutcome::Lost(OpenFailure::lost_delivery()))
    }
}

impl Drop for CloseFlight {
    // A refused close delivered before the flight was dropped is still
    // buffered here; dropping it would destroy a live handle on the loop.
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
    /// Rebuilds the store's close attempt, with typed SQLite errors, on the
    /// loop. A lost close has no handle to report and returns its failure.
    pub fn into_close_attempt(self) -> Result<ConnectionCloseAttempt, OpenFailure> {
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

// The serving store applies the same rule; the two unite when the serving
// store moves onto the opener.
fn is_chat_directory_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}
