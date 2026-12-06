//! Prepares a handoff, then rolls its durable decision forward in order.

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
    domain_error::{DomainError, as_domain_error},
    event_loop::{EventLoopSteps, spawn_started},
    keyed_lock::LockAborted,
    log::{Logger, create_logger},
};
use garcon_chats::{
    agent_ownership_journal::{AgentOwnershipJournal, DecideHandoff, matches_handoff_target},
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
    chat_command_contracts::AgentHandoffRequest, error_codes::ErrorCode,
    executors::effective_executor_id,
};
use garcon_js::{OptionalNullable, json};
use garcon_ledger::{
    contracts::{LedgerAgentSwitchDetail, LedgerRowData, TranscriptViewId, transcript_view_id},
    errors::LedgerError,
    projection::frozen_conversation_drafts,
    service::TranscriptLedgerService,
    store::{
        InitializeViewInput, LedgerAdmissionError, LedgerKey, LedgerPin, ProspectiveLedger,
        TranscriptLedgerStore, TranscriptReadSignal, TranscriptWatermark,
    },
};
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionInput;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

use crate::{
    agent_handoff_target::{
        AgentHandoffTargetResolver, ResolveHandoffTarget, assert_handoff_destination,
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

#[async_trait(?Send)]
pub trait HandoffRuntimePorts {
    /// The handoff service holds the exact existing writer pin in managed mode.
    async fn reopen_producer(&self, chat_id: &str) -> ExecutionOperationResult<()>;
    async fn on_committed(&self, chat_id: &str) -> ExecutionOperationResult<()>;
}

pub type DecideHandoffWork<'a> =
    Box<dyn FnOnce() -> LocalBoxFuture<'a, ExecutionOperationResult<AgentHandoffIntent>> + 'a>;

#[async_trait(?Send)]
pub trait HandoffDecisionGuard {
    async fn decide(
        &self,
        work: DecideHandoffWork<'_>,
    ) -> ExecutionOperationResult<AgentHandoffIntent>;
}

pub struct HandoffPreparationInput {
    pub chat_id: String,
    pub client_request_id: String,
    pub handoff: AgentHandoffRequest,
    pub source: ChatRegistryEntry,
    pub target: ResolvedAgentHandoffTarget,
    pub command: Option<String>,
    pub guard_decision: Option<Rc<dyn HandoffDecisionGuard>>,
}

pub struct AgentHandoffOptions {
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
    attempts: RefCell<HashMap<String, Attempt>>,
    preparations: RefCell<HashMap<String, Rc<PlanningCancellation>>>,
    shutdown: CancellationToken,
    tasks: TaskTracker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    intent: AgentHandoffIntent,
    step: Cell<RecoveryStep>,
    scheduled: Cell<bool>,
    stop: CancellationToken,
}

struct PlanningCancellation {
    token: CancellationToken,
    reason: Cell<Option<&'static str>>,
}

impl PlanningCancellation {
    fn cancel(&self, reason: &'static str) {
        if !self.token.is_cancelled() {
            self.reason.set(Some(reason));
            self.token.cancel();
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Durable agent-switch boundary conflicts with the pending handoff for {0}")]
struct HandoffBoundaryCorruption(String);

pub(crate) struct ContinuationLedgers {
    source: LedgerKey,
    pub(crate) target: ProspectiveLedger,
}

fn continuation_collision(target: &str) -> Box<dyn Error> {
    DomainError::new(
        ErrorCode::IDEMPOTENCY_CONFLICT,
        format!("Session already exists: {target}"),
        409,
        false,
    )
    .into()
}

impl AgentHandoffService {
    pub fn new(deps: AgentHandoffOptions) -> Rc<Self> {
        Rc::new(Self {
            deps,
            recoveries: RefCell::default(),
            attempts: RefCell::default(),
            preparations: RefCell::default(),
            shutdown: CancellationToken::new(),
            tasks: TaskTracker::new(),
        })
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

    /// After shutdown cancels recovery, waits for retry timers and active steps.
    pub async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    pub(crate) async fn reserve_continuation_ledgers(
        &self,
        source: &str,
        target: &str,
    ) -> ExecutionOperationResult<Option<ContinuationLedgers>> {
        if !self.deps.ledger.has_managed_lifecycle() {
            return Ok(None);
        }
        let source = self.deps.store.capture_chat_key(source)?;
        let target = self
            .deps
            .store
            .reserve_prospective_chat(target)
            .await
            .map_err(|error| match error.downcast_ref::<LedgerAdmissionError>() {
                Some(
                    LedgerAdmissionError::AlreadyRegistered
                    | LedgerAdmissionError::Retired
                    | LedgerAdmissionError::CheckoutBusy,
                ) => continuation_collision(target),
                _ => error,
            })?;
        if let Some(pin) = self.deps.store.probe_existing_pinned(target.key()).await?
            && self
                .deps
                .store
                .current_view_for_pin(target.key(), &pin)?
                .is_some()
        {
            return Err(continuation_collision(target.key().chat_id()));
        }
        Ok(Some(ContinuationLedgers { source, target }))
    }

    pub(crate) async fn seed_continuation_ledger(
        &self,
        source: &str,
        target: &str,
        ledgers: Option<&ContinuationLedgers>,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> ExecutionOperationResult<(TranscriptWatermark, TranscriptViewId)> {
        let store = &self.deps.store;
        if ledgers.is_none() && store.current_view(target)?.is_some() {
            return Err(continuation_collision(target));
        }
        let source_pin = match ledgers {
            Some(ledgers) => Some(
                store
                    .probe_existing_pinned(&ledgers.source)
                    .await?
                    .ok_or_else(|| LedgerError::ViewNotInitialized {
                        chat_id: source.into(),
                    })?,
            ),
            None => None,
        };
        let watermark = store.high_watermark(source)?;
        let rows = store.rows_through(source, &watermark).await?;
        let mut drafts = Vec::new();
        let mut steps = EventLoopSteps::new("handoff:freeze-continuation");
        for batch in rows.chunks(64) {
            if let Some(signal) = signal {
                signal.check()?;
            }
            drafts.extend(frozen_conversation_drafts(batch));
            steps.next().await;
        }
        drop(source_pin);
        if let Some(signal) = signal {
            signal.check()?;
        }
        let seed = InitializeViewInput {
            view_id: None,
            content_start_ordinal: drafts.len() as u64 + 1,
            rows: &drafts,
        };
        let result = match ledgers {
            Some(ledgers) => store.seed_current_view(ledgers.target.key(), seed).await,
            None => store.seed_current_view_unmanaged(target, seed).await,
        };
        let view = match result {
            Ok(view) => view,
            Err(error) => {
                if ledgers.is_some() || !self.deps.registry.has_chat(target) {
                    self.discard_continuation_ledger(target, ledgers).await;
                }
                return Err(error);
            }
        };
        Ok((watermark, view.view_id))
    }

    pub(crate) async fn discard_continuation_ledger(
        &self,
        chat_id: &str,
        ledgers: Option<&ContinuationLedgers>,
    ) {
        if let Err(cleanup) = self.delete_continuation_ledger(chat_id, ledgers).await {
            create_logger("agents:handoff").warn(&format!(
                "Failed to remove the continuation ledger for {chat_id}: {cleanup}"
            ));
        }
    }

    async fn delete_continuation_ledger(
        &self,
        chat_id: &str,
        ledgers: Option<&ContinuationLedgers>,
    ) -> ExecutionOperationResult<()> {
        if let Some(ledgers) = ledgers {
            return self.deps.store.delete_chat(ledgers.target.key()).await;
        }
        self.deps.ledger.close_chat(chat_id)?;
        self.deps.store.delete_chat_unmanaged(chat_id)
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

    pub async fn recover_pending_handoffs(self: &Rc<Self>) {
        if self.shutdown.is_cancelled() {
            return;
        }
        join_all(
            self.deps
                .ownership
                .pending_handoffs()
                .into_iter()
                .map(|intent| {
                    let recovery = self.ensure_recovery(intent, RecoveryStep::LedgerBoundary);
                    async move {
                        self.recover(recovery, 0).await;
                    }
                }),
        )
        .await;
    }

    async fn roll_forward(
        self: &Rc<Self>,
        intent: AgentHandoffIntent,
    ) -> ExecutionOperationResult<()> {
        if let Some(recovery) = self.recoveries.borrow_mut().remove(&intent.operation_id) {
            recovery.stop.cancel();
        }
        self.deps.ledger.close_producer(&intent.chat_id)?;
        for step in [
            RecoveryStep::LedgerBoundary,
            RecoveryStep::Registry,
            RecoveryStep::Journal,
            RecoveryStep::Producer,
        ] {
            for attempt in 0..REQUEST_ATTEMPTS {
                self.check_shutdown()?;
                match self.execute_step(&intent, step, false).await {
                    Ok(_) => break,
                    Err(error) => {
                        self.check_shutdown()?;
                        if error.is::<HandoffBoundaryCorruption>() {
                            return Err(error);
                        }
                        create_logger("agents:handoff").warn(&format!(
                            "Decided handoff step will be retried: {}, attempt {}: {error}",
                            step.label(),
                            attempt + 1
                        ));
                        if attempt + 1 == REQUEST_ATTEMPTS {
                            let recovery = self.ensure_recovery(intent, step);
                            self.schedule(recovery, 0);
                            let failure = format!(
                                "Decided handoff step exceeded its request retry budget: {}",
                                step.label()
                            );
                            return Err(DomainError::new_ownership_transfer_pending()
                                .with_cause(Box::new(HandoffStepRetryLimitError {
                                    failure,
                                    cause: error,
                                }))
                                .into());
                        }
                        tokio::select! {
                            () = self.shutdown.cancelled() => return self.check_shutdown(),
                            () = tokio::time::sleep(retry_delay(attempt)) => {},
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn ensure_recovery(&self, intent: AgentHandoffIntent, step: RecoveryStep) -> Rc<Recovery> {
        self.recoveries
            .borrow_mut()
            .entry(intent.operation_id.clone())
            .or_insert_with(|| {
                Rc::new(Recovery {
                    intent,
                    step: Cell::new(step),
                    scheduled: Cell::new(false),
                    stop: self.shutdown.child_token(),
                })
            })
            .clone()
    }

    async fn recover(self: &Rc<Self>, recovery: Rc<Recovery>, retry: usize) {
        if recovery.stop.is_cancelled() {
            return;
        }
        let id = recovery.intent.operation_id.clone();
        let running = self.attempts.borrow().get(&id).cloned();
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
        self.attempts
            .borrow_mut()
            .insert(id.clone(), active.clone());
        let service = self.clone();
        spawn_started(self.tasks.track_future(async move {
            service.attempt_recovery(&recovery, retry).await;
            service.attempts.borrow_mut().remove(&id);
            let _ = done.send(());
        }));
        active.await;
    }

    async fn attempt_recovery(self: &Rc<Self>, recovery: &Rc<Recovery>, retry: usize) {
        let intent = &recovery.intent;
        while !recovery.stop.is_cancelled() {
            let step = recovery.step.get();
            if step == RecoveryStep::Fenced {
                return;
            }
            let boundary_displaced =
                || step == RecoveryStep::LedgerBoundary && !self.is_pending(intent);
            if boundary_displaced() {
                recovery.step.set(RecoveryStep::Fenced);
                return;
            }
            match self.execute_step(intent, step, true).await {
                Ok(Some(next)) => recovery.step.set(next),
                Ok(None) => {
                    if !recovery.stop.is_cancelled() {
                        self.recoveries.borrow_mut().remove(&intent.operation_id);
                    }
                    self.notify_committed(&intent.chat_id).await;
                    return;
                }
                Err(error) => {
                    if boundary_displaced() {
                        recovery.step.set(RecoveryStep::Fenced);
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
                let current = service
                    .attempts
                    .borrow()
                    .get(&recovery.intent.operation_id)
                    .cloned();
                if let Some(current) = current {
                    current.await;
                }
                service.recover(recovery, retry.saturating_add(1)).await;
            }
        });
    }

    async fn execute_step(
        &self,
        intent: &AgentHandoffIntent,
        step: RecoveryStep,
        recovering: bool,
    ) -> ExecutionOperationResult<Option<RecoveryStep>> {
        Ok(Some(match step {
            RecoveryStep::LedgerBoundary => {
                if recovering {
                    self.deps.ledger.close_producer(&intent.chat_id)?;
                }
                self.apply_ledger_boundary(intent).await?;
                RecoveryStep::Registry
            }
            RecoveryStep::Registry => {
                if recovering && !self.is_pending(intent) {
                    if matches_handoff_target(
                        self.deps.registry.get_chat(&intent.chat_id).as_ref(),
                        intent,
                    ) {
                        RecoveryStep::Producer
                    } else {
                        create_logger("agents:handoff").warn(&format!(
                            "Pending handoff recovery stopped after its intent disappeared: {}",
                            intent.operation_id
                        ));
                        RecoveryStep::Fenced
                    }
                } else {
                    self.deps
                        .ownership
                        .apply_handoff_decision(&intent.operation_id)
                        .await?;
                    RecoveryStep::Journal
                }
            }
            RecoveryStep::Journal => {
                let completed = if self.is_pending(intent) {
                    self.deps
                        .ownership
                        .complete_handoff(&intent.operation_id)
                        .await
                } else {
                    Ok(())
                };
                if let Err(error) = completed
                    && self.is_pending(intent)
                {
                    return Err(error);
                }
                RecoveryStep::Producer
            }
            RecoveryStep::Producer => {
                let matches_target = || {
                    matches_handoff_target(
                        self.deps.registry.get_chat(&intent.chat_id).as_ref(),
                        intent,
                    )
                };
                let managed = self.deps.store.uses_managed_residency();
                let writer = if managed && !matches_target() {
                    None
                } else {
                    self.pin_handoff_writer(&intent.chat_id).await?
                };
                if managed && (writer.is_none() || !matches_target()) {
                    if recovering {
                        return Ok(Some(RecoveryStep::Fenced));
                    }
                    return Err(LedgerAdmissionError::Retired.into());
                }
                self.deps.runtime.reopen_producer(&intent.chat_id).await?;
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

    async fn apply_ledger_boundary(
        &self,
        intent: &AgentHandoffIntent,
    ) -> ExecutionOperationResult<()> {
        let chat = &intent.chat_id;
        let _writer = self.pin_handoff_writer(chat).await?;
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
        if !self
            .deps
            .ownership
            .find_handoff(chat, &intent.client_request_id)
            .is_some_and(|current| {
                current.operation_id == intent.operation_id
                    && current.target.agent_ownership_epoch == intent.target.agent_ownership_epoch
            })
        {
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
            Some(ordinal) => ordinal,
        };
        self.deps
            .store
            .advance_content_start(chat, &view, marker + 1)?;
        Ok(())
    }

    fn is_pending(&self, intent: &AgentHandoffIntent) -> bool {
        self.deps
            .ownership
            .find_handoff(&intent.chat_id, &intent.client_request_id)
            .is_some_and(|current| current.operation_id == intent.operation_id)
    }

    async fn pin_handoff_writer(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<Option<(LedgerKey, LedgerPin)>> {
        if !self.deps.ledger.has_managed_lifecycle() {
            return Ok(None);
        }
        let key = self.deps.store.capture_chat_key(chat)?;
        let pin = self.probe_handoff_writer(&key).await?;
        Ok(Some((key, pin)))
    }

    async fn probe_handoff_writer(&self, key: &LedgerKey) -> ExecutionOperationResult<LedgerPin> {
        let pin = self
            .deps
            .store
            .probe_existing_pinned(key)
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
            create_logger("agents:handoff").warn(&format!(
                "Agent handoff notification failed for {chat_id}: {error}"
            ));
        }
    }
}

struct HandoffPreparation {
    service: Rc<AgentHandoffService>,
    operation_id: String,
    submitted_target_hash: String,
    input: HandoffPreparationInput,
}

enum ClosedProducer {
    Managed(LedgerKey),
    Unmanaged,
}

#[derive(Debug, thiserror::Error)]
#[error("{failure}")]
struct HandoffStepRetryLimitError {
    failure: String,
    #[source]
    cause: Box<dyn Error>,
}

#[async_trait(?Send)]
impl DirectInputPreparation for HandoffPreparation {
    fn operation(&self) -> DirectInputPreparationOperation {
        DirectInputPreparationOperation::AgentHandoff
    }

    async fn prepare(
        &self,
        context: DirectInputPreparationContext<'_>,
    ) -> ExecutionOperationResult<()> {
        self.service.check_shutdown()?;
        let decision_attempted = Cell::new(false);
        let mut closed_producer = None;
        let result = self
            .prepare_inner(&context, &decision_attempted, &mut closed_producer)
            .await;
        let Err(error) = result else { return Ok(()) };
        if as_domain_error(error.as_ref())
            .is_some_and(|error| error.code == ErrorCode::OWNERSHIP_TRANSFER_PENDING)
        {
            return Err(error);
        }
        if decision_attempted.get()
            && let Some(intent) = self.pending()
        {
            return self.complete_pending(intent).await;
        }
        if let Some(closed) = closed_producer {
            return Err(self.rollback_closed_producer(closed, error).await);
        }
        Err(error)
    }

    async fn compensate(&self) -> ExecutionOperationResult<()> {
        self.service.deps.prepared.discard(&self.input.chat_id);
        Ok(())
    }
}

impl HandoffPreparation {
    async fn rollback_closed_producer(
        &self,
        closed: ClosedProducer,
        primary: Box<dyn Error>,
    ) -> Box<dyn Error> {
        if let Err(reopen) = self.restore_source_producer(closed).await {
            create_logger("agents:handoff").warn(&format!(
                "Failed to restore source producer after handoff failure for {}: {reopen}",
                self.input.chat_id,
            ));
        }
        primary
    }

    async fn restore_source_producer(
        &self,
        closed: ClosedProducer,
    ) -> ExecutionOperationResult<()> {
        let _pin = match closed {
            ClosedProducer::Managed(key) => {
                let pin = self.service.probe_handoff_writer(&key).await?;
                self.require_source()?;
                Some(pin)
            }
            ClosedProducer::Unmanaged => None,
        };
        self.service
            .deps
            .runtime
            .reopen_producer(&self.input.chat_id)
            .await
    }

    fn pending(&self) -> Option<AgentHandoffIntent> {
        self.service
            .deps
            .ownership
            .find_handoff(&self.input.chat_id, &self.input.client_request_id)
    }

    async fn complete_pending(&self, intent: AgentHandoffIntent) -> ExecutionOperationResult<()> {
        if intent.submitted_target_hash != self.submitted_target_hash {
            return Err(DomainError::new(
                ErrorCode::IDEMPOTENCY_CONFLICT,
                "clientRequestId was reused with a different handoff target.",
                409,
                false,
            )
            .into());
        }
        self.service.roll_forward(intent).await?;
        self.service.notify_committed(&self.input.chat_id).await;
        Ok(())
    }

    async fn prepare_inner(
        &self,
        context: &DirectInputPreparationContext<'_>,
        decision_attempted: &Cell<bool>,
        closed_producer: &mut Option<ClosedProducer>,
    ) -> ExecutionOperationResult<()> {
        let deps = &self.service.deps;
        let input = &self.input;
        self.require_source()?;
        if let Some(intent) = self.pending() {
            return self.complete_pending(intent).await;
        }
        let chat = &input.chat_id;
        let target = &input.target;
        let check = || -> ExecutionOperationResult<()> {
            (context.assert_admission_active)()?;
            let integration = deps
                .resolver
                .integrations
                .require(&target.agent_id, target.executor_id.as_deref())?;
            assert_handoff_destination(&integration)
        };
        check()?;
        let writer = self.service.pin_handoff_writer(chat).await?;
        if writer.is_some() {
            self.require_source()?;
            check()?;
        }
        deps.ledger.close_producer(chat)?;
        *closed_producer = Some(
            writer
                .as_ref()
                .map_or(ClosedProducer::Unmanaged, |(key, _)| {
                    ClosedProducer::Managed(key.clone())
                }),
        );
        let watermark = deps.store.high_watermark(chat)?;
        let (checkpoint, verified_writer) = match writer {
            Some((key, pin)) => {
                // Drop the workflow pin immediately before the FULL reserves the slot.
                drop(pin);
                let checkpoint = deps
                    .store
                    .checkpoint_managed_for_handoff(&key, watermark.clone())
                    .await?;
                self.require_source()?;
                check()?;
                let pin = deps
                    .store
                    .probe_existing_pinned(&key)
                    .await?
                    .ok_or_else(|| LedgerError::ViewNotInitialized {
                        chat_id: chat.clone(),
                    })?;
                (checkpoint, Some(pin))
            }
            None => (deps.store.checkpoint_for_handoff(chat)?, None),
        };
        if checkpoint.view_id != watermark.view_id || checkpoint.ordinal != watermark.ordinal {
            return Err("Transcript changed while the handoff checkpoint was captured".into());
        }
        let outcome = if let Some(command) = input.command.as_deref() {
            let planning = Rc::new(PlanningCancellation {
                token: self.service.shutdown.child_token(),
                reason: Cell::new(None),
            });
            self.service
                .preparations
                .borrow_mut()
                .insert(chat.clone(), planning.clone());
            let _retire = PlanningGuard {
                service: &self.service,
                chat,
                planning: &planning,
            };
            let plan = async {
                let messages = deps
                    .ledger
                    .carryover_messages(
                        chat,
                        &HashSet::new(),
                        Some(TranscriptReadSignal::new(&planning.token)),
                    )
                    .await?;
                deps.carryover
                    .plan_for(CarryOverCompactionInput {
                        on_compaction_started: None,
                        operation: CarryOverCompactionOperation::AgentSwitch,
                        chat_id: chat,
                        messages: Arc::new(messages),
                        destination: CompactionDestination {
                            agent_id: target.agent_id.clone(),
                            model: target.model.clone(),
                            prompt: Some(command.into()),
                        },
                        signal: Some(&planning.token),
                    })
                    .await
            };
            tokio::pin!(plan);
            let result = tokio::select! {
                biased;
                () = context.signal.cancelled() => { planning.token.cancel(); let _ = plan.await; Err(LockAborted.into()) },
                result = &mut plan => result,
            };
            Some(result.map_err(|error| planning.reason.get().map_or(error, Into::into))?)
        } else {
            None
        };
        let decide = || async {
            self.require_source()?;
            check()?;
            if verified_writer.is_some() && deps.store.high_watermark(chat)? != watermark {
                return Err("Transcript changed after the handoff checkpoint".into());
            }
            deps.resolver
                .endpoint_resolver
                .resolve_selection(ModelSelectionInput {
                    executor_id: target.executor_id.as_deref(),
                    agent_id: Some(&target.agent_id),
                    model: &target.model,
                    api_provider_id: target.api_provider_id.as_deref(),
                    model_endpoint_id: target.model_endpoint_id.as_deref(),
                })?;
            decision_attempted.set(true);
            deps.ownership
                .decide_handoff(DecideHandoff {
                    operation_id: self.operation_id.clone(),
                    client_request_id: input.client_request_id.clone(),
                    submitted_target_hash: self.submitted_target_hash.clone(),
                    chat_id: chat.clone(),
                    source: HandoffSource {
                        executor_id: input.source.executor_id.clone(),
                        agent_id: input.source.agent_id.clone(),
                        agent_ownership_epoch: input.source.agent_ownership_epoch.clone(),
                    },
                    target: target.clone(),
                    target_agent_ownership_epoch: deps
                        .new_ownership_epoch
                        .as_ref()
                        .map_or_else(|| Uuid::new_v4().to_string(), |new| new()),
                    watermark: JournalWatermark {
                        view_id: watermark.view_id.as_str().into(),
                        ordinal: watermark.ordinal,
                    },
                })
                .await
        };
        let intent = match &input.guard_decision {
            Some(guard) => guard.decide(Box::new(|| decide().boxed_local())).await?,
            None => decide().await?,
        };
        drop(verified_writer);
        let epoch = intent.target.agent_ownership_epoch.clone();
        self.service.roll_forward(intent).await?;
        if let Some(result) = outcome {
            deps.prepared.deposit(PreparedCarryover {
                chat_id: chat.clone(),
                transcript_view_id: checkpoint.view_id.as_str().into(),
                target_agent_id: target.agent_id.clone(),
                target_executor_id: effective_executor_id(target.executor_id.as_deref()),
                target_ownership_epoch: epoch,
                client_request_id: input.client_request_id.clone(),
                result,
            });
        }
        self.service.notify_committed(chat).await;
        Ok(())
    }

    fn require_source(&self) -> ExecutionOperationResult<()> {
        let Some(current) = self.service.deps.registry.get_chat(&self.input.chat_id) else {
            return Err(DomainError::new(
                ErrorCode::CHAT_DELETED,
                "The chat was deleted.",
                404,
                false,
            )
            .into());
        };
        let source = &self.input.source;
        if current.agent_id != source.agent_id
            || current.agent_ownership_epoch != source.agent_ownership_epoch
            || effective_executor_id(current.executor_id.as_deref())
                != effective_executor_id(source.executor_id.as_deref())
        {
            return Err(DomainError::new(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The chat owner changed during handoff preparation.",
                409,
                false,
            )
            .into());
        }
        Ok(())
    }
}

struct PlanningGuard<'a> {
    service: &'a AgentHandoffService,
    chat: &'a str,
    planning: &'a Rc<PlanningCancellation>,
}

impl Drop for PlanningGuard<'_> {
    fn drop(&mut self) {
        let mut active = self.service.preparations.borrow_mut();
        if active
            .get(self.chat)
            .is_some_and(|value| Rc::ptr_eq(value, self.planning))
        {
            active.remove(self.chat);
        }
    }
}

fn retry_delay(attempt: usize) -> Duration {
    Duration::from_millis((25_u64 << attempt.min(6)).min(1000))
}

fn operation_id(chat: &str, request: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(chat);
    digest.update([0_u8]);
    digest.update(request);
    format!("agent-handoff:{:x}", digest.finalize())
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
        api_provider_id: OptionalNullable::from(target.api_provider_id.clone()),
        model_endpoint_id: OptionalNullable::from(target.model_endpoint_id.clone()),
        model_protocol: OptionalNullable::from(target.model_protocol),
        permission_mode: Some(target.permission_mode),
        thinking_mode: Some(target.thinking_mode),
        agent_settings: Some(target.agent_settings.clone()),
        ..Default::default()
    }
}
