//! Opens, retires and drains per-chat ledger connections on the blocking
//! pool, so no SQLite or filesystem work runs on the caller's thread.
//!
//! Each open is one tracked task that owns it until it settles, even when
//! every requester has gone; requesters for the same chat join it. An open
//! belongs to a store epoch and a chat generation, and is rejected when either
//! has moved on before it is submitted, installed or returned. A rejected
//! connection is closed on the blocking pool before its open settles, and a
//! chat reopens only after every older connection has closed.
//!
//! Closing, retiring and sealing spawn their closes, so they must run inside
//! a Tokio runtime.
//!
//! The store runs no SQL against an installed connection, so it is not a
//! writer. It passes no retained staging views to the open, which discards
//! every staging view it finds, so it must not open a chat that the serving
//! store has open.

mod open_job;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, hash_map::Entry},
    fmt, io,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::sync::{Notify, Semaphore};
use tokio_util::task::TaskTracker;

use crate::{
    connection_entry::ConnectionEntry,
    connection_setup::LedgerSynchronous,
    contracts::TranscriptView,
    directories::ensure_ledger_root_directory,
    errors::{LedgerCodecError, LedgerError},
};

pub use open_job::{OpenFailure, ProbeFailure};
use open_job::{OpenRequest, Opened};

const SIMULTANEOUS_OPENS: usize = 4;

/// A per-chat ledger connection registry whose opens and closes run on the
/// blocking pool.
#[derive(Clone)]
pub struct BlockingLedgerStore {
    shared: Arc<Shared>,
}

struct Shared {
    root_directory: String,
    synchronous: LedgerSynchronous,
    open_permits: Semaphore,
    work: TaskTracker,
    state: Mutex<StoreState>,
    #[cfg(test)]
    probes: tests::Probes,
}

#[derive(Default)]
struct StoreState {
    sealed: bool,
    epoch: u64,
    last_generation: u64,
    chats: HashMap<String, ChatSlot>,
}

struct ChatSlot {
    generation: u64,
    opening: Option<Arc<Flight>>,
    connection: Option<ConnectionEntry>,
    fence: Option<OpenFailure>,
    retiring: bool,
    settling: Vec<Arc<Settled>>,
    waiters: usize,
}

struct Flight {
    epoch: u64,
    generation: u64,
    settled: Arc<Settled>,
    completion: Mutex<Option<Completion>>,
}

#[derive(Clone)]
enum Completion {
    Installed,
    Missing,
    Fenced,
    ProbeFailed(ProbeFailure),
    Retired,
}

#[derive(Default)]
struct Settled {
    done: AtomicBool,
    notify: Notify,
}

/// An installed connection's identity. It stays current until its chat is
/// closed or retired or the store is sealed.
#[derive(Clone)]
pub struct LedgerDbHandle {
    store: BlockingLedgerStore,
    chat_id: Arc<str>,
    epoch: u64,
    generation: u64,
    current_view: Option<TranscriptView>,
}

/// Resolves when every connection a close detached has closed.
#[must_use = "dropping the settlement only stops waiting; the close still runs"]
pub struct ChatSettlement {
    waits: Vec<Arc<Settled>>,
}

/// Refuses new opens of a chat while held. Its connections close whether or
/// not anyone waits for [`ChatRetirement::settled`].
pub struct ChatRetirement {
    store: BlockingLedgerStore,
    chat_id: String,
    waits: Vec<Arc<Settled>>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum LedgerOpenError {
    #[error("Transcript ledger store is closed")]
    Closed,
    #[error("Transcript ledger for chat {chat_id} was closed during the open")]
    Retired { chat_id: String },
    #[error("Chat ID is not a safe ledger directory name")]
    InvalidChatId,
    #[error(transparent)]
    Probe(ProbeFailure),
    #[error("Transcript ledger is fenced for chat {chat_id}")]
    Fenced {
        chat_id: String,
        failure: OpenFailure,
    },
}

const _: () = {
    const fn shared_across_threads<T: Send + Sync>() {}
    shared_across_threads::<BlockingLedgerStore>();
    shared_across_threads::<LedgerDbHandle>();
    shared_across_threads::<LedgerOpenError>();
    shared_across_threads::<ChatSettlement>();
    shared_across_threads::<ChatRetirement>();
};

impl LedgerOpenError {
    /// Rebuilds the error the serving store reports for the same condition.
    pub fn into_ledger_error(self) -> Box<dyn std::error::Error> {
        match self {
            Self::Closed => "Transcript ledger store is closed".into(),
            Self::Retired { chat_id } => LedgerError::BulkOperationAbandoned { chat_id }.into(),
            Self::InvalidChatId => {
                LedgerCodecError::Type("Chat ID is not a safe ledger directory name".into()).into()
            }
            Self::Probe(failure) => failure.to_io_error().into(),
            Self::Fenced { chat_id, failure } => LedgerError::Fenced {
                chat_id,
                cause: failure.to_error(),
            }
            .into(),
        }
    }
}

impl BlockingLedgerStore {
    pub fn new(root_directory: &str, synchronous: LedgerSynchronous) -> io::Result<Self> {
        Ok(Self {
            shared: Arc::new(Shared {
                root_directory: ensure_ledger_root_directory(root_directory)?,
                synchronous,
                open_permits: Semaphore::new(SIMULTANEOUS_OPENS),
                work: TaskTracker::new(),
                state: Mutex::default(),
                #[cfg(test)]
                probes: tests::Probes::default(),
            }),
        })
    }

    /// Returns the chat's connection, creating its ledger when it is missing.
    pub async fn acquire(&self, chat_id: &str) -> Result<LedgerDbHandle, LedgerOpenError> {
        // An open that may create storage never settles as missing.
        self.acquire_with(chat_id, true)
            .await?
            .ok_or_else(|| LedgerOpenError::Retired {
                chat_id: chat_id.into(),
            })
    }

    /// Returns the chat's connection when its ledger exists, without creating
    /// storage. A failure to stat the ledger other than its absence is
    /// reported and not cached.
    pub async fn acquire_existing(
        &self,
        chat_id: &str,
    ) -> Result<Option<LedgerDbHandle>, LedgerOpenError> {
        self.acquire_with(chat_id, false).await
    }

    /// Detaches the chat's connection and any open in flight, and closes them
    /// on the blocking pool. The next acquisition reopens after they close.
    pub fn close_chat(&self, chat_id: &str) -> ChatSettlement {
        let mut state = self.shared.lock();
        let generation = state.next_generation();
        let waits = match state.chats.get_mut(chat_id) {
            Some(slot) => self.shared.detach(slot, generation),
            None => Vec::new(),
        };
        ChatSettlement { waits }
    }

    /// Closes the chat as [`Self::close_chat`] does, clears its failure
    /// fence, and refuses new opens until the retirement is dropped.
    pub fn retire_chat(&self, chat_id: &str) -> Result<ChatRetirement, LedgerOpenError> {
        let mut state = self.shared.lock();
        if state.sealed {
            return Err(LedgerOpenError::Closed);
        }
        if !is_chat_directory_name(chat_id) {
            return Err(LedgerOpenError::InvalidChatId);
        }
        let generation = state.next_generation();
        let slot = state.slot(chat_id);
        if slot.retiring {
            return Err(LedgerOpenError::Retired {
                chat_id: chat_id.into(),
            });
        }
        slot.retiring = true;
        slot.fence = None;
        let waits = self.shared.detach(slot, generation);
        Ok(ChatRetirement {
            store: self.clone(),
            chat_id: chat_id.into(),
            waits,
        })
    }

    /// Refuses every later acquisition and closes every connection on the
    /// blocking pool.
    pub fn seal(&self) {
        let mut state = self.shared.lock();
        if state.sealed {
            return;
        }
        state.sealed = true;
        state.epoch += 1;
        for slot in state.chats.values_mut() {
            slot.fence = None;
            let generation = slot.generation;
            self.shared.detach(slot, generation);
        }
    }

    /// Seals the store and waits, without a deadline, for every open and
    /// close it started.
    pub async fn drain(&self) {
        self.seal();
        self.shared.work.close();
        self.shared.work.wait().await;
    }

    async fn acquire_with(
        &self,
        chat_id: &str,
        create: bool,
    ) -> Result<Option<LedgerDbHandle>, LedgerOpenError> {
        let (admitted, _waiting) = {
            let mut state = self.shared.lock();
            if state.sealed {
                return Err(LedgerOpenError::Closed);
            }
            if !is_chat_directory_name(chat_id) {
                return Err(LedgerOpenError::InvalidChatId);
            }
            let epoch = state.epoch;
            let slot = state.slot(chat_id);
            slot.waiters += 1;
            let waiting = Waiting {
                shared: &self.shared,
                chat_id,
            };
            ((epoch, slot.generation), waiting)
        };
        let retired = || LedgerOpenError::Retired {
            chat_id: chat_id.into(),
        };
        loop {
            let wait = {
                let mut state = self.shared.lock();
                if state.sealed {
                    return Err(LedgerOpenError::Closed);
                }
                let epoch = state.epoch;
                // A slot with a waiter is never pruned; its absence is a retirement.
                let Some(slot) = state.chats.get_mut(chat_id) else {
                    return Err(retired());
                };
                if slot.retiring || (epoch, slot.generation) != admitted {
                    return Err(retired());
                }
                if let Some(failure) = &slot.fence {
                    return Err(LedgerOpenError::Fenced {
                        chat_id: chat_id.into(),
                        failure: failure.clone(),
                    });
                }
                if let Some(entry) = &slot.connection {
                    return Ok(Some(LedgerDbHandle {
                        store: self.clone(),
                        chat_id: chat_id.into(),
                        epoch,
                        generation: slot.generation,
                        current_view: entry.current.clone(),
                    }));
                }
                slot.settling.retain(|settled| !settled.is_done());
                let older = slot.settling.first().cloned();
                let joined = slot.opening.clone();
                match (older, joined) {
                    (Some(older), _) => Wait::Older(older),
                    (None, Some(flight)) => Wait::Flight(flight),
                    (None, None) => {
                        Wait::Flight(self.shared.begin_open(&mut state, chat_id, create))
                    }
                }
            };
            let flight = match wait {
                Wait::Older(older) => {
                    older.wait().await;
                    continue;
                }
                Wait::Flight(flight) => flight,
            };
            flight.settled.wait().await;
            let completion = flight.completion();
            if !create && let Completion::Missing | Completion::ProbeFailed(_) = completion {
                let state = self.shared.lock();
                if state.sealed {
                    return Err(LedgerOpenError::Closed);
                }
                let epoch = state.epoch;
                if !state
                    .chats
                    .get(chat_id)
                    .is_some_and(|slot| !slot.retiring && (epoch, slot.generation) == admitted)
                {
                    return Err(retired());
                }
                return match completion {
                    Completion::ProbeFailed(failure) => Err(LedgerOpenError::Probe(failure)),
                    _ => Ok(None),
                };
            }
        }
    }
}

enum Wait {
    Older(Arc<Settled>),
    Flight(Arc<Flight>),
}

/// Keeps a chat's slot, and with it the generation an acquisition was
/// admitted under, until the acquisition returns or is dropped.
struct Waiting<'a> {
    shared: &'a Shared,
    chat_id: &'a str,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        let idle = state.chats.get_mut(self.chat_id).is_some_and(|slot| {
            slot.waiters -= 1;
            slot.is_idle()
        });
        if idle {
            state.chats.remove(self.chat_id);
        }
    }
}

impl fmt::Debug for BlockingLedgerStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BlockingLedgerStore")
            .finish_non_exhaustive()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin_open(
        self: &Arc<Self>,
        state: &mut StoreState,
        chat_id: &str,
        create: bool,
    ) -> Arc<Flight> {
        let epoch = state.epoch;
        let slot = state.slot(chat_id);
        let flight = Arc::new(Flight {
            epoch,
            generation: slot.generation,
            settled: Arc::default(),
            completion: Mutex::default(),
        });
        slot.opening = Some(flight.clone());
        let request = OpenRequest {
            root_directory: self.root_directory.clone(),
            chat_id: chat_id.into(),
            synchronous: self.synchronous,
            create,
            #[cfg(test)]
            probes: self.probes.for_open(chat_id),
        };
        let shared = self.clone();
        let opening = flight.clone();
        self.work
            .spawn(async move { shared.run_open(opening, request).await });
        flight
    }

    async fn run_open(self: Arc<Self>, flight: Arc<Flight>, request: OpenRequest) {
        let chat_id = request.chat_id.clone();
        let permit = self.open_permits.acquire().await.ok();
        let opened = if permit.is_some() && self.is_current(&chat_id, &flight) {
            #[cfg(test)]
            self.probes.submitted();
            Some(
                tokio::task::spawn_blocking(move || request.run())
                    .await
                    .unwrap_or_else(Opened::lost),
            )
        } else {
            None
        };
        let (completion, obsolete) = self.install(&chat_id, &flight, opened);
        if let Some(entry) = obsolete {
            close_on_blocking_pool(entry).await;
        }
        *flight
            .completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(completion);
        self.settle(&chat_id, &flight.settled);
    }

    fn is_current(&self, chat_id: &str, flight: &Flight) -> bool {
        let state = self.lock();
        !state.sealed
            && state.epoch == flight.epoch
            && state
                .chats
                .get(chat_id)
                .is_some_and(|slot| slot.generation == flight.generation)
    }

    fn install(
        &self,
        chat_id: &str,
        flight: &Arc<Flight>,
        opened: Option<Opened>,
    ) -> (Completion, Option<ConnectionEntry>) {
        let mut state = self.lock();
        let current = !state.sealed && state.epoch == flight.epoch;
        let Some(slot) = state.chats.get_mut(chat_id) else {
            return match opened {
                Some(Opened::Connection(entry)) => (Completion::Retired, Some(entry)),
                _ => (Completion::Retired, None),
            };
        };
        if slot
            .opening
            .as_ref()
            .is_some_and(|opening| Arc::ptr_eq(opening, flight))
        {
            slot.opening = None;
        }
        let Some(opened) = opened else {
            return (Completion::Retired, None);
        };
        if !current || slot.generation != flight.generation {
            return match opened {
                Opened::Connection(entry) => (Completion::Retired, Some(entry)),
                Opened::Missing | Opened::ProbeFailed(_) | Opened::Failed(_) => {
                    (Completion::Retired, None)
                }
            };
        }
        match opened {
            Opened::Connection(entry) => {
                slot.connection = Some(entry);
                (Completion::Installed, None)
            }
            Opened::Missing => (Completion::Missing, None),
            Opened::ProbeFailed(failure) => (Completion::ProbeFailed(failure), None),
            Opened::Failed(failure) => {
                slot.fence = Some(failure);
                (Completion::Fenced, None)
            }
        }
    }

    /// Moves the chat to `generation` and closes its connection and any open
    /// in flight on the blocking pool. Returns everything the chat waits for
    /// before it can reopen.
    fn detach(self: &Arc<Self>, slot: &mut ChatSlot, generation: u64) -> Vec<Arc<Settled>> {
        slot.generation = generation;
        if let Some(flight) = slot.opening.take() {
            slot.settling.push(flight.settled.clone());
        }
        if let Some(entry) = slot.connection.take() {
            let settled = Arc::new(Settled::default());
            slot.settling.push(settled.clone());
            let shared = self.clone();
            self.work.spawn(async move {
                let chat_id = entry.chat_id.clone();
                close_on_blocking_pool(entry).await;
                shared.settle(&chat_id, &settled);
            });
        }
        slot.settling.retain(|settled| !settled.is_done());
        slot.settling.clone()
    }

    fn prune(&self, chat_id: &str) {
        let mut state = self.lock();
        if state.chats.get_mut(chat_id).is_some_and(ChatSlot::is_idle) {
            state.chats.remove(chat_id);
        }
    }

    /// Forgets a finished settlement and prunes its chat's slot if that left
    /// it idle, then wakes its waiters, so no waiter sees the settlement done
    /// while the idle slot remains.
    fn settle(&self, chat_id: &str, settled: &Arc<Settled>) {
        {
            let mut state = self.lock();
            let idle = state.chats.get_mut(chat_id).is_some_and(|slot| {
                slot.settling
                    .retain(|pending| !Arc::ptr_eq(pending, settled));
                slot.is_idle()
            });
            if idle {
                state.chats.remove(chat_id);
            }
        }
        #[cfg(test)]
        self.probes.before_waking(chat_id);
        settled.mark();
    }
}

async fn close_on_blocking_pool(entry: ConnectionEntry) {
    if let Err(error) = tokio::task::spawn_blocking(move || open_job::close(entry)).await {
        open_job::log_lost_close(&error);
    }
}

impl StoreState {
    // Generations come from one store-wide sequence, so a chat whose slot was
    // pruned and recreated never repeats one that an older open captured.
    fn next_generation(&mut self) -> u64 {
        self.last_generation += 1;
        self.last_generation
    }

    fn slot(&mut self, chat_id: &str) -> &mut ChatSlot {
        match self.chats.entry(chat_id.into()) {
            Entry::Occupied(slot) => slot.into_mut(),
            Entry::Vacant(slot) => {
                self.last_generation += 1;
                slot.insert(ChatSlot {
                    generation: self.last_generation,
                    opening: None,
                    connection: None,
                    fence: None,
                    retiring: false,
                    settling: Vec::new(),
                    waiters: 0,
                })
            }
        }
    }
}

impl ChatSlot {
    fn is_idle(&mut self) -> bool {
        self.settling.retain(|settled| !settled.is_done());
        self.opening.is_none()
            && self.connection.is_none()
            && self.fence.is_none()
            && !self.retiring
            && self.settling.is_empty()
            && self.waiters == 0
    }
}

impl Flight {
    // The completion is stored before the flight settles; a missing one is
    // answered as a retirement, which every waiter rechecks.
    fn completion(&self) -> Completion {
        self.completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or(Completion::Retired)
    }
}

impl Settled {
    fn mark(&self) {
        self.done.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_done() {
                return;
            }
            notified.await;
        }
    }
}

impl LedgerDbHandle {
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    /// The current view the open found.
    pub fn current_view(&self) -> Option<&TranscriptView> {
        self.current_view.as_ref()
    }

    /// Reports whether the connection this handle names is still installed.
    pub fn is_current(&self) -> bool {
        let state = self.store.shared.lock();
        !state.sealed
            && state.epoch == self.epoch
            && state
                .chats
                .get(&*self.chat_id)
                .is_some_and(|slot| slot.generation == self.generation && slot.connection.is_some())
    }
}

impl fmt::Debug for LedgerDbHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LedgerDbHandle")
            .field("chat_id", &self.chat_id)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl ChatSettlement {
    pub async fn settled(self) {
        for settled in self.waits {
            settled.wait().await;
        }
    }
}

impl ChatRetirement {
    /// Resolves when every connection the retirement detached has closed, so
    /// the chat's files can be renamed or removed.
    pub fn settled(&self) -> impl Future<Output = ()> + Send + 'static {
        let waits = self.waits.clone();
        async move {
            for settled in waits {
                settled.wait().await;
            }
        }
    }
}

impl Drop for ChatRetirement {
    fn drop(&mut self) {
        let mut state = self.store.shared.lock();
        if let Some(slot) = state.chats.get_mut(&self.chat_id) {
            slot.retiring = false;
        }
        drop(state);
        self.store.shared.prune(&self.chat_id);
    }
}

// The serving store applies the same rule; the two unite when the serving
// store moves onto this one.
fn is_chat_directory_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}
