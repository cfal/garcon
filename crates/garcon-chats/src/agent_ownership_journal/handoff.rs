use super::*;
use crate::store::{HandoffAction, PendingHandoff, ResolvedChat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffStatus {
    Pending(HandoffPhase),
    Discharged,
    Displaced,
}

#[derive(Debug, thiserror::Error)]
#[error("Cannot complete handoff before target ownership is installed: {0}")]
pub struct HandoffConfirmationRequired(String);

#[derive(Clone)]
pub struct HandoffBinding {
    journal: Rc<AgentOwnershipJournal>,
    pending: Rc<PendingHandoff>,
}

struct ReservedHandoff {
    binding: HandoffBinding,
    stored: Rc<StoredIntent>,
}

impl Drop for ReservedHandoff {
    fn drop(&mut self) {
        self.binding.pending.release();
    }
}

fn find_unique<'a>(
    current: &'a AgentOwnershipJournalFileV5,
    id: &str,
) -> Option<(usize, &'a Rc<StoredIntent>, &'a AgentHandoffIntent)> {
    let index = current
        .intents
        .iter()
        .position(|stored| stored.value.operation_id() == id)?;
    let stored = &current.intents[index];
    let OwnershipIntent::Handoff(intent) = &stored.value else {
        return None;
    };
    if current.intents.iter().enumerate().any(|(other, entry)| {
        other != index
            && (entry.value.operation_id() == id || entry.value.chat_id() == intent.chat_id)
    }) {
        return None;
    }
    Some((index, stored, intent))
}

impl AgentOwnershipJournal {
    pub(super) fn decided_handoff(&self, id: &str) -> Result<AgentHandoffIntent, BoxError> {
        find_unique(&self.current.borrow(), id)
            .map(|(_, _, intent)| intent.clone())
            .ok_or_else(|| stale_handoff().into())
    }

    pub fn capture_handoff(
        self: &Rc<Self>,
        expected: &AgentHandoffIntent,
    ) -> Result<HandoffBinding, BoxError> {
        self.bind_handoff(&expected.operation_id, Some(expected))
    }

    fn bind_handoff(
        self: &Rc<Self>,
        id: &str,
        expected: Option<&AgentHandoffIntent>,
    ) -> Result<HandoffBinding, BoxError> {
        let current = self.current.borrow();
        let (_, stored, actual) = find_unique(&current, id).ok_or_else(stale_handoff)?;
        if let Some(expected) = expected
            && actual != expected
        {
            let mut advanced = expected.clone();
            advanced.phase = HandoffPhase::RegistryCommitted;
            if advanced != *actual {
                return Err(stale_handoff().into());
            }
        }
        let pending = stored.pending.clone().ok_or_else(stale_handoff)?;
        Ok(HandoffBinding {
            journal: self.clone(),
            pending,
        })
    }

    pub async fn apply_handoff_decision(
        self: &Rc<Self>,
        operation_id: &str,
    ) -> Result<ResolvedChat, BoxError> {
        self.bind_handoff(operation_id, None)?.apply().await
    }

    pub async fn complete_handoff(self: &Rc<Self>, operation_id: &str) -> Result<(), BoxError> {
        self.bind_handoff(operation_id, None)?.complete().await
    }
}

impl HandoffBinding {
    fn current(&self) -> Option<(Rc<StoredIntent>, HandoffPhase)> {
        let current = self.journal.current.borrow();
        let (_, stored, intent) = find_unique(&current, &self.pending.intent.operation_id)?;
        let pending = stored.pending.as_ref()?;
        Rc::ptr_eq(pending, &self.pending).then(|| (stored.clone(), intent.phase))
    }

    pub fn status(&self) -> HandoffStatus {
        if !self.pending.matches_owner(&self.journal.registry) {
            HandoffStatus::Displaced
        } else if self.pending.discharged()
            && !self.journal.has_pending(&self.pending.intent.chat_id)
        {
            HandoffStatus::Discharged
        } else if let Some((_, phase)) = self.current() {
            HandoffStatus::Pending(phase)
        } else {
            HandoffStatus::Displaced
        }
    }

    pub async fn apply(&self) -> Result<ResolvedChat, BoxError> {
        self.run(HandoffAction::Apply).await
    }

    pub async fn complete(&self) -> Result<(), BoxError> {
        self.run(HandoffAction::Complete).await?;
        Ok(())
    }

    async fn run(&self, action: HandoffAction) -> Result<ResolvedChat, BoxError> {
        let (stored, _) = self.current().ok_or_else(stale_handoff)?;
        self.pending.reserve()?;
        let reserved = ReservedHandoff {
            binding: self.clone(),
            stored,
        };
        self.journal.tasks.spawn_local(reserved.run(action)).await?
    }
}

impl ReservedHandoff {
    async fn run(self, action: HandoffAction) -> Result<ResolvedChat, BoxError> {
        let HandoffBinding { journal, pending } = &self.binding;
        journal.registry.guard_handoff(pending, action).await?;
        let result = journal
            .mutate(None, |current| {
                let id = &pending.intent.operation_id;
                let (index, stored, intent) = find_unique(current, id).ok_or_else(stale_handoff)?;
                if !Rc::ptr_eq(stored, &self.stored) || !pending.matches_owner(&journal.registry) {
                    return Err(stale_handoff().into());
                }
                if !pending.covered(&journal.registry)
                    || (action == HandoffAction::Complete
                        && intent.phase != HandoffPhase::RegistryCommitted)
                {
                    return Err(Box::new(HandoffConfirmationRequired(id.clone())));
                }
                let snapshot = journal.registry.snapshot();
                let (chat, entry) = snapshot.lookup(&intent.chat_id).ok_or_else(stale_handoff)?;
                let resolved = ResolvedChat {
                    id: chat.clone(),
                    entry: entry.clone(),
                };
                if action == HandoffAction::Apply && intent.phase == HandoffPhase::RegistryCommitted
                {
                    return Ok((None, resolved));
                }
                let mut candidate = current.clone();
                match action {
                    HandoffAction::Apply => {
                        candidate.intents[index] = Rc::new(stored.commit_handoff(intent.clone()))
                    }
                    HandoffAction::Complete => {
                        candidate.intents.remove(index);
                    }
                }
                Ok((Some(candidate), resolved))
            })
            .await?;
        if action == HandoffAction::Complete {
            pending.discharge();
        }
        Ok(result)
    }
}
