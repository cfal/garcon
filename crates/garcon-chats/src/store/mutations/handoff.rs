use std::cell::Cell;

use garcon_base::log::{Logger, create_logger};
use garcon_ledger::adoption::TranscriptSessionCache;

use super::*;
use crate::{
    agent_ownership_journal::{
        matches_handoff_source, matches_handoff_target, matches_target_owner,
    },
    agent_ownership_journal_format::{AgentHandoffIntent, HandoffPhase},
    preambles::boundary::{LifecyclePreambleBoundaryKind, create_preamble_boundary_binding},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandoffAction {
    Apply,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    Deciding,
    Idle,
    Reserved,
    Exclusive,
    Discharged,
}

#[derive(Debug)]
pub(crate) struct PendingHandoff {
    pub(crate) intent: Rc<AgentHandoffIntent>,
    incarnation: ChatIncarnation,
    activity: Cell<Activity>,
    confirmed: Cell<bool>,
}

impl PendingHandoff {
    fn attach(
        entry: &StoredEntry,
        intent: Rc<AgentHandoffIntent>,
        activity: Activity,
    ) -> Option<Rc<Self>> {
        let mut slot = entry.incarnation.borrow_mut();
        if slot.upgrade().is_some_and(|other| !other.discharged()) {
            return None;
        }
        let pending = Rc::new(Self {
            intent,
            incarnation: entry.incarnation.clone(),
            activity: Cell::new(activity),
            confirmed: Cell::new(false),
        });
        *slot = Rc::downgrade(&pending);
        Some(pending)
    }

    pub(crate) fn matches_owner(&self, registry: &ChatRegistry) -> bool {
        registry
            .state
            .borrow()
            .snapshot
            .sessions
            .get(self.intent.chat_id.as_str())
            .is_some_and(|entry| {
                Rc::ptr_eq(&entry.incarnation, &self.incarnation)
                    && (matches_target_owner(&entry.entry, &self.intent)
                        || (!self.discharged()
                            && matches_handoff_source(&entry.entry, &self.intent)))
            })
    }

    pub(crate) fn discharged(&self) -> bool {
        self.activity.get() == Activity::Discharged
    }

    pub(super) fn invalidate(&self) {
        self.confirmed.set(false);
    }

    pub(crate) fn discharge(&self) {
        self.invalidate();
        self.activity.set(Activity::Discharged);
        self.incarnation.take();
    }

    pub(crate) fn reserve(&self) -> Result<(), DomainError> {
        if self.activity.get() != Activity::Idle {
            return Err(DomainError::new_ownership_transfer_pending());
        }
        self.activity.set(Activity::Reserved);
        Ok(())
    }

    pub(crate) fn release(&self) {
        if !self.discharged() {
            self.activity.set(Activity::Idle);
        }
    }

    pub(crate) fn covered(&self, registry: &ChatRegistry) -> bool {
        let state = registry.state.borrow();
        self.activity.get() == Activity::Exclusive
            && self.confirmed.get()
            && !state.unknown.contains(self.intent.chat_id.as_str())
            && state
                .snapshot
                .sessions
                .get(self.intent.chat_id.as_str())
                .is_some_and(|entry| self.covers(entry))
    }

    fn covers(&self, stored: &StoredEntry) -> bool {
        let target = &self.intent.target.execution;
        let current = &stored.entry;
        Rc::ptr_eq(&stored.incarnation, &self.incarnation)
            && matches_handoff_target(Some(current), &self.intent)
            && current.model == target.model
            && current.api_provider_id == target.api_provider_id
            && current.model_endpoint_id == target.model_endpoint_id
            && current.model_protocol == target.model_protocol
            && current.permission_mode == target.permission_mode
            && current.thinking_mode == target.thinking_mode
            && current.agent_settings_by_id.get(&target.agent_id) == Some(&target.agent_settings)
            && current.agent_session_id.is_none()
            && current.native_session.is_none()
            && current.native_seed_receipt.is_none()
            && matches!(&current.pending_preamble_boundary,
                Some(PendingPreambleBoundary::AgentSwitch { ownership_epoch })
                    if *ownership_epoch == self.intent.target.agent_ownership_epoch)
    }

    fn update(&self, current: &ChatRegistryEntry) -> Result<Update, RegistryError> {
        let execution = &self.intent.target.execution;
        let mut settings = current.agent_settings_by_id.clone();
        settings.insert(execution.agent_id.clone(), execution.agent_settings.clone());
        let binding = create_preamble_boundary_binding(
            LifecyclePreambleBoundaryKind::AgentSwitch,
            self.intent.target.agent_ownership_epoch.clone(),
        );
        Update::ownership(
            execution.executor_id.as_option().cloned(),
            execution
                .project_path
                .clone()
                .unwrap_or_else(|| current.project_path.clone()),
            ChatRegistryPatch {
                agent_id: Some(execution.agent_id.clone()),
                model: Some(execution.model.clone()),
                api_provider_id: Some(execution.api_provider_id.clone()),
                model_endpoint_id: Some(execution.model_endpoint_id.clone()),
                model_protocol: Some(execution.model_protocol),
                permission_mode: Some(execution.permission_mode),
                thinking_mode: Some(execution.thinking_mode),
                agent_settings_by_id: Some(settings),
                agent_session_id: Some(None),
                native_session: Some(None),
                native_seed_receipt: Some(None),
                agent_ownership_epoch: Some(binding.agent_ownership_epoch),
                pending_preamble_boundary: Some(Some(binding.pending_preamble_boundary)),
                ..Default::default()
            },
        )
    }
}

impl StoredEntry {
    pub(super) fn displaced_handoff(&self) -> Option<Rc<PendingHandoff>> {
        self.incarnation
            .borrow()
            .upgrade()
            .filter(|pending| pending.confirmed.get() && !pending.covers(self))
    }

    pub(super) fn check_handoff_edit(
        &self,
        next: Option<&ChatRegistryEntry>,
    ) -> Result<(), RegistryError> {
        let Some(pending) = self.incarnation.borrow().upgrade() else {
            return Ok(());
        };
        if !matches!(
            pending.activity.get(),
            Activity::Deciding | Activity::Exclusive
        ) {
            return Ok(());
        }
        self.check_handoff_fields(&pending, next)
    }

    pub(super) fn check_live_handoff_edit(
        &self,
        next: &ChatRegistryEntry,
    ) -> Result<(), RegistryError> {
        if let Some(pending) = self.incarnation.borrow().upgrade()
            && matches!(
                pending.activity.get(),
                Activity::Deciding | Activity::Reserved | Activity::Exclusive
            )
        {
            self.check_handoff_fields(&pending, Some(next))?;
        }
        Ok(())
    }

    fn check_handoff_fields(
        &self,
        pending: &PendingHandoff,
        next: Option<&ChatRegistryEntry>,
    ) -> Result<(), RegistryError> {
        let before = &self.entry;
        let selected = &pending.intent.target.execution.agent_id;
        if next.is_some_and(|after| {
            before.agent_id == after.agent_id
                && before.executor_id == after.executor_id
                && before.agent_ownership_epoch == after.agent_ownership_epoch
                && before.project_path == after.project_path
                && before.model == after.model
                && before.api_provider_id == after.api_provider_id
                && before.model_endpoint_id == after.model_endpoint_id
                && before.model_protocol == after.model_protocol
                && before.permission_mode == after.permission_mode
                && before.thinking_mode == after.thinking_mode
                && before.agent_settings_by_id.get(selected)
                    == after.agent_settings_by_id.get(selected)
                && before.agent_session_id == after.agent_session_id
                && before.native_session == after.native_session
                && before.native_seed_receipt == after.native_seed_receipt
                && before.pending_preamble_boundary == after.pending_preamble_boundary
        }) {
            Ok(())
        } else {
            Err(DomainError::new_ownership_transfer_pending().into())
        }
    }
}

impl ChatRegistry {
    pub fn repair_adopted_session(
        self: &Rc<Self>,
        chat_id: &str,
        value: TranscriptSessionCache,
    ) -> Result<(), RegistryError> {
        self.persistence.check()?;
        {
            let state = self.state.borrow();
            if let Some(receipt) = state.pending_paths.get(chat_id)
                && let Some(stored) = state.snapshot.sessions.get(chat_id)
                && receipt.matches(stored)
                && receipt
                    .confirmation
                    .as_ref()
                    .is_some_and(|c| c.ledger.is_some())
                && stored.entry.agent_session_id == value.agent_session_id
                && stored.entry.native_seed_receipt == value.native_seed_receipt
                && receipt.source_native == value.native_session
            {
                return Ok(());
            }
        }
        if let Some(stored) = self.state.borrow().snapshot.sessions.get(chat_id)
            && let Some(pending) = stored.incarnation.borrow().upgrade()
            && !pending.discharged()
            && (stored.entry.agent_session_id != value.agent_session_id
                || stored.entry.native_session != value.native_session
                || stored.entry.native_seed_receipt != value.native_seed_receipt)
        {
            return Ok(());
        }
        self.update_chat(
            chat_id,
            ChatRegistryPatch {
                agent_session_id: Some(value.agent_session_id),
                native_session: Some(value.native_session),
                native_seed_receipt: Some(value.native_seed_receipt),
                ..Default::default()
            },
        )?;
        Ok(())
    }

    pub(crate) fn load_handoff(
        &self,
        intent: Rc<AgentHandoffIntent>,
    ) -> Option<Rc<PendingHandoff>> {
        let state = self.state.borrow();
        let entry = state.snapshot.sessions.get(intent.chat_id.as_str())?;
        let pending = PendingHandoff::attach(entry, intent, Activity::Idle)?;
        pending.confirmed.set(
            self.loaded_from_disk
                && state.revision == 0
                && self.write_lock.try_lock().is_ok()
                && !state.unknown.contains(pending.intent.chat_id.as_str())
                && pending.intent.phase == HandoffPhase::RegistryCommitted
                && pending.covers(entry),
        );
        Some(pending)
    }

    pub(crate) async fn protect_handoff_source(
        &self,
        intent: Rc<AgentHandoffIntent>,
        incarnation: Option<ChatIncarnation>,
    ) -> Result<Option<Rc<PendingHandoff>>, DomainError> {
        let _lock = self.persistence.lock(&self.write_lock).await?;
        let state = self.state.borrow();
        let Some(entry) = state.snapshot.sessions.get(intent.chat_id.as_str()) else {
            return Ok(None);
        };
        if incarnation.is_none_or(|original| !Rc::ptr_eq(&original, &entry.incarnation))
            || !matches_handoff_source(&entry.entry, &intent)
        {
            return Ok(None);
        }
        Ok(PendingHandoff::attach(entry, intent, Activity::Deciding))
    }

    pub(crate) async fn guard_handoff(
        self: &Rc<Self>,
        pending: &Rc<PendingHandoff>,
        action: HandoffAction,
    ) -> Result<(), RegistryError> {
        let registry = self.clone();
        let pending = pending.clone();
        self.writes
            .run_started(async move { registry.guard_handoff_ordered(&pending, action).await })
            .await
    }

    async fn guard_handoff_ordered(
        self: &Rc<Self>,
        pending: &PendingHandoff,
        action: HandoffAction,
    ) -> Result<(), RegistryError> {
        let lock = self.persistence.lock(&self.write_lock).await?;
        if !pending.matches_owner(self) {
            return Err(stale_handoff().into());
        }
        pending.activity.set(Activity::Exclusive);
        if action == HandoffAction::Complete || pending.covered(self) {
            return Ok(());
        }
        let (id, snapshot, base, update) = {
            let state = self.state.borrow();
            let mut snapshot = (*state.snapshot).clone();
            let (_, id, candidate) = snapshot
                .sessions
                .get_full_mut(pending.intent.chat_id.as_str())
                .ok_or_else(stale_handoff)?;
            let mut update = pending.update(&candidate.entry)?;
            normalize_update(id, &candidate.entry, &mut update)?;
            update.apply(Rc::make_mut(candidate));
            check_binding(&candidate.entry)?;
            if !pending.covers(candidate) {
                return Err(stale_handoff().into());
            }
            (id.clone(), snapshot, state.revision, update)
        };
        let provider = pending.intent.target.execution.api_provider_id.as_deref();
        let write = self.write_snapshot(&snapshot, None, provider).await;
        if let Err(error) = &write
            && !matches!(error, RegistryError::Write(failure) if failure.renamed)
        {
            return write;
        }
        let durability = if write.is_ok() {
            RegistryDurability::Durable
        } else {
            RegistryDurability::Unknown
        };
        let events = self.publish_handoff(pending, &id, base, update, durability)?;
        drop(lock);
        if self.state.borrow().dirty {
            self.schedule_save();
        }
        let mut failure = None;
        for event in events {
            for listener in self.listeners.snapshot() {
                if let Err(error) = listener(&event) {
                    failure.get_or_insert(error);
                }
            }
        }
        if let Some(error) = failure {
            create_logger("chats:registry")
                .warn(&format!("Handoff authority notification failed: {error}"));
        }
        write
    }

    fn publish_handoff(
        &self,
        pending: &PendingHandoff,
        id: &ChatId,
        base: u64,
        mut update: Update,
        durability: RegistryDurability,
    ) -> Result<Vec<RegistryEvent>, RegistryError> {
        let confirmed = durability == RegistryDurability::Durable;
        if !pending.matches_owner(self) {
            return Err(stale_handoff().into());
        }
        let mut state = self.state.borrow_mut();
        let current = Rc::make_mut(&mut state.snapshot)
            .sessions
            .get_mut(id)
            .ok_or_else(stale_handoff)?;
        let before = current.entry.clone();
        let agent = &pending.intent.target.execution.agent_id;
        let selected = update
            .patch
            .agent_settings_by_id
            .take()
            .and_then(|mut settings| settings.shift_remove(agent))
            .ok_or_else(stale_handoff)?;
        let current = Rc::make_mut(current);
        update.apply(current);
        current
            .entry
            .agent_settings_by_id
            .insert(agent.clone(), selected);
        let events = update.events(id, &before, &current.entry);
        if !confirmed || !events.is_empty() {
            current.ownership = Rc::new(());
            state.ownership_revision += 1;
        }
        state.pending_paths.remove(id);
        let clean = state.revision == base;
        state.dirty();
        if confirmed {
            if state.unknown.remove(id) {
                state.ownership_revision += 1;
            }
            state.dirty = !clean;
        } else {
            state.unknown.insert(id.clone());
        }
        pending.confirmed.set(confirmed);
        Ok(events)
    }
}

pub(crate) fn stale_handoff() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "Agent handoff ownership changed.",
        409,
        false,
    )
}
