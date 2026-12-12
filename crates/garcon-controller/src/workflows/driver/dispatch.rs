use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::{
    executors::effective_executor_id,
    script::{ScriptStepReply, ScriptStepRequest},
};
use garcon_execution::managed_operation::{
    ManagedChatStart, ManagedDispatch, ManagedDispatchError, ManagedPointFork, ManagedSignalIntake,
    ManagedSignalScript, ManagedStopOutcome, ManagedTurnEvent, ManagedTurnKey,
    dispatch::ManagedOperations,
    observer::{ManagedTurnObserver, ManagedTurnWatch, ManagedWatchError},
};
use garcon_interface::{execution_runtime::ExecutionRuntimeApi, resources::ExecutorCallOptions};
use garcon_remote_client::operation_result::ExecutionOperationResult;
use tokio_util::sync::CancellationToken;

use super::ports::{ManagedExecution, SignalScriptExecutor, TurnEvents};

const SIGNAL_SCRIPT_DEADLINE_MS: f64 = 3_000.0;

pub(crate) struct ManagedExecutionAdapter {
    operations: Rc<ManagedOperations>,
    observer: Rc<ManagedTurnObserver>,
    scripts_enabled: Rc<dyn Fn() -> bool>,
}

impl ManagedExecutionAdapter {
    pub(crate) fn new(
        operations: Rc<ManagedOperations>,
        observer: Rc<ManagedTurnObserver>,
        scripts_enabled: Rc<dyn Fn() -> bool>,
    ) -> Self {
        Self {
            operations,
            observer,
            scripts_enabled,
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
    ) -> Result<Box<dyn TurnEvents>, ManagedWatchError> {
        Ok(Box::new(self.observer.watch_with_intake(turn, intake)?))
    }

    fn signal_script_executor(&self, executor_id: &str) -> Option<Box<dyn SignalScriptExecutor>> {
        if !(self.scripts_enabled)() {
            return None;
        }
        let manager = &self.operations.start.manager;
        let instance = manager.ready_instance_id(executor_id).ok()?;
        let runtime = manager.require_executor(executor_id).ok()?;
        Some(Box::new(PinnedSignalExecutor {
            operations: self.operations.clone(),
            executor_id: executor_id.to_owned(),
            instance,
            runtime,
            scripts_enabled: self.scripts_enabled.clone(),
        }))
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
}

struct PinnedSignalExecutor {
    operations: Rc<ManagedOperations>,
    executor_id: String,
    instance: String,
    runtime: Rc<dyn ExecutionRuntimeApi>,
    scripts_enabled: Rc<dyn Fn() -> bool>,
}

#[async_trait(?Send)]
impl SignalScriptExecutor for PinnedSignalExecutor {
    fn is_current(&self, occurrence: &ManagedSignalScript) -> bool {
        let start = &self.operations.start;
        let chat_id = occurrence.turn.chat_id.as_str();
        (self.scripts_enabled)()
            && occurrence.executor_id == self.executor_id
            && start
                .manager
                .ready_instance_id(&self.executor_id)
                .is_ok_and(|instance| instance == self.instance)
            && start
                .manager
                .require_executor(&self.executor_id)
                .is_ok_and(|runtime| Rc::ptr_eq(&runtime, &self.runtime))
            && start.support.chats.get_chat(chat_id).is_some_and(|chat| {
                effective_executor_id(chat.executor_id.as_deref()) == self.executor_id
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
        self.runtime
            .step_script(
                &self.instance,
                request,
                Some(ExecutorCallOptions {
                    signal: Some(cancel.clone()),
                    timeout_ms: Some(SIGNAL_SCRIPT_DEADLINE_MS),
                    ..ExecutorCallOptions::default()
                }),
            )
            .await
    }
}
