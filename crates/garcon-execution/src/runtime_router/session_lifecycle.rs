//! Process-local ownership of the router's leases, native handles, and launch state.

use std::{cell::RefCell, rc::Rc};

use garcon_base::{
    domain_error::DomainError,
    executor_disconnect::{EXECUTOR_DISCONNECTED_BEFORE_START, EXECUTOR_DISCONNECTED_MID_TURN},
    log::Logger,
};
use garcon_contract::executors::effective_executor_id;
use garcon_interface::{
    execution_v5::AgentExecutionHandle,
    producer::{AgentLaunchOutcome, AgentRunFailureDetail},
};
use garcon_ledger::producer_lease::ProducerLease;
use indexmap::{IndexMap, IndexSet};

use crate::{
    chat_owner::{ProducerFailureSource, StopPosition, StopPositioned},
    execution_aborts::ExecutionAborts,
    producer_bindings::{LaunchSettledEvent, ProducerBindings, TranscriptProducerLease},
    runtime_router_errors::{dispatch_failure_detail, is_lost_launch_reply},
    session_types::require_chat_execution_config,
    types::{ExecutionOperationResult, LocalExecutionFuture},
};

use super::{RuntimeRouterChats, RuntimeRouterLedger};

type RunKey = (String, String);
pub type OwnershipTransferPending = dyn Fn(&str) -> bool;

struct ExecutorProducer {
    executor_id: String,
    lease: Rc<ProducerLease>,
}

#[derive(Clone)]
struct NativeExecution {
    agent_id: String,
    run_id: String,
    handle: AgentExecutionHandle,
}

pub struct RuntimeSessions {
    chats: Rc<dyn RuntimeRouterChats>,
    ledger: Rc<dyn RuntimeRouterLedger>,
    aborts: Rc<ExecutionAborts>,
    ownership_transfer_pending: Rc<OwnershipTransferPending>,
    logger: Rc<dyn Logger>,
    producers: RefCell<IndexMap<String, ExecutorProducer>>,
    executions: Rc<RefCell<IndexMap<String, NativeExecution>>>,
    setting_up: RefCell<IndexMap<String, String>>,
    publications: RefCell<IndexMap<RunKey, Rc<ProducerBindings>>>,
    pending_aborts: Rc<RefCell<IndexSet<RunKey>>>,
}

impl RuntimeSessions {
    #[cfg(feature = "test-support")]
    pub fn has_pending_abort_for_test(&self, chat: &str, run: &str) -> bool {
        self.pending_aborts.borrow().contains(&run_key(chat, run))
    }

    pub(super) fn chat_supervisor(&self) -> Option<Rc<crate::chat_owner::ChatSupervisor>> {
        self.ledger.chat_supervisor()
    }

    pub(super) fn producer_session_lost(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        error: AgentRunFailureDetail,
    ) -> ExecutionOperationResult<()> {
        let Some(lease) = self.current_producer(chat, lease) else {
            return Ok(());
        };
        let failure = self.ledger.active_run_id(chat).map(|run| (run, error));
        if let Some(owner) = self.chat_supervisor() {
            return owner.enqueue_binding_failure(chat, &lease, failure);
        }
        self.retire_lost_producer(chat, &lease, failure)
    }
    pub fn new(
        chats: Rc<dyn RuntimeRouterChats>,
        ledger: Rc<dyn RuntimeRouterLedger>,
        aborts: Rc<ExecutionAborts>,
        ownership_transfer_pending: Rc<OwnershipTransferPending>,
        logger: Rc<dyn Logger>,
    ) -> Self {
        Self {
            chats,
            ledger,
            aborts,
            ownership_transfer_pending,
            logger,
            producers: RefCell::default(),
            executions: Rc::default(),
            setting_up: RefCell::default(),
            publications: RefCell::default(),
            pending_aborts: Rc::default(),
        }
    }

    pub fn producer(&self, chat_id: &str) -> ExecutionOperationResult<Rc<ProducerLease>> {
        if let Some(producer) = self.producers.borrow().get(chat_id)
            && !producer.lease.closed()
        {
            return Ok(producer.lease.clone());
        }
        if (self.ownership_transfer_pending)(chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        let entry = self.chats.get_chat(chat_id);
        require_chat_execution_config(chat_id, entry.as_ref().map(|entry| &entry.execution))?;
        // INFALLIBLE: a required configuration was found on this chat entry.
        let entry = entry.expect("valid configuration belongs to a chat");
        let lease = self.ledger.open_producer(chat_id, &entry.agent_id)?;
        self.producers.borrow_mut().insert(
            chat_id.into(),
            ExecutorProducer {
                executor_id: effective_executor_id(entry.execution.executor_id.as_deref()),
                lease: lease.clone(),
            },
        );
        Ok(lease)
    }

    pub fn reopen_producer(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        let current = self
            .producers
            .borrow()
            .get(chat_id)
            .map(|entry| entry.lease.clone());
        if let Some(lease) = current {
            lease.close()?;
        }
        self.producers.borrow_mut().shift_remove(chat_id);
        self.producer(chat_id)?;
        Ok(())
    }

    pub fn begin_run(
        &self,
        chat_id: &str,
        turn_id: &str,
        bindings: Rc<ProducerBindings>,
        on_started: impl FnOnce() -> Option<LocalExecutionFuture<'static>> + 'static,
    ) -> ExecutionOperationResult<String> {
        let run_id = self.ledger.begin_run(chat_id, turn_id)?;
        bindings.on_started(run_id.clone(), on_started);
        self.publications
            .borrow_mut()
            .insert(run_key(chat_id, &run_id), bindings);
        self.setting_up
            .borrow_mut()
            .insert(chat_id.into(), run_id.clone());
        Ok(run_id)
    }

    pub fn mark_launch_dispatched(&self, chat_id: &str, run_id: &str) {
        let mut setup = self.setting_up.borrow_mut();
        if setup.get(chat_id).is_some_and(|current| current == run_id) {
            setup.shift_remove(chat_id);
        }
    }

    pub(super) fn is_current_producer(
        &self,
        chat_id: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
    ) -> bool {
        self.current_producer(chat_id, lease).is_some()
    }

    fn current_producer(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
    ) -> Option<Rc<ProducerLease>> {
        self.producers.borrow().get(chat).and_then(|current| {
            let owned: Rc<dyn TranscriptProducerLease> = current.lease.clone();
            (Rc::ptr_eq(&owned, lease) && !owned.closed()).then(|| current.lease.clone())
        })
    }

    pub(super) fn publish_producer_gap(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
    ) -> ExecutionOperationResult<()> {
        if let Some(owned) = self.current_producer(chat, lease) {
            self.ledger.publish_producer_gap(chat, &owned)?;
        }
        Ok(())
    }

    pub(super) fn publish_run_hook(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        run: &str,
        kind: crate::chat_owner::ProducerHookKind,
        callback: crate::chat_owner::ProducerHook,
    ) -> ExecutionOperationResult<()> {
        if let Some(owned) = self.current_producer(chat, lease) {
            self.ledger
                .publish_run_hook(chat, &owned, run, kind, callback)?;
        } else {
            callback(false)?;
        }
        Ok(())
    }

    pub(super) fn fail_definite_dispatch(
        &self,
        chat: &str,
        run: &str,
        error: &(dyn std::error::Error + 'static),
    ) -> ExecutionOperationResult<()> {
        self.mark_launch_dispatched(chat, run);
        self.pending_aborts
            .borrow_mut()
            .shift_remove(&run_key(chat, run));
        if !is_lost_launch_reply(error) {
            self.forget_publication(chat, run);
            self.ledger.fail_run(
                chat,
                run,
                ProducerFailureSource::Run,
                dispatch_failure_detail(error),
            )?;
        }
        Ok(())
    }

    pub(super) fn settle_lost_launch(
        &self,
        chat: &str,
        agent: &str,
        event: LaunchSettledEvent,
    ) -> ExecutionOperationResult<()> {
        let run_id = event.run_id;
        self.pending_aborts
            .borrow_mut()
            .shift_remove(&run_key(chat, &run_id));
        let active = self.ledger.active_run_id(chat).as_deref() == Some(&run_id);
        match event.outcome {
            AgentLaunchOutcome::Started { handle } if active => {
                self.executions.borrow_mut().insert(
                    chat.into(),
                    NativeExecution {
                        agent_id: agent.into(),
                        run_id,
                        handle,
                    },
                );
            }
            AgentLaunchOutcome::Started { handle } => {
                self.abort_lost_handle(chat, &run_id, agent, handle);
            }
            AgentLaunchOutcome::Failed { error } if active => {
                self.forget_publication(chat, &run_id);
                self.ledger
                    .fail_run(chat, &run_id, ProducerFailureSource::LostLaunch, error)?;
            }
            AgentLaunchOutcome::Failed { .. } => {}
        }
        Ok(())
    }

    pub(super) fn abort_lost_handle(
        &self,
        chat: &str,
        run: &str,
        agent: &str,
        handle: AgentExecutionHandle,
    ) {
        self.pending_aborts
            .borrow_mut()
            .shift_remove(&run_key(chat, run));
        let aborts = self.aborts.clone();
        let (chat, agent) = (chat.to_owned(), agent.to_owned());
        // Launch reconciliation can run on the settlement pump.
        tokio::task::spawn_local(async move {
            aborts.request(&chat, &agent, &handle, "lost launch");
        });
    }

    pub fn retain_or_abort_handle(
        &self,
        chat_id: &str,
        agent_id: &str,
        run_id: &str,
        handle: AgentExecutionHandle,
    ) {
        if self
            .pending_aborts
            .borrow_mut()
            .shift_remove(&run_key(chat_id, run_id))
        {
            self.aborts
                .request(chat_id, agent_id, &handle, "interrupted launch");
            return;
        }
        if self.ledger.active_run_id(chat_id).as_deref() == Some(run_id) {
            self.executions.borrow_mut().insert(
                chat_id.into(),
                NativeExecution {
                    agent_id: agent_id.into(),
                    run_id: run_id.into(),
                    handle,
                },
            );
        }
    }

    pub async fn abort_session(&self, chat_id: &str) -> ExecutionOperationResult<bool> {
        self.abort_session_at_marker(chat_id, StopPositioned::publication(Box::new(|| {})))
            .await
    }

    pub async fn abort_session_at_marker(
        &self,
        chat_id: &str,
        marker: StopPositioned,
    ) -> ExecutionOperationResult<bool> {
        let (executions, pending, aborts) = (
            self.executions.clone(),
            self.pending_aborts.clone(),
            self.aborts.clone(),
        );
        let chat = chat_id.to_owned();
        #[cfg(any(test, feature = "test-support"))]
        let direct_fixture_handle = self
            .ledger
            .chat_supervisor()
            .is_none()
            .then(|| executions.borrow().get(&chat).cloned())
            .flatten();
        let position = StopPosition {
            publish: marker,
            capture_abort: Box::new(move |run| {
                // A launch receipt in the prefix may install the handle at this position.
                let active = {
                    let mut executions = executions.borrow_mut();
                    if executions
                        .get(&chat)
                        .is_some_and(|active| active.run_id == run)
                    {
                        executions.shift_remove(&chat)
                    } else {
                        None
                    }
                };
                #[cfg(any(test, feature = "test-support"))]
                let active =
                    active.or_else(|| direct_fixture_handle.filter(|active| active.run_id == run));
                match active {
                    Some(active) => Some(Box::new(move || {
                        aborts.request(
                            &chat,
                            &active.agent_id,
                            &active.handle,
                            "accepted interruption",
                        );
                    })),
                    None => {
                        pending.borrow_mut().insert(run_key(&chat, run));
                        None
                    }
                }
            }),
        };
        let stopped = self.ledger.interrupt_run(chat_id, position).await?;
        stopped.dispatch_abort();
        Ok(stopped.interrupted)
    }

    pub fn abort_publication(&self, chat_id: &str, run_id: &str) {
        if let Some(active) = self.take_execution(chat_id, run_id) {
            self.aborts.request(
                chat_id,
                &active.agent_id,
                &active.handle,
                "publication failure",
            );
        } else {
            self.pending_aborts
                .borrow_mut()
                .insert(run_key(chat_id, run_id));
        }
        self.forget_publication(chat_id, run_id);
    }

    pub(super) fn capture_publication_abort(
        &self,
        chat: &str,
        run: &str,
    ) -> Option<Box<dyn FnOnce()>> {
        if self.ledger.active_run_id(chat).as_deref() != Some(run) {
            return None;
        }
        let active = self
            .executions
            .borrow()
            .get(chat)
            .filter(|active| active.run_id == run)
            .cloned();
        if let Some(active) = active {
            let chat = chat.to_owned();
            let aborts = self.aborts.clone();
            return Some(Box::new(move || {
                tokio::task::spawn_local(async move {
                    aborts.request(
                        &chat,
                        &active.agent_id,
                        &active.handle,
                        "publication failure",
                    );
                });
            }));
        }
        self.pending_aborts.borrow_mut().insert(run_key(chat, run));
        None
    }

    pub(super) fn fail_publication(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        error: AgentRunFailureDetail,
    ) -> ExecutionOperationResult<()> {
        if let Some(owner) = self.chat_supervisor() {
            let Some(lease) = self.current_producer(chat, lease) else {
                return Ok(());
            };
            let failure = self.ledger.active_run_id(chat).map(|run| (run, error));
            let abort = failure
                .as_ref()
                .and_then(|(run, _)| self.capture_publication_abort(chat, run));
            return owner.fail_producer_binding(chat, &lease, failure, abort);
        }
        let Some(run) = self.ledger.active_run_id(chat) else {
            return Ok(());
        };
        let run = run.as_str();
        let active = self
            .executions
            .borrow()
            .get(chat)
            .filter(|active| active.run_id == run)
            .cloned();
        let result = self
            .ledger
            .fail_run(chat, run, ProducerFailureSource::Run, error);
        if !self
            .ledger
            .active_run_id(chat)
            .is_some_and(|current| current == run)
        {
            // The terminal callback can retire the handle before settlement returns.
            if let Some(active) = active {
                self.aborts.request(
                    chat,
                    &active.agent_id,
                    &active.handle,
                    "publication failure",
                );
            } else {
                self.abort_publication(chat, run);
            }
        }
        result?;
        Ok(())
    }

    pub fn run_terminal_committed(&self, chat_id: &str, run_id: &str) {
        self.forget_publication(chat_id, run_id);
        self.take_execution(chat_id, run_id);
    }

    pub fn execution_session_resumed(&self, executor_id: &str) {
        self.aborts.session_resumed(executor_id);
    }

    pub fn execution_session_lost(&self, executor_id: &str) {
        let runs: Vec<_> = self
            .ledger
            .active_chat_ids()
            .into_iter()
            .filter_map(|chat_id| {
                let entry = self.chats.get_chat(&chat_id);
                let executor = effective_executor_id(
                    entry
                        .as_ref()
                        .and_then(|chat| chat.execution.executor_id.as_deref()),
                );
                if executor != executor_id {
                    return None;
                }
                let run = self.ledger.active_run_id(&chat_id)?;
                Some((chat_id, run))
            })
            .collect();
        let mut leases: IndexMap<_, _> = self
            .producers
            .borrow()
            .iter()
            .filter(|(_, producer)| producer.executor_id == executor_id)
            .map(|(chat, producer)| (chat.clone(), producer.lease.clone()))
            .collect();
        self.executions
            .borrow_mut()
            .retain(|_, active| active.handle.scope.executor_id != executor_id);
        for (chat_id, run_id) in runs {
            self.pending_aborts
                .borrow_mut()
                .shift_remove(&run_key(&chat_id, &run_id));
            self.forget_publication(&chat_id, &run_id);
            let setting_up = self.setting_up.borrow().get(&chat_id) == Some(&run_id);
            let (code, message) = if setting_up {
                (
                    EXECUTOR_DISCONNECTED_BEFORE_START.code,
                    EXECUTOR_DISCONNECTED_BEFORE_START.message,
                )
            } else {
                ("OUTCOME_UNKNOWN", EXECUTOR_DISCONNECTED_MID_TURN)
            };
            let error = AgentRunFailureDetail {
                code: code.into(),
                message: Some(message.into()),
            };
            let result = match leases.shift_remove(&chat_id) {
                Some(lease) => self.retire_lost_producer(&chat_id, &lease, Some((run_id, error))),
                None => self
                    .ledger
                    .fail_run(&chat_id, &run_id, ProducerFailureSource::Run, error),
            };
            if let Err(error) = result {
                self.logger.warn(&format!(
                    "Unable to record executor loss ({executor_id}, {chat_id}): {error}"
                ));
            }
        }
        for (chat_id, lease) in leases {
            if let Err(error) = self.retire_lost_producer(&chat_id, &lease, None) {
                self.logger.warn(&format!(
                    "Unable to close lost-executor producer ({executor_id}, {chat_id}): {error}"
                ));
            }
        }
    }

    fn retire_lost_producer(
        &self,
        chat: &str,
        lease: &Rc<ProducerLease>,
        failure: Option<(String, AgentRunFailureDetail)>,
    ) -> ExecutionOperationResult<()> {
        let result = self.ledger.fail_producer_binding(chat, lease, failure);
        let mut producers = self.producers.borrow_mut();
        if producers
            .get(chat)
            .is_some_and(|current| Rc::ptr_eq(&current.lease, lease))
        {
            producers.shift_remove(chat);
        }
        result
    }

    fn take_execution(&self, chat_id: &str, run_id: &str) -> Option<NativeExecution> {
        let mut executions = self.executions.borrow_mut();
        if executions
            .get(chat_id)
            .is_some_and(|active| active.run_id == run_id)
        {
            executions.shift_remove(chat_id)
        } else {
            None
        }
    }

    fn forget_publication(&self, chat_id: &str, run_id: &str) {
        if let Some(bindings) = self
            .publications
            .borrow_mut()
            .shift_remove(&run_key(chat_id, run_id))
        {
            bindings.forget_run(run_id);
        }
    }
}

fn run_key(chat_id: &str, run_id: &str) -> RunKey {
    (chat_id.into(), run_id.into())
}
