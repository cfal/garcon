use std::{error::Error, fmt};

use garcon_base::log::Logger;

use super::{
    Admission, CheckoutReason, LedgerAdmissionError, LedgerKey, LedgerResult, Registration,
    TranscriptLedgerStore, validate_chat_directory_name,
};
use crate::connection_setup::CloseStaging;
use crate::errors::{LedgerCodecError, LedgerError};
use crate::failure_fences::SharedLedgerFailure;
use crate::store::{LOGGER, StoreState};

#[derive(Debug)]
pub enum ProspectReservationError {
    InvalidDirectoryName(LedgerCodecError),
    Admission(LedgerAdmissionError),
    Fenced {
        chat_id: String,
        cause: Box<dyn Error>,
    },
}

impl ProspectReservationError {
    fn fenced(chat_id: &str, failure: &SharedLedgerFailure) -> Self {
        Self::Fenced {
            chat_id: chat_id.into(),
            cause: failure.boxed_cause(),
        }
    }
}

impl fmt::Display for ProspectReservationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDirectoryName(error) => fmt::Display::fmt(error, formatter),
            Self::Admission(error) => fmt::Display::fmt(error, formatter),
            Self::Fenced { chat_id, .. } => {
                write!(formatter, "Transcript ledger is fenced for chat {chat_id}")
            }
        }
    }
}

impl From<LedgerAdmissionError> for ProspectReservationError {
    fn from(error: LedgerAdmissionError) -> Self {
        Self::Admission(error)
    }
}

impl From<ProspectReservationError> for Box<dyn Error> {
    fn from(error: ProspectReservationError) -> Self {
        match error {
            ProspectReservationError::InvalidDirectoryName(error) => error.into(),
            ProspectReservationError::Admission(error) => error.into(),
            ProspectReservationError::Fenced { chat_id, cause } => {
                LedgerError::Fenced { chat_id, cause }.into()
            }
        }
    }
}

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
        let residency = &mut state.connections.residency;
        if residency.require_admitting().is_err() {
            return;
        }
        let Ok(slot) = residency.slot_mut(&self.key) else {
            return;
        };
        if slot.registration != Registration::Prospective {
            return;
        }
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
    ) -> Result<ProspectiveLedger, ProspectReservationError> {
        validate_chat_directory_name(chat_id)
            .map_err(ProspectReservationError::InvalidDirectoryName)?;
        loop {
            let changed = {
                let mut state = self.state.borrow_mut();
                let cache = &mut state.connections;
                let residency = &mut cache.residency;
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
                        return Err(cache.open_fence(chat_id).map_or_else(
                            || Admission::Retired.into(),
                            |failure| ProspectReservationError::fenced(chat_id, failure),
                        ));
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
        let residency = &mut cache.residency;
        let Ok(slot) = residency.slot_mut(&key) else {
            return;
        };
        if slot.deleting {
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
        let opener = self.opener();
        let ticket = loop {
            let changed = {
                let mut state = self.state.borrow_mut();
                let residency = &mut state.connections.residency;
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
