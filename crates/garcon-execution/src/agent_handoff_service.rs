use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    error::Error,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared, join_all},
};
use garcon_base::{
    event_loop::{EventLoopSteps, spawn_started},
    keyed_lock::{KeyedLock, LockAborted},
    log::{Logger, create_logger},
};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, DecideHandoff, HandoffBinding, HandoffConfirmationRequired,
        HandoffStatus,
    },
    agent_ownership_journal_format::{
        AgentHandoffIntent, HandoffSource, ResolvedAgentHandoffTarget,
        TranscriptWatermark as JournalWatermark,
    },
    carryover::{
        compaction::{CarryOverCompaction, CarryOverCompactionInput, CarryOverCompactionOperation},
        prepared_store::{PreparedCarryover, PreparedCarryoverStore},
    },
    registry_contracts::ChatRegistryEntry,
    store::ChatRegistry,
    token_fitting::carryover::CompactionDestination,
};
use garcon_contract::{
    chat_command_contracts::AgentHandoffRequest, chat_id::ChatId, error_codes::ErrorCode,
    executors::effective_executor_id,
};
use garcon_interface::domain_error::{DomainError, as_domain_error};
use garcon_js::{OptionalNullable, json};
use garcon_ledger::{
    contracts::{LedgerAgentSwitchDetail, LedgerRowData, TranscriptViewId, transcript_view_id},
    errors::{LedgerError, transcript_failure_metadata},
    projection::FrozenConversationDrafts,
    service::TranscriptLedgerService,
    store::{
        InitializeViewInput, LedgerAdmissionError, LedgerKey, LedgerPin, ProspectReservationError,
        ProspectiveLedger, TranscriptLedgerStore, TranscriptReadSignal, TranscriptWatermark,
    },
};
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionInput;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

use crate::{
    agent_handoff_target::{
        AgentHandoffTargetResolver, HandoffKind, ResolveHandoffTarget, assert_handoff_destination,
    },
    session_types::RunAgentTurnOptions,
    types::{
        DirectInputPreparation, DirectInputPreparationContext, DirectInputPreparationOperation,
        ExecutionOperationResult,
    },
};

const REQUEST_ATTEMPTS: usize = 3;
const HANDOFF_SHUTDOWN: &str = "Agent handoff service shut down";

#[cfg(test)]
mod tests;

mod continuation;
mod preparation;

pub(crate) use continuation::ContinuationLedgers;
use preparation::{HandoffPreparation, PlanningCancellation};

#[async_trait(?Send)]
pub trait HandoffRuntimePorts {
    async fn reopen_producer(&self, chat_id: &str) -> ExecutionOperationResult<()>;
    async fn on_committed(&self, chat_id: &str) -> ExecutionOperationResult<()>;
}

pub type DecideHandoffWork<'a> =
    Box<dyn FnOnce() -> LocalBoxFuture<'a, ExecutionOperationResult<AgentHandoffIntent>> + 'a>;

#[async_trait(?Send)]
pub trait HandoffDecisionGuard {
    fn cli_authority(&self) -> Option<garcon_interface::domain_error::AssertAuthority> {
        None
    }

    async fn decide(
        &self,
        work: DecideHandoffWork<'_>,
    ) -> ExecutionOperationResult<AgentHandoffIntent>;
}

pub struct HandoffPreparationInput {
    pub chat_id: ChatId,
    pub client_request_id: String,
    pub handoff: AgentHandoffRequest,
    pub source: ChatRegistryEntry,
    pub target: ResolvedAgentHandoffTarget,
    pub command: Option<String>,
    pub guard_decision: Option<Rc<dyn HandoffDecisionGuard>>,
}

pub struct AgentHandoffOptions {
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub registry: Rc<ChatRegistry>,
    pub resolver: AgentHandoffTargetResolver,
    pub ownership: Rc<AgentOwnershipJournal>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub store: Rc<TranscriptLedgerStore>,
    pub carryover: Rc<dyn CarryOverCompaction>,
    pub prepared: Rc<PreparedCarryoverStore>,
    pub runtime: Rc<dyn HandoffRuntimePorts>,
    pub new_ownership_epoch: Option<Rc<dyn Fn() -> String>>,
}

type Attempt = Shared<LocalBoxFuture<'static, ()>>;

pub struct AgentHandoffService {
    deps: AgentHandoffOptions,
    recoveries: RefCell<HashMap<String, Rc<Recovery>>>,
    preparations: RefCell<HashMap<ChatId, Rc<PlanningCancellation>>>,
    shutdown: CancellationToken,
    tasks: TaskTracker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RecoveryStep {
    LedgerBoundary,
    Registry,
    Journal,
    Producer,
    Fenced,
}

impl RecoveryStep {
    fn label(self) -> &'static str {
        match self {
            Self::LedgerBoundary => "ledger boundary recovery",
            Self::Registry => "registry recovery",
            Self::Journal => "journal recovery",
            Self::Producer => "producer recovery",
            Self::Fenced => "fenced",
        }
    }
}

struct Recovery {
    binding: HandoffBinding,
    key: LedgerKey,
    active: RefCell<Option<Attempt>>,
    intent: AgentHandoffIntent,
    step: Cell<RecoveryStep>,
    scheduled: Cell<bool>,
    stop: CancellationToken,
}

#[derive(Debug, thiserror::Error)]
#[error("Durable agent-switch boundary conflicts with the pending handoff for {0}")]
struct HandoffBoundaryCorruption(String);

#[derive(Debug, thiserror::Error)]
#[error("{failure}")]
struct HandoffStepRetryLimitError {
    failure: String,
}

impl AgentHandoffService {
    pub fn new(deps: AgentHandoffOptions) -> Rc<Self> {
        Rc::new(Self {
            deps,
            recoveries: RefCell::default(),
            preparations: RefCell::default(),
            shutdown: CancellationToken::new(),
            tasks: TaskTracker::new(),
        })
    }

    pub(crate) fn shutdown_signal(&self) -> CancellationToken {
        self.shutdown.child_token()
    }

    pub fn shutdown(&self) {
        let preparations = std::mem::take(&mut *self.preparations.borrow_mut());
        for planning in preparations.into_values() {
            planning.cancel(HANDOFF_SHUTDOWN);
        }
        self.shutdown.cancel();
        self.recoveries.borrow_mut().clear();
    }

    pub fn cancel_preparation(&self, chat_id: &str) {
        if let Some(planning) = self.preparations.borrow().get(chat_id) {
            planning.cancel("Turn interrupted by the user");
        }
    }

    pub async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    pub(crate) async fn resolve_selection(
        &self,
        input: ResolveHandoffTarget<'_>,
        kind: HandoffKind,
    ) -> ExecutionOperationResult<ResolvedAgentHandoffTarget> {
        self.deps.resolver.resolve_selection(input, kind).await
    }

    pub async fn resolve_target(
        &self,
        input: ResolveHandoffTarget<'_>,
    ) -> ExecutionOperationResult<ResolvedAgentHandoffTarget> {
        self.deps.resolver.resolve(input).await
    }

    pub fn create_preparation(
        self: &Rc<Self>,
        input: HandoffPreparationInput,
    ) -> ExecutionOperationResult<Rc<dyn DirectInputPreparation>> {
        Ok(Rc::new(HandoffPreparation {
            service: self.clone(),
            operation_id: operation_id(&input.chat_id, &input.client_request_id),
            submitted_target_hash: target_hash(&input.handoff)?,
            input,
        }))
    }

    pub(crate) fn has_pending(&self, chat: &str) -> bool {
        self.deps.ownership.has_pending(chat)
    }

    pub(crate) fn pending_request(
        &self,
        chat: &str,
        request: &str,
    ) -> ExecutionOperationResult<Option<AgentHandoffIntent>> {
        if !self.has_pending(chat) {
            return Ok(None);
        }
        self.deps
            .ownership
            .find_handoff(chat, request)
            .map(Some)
            .ok_or_else(|| DomainError::new_ownership_transfer_pending().into())
    }

    pub(crate) async fn resume_handoff(
        self: &Rc<Self>,
        intent: AgentHandoffIntent,
    ) -> ExecutionOperationResult<()> {
        let chat = intent.chat_id.clone();
        self.roll_forward(intent).await?;
        self.notify_committed(&chat).await;
        Ok(())
    }

    pub async fn recover_pending_handoffs(self: &Rc<Self>) {
        if self.shutdown.is_cancelled() {
            return;
        }
        join_all(
            self.deps
                .ownership
                .pending_handoffs()
                .into_iter()
                .map(|intent| async move {
                    let chat = &intent.chat_id;
                    match self.ensure_recovery(&intent, RecoveryStep::LedgerBoundary) {
                        Ok(recovery) => self.recover(recovery, 0).await,
                        Err(error) => warn_handoff_failure(
                            chat,
                            RecoveryStep::LedgerBoundary.label(),
                            None,
                            error.as_ref(),
                        ),
                    }
                }),
        )
        .await;
    }

    fn capture_recovery(
        &self,
        intent: &AgentHandoffIntent,
        step: RecoveryStep,
    ) -> ExecutionOperationResult<Rc<Recovery>> {
        Ok(Rc::new(Recovery {
            binding: self.deps.ownership.capture_handoff(intent)?,
            key: self.deps.store.capture_chat_key(&intent.chat_id)?,
            intent: intent.clone(),
            step: Cell::new(step),
            active: RefCell::default(),
            scheduled: Cell::new(false),
            stop: self.shutdown.child_token(),
        }))
    }

    fn ensure_recovery(
        &self,
        intent: &AgentHandoffIntent,
        step: RecoveryStep,
    ) -> ExecutionOperationResult<Rc<Recovery>> {
        if let Some(current) = self.recoveries.borrow().get(&intent.operation_id)
            && matches!(current.binding.status(), HandoffStatus::Pending(_))
        {
            return Ok(current.clone());
        }
        let recovery = self.capture_recovery(intent, step)?;
        self.track_recovery(&recovery);
        Ok(recovery)
    }

    fn track_recovery(&self, recovery: &Rc<Recovery>) {
        if let Some(previous) = self
            .recoveries
            .borrow_mut()
            .insert(recovery.intent.operation_id.clone(), recovery.clone())
        {
            previous.stop.cancel();
        }
    }

    async fn roll_forward(
        self: &Rc<Self>,
        intent: AgentHandoffIntent,
    ) -> ExecutionOperationResult<()> {
        let recovery = self.capture_recovery(&intent, RecoveryStep::LedgerBoundary)?;
        let previous = self.recoveries.borrow().get(&intent.operation_id).cloned();
        if let Some(previous) = previous {
            if previous.step.get() == RecoveryStep::Fenced
                && matches!(previous.binding.status(), HandoffStatus::Pending(_))
            {
                return Err(HandoffBoundaryCorruption(intent.chat_id).into());
            }
            self.retire_recovery(&previous);
            previous.stop.cancel();
        }
        let mut failures = HashMap::new();
        loop {
            self.check_shutdown()?;
            let step = recovery.step.get();
            match self.execute_step(&recovery).await {
                Ok(None) => return Ok(()),
                Ok(Some(RecoveryStep::Fenced)) => {
                    return Err(DomainError::new_ownership_transfer_pending().into());
                }
                Ok(Some(next)) => recovery.step.set(next),
                Err(error) => {
                    self.check_shutdown()?;
                    if error.is::<HandoffBoundaryCorruption>() {
                        recovery.step.set(RecoveryStep::Fenced);
                        self.track_recovery(&recovery);
                        return Err(error);
                    }
                    let attempt = failures.entry(step).or_insert(0);
                    *attempt += 1;
                    warn_handoff_failure(
                        &intent.chat_id,
                        step.label(),
                        Some(*attempt),
                        error.as_ref(),
                    );
                    if *attempt == REQUEST_ATTEMPTS {
                        self.track_recovery(&recovery);
                        self.schedule(recovery, 0);
                        let failure = format!(
                            "Decided handoff step exceeded its request retry budget: {}",
                            step.label()
                        );
                        return Err(DomainError::new_ownership_transfer_pending()
                            .with_cause(Box::new(HandoffStepRetryLimitError { failure }))
                            .into());
                    }
                    tokio::select! {
                        () = self.shutdown.cancelled() => return self.check_shutdown(),
                        () = tokio::time::sleep(retry_delay(*attempt - 1)) => {},
                    }
                }
            }
        }
    }

    async fn recover(self: &Rc<Self>, recovery: Rc<Recovery>, retry: usize) {
        if recovery.stop.is_cancelled() {
            return;
        }
        let running = recovery.active.borrow().clone();
        if let Some(active) = running {
            active.await;
            return;
        }
        if recovery.step.get() == RecoveryStep::Fenced || recovery.scheduled.get() {
            return;
        }
        let (done, wait) = tokio::sync::oneshot::channel();
        let active = async {
            let _ = wait.await;
        }
        .boxed_local()
        .shared();
        recovery.active.replace(Some(active.clone()));
        let service = self.clone();
        spawn_started(self.tasks.track_future(async move {
            let _ = service
                .deps
                .chat_mutation_lock
                .run_exclusive(
                    &format!("chat:{}", recovery.intent.chat_id),
                    || service.attempt_recovery(&recovery, retry),
                    Some(&recovery.stop),
                )
                .await;
            recovery.active.take();
            let _ = done.send(());
        }));
        active.await;
    }

    fn retire_recovery(&self, recovery: &Rc<Recovery>) {
        let id = &recovery.intent.operation_id;
        let mut tracked = self.recoveries.borrow_mut();
        if tracked
            .get(id)
            .is_some_and(|current| Rc::ptr_eq(current, recovery))
        {
            tracked.remove(id);
        }
    }

    async fn attempt_recovery(self: &Rc<Self>, recovery: &Rc<Recovery>, retry: usize) {
        let intent = &recovery.intent;
        while !recovery.stop.is_cancelled() {
            match self.execute_step(recovery).await {
                Ok(Some(RecoveryStep::Fenced)) => {
                    recovery.step.set(RecoveryStep::Fenced);
                    self.retire_recovery(recovery);
                    return;
                }
                Ok(Some(next)) => recovery.step.set(next),
                Ok(None) => {
                    self.retire_recovery(recovery);
                    self.notify_committed(&intent.chat_id).await;
                    return;
                }
                Err(error) => {
                    if !self.can_recover(recovery) {
                        recovery.step.set(RecoveryStep::Fenced);
                        self.retire_recovery(recovery);
                        return;
                    }
                    let corrupt = error.is::<HandoffBoundaryCorruption>();
                    let code = if corrupt {
                        "HANDOFF_BOUNDARY_CORRUPT"
                    } else {
                        "HANDOFF_RECOVERY_FAILED"
                    };
                    create_logger("agents:handoff").warn(&format!(
                        "Pending handoff {} recovery attempt {} failed: {code}",
                        intent.operation_id,
                        retry + 1
                    ));
                    if corrupt {
                        recovery.step.set(RecoveryStep::Fenced);
                    } else if !recovery.stop.is_cancelled() {
                        self.schedule(recovery.clone(), retry);
                    }
                    return;
                }
            }
        }
    }

    fn schedule(self: &Rc<Self>, recovery: Rc<Recovery>, retry: usize) {
        if recovery.stop.is_cancelled() || recovery.scheduled.replace(true) {
            return;
        }
        let service = Rc::downgrade(self);
        self.tasks.spawn_local(async move {
            tokio::select! {
                () = recovery.stop.cancelled() => return,
                () = tokio::time::sleep(retry_delay(retry)) => {},
            }
            recovery.scheduled.set(false);
            if let Some(service) = service.upgrade() {
                let current = recovery.active.borrow().clone();
                if let Some(current) = current {
                    current.await;
                }
                service.recover(recovery, retry.saturating_add(1)).await;
            }
        });
    }

    fn can_recover(&self, recovery: &Recovery) -> bool {
        let intent = &recovery.intent;
        let chat = &intent.chat_id;
        if self.deps.store.capture_chat_key(chat).as_ref().ok() != Some(&recovery.key) {
            return false;
        }
        match recovery.binding.status() {
            HandoffStatus::Pending(_) => recovery.step.get() != RecoveryStep::Producer,
            HandoffStatus::Displaced => false,
            HandoffStatus::Discharged => {
                let target = &intent.target.execution;
                recovery.step.get() != RecoveryStep::LedgerBoundary
                    && !self.has_pending(chat)
                    && self.deps.registry.get_chat(chat).is_some_and(|entry| {
                        entry.agent_ownership_epoch == intent.target.agent_ownership_epoch
                            && entry.agent_id == target.agent_id
                            && effective_executor_id(entry.executor_id.as_deref())
                                == effective_executor_id(target.executor_id.as_deref())
                    })
            }
        }
    }

    async fn execute_step(
        &self,
        recovery: &Recovery,
    ) -> ExecutionOperationResult<Option<RecoveryStep>> {
        if !self.can_recover(recovery) {
            return Ok(Some(RecoveryStep::Fenced));
        }
        let chat = &recovery.intent.chat_id;
        Ok(Some(match recovery.step.get() {
            RecoveryStep::LedgerBoundary => {
                self.deps.ledger.close_producer(chat)?;
                self.install_boundary(recovery).await?;
                RecoveryStep::Registry
            }
            RecoveryStep::Registry | RecoveryStep::Journal
                if matches!(recovery.binding.status(), HandoffStatus::Discharged) =>
            {
                RecoveryStep::Producer
            }
            RecoveryStep::Registry => {
                recovery.binding.apply().await?;
                RecoveryStep::Journal
            }
            RecoveryStep::Journal => {
                if let Err(error) = recovery.binding.complete().await {
                    if error.is::<HandoffConfirmationRequired>() {
                        recovery.step.set(RecoveryStep::Registry);
                    }
                    return Err(error);
                }
                RecoveryStep::Producer
            }
            RecoveryStep::Producer => {
                let _writer = self.probe_handoff_writer(&recovery.key).await?;
                self.check_shutdown()?;
                if !self.can_recover(recovery) {
                    return Ok(Some(RecoveryStep::Fenced));
                }
                self.deps.runtime.reopen_producer(chat).await?;
                if !self.can_recover(recovery) {
                    return Ok(Some(RecoveryStep::Fenced));
                }
                return Ok(None);
            }
            RecoveryStep::Fenced => RecoveryStep::Fenced,
        }))
    }

    #[cfg(feature = "test-support")]
    pub async fn apply_pending_boundary_for_test(
        &self,
        chat_id: &str,
        client_request_id: &str,
    ) -> ExecutionOperationResult<()> {
        let intent = self
            .deps
            .ownership
            .find_handoff(chat_id, client_request_id)
            .ok_or("No persisted handoff intent for the boundary test")?;
        self.apply_ledger_boundary(&intent).await
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn apply_ledger_boundary(
        &self,
        intent: &AgentHandoffIntent,
    ) -> ExecutionOperationResult<()> {
        let recovery = self.capture_recovery(intent, RecoveryStep::LedgerBoundary)?;
        self.install_boundary(&recovery).await
    }

    async fn install_boundary(&self, recovery: &Recovery) -> ExecutionOperationResult<()> {
        let intent = &recovery.intent;
        let chat = &intent.chat_id;
        let _writer = self.probe_handoff_writer(&recovery.key).await?;
        if !self.can_recover(recovery) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        let view = transcript_view_id(&intent.watermark.view_id)?;
        let target = &intent.target.execution;
        let from_executor = effective_executor_id(intent.source.executor_id.as_deref());
        let to_executor = effective_executor_id(target.executor_id.as_deref());
        let mut marker = None;
        let mut conflicting = false;
        self.deps
            .store
            .scan_rows_after(chat, &view, intent.watermark.ordinal, |row| {
                if let LedgerRowData::AgentSwitch { detail } = row.data {
                    if marker.is_some()
                        || detail.from_agent_id != intent.source.agent_id
                        || detail.to_agent_id != target.agent_id
                        || effective_executor_id(detail.from_executor_id.as_deref())
                            != from_executor
                        || effective_executor_id(detail.to_executor_id.as_deref()) != to_executor
                        || detail.to_model.as_ref() != Some(&target.model)
                    {
                        conflicting = true;
                    } else {
                        marker = Some(row.ordinal);
                    }
                }
            })
            .await?;
        self.check_shutdown()?;
        if !self.can_recover(recovery) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        if conflicting {
            return Err(HandoffBoundaryCorruption(chat.clone()).into());
        }
        let marker = match marker {
            None => {
                self.deps
                    .ledger
                    .append_agent_switch(
                        chat,
                        &view,
                        LedgerAgentSwitchDetail {
                            from_executor_id: Some(from_executor),
                            to_executor_id: Some(to_executor),
                            from_agent_id: intent.source.agent_id.clone(),
                            to_agent_id: target.agent_id.clone(),
                            from_model: self.deps.registry.get_chat(chat).map(|entry| entry.model),
                            to_model: Some(target.model.clone()),
                        },
                    )?
                    .ordinal
            }
            Some(ordinal) => {
                if self
                    .deps
                    .store
                    .current_view(chat)?
                    .is_some_and(|current| current.content_start_ordinal == ordinal + 1)
                {
                    return Ok(());
                }
                ordinal
            }
        };
        self.deps
            .store
            .advance_content_start(chat, &view, marker + 1)?;
        Ok(())
    }

    #[cfg(test)]
    fn is_pending(&self, intent: &AgentHandoffIntent) -> bool {
        self.deps
            .ownership
            .find_handoff(&intent.chat_id, &intent.client_request_id)
            .is_some_and(|current| current.operation_id == intent.operation_id)
    }

    async fn pin_handoff_writer(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<(LedgerKey, LedgerPin)> {
        let key = self.deps.store.capture_chat_key(chat)?;
        let pin = self.probe_handoff_writer(&key).await?;
        Ok((key, pin))
    }

    async fn probe_handoff_writer(&self, key: &LedgerKey) -> ExecutionOperationResult<LedgerPin> {
        let pin = self
            .deps
            .store
            .probe_existing_writable_pinned(key)
            .await?
            .ok_or_else(|| LedgerError::ViewNotInitialized {
                chat_id: key.chat_id().into(),
            })?;
        Ok(pin)
    }

    fn check_shutdown(&self) -> ExecutionOperationResult<()> {
        if self.shutdown.is_cancelled() {
            return Err(HANDOFF_SHUTDOWN.into());
        }
        Ok(())
    }

    async fn notify_committed(&self, chat_id: &str) {
        if let Err(error) = self.deps.runtime.on_committed(chat_id).await {
            warn_handoff_failure(chat_id, "notify-committed", None, error.as_ref());
        }
    }
}

fn warn_handoff_failure(
    chat_id: &str,
    stage: &str,
    attempt: Option<usize>,
    error: &(dyn Error + 'static),
) {
    let metadata = transcript_failure_metadata(error);
    create_logger("agents:handoff").warn(&format!(
        "Agent handoff failed: chatId={chat_id} stage={stage} attempt={attempt:?} class={} code={}",
        metadata.name,
        metadata.code.unwrap_or("UNKNOWN"),
    ));
}

fn retry_delay(attempt: usize) -> Duration {
    Duration::from_millis((25_u64 << attempt.min(6)).min(1000))
}

fn operation_id(chat: &ChatId, request: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(chat.as_str());
    digest.update([0_u8]);
    digest.update(request);
    format!("agent-handoff:{:x}", digest.finalize())
}

pub(crate) fn verify_replay(
    intent: &AgentHandoffIntent,
    handoff: &AgentHandoffRequest,
) -> ExecutionOperationResult<()> {
    verify_submission(
        intent,
        &target_hash(handoff)?,
        &handoff.expected_agent_ownership_epoch,
    )
}

fn verify_submission(
    intent: &AgentHandoffIntent,
    submitted_hash: &str,
    source_epoch: &str,
) -> ExecutionOperationResult<()> {
    if intent.submitted_target_hash != submitted_hash {
        return Err(DomainError::new(
            ErrorCode::IDEMPOTENCY_CONFLICT,
            "clientRequestId was reused with a different handoff target.",
            409,
            false,
        )
        .into());
    }
    if intent.source.agent_ownership_epoch != source_epoch {
        return Err(DomainError::new(
            ErrorCode::STALE_CHAT_OWNERSHIP,
            "The chat owner changed before this handoff was submitted.",
            409,
            false,
        )
        .into());
    }
    Ok(())
}

fn target_hash(handoff: &AgentHandoffRequest) -> Result<String, Box<dyn Error>> {
    let target = json::to_value(&handoff.target)?;
    let mut text = String::new();
    stable_json(&target, &mut text);
    Ok(format!("{:x}", Sha256::digest(text.as_bytes())))
}

fn stable_json(value: &Value, text: &mut String) {
    enum Part<'a> {
        Value(&'a Value),
        Key(&'a str),
        Delimiter(char),
    }

    let mut pending = vec![Part::Value(value)];
    while let Some(part) = pending.pop() {
        match part {
            Part::Value(Value::Object(map)) => {
                let mut fields: Vec<_> = map.iter().collect();
                fields.sort_unstable_by(|(left, _), (right, _)| {
                    left.encode_utf16().cmp(right.encode_utf16())
                });
                text.push('{');
                pending.push(Part::Delimiter('}'));
                for (index, (key, item)) in fields.into_iter().enumerate().rev() {
                    pending.push(Part::Value(item));
                    pending.push(Part::Delimiter(':'));
                    pending.push(Part::Key(key));
                    if index != 0 {
                        pending.push(Part::Delimiter(','));
                    }
                }
            }
            Part::Value(Value::Array(items)) => {
                text.push('[');
                pending.push(Part::Delimiter(']'));
                for (index, item) in items.iter().enumerate().rev() {
                    pending.push(Part::Value(item));
                    if index != 0 {
                        pending.push(Part::Delimiter(','));
                    }
                }
            }
            Part::Value(value) => text.push_str(&json::stringify(value)),
            Part::Key(key) => text.push_str(&json::stringify(&Value::String(key.into()))),
            Part::Delimiter(delimiter) => text.push(delimiter),
        }
    }
}

pub fn resolved_run_options(target: &ResolvedAgentHandoffTarget) -> RunAgentTurnOptions {
    RunAgentTurnOptions {
        model: Some(target.model.clone()),
        api_provider_id: OptionalNullable::from(
            target.api_provider_id.as_deref().map(str::to_owned),
        ),
        model_endpoint_id: OptionalNullable::from(
            target.model_endpoint_id.as_deref().map(str::to_owned),
        ),
        model_protocol: OptionalNullable::from(target.model_protocol),
        permission_mode: Some(target.permission_mode),
        thinking_mode: Some(target.thinking_mode),
        agent_settings: Some(target.agent_settings.clone()),
        ..Default::default()
    }
}
