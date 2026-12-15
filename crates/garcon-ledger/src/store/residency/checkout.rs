use std::{collections::HashSet, convert::Infallible, marker::PhantomData};

use crate::{
    blocking_store::CloseOutcome,
    connection_entry::ConnectionCloseAttempt,
    directories::LedgerFormat,
    errors::LedgerError,
    failure_fences::{StagedWriteError, StoreAccessError},
};
use garcon_base::log::Logger;
use tokio_util::task::TaskTracker;

use super::*;
use crate::store::LOGGER;

#[cfg(test)]
mod delete_tests;
#[cfg(test)]
mod followup_tests;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::store) enum CheckoutReason {
    EvictIdle,
    Close,
    Delete,
    HandoffFull,
    StageBatch,
    Maintain,
    Migrate,
}

impl CheckoutReason {
    fn returns_writer(self) -> bool {
        matches!(self, Self::HandoffFull | Self::StageBatch | Self::Maintain)
    }
}

pub(in crate::store) struct CheckoutTicket {
    key: LedgerKey,
    serial: u64,
    _loop_local: PhantomData<Rc<()>>,
}

pub(in crate::store) enum CheckoutTakeFailure {
    Custody(StoreAccessError<Infallible>),
    Other(StoreAccessError<Infallible>),
}

impl CheckoutTakeFailure {
    pub(in crate::store) fn into_access(self) -> StoreAccessError<Infallible> {
        match self {
            Self::Custody(error) | Self::Other(error) => error,
        }
    }

    pub(in crate::store) fn into_error(self) -> Box<dyn std::error::Error> {
        self.into_access().into()
    }
}

impl From<Admission> for CheckoutTakeFailure {
    fn from(error: Admission) -> Self {
        Self::Other(error.into())
    }
}

pub(super) struct Checkout {
    serial: u64,
    reason: CheckoutReason,
    phase: CheckoutPhase,
    was_deleting: bool,
    delete_after: Option<u64>,
    prior_close_refused: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckoutPhase {
    Reserved,
    Taken { has_entry: bool },
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::store) enum DrainMode {
    Reset,
    Shutdown,
}

pub(in crate::store) struct DrainTicket {
    mode: DrainMode,
    serial: u64,
    cleanup_chats: HashSet<String>,
    _loop_local: PhantomData<Rc<()>>,
}

impl DrainTicket {
    pub(in crate::store) fn cleans_staging(&self, key: &LedgerKey) -> bool {
        self.cleanup_chats.contains(key.chat_id())
    }
}

impl Slot {
    fn checkout(&self, ticket: &CheckoutTicket) -> Result<&Checkout, Admission> {
        self.checkout
            .as_ref()
            .filter(|checkout| checkout.serial == ticket.serial)
            .ok_or(Admission::Retired)
    }

    fn checkout_mut(&mut self, ticket: &CheckoutTicket) -> Result<&mut Checkout, Admission> {
        self.checkout
            .as_mut()
            .filter(|checkout| checkout.serial == ticket.serial)
            .ok_or(Admission::Retired)
    }

    fn transfers_pending(&self) -> bool {
        self.checkout.is_some()
            || self.opening.is_some()
            || self.pending_rejected_open().is_some()
            || self.registration == Registration::Releasing
    }

    fn settle_checkout(&mut self, prior_close_refused: bool) {
        self.checkout = self.checkout.take().and_then(|checkout| {
            checkout.delete_after.map(|serial| Checkout {
                serial,
                reason: CheckoutReason::Delete,
                phase: CheckoutPhase::Reserved,
                was_deleting: true,
                delete_after: None,
                prior_close_refused,
            })
        });
    }
}

impl Residency {
    pub(super) fn start_checkout(
        &mut self,
        key: &LedgerKey,
        reason: CheckoutReason,
    ) -> Result<CheckoutTicket, Admission> {
        let serial = self.next_serial();
        let slot = self.slot_mut(key)?;
        if let Some(checkout) = &mut slot.checkout {
            if reason != CheckoutReason::Delete
                || checkout.reason == CheckoutReason::Delete
                || checkout.delete_after.is_some()
            {
                return Err(Admission::CheckoutBusy);
            }
            checkout.delete_after = Some(serial);
        } else {
            slot.checkout = Some(Checkout {
                serial,
                reason,
                phase: CheckoutPhase::Reserved,
                was_deleting: slot.deleting,
                delete_after: None,
                prior_close_refused: false,
            });
        }
        slot.deleting |= reason == CheckoutReason::Delete;
        Ok(CheckoutTicket {
            key: key.clone(),
            serial,
            _loop_local: PhantomData,
        })
    }

    fn check_drain(&self, ticket: &DrainTicket) -> Result<(), Admission> {
        if matches!(self.drain, Drain::Running { serial, mode } if serial == ticket.serial && mode == ticket.mode)
        {
            Ok(())
        } else {
            Err(Admission::Retired)
        }
    }

    pub(super) fn signal(&self) {
        self.changed.notify_waiters();
        self.trim.notify_one();
    }
}

impl TranscriptLedgerStore {
    pub(in crate::store) fn opener(&self) -> Rc<LedgerOpener> {
        self.state.borrow().connections.residency.opener.clone()
    }

    pub(in crate::store) fn lifecycle_tasks(&self) -> &TaskTracker {
        &self.lifecycle_tasks
    }

    pub(in crate::store) fn idle_eviction_candidate(&self) -> Option<LedgerKey> {
        let state = self.state.borrow();
        let cache = &state.connections;
        let residency = &cache.residency;
        residency.require_admitting().ok()?;
        let idle = || {
            cache.entries.iter().filter_map(|(id, entry)| {
                residency
                    .slots
                    .get(id.as_str())
                    .filter(|slot| cache.is_idle(slot))
                    .map(|slot| (slot, id, entry))
            })
        };
        idle().nth(cache.cache_size)?;
        let (slot, _, _) = idle()
            .find(|(_, id, entry)| !maintainable(&state, id, entry))
            .or_else(|| idle().next())?;
        Some(slot.key.clone())
    }

    pub(in crate::store) async fn wait_for_idle_trim(&self) {
        let trim = self.state.borrow().connections.residency.trim.clone();
        trim.notified().await;
    }

    pub(in crate::store) fn try_begin_idle_checkout(
        &self,
        key: &LedgerKey,
    ) -> LedgerResult<Option<CheckoutTicket>> {
        let mut state = self.state.borrow_mut();
        let cache = &mut state.connections;
        let residency = &cache.residency;
        if residency.require_admitting().is_err()
            || !residency.slot(key).is_ok_and(|slot| cache.is_idle(slot))
        {
            return Ok(None);
        }
        cache
            .residency
            .start_checkout(key, CheckoutReason::EvictIdle)
            .map(Some)
            .map_err(Into::into)
    }

    pub(in crate::store) fn maintenance_candidate(
        &self,
        now: tokio::time::Instant,
        idle_delay: std::time::Duration,
    ) -> Result<LedgerKey, Option<tokio::time::Instant>> {
        let state = self.state.borrow();
        let cache = &state.connections;
        if cache.residency.require_admitting().is_err() {
            return Err(None);
        }
        let mut wake: Option<tokio::time::Instant> = None;
        for (chat_id, entry) in &cache.entries {
            if !maintainable(&state, chat_id, entry) {
                continue;
            }
            let Some(slot) = cache.residency.slots.get(chat_id.as_str()) else {
                continue;
            };
            if !cache.is_idle(slot) {
                continue;
            }
            let quiet_since = entry.memory.maintenance.last_used.max(slot.idle_since());
            let ready = quiet_since.map_or(now, |since| since + idle_delay);
            if ready <= now {
                return Ok(slot.key.clone());
            }
            wake = Some(wake.map_or(ready, |earliest| earliest.min(ready)));
        }
        Err(wake)
    }

    pub(in crate::store) fn try_begin_maintenance_checkout(
        &self,
        key: &LedgerKey,
    ) -> LedgerResult<Option<CheckoutTicket>> {
        let mut state = self.state.borrow_mut();
        let ready = state
            .connections
            .entries
            .get(key.chat_id())
            .is_some_and(|entry| maintainable(&state, key.chat_id(), entry));
        let cache = &mut state.connections;
        if !ready
            || cache.residency.require_admitting().is_err()
            || !cache
                .residency
                .slot(key)
                .is_ok_and(|slot| cache.is_idle(slot))
        {
            return Ok(None);
        }
        cache
            .residency
            .start_checkout(key, CheckoutReason::Maintain)
            .map(Some)
            .map_err(Into::into)
    }

    pub(in crate::store) fn suspend_maintenance(&self, key: &LedgerKey) {
        let mut state = self.state.borrow_mut();
        let cache = &mut state.connections;
        if cache.residency.slot(key).is_err() {
            return;
        }
        if let Some(entry) = cache.entries.get_mut(key.chat_id()) {
            entry.memory.maintenance.suspended = true;
        }
    }

    pub(in crate::store) fn begin_checkout(
        &self,
        key: &LedgerKey,
        reason: CheckoutReason,
    ) -> LedgerResult<CheckoutTicket> {
        let mut state = self.state.borrow_mut();
        let cache = &mut state.connections;
        let residency = &cache.residency;
        residency.require_admitting()?;
        if reason != CheckoutReason::Delete {
            residency.slot(key)?.require_live()?;
        }
        if reason.returns_writer()
            && let Some(failure) = state
                .fences
                .write_failure(&key.chat_id)
                .or_else(|| state.connections.open_failure(&key.chat_id))
        {
            return Err(failure);
        }
        state
            .connections
            .residency
            .start_checkout(key, reason)
            .map_err(Into::into)
    }

    pub(in crate::store) fn reserve_staging_checkout(
        &self,
        key: &LedgerKey,
        pin: &LedgerPin,
    ) -> Result<Result<CheckoutTicket, Rc<Notify>>, StoreAccessError<Infallible>> {
        let mut state = self.state.borrow_mut();
        let cache = &state.connections;
        let residency = &cache.residency;
        residency.require_admitting()?;
        let slot = residency.slot(key)?;
        slot.require_live()?;
        let pins = slot.pins.as_ref().ok_or(Admission::NotInstalled)?;
        if !Rc::ptr_eq(pins, &pin.0) {
            return Err(Admission::Retired.into());
        }
        if let Some(failure) = state
            .fences
            .write_fence(key.chat_id())
            .or_else(|| cache.open_fence(key.chat_id()))
        {
            return Err(StoreAccessError::fenced(key.chat_id(), failure));
        }
        if slot.checkout.is_some() || pins.count.get() != 1 || pins.pending.get() != 0 {
            return Ok(Err(residency.changed.clone()));
        }
        let ticket = state
            .connections
            .residency
            .start_checkout(key, CheckoutReason::StageBatch)?;
        Ok(Ok(ticket))
    }

    pub(in crate::store) fn require_staging_authority(
        &self,
        key: &LedgerKey,
    ) -> Result<(), StoreAccessError<Infallible>> {
        self.require_open()?;
        let state = self.state.borrow();
        let residency = &state.connections.residency;
        residency.require_admitting()?;
        residency.slot(key)?.require_live()?;
        Ok(())
    }

    pub(in crate::store) async fn wait_checkout(
        &self,
        ticket: &CheckoutTicket,
    ) -> Result<(), Admission> {
        loop {
            let (changed, rejected) = {
                let state = self.state.borrow();
                let residency = &state.connections.residency;
                let slot = residency.slot(&ticket.key)?;
                if !slot
                    .checkout
                    .as_ref()
                    .is_some_and(|active| active.delete_after == Some(ticket.serial))
                {
                    let checkout = slot.checkout(ticket)?;
                    if checkout.phase != CheckoutPhase::Reserved {
                        return Err(Admission::Retired);
                    }
                    if !slot.pinned()
                        && slot.opening.is_none()
                        && slot.pending_rejected_open().is_none()
                    {
                        return Ok(());
                    }
                }
                (
                    residency.changed.clone(),
                    slot.pending_rejected_open().cloned(),
                )
            };
            if let Some(flight) = rejected {
                flight.settled().await;
            } else {
                changed.notified().await;
            }
        }
    }

    pub(in crate::store) fn cancel_checkout(
        &self,
        ticket: CheckoutTicket,
    ) -> Result<(), Admission> {
        let mut state = self.state.borrow_mut();
        let residency = &mut state.connections.residency;
        let slot = residency.slot_mut(&ticket.key)?;
        let checkout = slot.checkout(&ticket)?;
        if checkout.phase != CheckoutPhase::Reserved
            && !(matches!(
                checkout.reason,
                CheckoutReason::StageBatch | CheckoutReason::Maintain
            ) && checkout.phase == (CheckoutPhase::Taken { has_entry: false }))
        {
            return Err(Admission::Retired);
        }
        slot.deleting = checkout.was_deleting
            || checkout.delete_after.is_some()
            || (checkout.reason == CheckoutReason::Delete && slot.close_unknown);
        slot.settle_checkout(false);
        residency.signal();
        Ok(())
    }

    pub(in crate::store) fn take_entry(
        &self,
        ticket: &CheckoutTicket,
    ) -> LedgerResult<Option<ConnectionEntry>> {
        self.take_entry_classified(ticket)
            .map_err(CheckoutTakeFailure::into_error)
    }

    pub(in crate::store) fn take_entry_classified(
        &self,
        ticket: &CheckoutTicket,
    ) -> Result<Option<ConnectionEntry>, CheckoutTakeFailure> {
        let mut state = self.state.borrow_mut();
        let StoreState {
            connections: cache,
            fences,
        } = &mut *state;
        let residency = &mut cache.residency;
        let held = residency.opener.holds_failed_close(&ticket.key);
        let slot = residency.slot_mut(&ticket.key)?;
        let checkout = slot.checkout(ticket)?;
        if checkout.phase != CheckoutPhase::Reserved
            || slot.pinned()
            || slot.opening.is_some()
            || slot.pending_rejected_open().is_some()
        {
            return Err(Admission::CheckoutBusy.into());
        }
        let chat_id = ticket.key.chat_id.as_ref();
        if slot.close_unknown {
            return Err(CheckoutTakeFailure::Custody(
                cache.open_failures.get(chat_id).map_or_else(
                    || StoreAccessError::Fenced {
                        chat_id: chat_id.into(),
                        cause: "Ledger writer release is unknown".into(),
                    },
                    |failure| StoreAccessError::fenced(chat_id, failure),
                ),
            ));
        }
        if matches!(
            checkout.reason,
            CheckoutReason::Delete | CheckoutReason::Migrate
        ) && held
            && (cache.entries.contains_key(chat_id) || cache.failed_close.contains_key(chat_id))
            && let Some(failure) = &slot.close_failure
        {
            return Err(CheckoutTakeFailure::Custody(StoreAccessError::fenced(
                chat_id, failure,
            )));
        }
        if checkout.prior_close_refused {
            let failure = slot.close_failure.as_ref().ok_or(Admission::Retired)?;
            return Err(CheckoutTakeFailure::Custody(StoreAccessError::fenced(
                chat_id, failure,
            )));
        }
        if checkout.reason.returns_writer() {
            if let Some(failure) = fences.write_fence(chat_id).or_else(|| {
                cache
                    .open_failures
                    .get(chat_id)
                    .or(slot.close_failure.as_ref())
            }) {
                return Err(CheckoutTakeFailure::Other(StoreAccessError::fenced(
                    chat_id, failure,
                )));
            }
            if !cache.entries.contains_key(chat_id) {
                return Err(Admission::NotInstalled.into());
            }
        }
        let entry = cache
            .entries
            .shift_remove(chat_id)
            .or_else(|| cache.failed_close.shift_remove(chat_id));
        slot.quiet_since = slot.idle_since();
        slot.pins = None;
        let entry = if entry.is_none() && held {
            residency.opener.take_failed_close(&ticket.key)
        } else {
            entry
        };
        residency.slot_mut(&ticket.key)?.checkout_mut(ticket)?.phase = CheckoutPhase::Taken {
            has_entry: entry.is_some(),
        };
        Ok(entry)
    }

    pub(in crate::store) fn finish_return<T>(
        &self,
        ticket: CheckoutTicket,
        entry: ConnectionEntry,
        outcome: LedgerResult<T>,
    ) -> LedgerResult<T> {
        let restored = self.restore_writer(ticket, entry);
        outcome.and_then(|value| restored.map(|()| value).map_err(Into::into))
    }

    fn restore_writer(
        &self,
        ticket: CheckoutTicket,
        entry: ConnectionEntry,
    ) -> Result<(), Admission> {
        let mut state = self.state.borrow_mut();
        let cache = &mut state.connections;
        let residency = &mut cache.residency;
        if !residency
            .slot(&ticket.key)
            .and_then(|slot| slot.checkout(&ticket))
            .is_ok_and(|checkout| {
                checkout.reason.returns_writer()
                    && checkout.phase == (CheckoutPhase::Taken { has_entry: true })
            })
        {
            residency.opener.close_off_loop(ticket.key, entry);
            return Err(Admission::Retired);
        }
        let quiet_since = residency.slot_mut(&ticket.key)?.quiet_since.take();
        let pins = residency.new_pins(quiet_since);
        let slot = residency.slot_mut(&ticket.key)?;
        slot.update_view(&entry);
        slot.pins = Some(pins);
        slot.settle_checkout(false);
        cache.entries.insert(ticket.key.chat_id.to_string(), entry);
        residency.signal();
        Ok(())
    }

    pub(in crate::store) fn finish_return_lost<T>(
        &self,
        ticket: CheckoutTicket,
        failure: tokio::task::JoinError,
    ) -> Result<T, StoreAccessError<Infallible>> {
        let mut state = self.state.borrow_mut();
        let cache = &mut state.connections;
        let residency = &mut cache.residency;
        let slot = residency.slot_mut(&ticket.key)?;
        let checkout = slot.checkout(&ticket)?;
        if !checkout.reason.returns_writer()
            || checkout.phase != (CheckoutPhase::Taken { has_entry: true })
        {
            return Err(Admission::Retired.into());
        }
        slot.close_unknown = true;
        slot.settle_checkout(false);
        let chat_id = ticket.key.chat_id.as_ref();
        let failure = SharedLedgerFailure::new(Box::new(failure));
        cache.open_failures.insert(chat_id.into(), failure.clone());
        residency.signal();
        Err(StoreAccessError::fenced(chat_id, &failure))
    }

    pub(in crate::store) fn finish_fenced_return<T>(
        &self,
        ticket: CheckoutTicket,
        entry: ConnectionEntry,
        result: Result<T, StagedWriteError>,
    ) -> Result<T, StoreAccessError<LedgerError>> {
        let key = ticket.key.clone();
        self.restore_writer(ticket, entry)?;
        self.state
            .borrow_mut()
            .fences
            .settle_staged_write(key.chat_id(), result)
    }

    pub(in crate::store) fn finish_close(
        &self,
        ticket: &CheckoutTicket,
        outcome: Option<CloseOutcome>,
    ) -> LedgerResult<()> {
        let mut state = self.state.borrow_mut();
        let StoreState {
            connections: cache,
            fences,
        } = &mut *state;
        let residency = &mut cache.residency;
        let chat_id = ticket.key.chat_id.as_ref();
        let matched = residency
            .slot(&ticket.key)
            .and_then(|slot| slot.checkout(ticket))
            .is_ok_and(|checkout| {
                !checkout.reason.returns_writer()
                    && checkout.phase
                        == (CheckoutPhase::Taken {
                            has_entry: outcome.is_some(),
                        })
            });
        if !matched {
            if let Some(CloseOutcome::CloseFailed { entry, .. }) = outcome {
                residency.opener.close_off_loop(ticket.key.clone(), entry);
            }
            return Err(Admission::Retired.into());
        }
        let epoch = residency.epoch;
        let opener_still_holds = residency.opener.holds_failed_close(&ticket.key);
        let slot = residency.slot_mut(&ticket.key)?;
        let reason = slot.checkout(ticket)?.reason;
        let physical_attempt = outcome.is_some();
        let result = match outcome.map(CloseOutcome::into_close_attempt).transpose() {
            Ok(
                None
                | Some(ConnectionCloseAttempt::Closed {
                    checkpoint_failure: None,
                }),
            ) => Ok(()),
            Ok(Some(ConnectionCloseAttempt::Closed {
                checkpoint_failure: Some(error),
            })) => {
                let mode = if reason == CheckoutReason::EvictIdle {
                    "Truncate"
                } else {
                    "Passive"
                };
                LOGGER.warn(&format!(
                    "{mode} checkpoint failed on ledger close {chat_id} {error}"
                ));
                Ok(())
            }
            Ok(Some(ConnectionCloseAttempt::Failed { entry, failure })) => {
                cache.failed_close.insert(chat_id.into(), *entry);
                slot.close_failure = Some(SharedLedgerFailure::new(Box::new(failure.clone())));
                Err(Box::new(failure) as Box<dyn std::error::Error>)
            }
            Err(failure) => {
                slot.close_unknown = true;
                cache
                    .open_failures
                    .insert(chat_id.into(), SharedLedgerFailure::new(failure.to_error()));
                Err(failure.to_error())
            }
        };
        let mut prune_prospect = false;
        if result.is_ok()
            && physical_attempt
            && reason == CheckoutReason::Close
            && !opener_still_holds
        {
            slot.close_failure = None;
            if slot.rekey_after_close && !slot.deleting && !slot.close_unknown {
                slot.rekey_after_close = false;
                match slot.registration {
                    Registration::Registered => {
                        slot.key.epoch = epoch;
                        slot.mirror = ViewMirror::Unprobed;
                        self.staging.abandon(chat_id);
                    }
                    Registration::Releasing => {}
                    Registration::Prospective | Registration::ReleaseFailed => {
                        prune_prospect = true;
                    }
                }
            }
        }
        if result.is_ok() && reason == CheckoutReason::Delete {
            slot.checkout_mut(ticket)?.phase = CheckoutPhase::Closed;
        } else {
            slot.settle_checkout(result.is_err() && !slot.close_unknown);
        }
        if prune_prospect {
            cache.open_failures.shift_remove(chat_id);
            fences.delete(chat_id);
            self.staging.abandon(chat_id);
            residency.slots.shift_remove(chat_id);
        }
        residency.signal();
        result
    }

    pub(in crate::store) fn finish_migration_custody(
        &self,
        ticket: &CheckoutTicket,
        outcome: Option<CloseOutcome>,
        effect: crate::store::MigrationCustodyEffect,
    ) -> LedgerResult<()> {
        use crate::store::MigrationCustodyEffect as Effect;
        let result = self.finish_close(ticket, outcome);
        if effect == Effect::Replaced {
            let mut state = self.state.borrow_mut();
            let cache = &mut state.connections;
            cache.open_failures.shift_remove(ticket.key.chat_id());
            cache.residency.signal();
        }
        result
    }

    pub(crate) fn has_migration_checkout_slot(&self, key: &LedgerKey) -> bool {
        let state = self.state.borrow();
        let residency = &state.connections.residency;
        residency
            .slot(key)
            .map_or(true, |slot| slot.checkout.is_none())
    }

    pub(crate) fn is_chat_idle_for_migration(&self, key: &LedgerKey) -> bool {
        let state = self.state.borrow();
        let residency = &state.connections.residency;
        residency.require_admitting().is_ok()
            && residency.slot(key).is_ok_and(|slot| {
                slot.require_live().is_ok()
                    && slot.checkout.is_none()
                    && slot.opening.is_none()
                    && slot.pending_rejected_open().is_none()
                    && slot.pins.as_ref().is_none_or(|pins| pins.idle())
            })
    }

    pub(in crate::store) fn finish_delete(
        &self,
        ticket: CheckoutTicket,
        outcome: LedgerResult<()>,
    ) -> LedgerResult<()> {
        let mut state = self.state.borrow_mut();
        let StoreState {
            connections: cache,
            fences,
        } = &mut *state;
        let residency = &mut cache.residency;
        let slot = residency.slot_mut(&ticket.key)?;
        if slot.checkout(&ticket)?.phase != CheckoutPhase::Closed {
            return Err(Admission::CheckoutBusy.into());
        }
        slot.checkout = None;
        if outcome.is_ok() {
            let chat_id = ticket.key.chat_id.as_ref();
            self.forget_checkpoint_warning(chat_id);
            cache.open_failures.shift_remove(chat_id);
            fences.delete(chat_id);
            self.staging.abandon(chat_id);
            residency.slots.shift_remove(chat_id);
        }
        residency.signal();
        outcome
    }

    pub(in crate::store) fn begin_ledger_drain(
        &self,
        mut mode: DrainMode,
    ) -> LedgerResult<DrainTicket> {
        let mut state = self.state.borrow_mut();
        let residency = &mut state.connections.residency;
        match residency.drain {
            Drain::Running { .. } => return Err(Admission::CheckoutBusy.into()),
            Drain::Sealed | Drain::Failed(DrainMode::Shutdown) => mode = DrainMode::Shutdown,
            Drain::Open | Drain::Failed(DrainMode::Reset) => {}
        }
        let serial = residency.next_serial();
        residency.drain = Drain::Running { serial, mode };
        let cleanup_chats = self.staging.abandon_all_retained_chats();
        if mode == DrainMode::Shutdown {
            residency.opener.seal();
        }
        residency.signal();
        Ok(DrainTicket {
            mode,
            serial,
            cleanup_chats,
            _loop_local: PhantomData,
        })
    }

    pub(in crate::store) async fn wait_for_ledger_transfers(
        &self,
        drain: &DrainTicket,
    ) -> LedgerResult<()> {
        loop {
            let (changed, rejected) = {
                let state = self.state.borrow();
                let residency = &state.connections.residency;
                residency.check_drain(drain)?;
                if !residency.slots.values().any(Slot::transfers_pending) {
                    return Ok(());
                }
                (
                    residency.changed.clone(),
                    residency
                        .slots
                        .values()
                        .find_map(Slot::pending_rejected_open)
                        .cloned(),
                )
            };
            if let Some(flight) = rejected {
                flight.settled().await;
            } else {
                changed.notified().await;
            }
        }
    }

    pub(in crate::store) fn ledger_drain_keys(
        &self,
        drain: &DrainTicket,
    ) -> LedgerResult<Vec<LedgerKey>> {
        let state = self.state.borrow();
        let cache = &state.connections;
        let residency = &cache.residency;
        residency.check_drain(drain)?;
        if residency.slots.values().any(Slot::transfers_pending) {
            return Err(Admission::CheckoutBusy.into());
        }
        Ok(residency
            .slots
            .values()
            .filter(|slot| {
                let id = slot.key.chat_id.as_ref();
                cache.entries.contains_key(id)
                    || cache.failed_close.contains_key(id)
                    || residency.opener.holds_failed_close(&slot.key)
                    || slot.close_unknown
            })
            .map(|slot| slot.key.clone())
            .collect())
    }

    pub(in crate::store) fn begin_drain_checkout(
        &self,
        drain: &DrainTicket,
        key: &LedgerKey,
    ) -> LedgerResult<CheckoutTicket> {
        let mut state = self.state.borrow_mut();
        let residency = &mut state.connections.residency;
        residency.check_drain(drain)?;
        residency
            .start_checkout(key, CheckoutReason::Close)
            .map_err(Into::into)
    }

    pub(in crate::store) fn finish_ledger_reset_after_close_failures(
        &self,
        drain: DrainTicket,
        error: Box<dyn std::error::Error>,
    ) -> LedgerResult<()> {
        if drain.mode != DrainMode::Reset {
            return self.finish_ledger_drain(drain, Err(error));
        }
        let mut state = self.state.borrow_mut();
        let StoreState {
            connections: cache,
            fences,
        } = &mut *state;
        let residency = &mut cache.residency;
        residency.check_drain(&drain)?;
        let opener = &residency.opener;
        let failed_close = &cache.failed_close;
        let retain_custody = |slot: &Slot| {
            slot.close_unknown
                || failed_close.contains_key(slot.key.chat_id())
                || opener.holds_failed_close(&slot.key)
        };
        if !cache.entries.is_empty()
            || residency.slots.values().any(Slot::transfers_pending)
            || !residency.slots.values().any(retain_custody)
        {
            residency.drain = Drain::Failed(DrainMode::Reset);
        } else {
            self.anchor_read_epoch.set(self.anchor_read_epoch.get() + 1);
            residency.epoch += 1;
            residency.slots.retain(|chat_id, slot| {
                if slot.deleting {
                    return true;
                }
                if retain_custody(slot) {
                    slot.rekey_after_close = true;
                    return true;
                }
                self.staging.abandon(chat_id);
                if slot.registration != Registration::Registered {
                    cache.open_failures.shift_remove(chat_id.as_ref());
                    fences.delete(chat_id);
                    return false;
                }
                slot.key.epoch = residency.epoch;
                slot.mirror = ViewMirror::Unprobed;
                slot.rekey_after_close = false;
                true
            });
            residency.drain = Drain::Open;
        }
        residency.signal();
        Err(error)
    }

    pub(in crate::store) fn finish_ledger_drain(
        &self,
        drain: DrainTicket,
        outcome: LedgerResult<()>,
    ) -> LedgerResult<()> {
        let mut state = self.state.borrow_mut();
        let StoreState {
            connections: cache,
            fences,
        } = &mut *state;
        let residency = &mut cache.residency;
        residency.check_drain(&drain)?;
        let result = outcome.and_then(|()| {
            if !cache.entries.is_empty()
                || !cache.failed_close.is_empty()
                || residency.slots.values().any(|slot| {
                    slot.transfers_pending()
                        || slot.close_unknown
                        || residency.opener.holds_failed_close(&slot.key)
                })
            {
                return Err(Admission::CheckoutBusy.into());
            }
            Ok(())
        });
        if result.is_ok() {
            self.staging.abandon_all();
            self.anchor_read_epoch.set(self.anchor_read_epoch.get() + 1);
            residency.epoch += 1;
            match drain.mode {
                DrainMode::Reset => {
                    let has_tombstones = residency.slots.values().any(|slot| slot.deleting);
                    if has_tombstones {
                        cache.open_failures.retain(|chat_id, _| {
                            residency
                                .slots
                                .get(chat_id.as_str())
                                .is_some_and(|slot| slot.deleting)
                        });
                    } else {
                        cache.open_failures.clear();
                        fences.clear();
                    }
                    residency.slots.retain(|chat_id, slot| {
                        if slot.deleting {
                            return true;
                        }
                        if has_tombstones {
                            fences.delete(chat_id);
                        }
                        slot.key.epoch = residency.epoch;
                        slot.mirror = ViewMirror::Unprobed;
                        slot.rekey_after_close = false;
                        slot.registration == Registration::Registered
                    });
                    residency.drain = Drain::Open;
                }
                DrainMode::Shutdown => {
                    cache.open_failures.clear();
                    fences.clear();
                    residency.slots.clear();
                    residency.drain = Drain::Sealed;
                }
            }
        } else {
            residency.drain = Drain::Failed(drain.mode);
        }
        residency.signal();
        result
    }
}

fn maintainable(state: &StoreState, chat_id: &str, entry: &ConnectionEntry) -> bool {
    entry.format == LedgerFormat::V4
        && entry.memory.maintenance.due()
        && state.fences.write_failure(chat_id).is_none()
        && state.connections.open_failure(chat_id).is_none()
}
