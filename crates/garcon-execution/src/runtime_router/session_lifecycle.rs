use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_base::log::Logger;
use garcon_chats::script_invocations::ScriptReplyChain;
use garcon_contract::{chat_id::ChatId, executors::effective_executor_id};
use garcon_interface::domain_error::DomainError;
use garcon_interface::errors::executor_disconnect::{
    EXECUTOR_DISCONNECTED_BEFORE_START, EXECUTOR_DISCONNECTED_MID_TURN,
};
use garcon_interface::{
    execution_v5::AgentExecutionHandle,
    producer::{AgentLaunchOutcome, AgentRunFailureDetail},
    resources::AgentResourceScope,
};
use garcon_ledger::{
    contracts::{LedgerRowData, RunOrigin, RunOutcome, is_presentation_only_provider_row},
    producer_lease::ProducerLease,
    service::{ProviderRowsCommitEvent, TranscriptRunRef},
    store::LedgerKey,
};
use indexmap::{IndexMap, IndexSet};
use tokio_util::sync::CancellationToken;

use crate::{
    execution_aborts::ExecutionAborts,
    managed_operation::{ManagedCheckpoint, ManagedStopOutcome, ManagedTurnKey},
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

#[derive(Clone)]
pub struct ScriptProducerOrigin {
    pub ownership_epoch: String,
    pub scope: AgentResourceScope,
    pub lifetime: CancellationToken,
    pub profile: garcon_contract::script_permissions::ScriptTurnProfile,
    admitted: Rc<Cell<usize>>,
    reply_chain: Rc<RefCell<Option<Rc<ScriptReplyChain>>>>,
}

impl ScriptProducerOrigin {
    pub fn reserve_reply_chain(
        &self,
        acquire: impl FnOnce() -> Option<Rc<ScriptReplyChain>>,
    ) -> Option<Rc<ScriptReplyChain>> {
        let mut chain = self.reply_chain.borrow_mut();
        if chain.is_none() {
            *chain = acquire();
        }
        chain.clone()
    }

    pub fn admit(&self) -> bool {
        const MAX_SCRIPTS_PER_TURN: usize = 8;
        if self.lifetime.is_cancelled() || self.admitted.get() >= MAX_SCRIPTS_PER_TURN {
            return false;
        }
        self.admitted.set(self.admitted.get() + 1);
        true
    }
}

struct RunPublication {
    bindings: Rc<ProducerBindings>,
    script: Option<ScriptProducerOrigin>,
    point: Option<PendingNativePoint>,
}

pub(super) struct NativePointBinding {
    pub ledger_key: LedgerKey,
    pub view_id: String,
}

struct PendingNativePoint {
    binding: NativePointBinding,
    anchor: Option<u64>,
}

#[derive(Clone)]
pub struct NativeCheckpointProof {
    pub ledger_key: LedgerKey,
    pub scope: AgentResourceScope,
    pub agent_session_id: String,
    pub checkpoint: ManagedCheckpoint,
}

const MAX_NATIVE_CHECKPOINTS: usize = 1024;

pub struct RuntimeSessions {
    chats: Rc<dyn RuntimeRouterChats>,
    ledger: Rc<dyn RuntimeRouterLedger>,
    aborts: Rc<ExecutionAborts>,
    ownership_transfer_pending: Rc<OwnershipTransferPending>,
    logger: Rc<dyn Logger>,
    producers: RefCell<IndexMap<String, ExecutorProducer>>,
    executions: RefCell<IndexMap<String, NativeExecution>>,
    setting_up: RefCell<IndexMap<String, String>>,
    publications: RefCell<IndexMap<RunKey, RunPublication>>,
    native_checkpoints: RefCell<IndexMap<String, NativeCheckpointProof>>,
    pending_aborts: RefCell<IndexSet<RunKey>>,
}

impl RuntimeSessions {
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
            executions: RefCell::default(),
            setting_up: RefCell::default(),
            publications: RefCell::default(),
            native_checkpoints: RefCell::default(),
            pending_aborts: RefCell::default(),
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
        self.native_checkpoints.borrow_mut().shift_remove(chat_id);
        bindings.on_started(run_id.clone(), on_started);
        self.publications.borrow_mut().insert(
            run_key(chat_id, &run_id),
            RunPublication {
                bindings,
                script: None,
                point: None,
            },
        );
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

    pub(super) fn bind_script_producer(
        &self,
        chat_id: &str,
        run_id: &str,
        scope: &AgentResourceScope,
        ownership_epoch: &str,
        options: &crate::session_types::RunAgentTurnOptions,
        point: Option<NativePointBinding>,
    ) -> ExecutionOperationResult<()> {
        let mut publications = self.publications.borrow_mut();
        let publication = publications
            .get_mut(&run_key(chat_id, run_id))
            .ok_or("The producer run was retired before launch")?;
        publication.script = Some(ScriptProducerOrigin {
            scope: scope.clone(),
            ownership_epoch: ownership_epoch.into(),
            lifetime: CancellationToken::new(),
            profile: options.script_profile,
            admitted: Rc::default(),
            reply_chain: Rc::new(RefCell::new(
                options
                    .script_control_guard
                    .as_ref()
                    .and_then(|guard| guard.reply_chain()),
            )),
        });
        publication.point = point.map(|binding| PendingNativePoint {
            binding,
            anchor: None,
        });
        Ok(())
    }

    pub(crate) fn observe_native_checkpoint_rows(&self, event: &ProviderRowsCommitEvent<'_>) {
        let Some(run) = event.run_id else { return };
        let mut publications = self.publications.borrow_mut();
        let Some(point) = publications
            .get_mut(&run_key(event.chat_id, run))
            .and_then(|publication| publication.point.as_mut())
            .filter(|point| point.binding.view_id == event.view_id.as_str())
        else {
            return;
        };
        for row in event.rows {
            if matches!(row.data, LedgerRowData::ProviderRow { .. })
                && !is_presentation_only_provider_row(row)
            {
                point.anchor = row.provider_meta.is_some().then_some(row.ordinal);
            }
        }
    }

    pub(crate) fn settle_native_checkpoint(&self, run: &TranscriptRunRef) {
        let proof = (|| {
            let terminal = run.terminal.as_ref().filter(|terminal| {
                terminal.origin == RunOrigin::Provider && terminal.outcome == RunOutcome::Finished
            })?;
            let publications = self.publications.borrow();
            let publication = publications.get(&run_key(&run.chat_id, &run.run_id))?;
            let origin = publication
                .script
                .as_ref()
                .filter(|origin| !origin.lifetime.is_cancelled())?;
            let point = publication.point.as_ref()?;
            let anchor_ordinal = point.anchor.filter(|ordinal| *ordinal < terminal.ordinal)?;
            if point.binding.view_id != terminal.view_id.as_str() {
                return None;
            }
            let chat_id = ChatId::parse_str(&run.chat_id).ok()?;
            let agent_session_id = self
                .chats
                .get_chat(&run.chat_id)?
                .agent_session_id
                .filter(|id| !id.is_empty())?;
            Some(NativeCheckpointProof {
                ledger_key: point.binding.ledger_key.clone(),
                scope: origin.scope.clone(),
                agent_session_id,
                checkpoint: ManagedCheckpoint {
                    source: ManagedTurnKey {
                        chat_id,
                        turn_id: run.run_id.clone(),
                    },
                    transcript_view_id: terminal.view_id.to_string(),
                    ordinal: terminal.ordinal,
                    anchor_ordinal,
                    agent_ownership_epoch: origin.ownership_epoch.clone(),
                },
            })
        })();
        let mut completed = self.native_checkpoints.borrow_mut();
        completed.shift_remove(&run.chat_id);
        if let Some(proof) = proof {
            if completed.len() >= MAX_NATIVE_CHECKPOINTS {
                completed.shift_remove_index(0);
            }
            completed.insert(run.chat_id.clone(), proof);
        }
    }

    pub fn native_checkpoint(&self, chat: &str) -> Option<NativeCheckpointProof> {
        self.native_checkpoints.borrow().get(chat).cloned()
    }

    pub(crate) fn forget_native_checkpoint(&self, chat: &str) {
        self.native_checkpoints.borrow_mut().shift_remove(chat);
    }

    pub fn script_producer_origin(
        &self,
        chat_id: &str,
        run_id: &str,
    ) -> Option<ScriptProducerOrigin> {
        self.publications
            .borrow()
            .get(&run_key(chat_id, run_id))?
            .script
            .clone()
    }

    pub fn fence_script_producer(&self, chat_id: &str, run_id: &str) {
        if let Some(origin) = self.script_producer_origin(chat_id, run_id) {
            origin.lifetime.cancel();
        }
    }

    pub(super) fn is_current_producer(
        &self,
        chat_id: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
    ) -> bool {
        self.producers.borrow().get(chat_id).is_some_and(|current| {
            let owned: Rc<dyn TranscriptProducerLease> = current.lease.clone();
            Rc::ptr_eq(&owned, lease)
        })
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
            self.fence_script_producer(chat, run);
            self.forget_publication(chat, run);
            self.ledger
                .fail_run(chat, run, dispatch_failure_detail(error))?;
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
                self.aborts.request(chat, agent, &handle, "lost launch");
            }
            AgentLaunchOutcome::Failed { error } if active => {
                self.fence_script_producer(chat, &run_id);
                self.forget_publication(chat, &run_id);
                self.ledger.fail_run(chat, &run_id, error)?;
            }
            AgentLaunchOutcome::Failed { .. } => {}
        }
        Ok(())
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

    pub async fn interrupt_managed_turn(
        &self,
        turn: &ManagedTurnKey,
    ) -> ExecutionOperationResult<ManagedStopOutcome> {
        let chat_id = turn.chat_id.as_str();
        let run_id = turn.turn_id.as_str();
        if self.ledger.active_run_id(chat_id).as_deref() != Some(run_id) {
            return Ok(ManagedStopOutcome::NotCurrent);
        }
        let execution = self
            .executions
            .borrow()
            .get(chat_id)
            .filter(|execution| execution.run_id == run_id)
            .cloned();
        let Some(execution) = execution else {
            return Ok(ManagedStopOutcome::Failed);
        };
        self.fence_script_producer(chat_id, run_id);
        let acknowledged = self
            .aborts
            .interrupt_exact(&execution.agent_id, &execution.handle)
            .await?;
        Ok(if acknowledged {
            ManagedStopOutcome::InterruptRequested
        } else {
            ManagedStopOutcome::Failed
        })
    }

    pub fn abort_session(&self, chat_id: &str) -> ExecutionOperationResult<bool> {
        let Some(run_id) = self.ledger.active_run_id(chat_id) else {
            return Ok(false);
        };
        self.fence_script_producer(chat_id, &run_id);
        let active = self
            .executions
            .borrow()
            .get(chat_id)
            .filter(|active| active.run_id == run_id)
            .cloned();
        self.ledger.interrupt_run(chat_id)?;
        if let Some(active) = active {
            self.take_execution(chat_id, &run_id);
            self.aborts.request(
                chat_id,
                &active.agent_id,
                &active.handle,
                "accepted interruption",
            );
        } else {
            self.pending_aborts
                .borrow_mut()
                .insert(run_key(chat_id, &run_id));
        }
        Ok(true)
    }

    pub fn abort_publication(&self, chat_id: &str, run_id: &str) {
        self.fence_script_producer(chat_id, run_id);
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

    pub fn run_terminal_committed(&self, chat_id: &str, run_id: &str) {
        self.forget_publication(chat_id, run_id);
        self.take_execution(chat_id, run_id);
    }

    pub fn execution_session_resumed(&self, executor_id: &str) {
        self.aborts.session_resumed(executor_id);
    }

    pub fn execution_session_lost(&self, executor_id: &str) {
        self.native_checkpoints
            .borrow_mut()
            .retain(|_, proof| proof.scope.executor_id != executor_id);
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
        let leases: Vec<_> = self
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
            if let Err(error) = self.fail_lost_run(&chat_id, &run_id) {
                self.logger.warn(&format!(
                    "Unable to record executor loss ({executor_id}, {chat_id}): {error}"
                ));
            }
        }
        for (chat_id, lease) in leases {
            if let Err(error) = lease.close() {
                self.logger.warn(&format!(
                    "Unable to close lost-executor producer ({executor_id}, {chat_id}): {error}"
                ));
            }
            let mut producers = self.producers.borrow_mut();
            if producers
                .get(&chat_id)
                .is_some_and(|current| Rc::ptr_eq(&current.lease, &lease))
            {
                producers.shift_remove(&chat_id);
            }
        }
    }

    pub(super) fn producer_session_lost(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if let Some(run_id) = self.ledger.active_run_id(chat_id) {
            self.take_execution(chat_id, &run_id);
            self.fail_lost_run(chat_id, &run_id)?;
        }
        Ok(())
    }

    fn fail_lost_run(&self, chat_id: &str, run_id: &str) -> ExecutionOperationResult<()> {
        self.fence_script_producer(chat_id, run_id);
        self.pending_aborts
            .borrow_mut()
            .shift_remove(&run_key(chat_id, run_id));
        self.forget_publication(chat_id, run_id);
        let setting_up = self
            .setting_up
            .borrow()
            .get(chat_id)
            .is_some_and(|run| run == run_id);
        let (code, message) = if setting_up {
            (
                EXECUTOR_DISCONNECTED_BEFORE_START.code,
                EXECUTOR_DISCONNECTED_BEFORE_START.message,
            )
        } else {
            ("OUTCOME_UNKNOWN", EXECUTOR_DISCONNECTED_MID_TURN)
        };
        self.ledger.fail_run(
            chat_id,
            run_id,
            AgentRunFailureDetail {
                code: code.into(),
                message: Some(message.into()),
            },
        )?;
        Ok(())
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
        if let Some(publication) = self
            .publications
            .borrow_mut()
            .shift_remove(&run_key(chat_id, run_id))
        {
            publication.bindings.forget_run(run_id);
        }
    }
}

fn run_key(chat_id: &str, run_id: &str) -> RunKey {
    (chat_id.into(), run_id.into())
}
