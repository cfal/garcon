//! Tracks exclusive execution ownership, not the user-visible processing projection.
//! Only the coordinator may combine this owner state with the provider's running state.

use std::{
    cell::RefCell,
    collections::HashSet,
    error::Error,
    rc::{Rc, Weak},
};

use async_trait::async_trait;
use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};
use indexmap::IndexMap;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::turn_finalization_tracker::{
    FinalizationAlreadyExists, QueuedTurnFinalization, QueuedTurnFinalizationHandle,
    QueuedTurnFinalizationTracker,
};
use crate::turn_identity::TurnIdentity;
use crate::types::{
    DirectTurnReservation, DrainSuppressionReason, SnapshotReleaseGuard,
    TranscriptSnapshotReservation, execution_turn_identity,
};
use crate::{
    chat_owner::{ChatSupervisor, TerminalReturn},
    execution_attempt::QueueExecutionAttempt,
};

#[derive(Default)]
enum ChatOwner {
    #[default]
    Idle,
    Direct {
        reservation_id: String,
    },
    Draining {
        active_entry_id: Option<String>,
    },
    Snapshot {
        reservation_id: String,
    },
}

struct OwnedTurn {
    attempt: Rc<QueueExecutionAttempt>,
    admission: Rc<ExecutionAdmission>,
}

struct RepairSnapshot {
    reservation_id: String,
    release: Weak<SnapshotReleaseGuard>,
}

#[derive(Default)]
struct ChatExecutionState {
    owner: ChatOwner,
    turn: Option<OwnedTurn>,
    drain_requested: bool,
    suppressions: HashSet<DrainSuppressionReason>,
    repair_snapshot: Option<RepairSnapshot>,
}

impl ChatExecutionState {
    fn owns_execution(&self) -> bool {
        !matches!(self.owner, ChatOwner::Idle)
            || self.turn.is_some()
            || self.repair_snapshot.is_some()
    }

    fn is_turn_reserved(&self) -> bool {
        matches!(
            self.owner,
            ChatOwner::Direct { .. }
                | ChatOwner::Draining {
                    active_entry_id: Some(_)
                }
        )
    }

    fn is_idle(&self) -> bool {
        !self.owns_execution() && !self.drain_requested && self.suppressions.is_empty()
    }

    fn abort_admission(&self, reason: &AdmissionAbortReason) {
        if let Some(turn) = &self.turn {
            turn.admission.abort(reason);
        }
    }

    fn owner_after_reservation(&self) -> ChatOwner {
        self.repair_snapshot
            .as_ref()
            .map_or(ChatOwner::Idle, |repair| ChatOwner::Snapshot {
                reservation_id: repair.reservation_id.clone(),
            })
    }
}

pub type AdmissionAbortReason = Rc<Box<dyn Error>>;

#[derive(Debug, Default)]
pub struct ExecutionAdmission {
    signal: CancellationToken,
    abort_reason: RefCell<Option<AdmissionAbortReason>>,
}

impl ExecutionAdmission {
    pub(crate) fn abort(&self, reason: &AdmissionAbortReason) {
        let mut current = self.abort_reason.borrow_mut();
        if current.is_none() {
            *current = Some(Rc::clone(reason));
            self.signal.cancel();
        }
    }

    pub fn abort_reason(&self) -> Option<AdmissionAbortReason> {
        self.abort_reason.borrow().clone()
    }
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for ExecutionAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }
    fn abort_reason(&self) -> Option<String> {
        self.abort_reason.borrow().as_ref().map(ToString::to_string)
    }
    async fn mark_started(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExecutionOwnershipError {
    #[error("Another chat operation already owns execution")]
    TranscriptSnapshotAlreadyOwned,
    #[error("Transcript snapshot reservation is no longer active")]
    StaleTranscriptSnapshot,
    #[error("Cannot reserve a direct turn while another operation owns execution")]
    DirectAlreadyOwned,
    #[error("Cannot drain a chat holding an execution reservation")]
    DrainWhileReserved,
    #[error("Cannot set the active drain entry for a chat that is not draining")]
    NotDraining,
    #[error("Another chat turn already owns execution")]
    AttemptAlreadyOwned,
}

pub struct ExecutionOwnership {
    chats: RefCell<IndexMap<String, ChatExecutionState>>,
    owners_changed: watch::Sender<u64>,
    turn_finalizations: QueuedTurnFinalizationTracker,
    new_id: Box<dyn Fn() -> String>,
    settlement: Option<Rc<ChatSupervisor>>,
}

impl ExecutionOwnership {
    pub fn new(new_id: impl Fn() -> String + 'static) -> Self {
        Self::with_settlement(new_id, None)
    }

    pub(crate) fn with_settlement(
        new_id: impl Fn() -> String + 'static,
        settlement: Option<Rc<ChatSupervisor>>,
    ) -> Self {
        Self {
            chats: RefCell::new(IndexMap::new()),
            owners_changed: watch::Sender::new(0),
            turn_finalizations: QueuedTurnFinalizationTracker::new(),
            new_id: Box::new(new_id),
            settlement,
        }
    }

    fn gc(&self, chat_id: &str) {
        let mut chats = self.chats.borrow_mut();
        if chats.get(chat_id).is_some_and(ChatExecutionState::is_idle) {
            chats.shift_remove(chat_id);
        }
    }

    pub fn shutdown_candidates(&self) -> Vec<String> {
        let mut owners = Vec::new();
        for (chat_id, state) in self.chats.borrow().iter() {
            if state.owns_execution() {
                owners.push(chat_id.clone());
            }
        }
        owners
    }

    pub(crate) fn revoke_for_shutdown(&self, reason: &AdmissionAbortReason) {
        let chats: Vec<_> = self.chats.borrow().keys().cloned().collect();
        for chat in chats {
            self.clear_chat(&chat, reason);
            self.end_drain(&chat);
        }
    }

    pub fn abort_admission(&self, chat_id: &str, reason: &AdmissionAbortReason) {
        if let Some(state) = self.chats.borrow().get(chat_id) {
            state.abort_admission(reason);
        }
    }

    pub(crate) fn admission_for_attempt(
        &self,
        chat: &str,
        attempt: &Rc<QueueExecutionAttempt>,
    ) -> Option<Rc<ExecutionAdmission>> {
        let chats = self.chats.borrow();
        let turn = chats.get(chat)?.turn.as_ref()?;
        Rc::ptr_eq(&turn.attempt, attempt).then(|| turn.admission.clone())
    }

    pub fn has_any_owner(&self) -> bool {
        self.chats
            .borrow()
            .values()
            .any(ChatExecutionState::owns_execution)
    }

    pub async fn wait_for_owners(&self) {
        let mut changes = self.owners_changed.subscribe();
        while self.has_any_owner() {
            // INFALLIBLE: self owns the sender for the duration of the wait.
            changes
                .changed()
                .await
                .expect("ownership holds its change sender");
        }
    }

    pub fn notify_owners_changed(&self) {
        self.owners_changed
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    pub fn has_owner(&self, chat_id: &str) -> bool {
        self.chats
            .borrow()
            .get(chat_id)
            .is_some_and(ChatExecutionState::owns_execution)
    }

    pub fn is_turn_reserved(&self, chat_id: &str) -> bool {
        self.chats
            .borrow()
            .get(chat_id)
            .is_some_and(ChatExecutionState::is_turn_reserved)
    }

    pub fn turn_reserved_chat_ids(&self) -> Vec<String> {
        self.chats
            .borrow()
            .iter()
            .filter(|(_, state)| state.is_turn_reserved())
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn reserve_transcript_snapshot(
        &self,
        chat_id: &str,
    ) -> Result<TranscriptSnapshotReservation, ExecutionOwnershipError> {
        if self.has_owner(chat_id) {
            return Err(ExecutionOwnershipError::TranscriptSnapshotAlreadyOwned);
        }
        let reservation = TranscriptSnapshotReservation::new(chat_id.to_owned(), (self.new_id)());
        self.chats
            .borrow_mut()
            .entry(chat_id.to_owned())
            .or_default()
            .owner = ChatOwner::Snapshot {
            reservation_id: reservation.reservation_id.clone(),
        };
        Ok(reservation)
    }

    pub fn has_transcript_snapshot(&self, chat_id: &str) -> bool {
        self.chats.borrow().get(chat_id).is_some_and(|state| {
            matches!(state.owner, ChatOwner::Snapshot { .. }) || state.repair_snapshot.is_some()
        })
    }

    pub fn release_transcript_snapshot(
        &self,
        reservation: &TranscriptSnapshotReservation,
    ) -> Result<(), ExecutionOwnershipError> {
        self.release_matching_snapshot(reservation).map(|_| ())
    }

    /// Reports whether this reservation still held a snapshot slot.
    pub(crate) fn release_matching_snapshot(
        &self,
        reservation: &TranscriptSnapshotReservation,
    ) -> Result<bool, ExecutionOwnershipError> {
        {
            let mut chats = self.chats.borrow_mut();
            let Some(state) = chats.get_mut(&reservation.chat_id) else {
                return Ok(false);
            };
            if state
                .repair_snapshot
                .as_ref()
                .is_some_and(|repair| repair.reservation_id == reservation.reservation_id)
            {
                state.repair_snapshot = None;
                if matches!(&state.owner, ChatOwner::Snapshot { reservation_id } if reservation_id == &reservation.reservation_id)
                {
                    state.owner = ChatOwner::Idle;
                }
            } else {
                let ChatOwner::Snapshot { reservation_id } = &state.owner else {
                    return Ok(false);
                };
                if reservation_id != &reservation.reservation_id {
                    return Err(ExecutionOwnershipError::StaleTranscriptSnapshot);
                }
                state.owner = ChatOwner::Idle;
            }
        }
        self.gc(&reservation.chat_id);
        Ok(true)
    }

    pub fn replace_turn_with_transcript_snapshot(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
    ) -> Option<TranscriptSnapshotReservation> {
        let mut chats = self.chats.borrow_mut();
        let state = chats.get_mut(chat_id)?;
        if !state.turn.as_ref()?.attempt.matches(Some(turn)) {
            return None;
        }
        if let Some(repair) = &state.repair_snapshot {
            return Some(TranscriptSnapshotReservation::new(
                chat_id.to_owned(),
                repair.reservation_id.clone(),
            ));
        }
        let reservation = TranscriptSnapshotReservation::new(chat_id.to_owned(), (self.new_id)());
        state.repair_snapshot = Some(RepairSnapshot {
            reservation_id: reservation.reservation_id.clone(),
            release: Weak::new(),
        });
        Some(reservation)
    }

    pub(crate) fn track_repair_snapshot(
        &self,
        reservation: &mut TranscriptSnapshotReservation,
        release: impl FnOnce() -> Rc<SnapshotReleaseGuard>,
    ) {
        if let Some(repair) = self
            .chats
            .borrow_mut()
            .get_mut(&reservation.chat_id)
            .and_then(|state| state.repair_snapshot.as_mut())
            .filter(|repair| repair.reservation_id == reservation.reservation_id)
        {
            let cleanup = repair.release.upgrade().unwrap_or_else(release);
            repair.release = Rc::downgrade(&cleanup);
            reservation.release = Some(cleanup);
        }
    }

    pub fn reserve_direct(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
    ) -> Result<DirectTurnReservation, ExecutionOwnershipError> {
        let mut chats = self.chats.borrow_mut();
        let state = chats.entry(chat_id.to_owned()).or_default();
        if state.owns_execution() {
            return Err(ExecutionOwnershipError::DirectAlreadyOwned);
        }
        let admission = Rc::new(ExecutionAdmission::default());
        let reservation = DirectTurnReservation {
            chat_id: chat_id.to_owned(),
            reservation_id: (self.new_id)(),
            execution_admission: Rc::clone(&admission),
        };
        let identity = execution_turn_identity(turn).unwrap_or_else(|| TurnIdentity {
            turn_id: Some((self.new_id)()),
            client_request_id: None,
        });
        let attempt = Rc::new(QueueExecutionAttempt::new(identity, None));
        if let Some(settlement) = &self.settlement {
            settlement
                .reserve_preparing(chat_id, &attempt)
                .map_err(|_| ExecutionOwnershipError::DirectAlreadyOwned)?;
        }
        state.owner = ChatOwner::Direct {
            reservation_id: reservation.reservation_id.clone(),
        };
        state.turn = Some(OwnedTurn { attempt, admission });
        Ok(reservation)
    }

    pub fn has_direct(&self, chat_id: &str) -> bool {
        self.chats
            .borrow()
            .get(chat_id)
            .is_some_and(|state| matches!(state.owner, ChatOwner::Direct { .. }))
    }

    pub fn is_direct_current(&self, reservation: &DirectTurnReservation) -> bool {
        self.chats.borrow().get(&reservation.chat_id).is_some_and(|state| {
            matches!(&state.owner, ChatOwner::Direct { reservation_id } if reservation_id == &reservation.reservation_id)
        })
    }

    pub fn release_direct(&self, reservation: &DirectTurnReservation) {
        if let Some(state) = self.chats.borrow_mut().get_mut(&reservation.chat_id)
            && matches!(state.owner, ChatOwner::Direct { .. })
        {
            state.owner = state.owner_after_reservation();
        }
        self.gc(&reservation.chat_id);
    }

    pub fn is_draining(&self, chat_id: &str) -> bool {
        self.chats
            .borrow()
            .get(chat_id)
            .is_some_and(|state| matches!(state.owner, ChatOwner::Draining { .. }))
    }

    pub fn begin_drain(&self, chat_id: &str) -> Result<(), ExecutionOwnershipError> {
        let mut chats = self.chats.borrow_mut();
        let state = chats.entry(chat_id.to_owned()).or_default();
        match state.owner {
            ChatOwner::Direct { .. } | ChatOwner::Snapshot { .. } => {
                Err(ExecutionOwnershipError::DrainWhileReserved)
            }
            ChatOwner::Draining { .. } => Ok(()),
            ChatOwner::Idle => {
                state.owner = ChatOwner::Draining {
                    active_entry_id: None,
                };
                Ok(())
            }
        }
    }

    pub fn end_drain(&self, chat_id: &str) {
        if let Some(state) = self.chats.borrow_mut().get_mut(chat_id)
            && matches!(state.owner, ChatOwner::Draining { .. })
        {
            state.owner = state.owner_after_reservation();
        }
        self.gc(chat_id);
    }

    pub fn set_active_drain_entry(
        &self,
        chat_id: &str,
        entry_id: &str,
    ) -> Result<(), ExecutionOwnershipError> {
        let mut chats = self.chats.borrow_mut();
        match chats.get_mut(chat_id).map(|state| &mut state.owner) {
            Some(ChatOwner::Draining { active_entry_id }) => {
                *active_entry_id = Some(entry_id.to_owned());
                Ok(())
            }
            _ => Err(ExecutionOwnershipError::NotDraining),
        }
    }

    pub fn attempt(&self, chat_id: &str) -> Option<Rc<QueueExecutionAttempt>> {
        self.chats
            .borrow()
            .get(chat_id)?
            .turn
            .as_ref()
            .map(|turn| Rc::clone(&turn.attempt))
    }

    pub fn mark_run_terminal_committed(&self, chat_id: &str, run_id: &str) {
        if let Some(attempt) = self.attempt(chat_id)
            && attempt.identity().turn_id.as_deref() == Some(run_id)
        {
            attempt.mark_terminal_committed();
        }
    }

    pub fn has_attempt(&self, chat_id: &str) -> bool {
        self.chats
            .borrow()
            .get(chat_id)
            .is_some_and(|state| state.turn.is_some())
    }

    pub fn install_attempt(
        &self,
        chat_id: &str,
        attempt: Rc<QueueExecutionAttempt>,
    ) -> Result<Rc<ExecutionAdmission>, ExecutionOwnershipError> {
        let mut chats = self.chats.borrow_mut();
        let state = chats.entry(chat_id.to_owned()).or_default();
        if state.turn.is_some() {
            return Err(ExecutionOwnershipError::AttemptAlreadyOwned);
        }
        if let Some(settlement) = &self.settlement {
            settlement
                .reserve_preparing(chat_id, &attempt)
                .map_err(|_| ExecutionOwnershipError::AttemptAlreadyOwned)?;
        }
        let admission = Rc::new(ExecutionAdmission::default());
        state.turn = Some(OwnedTurn {
            attempt,
            admission: Rc::clone(&admission),
        });
        Ok(admission)
    }

    pub fn is_current_attempt(&self, chat_id: &str, attempt: &Rc<QueueExecutionAttempt>) -> bool {
        self.attempt(chat_id)
            .is_some_and(|current| Rc::ptr_eq(&current, attempt))
    }

    pub fn remove_attempt(&self, chat_id: &str, attempt: &Rc<QueueExecutionAttempt>) -> bool {
        {
            let mut chats = self.chats.borrow_mut();
            let Some(state) = chats.get_mut(chat_id) else {
                return false;
            };
            if state
                .turn
                .as_ref()
                .is_none_or(|turn| !Rc::ptr_eq(&turn.attempt, attempt))
            {
                return false;
            }
            state.turn = None;
            if matches!(state.owner, ChatOwner::Idle) && state.repair_snapshot.is_some() {
                state.owner = state.owner_after_reservation();
            }
        }
        self.retire_producer_attempt(chat_id, attempt);
        self.gc(chat_id);
        true
    }

    pub fn retire_attempt(
        &self,
        chat_id: &str,
        attempt: &Rc<QueueExecutionAttempt>,
        reason: Option<&AdmissionAbortReason>,
    ) -> bool {
        {
            let mut chats = self.chats.borrow_mut();
            let Some(state) = chats.get_mut(chat_id) else {
                return false;
            };
            let Some(turn) = &state.turn else {
                return false;
            };
            if !Rc::ptr_eq(&turn.attempt, attempt) {
                return false;
            }
            if let Some(reason) = reason {
                turn.admission.abort(reason);
            }
            attempt.mark_settled();
            state.turn = None;
            match &mut state.owner {
                ChatOwner::Direct { .. } => state.owner = state.owner_after_reservation(),
                ChatOwner::Draining { active_entry_id } => *active_entry_id = None,
                _ => {}
            }
        }
        self.retire_producer_attempt(chat_id, attempt);
        self.gc(chat_id);
        true
    }

    fn retire_producer_attempt(&self, chat_id: &str, attempt: &QueueExecutionAttempt) {
        if let Some(settlement) = &self.settlement
            && let Some(run) = attempt.identity().turn_id.as_deref()
        {
            settlement.retire_producer_attempt(chat_id, run);
        }
    }

    pub(crate) fn capture_terminal_return(&self, chat: &str, run: &str) -> Option<TerminalReturn> {
        self.settlement.as_ref()?.take_terminal_return(chat, run)
    }

    pub fn request_drain(&self, chat_id: &str) {
        self.chats
            .borrow_mut()
            .entry(chat_id.to_owned())
            .or_default()
            .drain_requested = true;
    }

    pub fn consume_drain_request(&self, chat_id: &str) {
        if let Some(state) = self.chats.borrow_mut().get_mut(chat_id) {
            state.drain_requested = false;
        }
        self.gc(chat_id);
    }

    pub fn has_drain_request(&self, chat_id: &str) -> bool {
        self.chats
            .borrow()
            .get(chat_id)
            .is_some_and(|state| state.drain_requested)
    }

    pub fn has_suppression(&self, chat_id: &str, reason: DrainSuppressionReason) -> bool {
        self.chats
            .borrow()
            .get(chat_id)
            .is_some_and(|state| state.suppressions.contains(&reason))
    }

    pub fn enter_abort_suppression(&self, chat_id: &str) {
        self.add_suppression(chat_id, DrainSuppressionReason::Abort);
    }

    pub fn clear_abort_suppression(&self, chat_id: &str) {
        self.remove_suppression(chat_id, DrainSuppressionReason::Abort);
    }

    pub fn enter_manual_stop(&self, chat_id: &str) {
        self.add_suppression(chat_id, DrainSuppressionReason::ManualStop);
    }

    pub fn exit_manual_stop(&self, chat_id: &str, drain_still_active: bool) {
        if !drain_still_active {
            self.remove_suppression(chat_id, DrainSuppressionReason::ManualStop);
        }
    }

    pub fn enter_deletion_suppression(&self, chat_id: &str) {
        self.add_suppression(chat_id, DrainSuppressionReason::Deletion);
    }

    pub fn clear_deletion_suppression(&self, chat_id: &str) {
        self.remove_suppression(chat_id, DrainSuppressionReason::Deletion);
    }

    fn add_suppression(&self, chat_id: &str, reason: DrainSuppressionReason) {
        self.chats
            .borrow_mut()
            .entry(chat_id.to_owned())
            .or_default()
            .suppressions
            .insert(reason);
    }

    fn remove_suppression(&self, chat_id: &str, reason: DrainSuppressionReason) {
        if let Some(state) = self.chats.borrow_mut().get_mut(chat_id) {
            state.suppressions.remove(&reason);
        }
        self.gc(chat_id);
    }

    pub fn clear_chat(&self, chat_id: &str, reason: &AdmissionAbortReason) {
        let cleared = self.chats.borrow_mut().get_mut(chat_id).and_then(|state| {
            state.suppressions.clear();
            state.drain_requested = false;
            state.abort_admission(reason);
            state.repair_snapshot = None;
            state.owner = if matches!(state.owner, ChatOwner::Draining { .. }) {
                ChatOwner::Draining {
                    active_entry_id: None,
                }
            } else {
                ChatOwner::Idle
            };
            state.turn.take()
        });
        if let Some(turn) = cleared {
            turn.attempt.mark_settled();
            self.retire_producer_attempt(chat_id, &turn.attempt);
        }
        self.turn_finalizations.clear_chat(chat_id);
        self.gc(chat_id);
        self.notify_owners_changed();
    }

    pub fn begin_finalization(
        &self,
        chat_id: &str,
        turn_id: &str,
    ) -> Result<QueuedTurnFinalizationHandle, FinalizationAlreadyExists> {
        self.turn_finalizations.begin(chat_id, turn_id)
    }

    pub fn finalization(
        &self,
        chat_id: &str,
        turn_id: Option<&str>,
    ) -> Option<QueuedTurnFinalization> {
        self.turn_finalizations.get(chat_id, turn_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn_finalization_tracker::QueuedTurnFinalizationOutcome;

    #[test]
    fn discards_idle_state_after_the_last_reservation_or_suppression_ends() {
        let ownership = ExecutionOwnership::new(|| "reservation".into());
        let chat = "synthetic-chat";
        let turn = TurnIdentity {
            turn_id: Some("turn".into()),
            client_request_id: None,
        };
        ownership.enter_deletion_suppression(chat);
        let reservation = ownership.reserve_direct(chat, &turn).unwrap();
        let attempt = ownership.attempt(chat).unwrap();
        ownership.release_direct(&reservation);
        ownership.retire_attempt(chat, &attempt, None);
        assert!(ownership.chats.borrow().contains_key(chat));
        ownership.clear_deletion_suppression(chat);
        assert!(!ownership.chats.borrow().contains_key(chat));
    }

    #[tokio::test]
    async fn tlv5_test_07_repeated_chat_retirement_releases_attempts_and_pending_finalizations() {
        let ownership = ExecutionOwnership::new(|| "reservation".into());
        let reason: AdmissionAbortReason = Rc::new("Synthetic chat deletion".into());
        let peer = ownership.reserve_transcript_snapshot("peer").unwrap();

        for cycle in 0..32 {
            let chat = format!("retired-{cycle}");
            let run = format!("run-{cycle}");
            ownership.begin_drain(&chat).unwrap();
            ownership.set_active_drain_entry(&chat, "entry").unwrap();
            let attempt = Rc::new(QueueExecutionAttempt::new(
                TurnIdentity {
                    turn_id: Some(run.clone()),
                    client_request_id: None,
                },
                Some("entry".into()),
            ));
            let weak_attempt = Rc::downgrade(&attempt);
            let admission = ownership.install_attempt(&chat, attempt.clone()).unwrap();
            let _finalization = ownership.begin_finalization(&chat, &run).unwrap();
            let finalization = ownership.finalization(&chat, Some(&run)).unwrap();
            let mut terminal = std::pin::pin!(attempt.wait_until_settled());
            let mut finalized = std::pin::pin!(finalization.wait());
            assert!(futures::poll!(&mut terminal).is_pending());
            assert!(futures::poll!(&mut finalized).is_pending());
            ownership.request_drain(&chat);
            ownership.enter_deletion_suppression(&chat);
            ownership.clear_chat(&chat, &reason);

            assert!(admission.signal().is_cancelled());
            assert_eq!(futures::poll!(&mut terminal), std::task::Poll::Ready(()));
            assert_eq!(
                futures::poll!(&mut finalized),
                std::task::Poll::Ready(QueuedTurnFinalizationOutcome::NotCommitted)
            );
            assert!(ownership.finalization(&chat, Some(&run)).is_none());
            assert!(ownership.has_owner(&chat));
            assert!(!ownership.is_turn_reserved(&chat));
            ownership.end_drain(&chat);
            assert_eq!(ownership.chats.borrow().len(), 1);
            assert!(ownership.has_transcript_snapshot("peer"));
            assert_eq!(weak_attempt.strong_count(), 1);
        }

        ownership.release_transcript_snapshot(&peer).unwrap();
        assert!(ownership.chats.borrow().is_empty());
    }
}
