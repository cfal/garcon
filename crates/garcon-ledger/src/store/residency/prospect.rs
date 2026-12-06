use garcon_base::log::Logger;

use super::{
    Admission, CheckoutReason, LedgerKey, LedgerResult, Registration, TranscriptLedgerStore,
    validate_chat_directory_name,
};
use crate::connection_setup::CloseStaging;
use crate::store::{LOGGER, StoreState};

#[must_use = "the provisional chat key is live only while reserved or registered"]
pub struct ProspectiveLedger {
    store: std::rc::Rc<TranscriptLedgerStore>,
    key: LedgerKey,
}

impl ProspectiveLedger {
    pub fn key(&self) -> &LedgerKey {
        &self.key
    }
}

impl Drop for ProspectiveLedger {
    fn drop(&mut self) {
        let mut state = self.store.state.borrow_mut();
        let Ok(residency) = state.connections.managed_mut() else {
            return;
        };
        if residency.require_admitting().is_err() {
            // The drain owns writer retirement and invalidates this prospective key.
            return;
        }
        let Ok(slot) = residency.slot_mut(&self.key) else {
            return;
        };
        if slot.registration != Registration::Prospective {
            return;
        }
        // A later drain joins this close instead of taking its writer.
        let staging = CloseStaging::for_retained(
            !slot.deleting && self.store.staging.abandon_retained_chat(self.key.chat_id()),
        );
        slot.registration = Registration::Releasing;
        residency.signal();
        let store = self.store.clone();
        let key = self.key.clone();
        self.store.lifecycle_tasks().spawn_local(async move {
            store.release_prospect(key, staging).await;
        });
    }
}

impl TranscriptLedgerStore {
    pub async fn reserve_prospective_chat(
        self: &std::rc::Rc<Self>,
        chat_id: &str,
    ) -> LedgerResult<ProspectiveLedger> {
        validate_chat_directory_name(chat_id)?;
        loop {
            let changed = {
                let mut state = self.state.borrow_mut();
                let cache = &mut state.connections;
                let residency = cache.managed_mut()?;
                residency.require_admitting()?;
                if residency
                    .slots
                    .get(chat_id)
                    .is_some_and(|slot| slot.deleting)
                {
                    return Err(Admission::Retired.into());
                }
                match residency.slots.get(chat_id).map(|slot| slot.registration) {
                    None => {
                        let key = residency.insert(chat_id, Registration::Prospective);
                        return Ok(ProspectiveLedger {
                            store: self.clone(),
                            key,
                        });
                    }
                    Some(Registration::Registered) => {
                        return Err(Admission::AlreadyRegistered.into());
                    }
                    Some(Registration::Prospective) => return Err(Admission::CheckoutBusy.into()),
                    Some(Registration::ReleaseFailed) => {
                        return Err(cache
                            .open_failure(chat_id)
                            .unwrap_or_else(|| Admission::Retired.into()));
                    }
                    Some(Registration::Releasing) => residency.changed.clone(),
                }
            };
            changed.notified().await;
        }
    }

    async fn release_prospect(&self, key: LedgerKey, staging: CloseStaging) {
        let result = self.close_prospect(&key, staging).await;
        let chat_id = key.chat_id.as_ref();
        let mut state = self.state.borrow_mut();
        let StoreState {
            connections: cache,
            fences,
        } = &mut *state;
        let Some(residency) = &mut cache.residency else {
            return;
        };
        let Ok(slot) = residency.slot_mut(&key) else {
            return;
        };
        if slot.deleting {
            // The terminal Delete now owns this slot, including failed custody.
            slot.registration = Registration::ReleaseFailed;
        } else if let Err(error) = result {
            slot.registration = Registration::ReleaseFailed;
            LOGGER.error(&format!(
                "Provisional ledger retirement failed for {chat_id}: {error}"
            ));
        } else {
            self.forget_checkpoint_warning(chat_id);
            cache.open_failures.shift_remove(chat_id);
            fences.delete(chat_id);
            self.staging.abandon(chat_id);
            residency.slots.shift_remove(chat_id);
        }
        residency.signal();
    }

    async fn close_prospect(&self, key: &LedgerKey, staging: CloseStaging) -> LedgerResult<()> {
        let opener = self.opener()?;
        let ticket = loop {
            let changed = {
                let mut state = self.state.borrow_mut();
                let residency = state.connections.managed_mut()?;
                let slot = residency.slot(key)?;
                if slot.registration != Registration::Releasing {
                    return Err(Admission::Retired.into());
                }
                if slot.checkout.is_none() {
                    if slot.deleting {
                        return Err(Admission::Retired.into());
                    }
                    break residency.start_checkout(key, CheckoutReason::Close)?;
                }
                residency.changed.clone()
            };
            changed.notified().await;
        };
        let _passive = self.retire_passive_checkpoints(key.chat_id()).await;
        let taken = async {
            self.wait_checkout(&ticket).await?;
            self.take_entry(&ticket)
        }
        .await;
        let entry = match taken {
            Ok(entry) => entry,
            Err(error) => {
                if let Err(cleanup) = self.cancel_checkout(ticket) {
                    LOGGER.warn(&format!(
                        "Provisional ledger checkout cancellation failed for {}: {cleanup}",
                        key.chat_id
                    ));
                }
                return Err(error);
            }
        };
        let outcome = match entry {
            Some(entry) => Some(
                opener
                    .close_with_staging_off_loop(key.clone(), entry, staging)
                    .outcome()
                    .await,
            ),
            None => None,
        };
        self.finish_close(&ticket, outcome)
    }
}
