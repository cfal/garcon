use std::{cell::Cell, error::Error, fmt, path::PathBuf, rc::Rc};

use indexmap::IndexMap;
use tokio::sync::Notify;

use crate::{
    blocking_store::{
        ChatIncarnation, FlightResult, InstallOutcome, LedgerOpener, LedgerOpenerError,
        OpenFailure, OpenFlight, OpenInstaller, OpenMode, OpenOutcome, OpenTicket,
    },
    connection_entry::ConnectionEntry,
    connection_setup::LedgerSynchronous,
    contracts::TranscriptView,
    directories::LedgerFormat,
    errors::LedgerCodecError,
    failure_fences::{SharedLedgerFailure, StoreAccessError},
    sqlite_operations::LedgerResult,
    staging_views::StagingViews,
};

use super::{
    ConnectionCache, LegacyUpgradeRefusal, StoreClosed, StoreState, TranscriptLedgerStore,
    retirement::ManagedShutdown, validate_chat_directory_name,
};

pub use crate::blocking_store::{LedgerKey, ProbeFailure};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LedgerAdmissionError {
    #[error("Chat has no registered transcript ledger incarnation")]
    UnknownChat,
    #[error("Chat already has a registered transcript ledger incarnation")]
    AlreadyRegistered,
    #[error("Transcript ledger incarnation was retired")]
    Retired,
    #[error("Transcript ledger store is closed")]
    Sealed,
    #[error("Transcript ledger has not been probed")]
    Unprobed,
    #[error("Transcript ledger writer is not pinned and installed")]
    NotInstalled,
    #[error("Transcript ledger writer is reserved for maintenance")]
    CheckoutBusy,
}

use LedgerAdmissionError as Admission;

#[derive(Debug)]
pub enum LedgerKeyError {
    InvalidDirectoryName(LedgerCodecError),
    Admission(LedgerAdmissionError),
}

impl LedgerKeyError {
    pub fn chat_is_gone(&self) -> bool {
        matches!(
            self,
            Self::Admission(Admission::UnknownChat | Admission::Retired)
        )
    }
}

impl fmt::Display for LedgerKeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDirectoryName(error) => fmt::Display::fmt(error, formatter),
            Self::Admission(error) => fmt::Display::fmt(error, formatter),
        }
    }
}

impl From<LedgerAdmissionError> for LedgerKeyError {
    fn from(error: LedgerAdmissionError) -> Self {
        Self::Admission(error)
    }
}

impl From<LedgerKeyError> for Box<dyn Error> {
    fn from(error: LedgerKeyError) -> Self {
        match error {
            LedgerKeyError::InvalidDirectoryName(error) => error.into(),
            LedgerKeyError::Admission(error) => error.into(),
        }
    }
}

#[derive(Debug)]
pub enum PinInstalledError {
    Admission(LedgerAdmissionError),
    Fenced {
        chat_id: String,
        cause: Box<dyn Error>,
    },
}

impl fmt::Display for PinInstalledError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Admission(error) => fmt::Display::fmt(error, formatter),
            Self::Fenced { chat_id, .. } => {
                write!(formatter, "Transcript ledger is fenced for chat {chat_id}")
            }
        }
    }
}

impl From<LedgerAdmissionError> for PinInstalledError {
    fn from(error: LedgerAdmissionError) -> Self {
        Self::Admission(error)
    }
}

impl From<PinInstalledError> for Box<dyn Error> {
    fn from(error: PinInstalledError) -> Self {
        match error {
            PinInstalledError::Admission(error) => error.into(),
            PinInstalledError::Fenced { chat_id, cause } => {
                crate::errors::LedgerError::Fenced { chat_id, cause }.into()
            }
        }
    }
}

#[derive(Debug)]
pub enum PinAcquireError {
    Admission(LedgerAdmissionError),
    Fenced {
        chat_id: String,
        cause: Box<dyn Error>,
    },
    ProbeFailed(ProbeFailure),
    InvalidChatId,
}

impl PinAcquireError {
    fn fenced(chat_id: &str, failure: &SharedLedgerFailure) -> Self {
        Self::Fenced {
            chat_id: chat_id.into(),
            cause: failure.boxed_cause(),
        }
    }
}

impl fmt::Display for PinAcquireError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Admission(error) => fmt::Display::fmt(error, formatter),
            Self::Fenced { chat_id, .. } => {
                write!(formatter, "Transcript ledger is fenced for chat {chat_id}")
            }
            Self::ProbeFailed(failure) => fmt::Display::fmt(failure, formatter),
            Self::InvalidChatId => fmt::Display::fmt(&LedgerOpenerError::InvalidChatId, formatter),
        }
    }
}

impl From<LedgerAdmissionError> for PinAcquireError {
    fn from(error: LedgerAdmissionError) -> Self {
        Self::Admission(error)
    }
}

impl From<PinAcquireError> for Box<dyn Error> {
    fn from(error: PinAcquireError) -> Self {
        match error {
            PinAcquireError::Admission(error) => error.into(),
            PinAcquireError::Fenced { chat_id, cause } => {
                crate::errors::LedgerError::Fenced { chat_id, cause }.into()
            }
            PinAcquireError::ProbeFailed(failure) => failure.into(),
            PinAcquireError::InvalidChatId => LedgerOpenerError::InvalidChatId.into(),
        }
    }
}

#[derive(Debug)]
pub enum CurrentViewError {
    InvalidDirectoryName(LedgerCodecError),
    StoreClosed,
    Admission(LedgerAdmissionError),
    Fenced {
        chat_id: String,
        cause: Box<dyn Error>,
    },
}

impl CurrentViewError {
    pub(super) fn fenced(chat_id: &str, failure: &SharedLedgerFailure) -> Self {
        Self::Fenced {
            chat_id: chat_id.into(),
            cause: failure.boxed_cause(),
        }
    }
}

impl fmt::Display for CurrentViewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDirectoryName(error) => fmt::Display::fmt(error, formatter),
            Self::StoreClosed => fmt::Display::fmt(&StoreClosed, formatter),
            Self::Admission(error) => fmt::Display::fmt(error, formatter),
            Self::Fenced { chat_id, .. } => {
                write!(formatter, "Transcript ledger is fenced for chat {chat_id}")
            }
        }
    }
}

impl From<StoreClosed> for CurrentViewError {
    fn from(_: StoreClosed) -> Self {
        Self::StoreClosed
    }
}

impl From<LedgerAdmissionError> for CurrentViewError {
    fn from(error: LedgerAdmissionError) -> Self {
        Self::Admission(error)
    }
}

impl From<CurrentViewError> for Box<dyn Error> {
    fn from(error: CurrentViewError) -> Self {
        match error {
            CurrentViewError::InvalidDirectoryName(error) => error.into(),
            CurrentViewError::StoreClosed => StoreClosed.into(),
            CurrentViewError::Admission(error) => error.into(),
            CurrentViewError::Fenced { chat_id, cause } => {
                crate::errors::LedgerError::Fenced { chat_id, cause }.into()
            }
        }
    }
}

#[derive(Debug)]
pub enum WritablePinError {
    Acquire(PinAcquireError),
    View(CurrentViewError),
    LegacyUpgrade(LegacyUpgradeRefusal),
}

impl WritablePinError {
    pub fn chat_is_gone(&self) -> bool {
        matches!(
            self,
            Self::Acquire(PinAcquireError::Admission(
                Admission::UnknownChat | Admission::Retired
            )) | Self::View(CurrentViewError::Admission(
                Admission::UnknownChat | Admission::Retired
            ))
        )
    }
}

impl fmt::Display for WritablePinError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Acquire(error) => fmt::Display::fmt(error, formatter),
            Self::View(error) => fmt::Display::fmt(error, formatter),
            Self::LegacyUpgrade(error) => fmt::Display::fmt(error, formatter),
        }
    }
}

impl From<PinAcquireError> for WritablePinError {
    fn from(error: PinAcquireError) -> Self {
        Self::Acquire(error)
    }
}

impl From<CurrentViewError> for WritablePinError {
    fn from(error: CurrentViewError) -> Self {
        Self::View(error)
    }
}

impl From<WritablePinError> for Box<dyn Error> {
    fn from(error: WritablePinError) -> Self {
        match error {
            WritablePinError::Acquire(error) => error.into(),
            WritablePinError::View(error) => error.into(),
            WritablePinError::LegacyUpgrade(refusal) => refusal.into(),
        }
    }
}

pub(super) mod checkout;
pub(in crate::store) use checkout::{CheckoutReason, DrainMode};
mod prospect;
pub use prospect::{ProspectReservationError, ProspectiveLedger};
#[cfg(test)]
mod tests;

#[must_use = "the writer is protected only while the pin is held"]
pub struct LedgerPin(Rc<Pins>);

struct Pins {
    count: Cell<usize>,
    pending: Cell<usize>,
    idle_since: Cell<Option<tokio::time::Instant>>,
    changed: Rc<Notify>,
    trim: Rc<Notify>,
}

impl Pins {
    fn idle(&self) -> bool {
        self.count.get() == 0 && self.pending.get() == 0
    }

    fn release(&self, counter: &Cell<usize>) {
        counter.set(counter.get() - 1);
        if counter.get() == 0 {
            self.changed.notify_waiters();
            self.trim.notify_one();
        }
        if self.idle() {
            self.idle_since.set(Some(tokio::time::Instant::now()));
        }
    }
}

struct Opening {
    flight: OpenFlight,
    pins: Rc<Pins>,
}

struct AwaitingOpen(Rc<Pins>);

impl Drop for AwaitingOpen {
    fn drop(&mut self) {
        self.0.release(&self.0.pending);
    }
}

impl Drop for LedgerPin {
    fn drop(&mut self) {
        self.0.release(&self.0.count);
    }
}

pub(super) struct Residency {
    opener: Rc<LedgerOpener>,
    slots: IndexMap<Box<str>, Slot>,
    epoch: u64,
    serial: u64,
    drain: Drain,
    pub(super) shutdown: Option<ManagedShutdown>,
    changed: Rc<Notify>,
    trim: Rc<Notify>,
}

pub(super) struct Slot {
    key: LedgerKey,
    opening: Option<Opening>,
    rejected_open: Option<OpenFlight>,
    checkout: Option<checkout::Checkout>,
    deleting: bool,
    close_unknown: bool,
    close_failure: Option<SharedLedgerFailure>,
    rekey_after_close: bool,
    pins: Option<Rc<Pins>>,
    quiet_since: Option<tokio::time::Instant>,
    mirror: ViewMirror,
    registration: Registration,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Registration {
    Registered,
    Prospective,
    Releasing,
    ReleaseFailed,
}

#[derive(Default)]
enum ViewMirror {
    #[default]
    Unprobed,
    Missing,
    Present(Option<TranscriptView>),
}

#[derive(Clone, Copy)]
enum Drain {
    Open,
    Running { serial: u64, mode: DrainMode },
    Failed(DrainMode),
    Sealed,
}

impl Residency {
    pub(super) fn open(
        root_directory: &str,
        synchronous: LedgerSynchronous,
        staging: &StagingViews,
    ) -> LedgerResult<Self> {
        let residency = Self::new(LedgerOpener::new(root_directory, synchronous)?);
        staging.notify_trim_when_released(residency.trim.clone());
        Ok(residency)
    }

    fn new(opener: Rc<LedgerOpener>) -> Self {
        Self {
            opener,
            slots: IndexMap::new(),
            epoch: 0,
            serial: 0,
            drain: Drain::Open,
            shutdown: None,
            changed: Rc::new(Notify::new()),
            trim: Rc::new(Notify::new()),
        }
    }

    fn next_serial(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    pub(super) fn require_admitting(&self) -> Result<(), Admission> {
        match self.drain {
            Drain::Open => Ok(()),
            Drain::Running {
                mode: DrainMode::Reset,
                ..
            }
            | Drain::Failed(DrainMode::Reset) => Err(Admission::CheckoutBusy),
            _ => Err(Admission::Sealed),
        }
    }

    fn is_resetting(&self) -> bool {
        matches!(
            self.drain,
            Drain::Running {
                mode: DrainMode::Reset,
                ..
            }
        )
    }

    pub(super) fn live_chat(&self, chat_id: &str) -> Result<&Slot, Admission> {
        let slot = self.slots.get(chat_id).ok_or(Admission::UnknownChat)?;
        if slot.registration != Registration::Registered {
            return Err(Admission::UnknownChat);
        }
        slot.require_live()?;
        Ok(slot)
    }

    pub(super) fn close_failure(&self, chat_id: &str) -> Option<&SharedLedgerFailure> {
        self.slots.get(chat_id)?.close_failure.as_ref()
    }

    fn insert(&mut self, chat_id: &str, registration: Registration) -> LedgerKey {
        let key = LedgerKey {
            epoch: self.epoch,
            chat_id: chat_id.into(),
            incarnation: ChatIncarnation::new(uuid::Uuid::new_v4().to_string()),
        };
        self.slots.insert(
            chat_id.into(),
            Slot {
                key: key.clone(),
                opening: None,
                rejected_open: None,
                checkout: None,
                deleting: false,
                close_unknown: false,
                close_failure: None,
                rekey_after_close: false,
                pins: None,
                quiet_since: None,
                mirror: ViewMirror::Unprobed,
                registration,
            },
        );
        key
    }

    fn slot(&self, key: &LedgerKey) -> Result<&Slot, Admission> {
        self.slots
            .get(key.chat_id.as_ref())
            .filter(|slot| &slot.key == key)
            .ok_or(Admission::Retired)
    }

    fn slot_mut(&mut self, key: &LedgerKey) -> Result<&mut Slot, Admission> {
        self.slots
            .get_mut(key.chat_id.as_ref())
            .filter(|slot| &slot.key == key)
            .ok_or(Admission::Retired)
    }

    fn new_pins(&self, idle_since: Option<tokio::time::Instant>) -> Rc<Pins> {
        Rc::new(Pins {
            count: Cell::new(0),
            pending: Cell::new(0),
            idle_since: Cell::new(idle_since),
            changed: self.changed.clone(),
            trim: self.trim.clone(),
        })
    }
}

impl Slot {
    fn pending_rejected_open(&self) -> Option<&OpenFlight> {
        self.rejected_open
            .as_ref()
            .filter(|flight| !flight.is_settled())
    }

    fn require_live(&self) -> Result<(), Admission> {
        if self.deleting
            || matches!(
                self.registration,
                Registration::Releasing | Registration::ReleaseFailed
            )
        {
            Err(Admission::Retired)
        } else {
            Ok(())
        }
    }

    pub(super) fn existing_view(&self) -> Result<Option<TranscriptView>, Admission> {
        match &self.mirror {
            ViewMirror::Unprobed => Err(Admission::Unprobed),
            ViewMirror::Missing => Ok(None),
            ViewMirror::Present(view) => Ok(view.clone()),
        }
    }

    fn update_view(&mut self, entry: &ConnectionEntry) {
        if !matches!(&self.mirror, ViewMirror::Present(view) if view == &entry.current) {
            self.mirror = ViewMirror::Present(entry.current.clone());
        }
    }

    fn pin(&self) -> Result<LedgerPin, Admission> {
        self.require_live()?;
        if self.checkout.is_some() {
            return Err(Admission::CheckoutBusy);
        }
        let pins = self.pins.as_ref().ok_or(Admission::NotInstalled)?;
        pins.count.set(pins.count.get() + 1);
        Ok(LedgerPin(pins.clone()))
    }

    fn pinned(&self) -> bool {
        self.pins.as_ref().is_some_and(|pins| pins.count.get() != 0)
    }

    fn idle_since(&self) -> Option<tokio::time::Instant> {
        self.pins.as_ref().and_then(|pins| pins.idle_since.get())
    }
}

impl Opening {
    fn join(&self) -> Acquire {
        self.pins.pending.set(self.pins.pending.get() + 1);
        Acquire::Opening(self.flight.clone(), AwaitingOpen(self.pins.clone()))
    }
}

impl ConnectionCache {
    pub(super) fn refresh_view(&mut self, chat_id: &str) {
        if let Some(slot) = self.residency.slots.get_mut(chat_id)
            && let Some(entry) = self.entries.get(chat_id)
        {
            slot.update_view(entry);
        }
    }

    fn touch(&mut self, chat_id: &str) {
        if let Some(index) = self.entries.get_index_of(chat_id) {
            self.entries.move_index(index, self.entries.len() - 1);
        }
        if let Some(entry) = self.entries.get_mut(chat_id) {
            entry.memory.maintenance.last_used = Some(tokio::time::Instant::now());
        }
    }

    pub(super) fn available_pinned(
        &mut self,
        chat_id: &str,
    ) -> Result<&mut ConnectionEntry, Admission> {
        let slot = self
            .residency
            .slots
            .get(chat_id)
            .ok_or(Admission::UnknownChat)?;
        if !slot.pinned() {
            return Err(Admission::NotInstalled);
        }
        self.touch(chat_id);
        self.entries.get_mut(chat_id).ok_or(Admission::NotInstalled)
    }

    fn is_idle(&self, slot: &Slot) -> bool {
        slot.pins.as_ref().is_some_and(|pins| pins.idle())
            && slot.opening.is_none()
            && slot.pending_rejected_open().is_none()
            && slot.checkout.is_none()
            && slot.require_live().is_ok()
            && !self.staging.has_retained(&slot.key.chat_id)
    }
}

enum Acquire {
    Ready(Option<LedgerPin>),
    Wait(Rc<Notify>),
    Opening(OpenFlight, AwaitingOpen),
    RetiringOpen(OpenFlight),
}

#[cfg(any(test, feature = "test-support"))]
pub(super) enum ResidentView {
    Installed(Option<TranscriptView>),
    OnDisk,
    Settling(Rc<Notify>),
}

#[cfg(any(test, feature = "test-support"))]
impl TranscriptLedgerStore {
    pub(super) fn resident_view_for_test(&self, chat_id: &str) -> LedgerResult<ResidentView> {
        self.require_open()?;
        let state = self.state.borrow();
        let cache = &state.connections;
        let residency = &cache.residency;
        if residency.is_resetting() {
            return Ok(ResidentView::Settling(residency.changed.clone()));
        }
        residency.require_admitting()?;
        let Some(slot) = residency.slots.get(chat_id) else {
            return Ok(ResidentView::OnDisk);
        };
        if slot.registration == Registration::Releasing
            || slot.checkout.is_some()
            || slot.opening.is_some()
        {
            return Ok(ResidentView::Settling(residency.changed.clone()));
        }
        if slot.registration == Registration::ReleaseFailed {
            return Err(cache
                .open_failure(chat_id)
                .unwrap_or_else(|| Admission::Retired.into()));
        }
        slot.require_live()?;
        if let Some(failure) = state
            .fences
            .read_fence(chat_id)
            .map(|failure| failure.fenced(chat_id))
            .or_else(|| cache.open_failure(chat_id))
        {
            return Err(failure);
        }
        Ok(match cache.entries.get(chat_id) {
            Some(entry) if slot.pins.is_some() => ResidentView::Installed(entry.current.clone()),
            _ => ResidentView::OnDisk,
        })
    }
}

impl TranscriptLedgerStore {
    pub fn register_chat_key(&self, chat_id: &str) -> Result<LedgerKey, LedgerKeyError> {
        validate_chat_directory_name(chat_id).map_err(LedgerKeyError::InvalidDirectoryName)?;
        let mut state = self.state.borrow_mut();
        let residency = &mut state.connections.residency;
        residency.require_admitting()?;
        if let Some(slot) = residency.slots.get_mut(chat_id) {
            slot.require_live()?;
            slot.registration = Registration::Registered;
            return Ok(slot.key.clone());
        }
        Ok(residency.insert(chat_id, Registration::Registered))
    }

    pub fn capture_chat_key(&self, chat_id: &str) -> Result<LedgerKey, LedgerKeyError> {
        validate_chat_directory_name(chat_id).map_err(LedgerKeyError::InvalidDirectoryName)?;
        let state = self.state.borrow();
        let residency = &state.connections.residency;
        residency.require_admitting()?;
        Ok(residency.live_chat(chat_id)?.key.clone())
    }

    pub async fn ensure_open_pinned(
        self: &Rc<Self>,
        key: &LedgerKey,
    ) -> Result<LedgerPin, WritablePinError> {
        self.acquire_writable_pinned(key, OpenMode::AcquireOrCreate)
            .await?
            .ok_or(WritablePinError::Acquire(PinAcquireError::Admission(
                Admission::NotInstalled,
            )))
    }

    pub(super) async fn acquire_writable_pinned(
        self: &Rc<Self>,
        key: &LedgerKey,
        mode: OpenMode,
    ) -> Result<Option<LedgerPin>, WritablePinError> {
        let format = |pin: &LedgerPin| match mode {
            OpenMode::AcquireOrCreate => self.ledger_format_for_pin(key, pin),
            OpenMode::ProbeExisting => self
                .installed_format(key)
                .map_err(CurrentViewError::Admission),
        };
        let Some(pin) = self.acquire_pinned(key, mode).await? else {
            return Ok(None);
        };
        if format(&pin)? == LedgerFormat::V4 {
            return Ok(Some(pin));
        }
        drop(pin);
        self.upgrade_legacy_ledger(key)
            .await
            .map_err(WritablePinError::LegacyUpgrade)?;
        let Some(pin) = self.acquire_pinned(key, mode).await? else {
            return Ok(None);
        };
        if format(&pin)? == LedgerFormat::V4 {
            return Ok(Some(pin));
        }
        Err(WritablePinError::LegacyUpgrade(
            LegacyUpgradeRefusal::Permanent {
                chat_id: key.chat_id().into(),
            },
        ))
    }

    pub fn ledger_format_for_pin(
        &self,
        key: &LedgerKey,
        pin: &LedgerPin,
    ) -> Result<LedgerFormat, CurrentViewError> {
        self.current_view_for_pin(key, pin)?;
        Ok(self.installed_format(key)?)
    }

    pub async fn probe_existing_pinned(
        self: &Rc<Self>,
        key: &LedgerKey,
    ) -> Result<Option<LedgerPin>, PinAcquireError> {
        self.acquire_pinned(key, OpenMode::ProbeExisting).await
    }

    pub(super) fn installed_format(&self, key: &LedgerKey) -> Result<LedgerFormat, Admission> {
        let state = self.state.borrow();
        let cache = &state.connections;
        cache.residency.slot(key)?;
        cache
            .entries
            .get(key.chat_id())
            .map(|entry| entry.format)
            .ok_or(Admission::NotInstalled)
    }

    async fn acquire_pinned(
        self: &Rc<Self>,
        key: &LedgerKey,
        mode: OpenMode,
    ) -> Result<Option<LedgerPin>, PinAcquireError> {
        let mut pending = None;
        loop {
            let step = self.acquire_step(key, mode)?;
            drop(pending.take());
            match step {
                Acquire::Ready(pin) => return Ok(pin),
                Acquire::Wait(changed) => changed.notified().await,
                Acquire::RetiringOpen(flight) => {
                    flight.settled().await;
                }
                Acquire::Opening(flight, reservation) => {
                    pending = Some(reservation);
                    match flight.settled().await {
                        FlightResult::ProbeFailed(failure) => {
                            let state = self.state.borrow();
                            let residency = &state.connections.residency;
                            if residency.is_resetting() {
                                continue;
                            }
                            residency.require_admitting()?;
                            let slot = residency.slot(key)?;
                            slot.require_live()?;
                            if slot.checkout.is_none() {
                                return Err(PinAcquireError::ProbeFailed(failure));
                            }
                        }
                        FlightResult::StaleCloseFailed(failure) => {
                            return Err(PinAcquireError::fenced(
                                &key.chat_id,
                                &SharedLedgerFailure::new(failure.to_error()),
                            ));
                        }
                        FlightResult::Installed
                        | FlightResult::Missing
                        | FlightResult::Failed
                        | FlightResult::Stale
                        | FlightResult::Abandoned => {}
                    }
                }
            }
        }
    }

    fn acquire_step(
        self: &Rc<Self>,
        key: &LedgerKey,
        mode: OpenMode,
    ) -> Result<Acquire, PinAcquireError> {
        let StoreState {
            connections: cache,
            fences,
        } = &mut *self.state.borrow_mut();
        let chat_id = key.chat_id.as_ref();
        let residency = &cache.residency;
        if residency.is_resetting() {
            return Ok(Acquire::Wait(residency.changed.clone()));
        }
        residency.require_admitting()?;
        let slot = residency.slot(key)?;
        slot.require_live()?;
        if slot.checkout.is_some() {
            return Ok(Acquire::Wait(residency.changed.clone()));
        }
        if let Some(failure) = fences
            .read_fence(chat_id)
            .or_else(|| cache.open_fence(chat_id))
        {
            return Err(PinAcquireError::fenced(chat_id, failure));
        }
        if let Some(opening) = &slot.opening {
            return Ok(opening.join());
        }
        if let Some(flight) = slot.pending_rejected_open() {
            return Ok(Acquire::RetiringOpen(flight.clone()));
        }
        if slot.pins.is_some() {
            let pin = slot.pin()?;
            cache.touch(chat_id);
            return Ok(Acquire::Ready(Some(pin)));
        }
        if mode == OpenMode::ProbeExisting && matches!(slot.mirror, ViewMirror::Missing) {
            return Ok(Acquire::Ready(None));
        }
        let pins = residency.new_pins(None);
        let started = residency.opener.start(
            key.clone(),
            mode,
            cache.staging.retained(chat_id),
            self.clone(),
        );
        let flight = match started {
            Ok(flight) => flight,
            Err(LedgerOpenerError::Sealed) => return Err(Admission::Sealed.into()),
            Err(LedgerOpenerError::InvalidChatId) => return Err(PinAcquireError::InvalidChatId),
            Err(error @ LedgerOpenerError::HeldFailedClose) => {
                return Err(PinAcquireError::fenced(
                    chat_id,
                    &SharedLedgerFailure::new(error.into()),
                ));
            }
        };
        let opening = Opening { flight, pins };
        let waiter = opening.join();
        cache.residency.slot_mut(key)?.opening = Some(opening);
        Ok(waiter)
    }

    pub fn pin_installed(&self, key: &LedgerKey) -> Result<LedgerPin, PinInstalledError> {
        let StoreState {
            connections: cache,
            fences,
        } = &mut *self.state.borrow_mut();
        let chat_id = key.chat_id.as_ref();
        let residency = &cache.residency;
        residency.require_admitting()?;
        let slot = residency.slot(key)?;
        slot.require_live()?;
        if let Some(failure) = fences
            .read_fence(chat_id)
            .or_else(|| cache.open_fence(chat_id))
        {
            return Err(PinInstalledError::Fenced {
                chat_id: chat_id.into(),
                cause: failure.boxed_cause(),
            });
        }
        let pin = slot.pin()?;
        cache.touch(chat_id);
        Ok(pin)
    }

    pub fn current_view_for_pin(
        &self,
        key: &LedgerKey,
        pin: &LedgerPin,
    ) -> Result<Option<TranscriptView>, CurrentViewError> {
        self.require_open()?;
        let state = self.state.borrow();
        let cache = &state.connections;
        let slot = cache.residency.slot(key)?;
        slot.require_live()?;
        if !slot
            .pins
            .as_ref()
            .is_some_and(|pins| Rc::ptr_eq(pins, &pin.0))
        {
            return Err(Admission::Retired.into());
        }
        if let Some(failure) = state
            .fences
            .read_fence(&key.chat_id)
            .or_else(|| cache.open_fence(&key.chat_id))
        {
            return Err(CurrentViewError::fenced(&key.chat_id, failure));
        }
        slot.existing_view().map_err(CurrentViewError::Admission)
    }

    pub fn directory_for_pin(
        &self,
        key: &LedgerKey,
        pin: &LedgerPin,
    ) -> Result<PathBuf, StoreAccessError<std::convert::Infallible>> {
        self.require_open()?;
        let state = self.state.borrow();
        let cache = &state.connections;
        let residency = &cache.residency;
        residency.require_admitting()?;
        let chat_id = key.chat_id();
        let slot = residency.live_chat(chat_id)?;
        if &slot.key != key
            || !slot
                .pins
                .as_ref()
                .is_some_and(|pins| Rc::ptr_eq(pins, &pin.0))
        {
            return Err(Admission::Retired.into());
        }
        if let Some(failure) = state
            .fences
            .write_fence(chat_id)
            .or_else(|| cache.open_fence(chat_id))
        {
            return Err(StoreAccessError::fenced(chat_id, failure));
        }
        let entry = cache.entries.get(chat_id).ok_or(Admission::NotInstalled)?;
        Ok(PathBuf::from(&entry.directory))
    }
}

impl OpenInstaller for TranscriptLedgerStore {
    fn wants(&self, ticket: OpenTicket, key: &LedgerKey) -> bool {
        let state = self.state.borrow();
        let residency = &state.connections.residency;
        residency.require_admitting().is_ok()
            && residency.slot(key).is_ok_and(|slot| {
                slot.checkout.is_none()
                    && slot.require_live().is_ok()
                    && slot
                        .opening
                        .as_ref()
                        .is_some_and(|open| open.flight.ticket() == ticket)
            })
    }

    fn complete(
        &self,
        ticket: OpenTicket,
        key: &LedgerKey,
        outcome: OpenOutcome,
    ) -> InstallOutcome {
        let mut state = self.state.borrow_mut();
        let cache = &mut state.connections;
        let residency = &mut cache.residency;
        let Ok(slot) = residency.slot_mut(key) else {
            return stale_open(outcome);
        };
        let Some(opening) = &slot.opening else {
            return stale_open(outcome);
        };
        if opening.flight.ticket() != ticket {
            return stale_open(outcome);
        }
        if cache.entries.contains_key(key.chat_id.as_ref()) {
            slot.rejected_open = slot
                .opening
                .take()
                .map(|opening| opening.flight)
                .filter(|_| matches!(outcome, OpenOutcome::Opened(_)));
            residency.changed.notify_waiters();
            return stale_open(outcome);
        }
        let chat_id = key.chat_id.to_string();
        let pins = opening.pins.clone();
        slot.opening = None;
        match outcome {
            OpenOutcome::Opened(mut entry) => {
                entry.memory.checkpoint_key = Some(key.clone());
                slot.update_view(&entry);
                slot.pins = Some(pins);
                cache.entries.insert(chat_id, entry);
                residency.trim.notify_one();
            }
            OpenOutcome::Missing => slot.mirror = ViewMirror::Missing,
            OpenOutcome::Failed(failure) => {
                cache
                    .open_failures
                    .insert(chat_id, SharedLedgerFailure::new(failure.to_error()));
            }
            OpenOutcome::ProbeFailed(_) | OpenOutcome::Abandoned => {}
        }
        residency.changed.notify_waiters();
        InstallOutcome::Accepted
    }

    fn stale_close_failed(&self, ticket: OpenTicket, key: &LedgerKey, failure: &OpenFailure) {
        let mut state = self.state.borrow_mut();
        let cache = &mut state.connections;
        let residency = &mut cache.residency;
        let held = residency.opener.holds_failed_close(key);
        if let Ok(slot) = residency.slot_mut(key)
            && (slot
                .opening
                .as_ref()
                .is_some_and(|open| open.flight.ticket() == ticket)
                || slot
                    .rejected_open
                    .as_ref()
                    .is_some_and(|open| open.ticket() == ticket))
        {
            slot.opening = None;
            slot.rejected_open = None;
            slot.close_unknown = !held;
            let failure = SharedLedgerFailure::new(failure.to_error());
            if held {
                slot.close_failure = Some(failure);
            } else {
                cache.open_failures.insert(key.chat_id.to_string(), failure);
            }
        }
        residency.changed.notify_waiters();
    }
}

fn stale_open(outcome: OpenOutcome) -> InstallOutcome {
    InstallOutcome::Stale(match outcome {
        OpenOutcome::Opened(entry) => Some(entry),
        _ => None,
    })
}
