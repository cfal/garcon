use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::{
    log::{Logger, create_logger},
    subscription::Subscription,
};
use garcon_contract::{
    executors::effective_executor_id,
    script::{ScriptStepReply, ScriptStepRequest},
    script_result::{ScriptOutcomeStored, ScriptResultStatus, ScriptReturnKind},
};
use garcon_execution::{
    agent_registry::AgentRegistry,
    managed_operation::{
        ManagedChatStart, ManagedDispatch, ManagedDispatchError, ManagedPointFork,
        ManagedSignalIntake, ManagedSignalScript, ManagedStopOutcome, ManagedTurnEvent,
        ManagedTurnKey,
        dispatch::ManagedOperations,
        observer::{
            ManagedPermissionWatch, ManagedTurnObserver, ManagedTurnWatch, ManagedWatchError,
        },
    },
};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_ledger::{contracts::transcript_view_id, store::LedgerKey};
use garcon_remote_client::{
    executor_manager::PinnedScriptWorker, operation_result::ExecutionOperationResult,
};
use tokio_util::sync::CancellationToken;

use super::ports::{ManagedExecution, SignalScriptExecutor, TurnEvents};

const SIGNAL_SCRIPT_DEADLINE_MS: f64 = 3_000.0;

pub(crate) struct ManagedExecutionAdapter {
    operations: Rc<ManagedOperations>,
    observer: Rc<ManagedTurnObserver>,
    registry: Rc<AgentRegistry>,
    scripts_enabled: Rc<dyn Fn() -> bool>,
    activities: Rc<garcon_chats::script_activities::ScriptActivityStore>,
}

impl ManagedExecutionAdapter {
    pub(crate) fn new(
        operations: Rc<ManagedOperations>,
        observer: Rc<ManagedTurnObserver>,
        registry: Rc<AgentRegistry>,
        scripts_enabled: Rc<dyn Fn() -> bool>,
        activities: Rc<garcon_chats::script_activities::ScriptActivityStore>,
    ) -> Self {
        Self {
            operations,
            observer,
            registry,
            scripts_enabled,
            activities,
        }
    }
}

#[async_trait(?Send)]
impl TurnEvents for ManagedTurnWatch {
    async fn next(&mut self) -> Option<ManagedTurnEvent> {
        ManagedTurnWatch::next(self).await
    }
}

#[async_trait(?Send)]
impl ManagedExecution for ManagedExecutionAdapter {
    fn watch(
        &self,
        turn: ManagedTurnKey,
        intake: ManagedSignalIntake,
        permissions: Option<ManagedPermissionWatch>,
    ) -> Result<Box<dyn TurnEvents>, ManagedWatchError> {
        Ok(Box::new(self.observer.watch_turn(
            turn,
            intake,
            permissions,
        )?))
    }

    fn signal_script_executor(&self, executor_id: &str) -> Option<Box<dyn SignalScriptExecutor>> {
        if !(self.scripts_enabled)() {
            return None;
        }
        let manager = &self.operations.start.manager;
        if !manager.is_script_ready(executor_id) {
            return None;
        }
        Some(Box::new(PinnedSignalExecutor {
            operations: self.operations.clone(),
            worker: manager.pin_script_worker(executor_id).ok()?,
            scripts_enabled: self.scripts_enabled.clone(),
        }))
    }

    fn start_signal_script(
        &self,
        occurrence: &ManagedSignalScript,
    ) -> (Option<LedgerKey>, Option<Subscription>) {
        let chat = occurrence.turn.chat_id.clone();
        let key = self
            .operations
            .start
            .transcript_store
            .capture_chat_key(chat.as_str())
            .ok();
        if occurrence.invocation_id.is_empty() {
            return (key, None);
        }
        let tool = garcon_contract::script_result::script_tool_id(&occurrence.invocation_id);
        let recorded =
            self.activities
                .record(garcon_chats::script_activities::ScriptActivityUpdate {
                    chat_id: occurrence.turn.chat_id.as_str(),
                    request_view_id: &occurrence.transcript_view_id,
                    request_ordinal: occurrence.request_ordinal,
                    tool_id: &tool,
                    phase: garcon_contract::script_permissions::ScriptActivityPhase::Running,
                    ownership_epoch: &occurrence.agent_ownership_epoch,
                    run_id: &occurrence.turn.turn_id,
                });
        let activities = self.activities.clone();
        (
            key,
            recorded.then(|| {
                Subscription::new(move || {
                    activities.remove(chat.as_str(), &tool);
                })
            }),
        )
    }

    async fn record_signal_script(
        &self,
        occurrence: &ManagedSignalScript,
        key: Option<LedgerKey>,
        status: ScriptResultStatus,
        code: Option<String>,
        cancel: &CancellationToken,
        shutdown: &CancellationToken,
    ) {
        let Some(key) = key else { return };
        let start = &self.operations.start;
        let chat_id = occurrence.turn.chat_id.as_str();
        if key.chat_id() != chat_id {
            return;
        }
        let Ok(view_id) = transcript_view_id(&occurrence.transcript_view_id) else {
            return;
        };
        let stored = ScriptOutcomeStored {
            invocation_id: Some(occurrence.invocation_id.clone()),
            request_view_id: occurrence.transcript_view_id.clone(),
            request_ordinal: occurrence.request_ordinal,
            status,
            return_kind: ScriptReturnKind::Silent,
            effect_count: 0,
            code,
            line: None,
            denial_cause: None,
            executor_id: Some(occurrence.executor_id.clone()),
            native_result_input: false,
        };
        let publication = crate::script_publication::ScriptPublication {
            lock: &start.support.chat_mutation_lock,
            store: &start.transcript_store,
            key: &key,
            view: &view_id,
            signal: cancel,
            shutdown,
        };
        let current = || {
            !start.ownership.has_pending(chat_id)
                && start.support.chats.get_chat(chat_id).is_some_and(|chat| {
                    effective_executor_id(chat.executor_id.as_deref()) == occurrence.executor_id
                        && chat.agent_ownership_epoch == occurrence.agent_ownership_epoch
                })
                && start
                    .transcript_service
                    .active_run_id(chat_id)
                    .is_none_or(|id| id == occurrence.turn.turn_id)
        };
        let append = || {
            start
                .transcript_service
                .append_script_outcome(chat_id, &view_id, &stored)
                .map(|_| ())
        };
        let result = if status == ScriptResultStatus::Unknown && cancel.is_cancelled() {
            publication.publish_now(current, append)
        } else {
            publication.publish(current, append).await
        };
        if let Err(error) = result {
            create_logger("workflow:signals").warn(&format!(
                "Workflow signal script in {chat_id} could not record its result: {error}"
            ));
        }
    }

    async fn start(
        &self,
        request: ManagedChatStart,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        self.operations.start_fresh(request).await
    }

    async fn fork(
        &self,
        request: ManagedPointFork,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        self.operations.start_point_fork(request).await
    }

    async fn stop(&self, turn: &ManagedTurnKey) -> ExecutionOperationResult<ManagedStopOutcome> {
        self.operations.stop(turn).await
    }

    async fn interrupt_review(
        &self,
        turn: &ManagedTurnKey,
    ) -> ExecutionOperationResult<ManagedStopOutcome> {
        self.registry
            .runtime_sessions()
            .interrupt_managed_turn(turn)
            .await
    }
}

struct PinnedSignalExecutor {
    operations: Rc<ManagedOperations>,
    worker: PinnedScriptWorker,
    scripts_enabled: Rc<dyn Fn() -> bool>,
}

#[async_trait(?Send)]
impl SignalScriptExecutor for PinnedSignalExecutor {
    async fn ensure_ready(&self, occurrence: &ManagedSignalScript) -> bool {
        (self.scripts_enabled)()
            && self
                .operations
                .start
                .manager
                .ensure_script_ready(&occurrence.executor_id)
                .await
    }

    fn is_current(&self, occurrence: &ManagedSignalScript) -> bool {
        let start = &self.operations.start;
        let chat_id = occurrence.turn.chat_id.as_str();
        (self.scripts_enabled)()
            && start.manager.is_script_ready(&occurrence.executor_id)
            && self
                .worker
                .is_current(&start.manager, &occurrence.executor_id)
            && start.support.chats.get_chat(chat_id).is_some_and(|chat| {
                effective_executor_id(chat.executor_id.as_deref()) == occurrence.executor_id
                    && chat.agent_ownership_epoch == occurrence.agent_ownership_epoch
            })
            && start
                .transcript_service
                .active_run_id(chat_id)
                .is_none_or(|run_id| run_id == occurrence.turn.turn_id)
            && start
                .transcript_store
                .existing_current_view(chat_id)
                .ok()
                .flatten()
                .is_some_and(|view| view.view_id.as_str() == occurrence.transcript_view_id)
    }

    async fn step(
        &self,
        request: ScriptStepRequest,
        cancel: &CancellationToken,
    ) -> ExecutionOperationResult<ScriptStepReply> {
        self.worker
            .step(
                request,
                ExecutorCallOptions {
                    signal: Some(cancel.clone()),
                    timeout_ms: Some(SIGNAL_SCRIPT_DEADLINE_MS),
                    ..ExecutorCallOptions::default()
                },
            )
            .await
    }
}
