use std::{cell::RefCell, collections::HashMap, rc::Rc};

use async_trait::async_trait;
use garcon_base::{keyed_lock::LockAborted, subscription::Subscription};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    script_invocations::{
        ScriptDisclosureGuard, ScriptHostOutcome, ScriptHostRequest, ScriptInvocation,
        ScriptInvocationOrigin, ScriptInvocationPorts, ScriptInvocations,
    },
    script_state::ScriptStateStore,
    store::{ChatRegistry, RegistryEvent},
};
use garcon_contract::{
    executors::effective_executor_id,
    script::{ScriptStepReply, ScriptStepRequest},
    script_permissions::{
        ExecutorScriptLimits, ScriptPermissionKey, ScriptPermissionMode, ScriptPermissionValue,
        ScriptTurnProfile, WorkspaceScriptPolicySnapshot, resolve_script_policy,
    },
    script_result::ScriptResultEnvelope,
};
use garcon_execution::{
    chat_execution_coordinator::ChatExecutionCoordinator,
    control_input_delivery::ControlInputSignal, control_state::ScriptControlGuard,
    types::ServerControlInput,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_ledger::{
    contracts::{RunOrigin, RunOutcome},
    service::{
        TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService, TranscriptNoticeInput,
    },
    store::TranscriptLedgerStore,
};
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::settings::SettingsStore;
use tokio_util::sync::CancellationToken;

use crate::execution::ExecutionHandles;
use crate::script_permissions::broker::ScriptApprovalBroker;

mod children;
mod operations;
use operations::Operations;

const MAX_FOLLOW_UPS: usize = 5;
const MAX_REPLY_CHAINS: usize = 1024;

#[derive(Default)]
struct ReplyChain {
    replies: usize,
    lifetime: CancellationToken,
}

type ReplyChains = Rc<RefCell<HashMap<String, ReplyChain>>>;

pub(super) struct ChatScripts {
    driver: Rc<ScriptInvocations>,
    ports: Rc<Ports>,
    _subscriptions: Vec<Subscription>,
}

struct Scope {
    chats: Rc<ChatRegistry>,
    ownership: Rc<AgentOwnershipJournal>,
    store: Rc<TranscriptLedgerStore>,
    executors: Rc<ExecutorManager>,
    settings: Rc<SettingsStore>,
}

impl Scope {
    fn policy(&self) -> Option<WorkspaceScriptPolicySnapshot> {
        self.settings
            .script_policy()
            .filter(|policy| policy.master_enabled && policy.scripts_enabled)
    }

    fn allows(&self, origin: &ScriptInvocationOrigin, key: ScriptPermissionKey) -> bool {
        if !self.is_current(origin) {
            return false;
        }
        let Some(policy) = self.policy() else {
            return false;
        };
        let effective = resolve_script_policy(
            true,
            &policy.script_defaults,
            &origin.permissions,
            ExecutorScriptLimits::default(),
            origin.profile,
        );
        effective
            .get(&key)
            .is_some_and(|rule| rule.value == ScriptPermissionValue::Allow)
    }

    fn is_current(&self, origin: &ScriptInvocationOrigin) -> bool {
        let chat = origin.ledger_key.chat_id();
        self.policy()
            .is_some_and(|policy| policy.policy_revision == origin.policy_revision)
            && !origin.lifetime.is_cancelled()
            && !self.ownership.has_pending(chat)
            && self
                .store
                .capture_chat_key(chat)
                .is_ok_and(|key| key == origin.ledger_key)
            && self
                .store
                .existing_current_view(chat)
                .is_ok_and(|view| view.is_some_and(|view| view.view_id == origin.view_id))
            && self.chats.get_chat(chat).is_some_and(|entry| {
                entry.agent_ownership_epoch == origin.ownership_epoch
                    && entry.agent_id == origin.scope.integration_id
                    && effective_executor_id(entry.executor_id.as_deref())
                        == origin.scope.executor_id
            })
            && self
                .chats
                .script_policy(chat)
                .is_some_and(|authority| authority.script_permissions == origin.permissions)
            && self
                .executors
                .instance_id(&origin.scope.executor_id)
                .is_ok_and(|instance| instance == origin.scope.instance_id)
    }
}

struct Ports {
    scope: Rc<Scope>,
    ledger: Rc<TranscriptLedgerService>,
    coordinator: Rc<ChatExecutionCoordinator>,
    chains: ReplyChains,
    operations: Operations,
}

impl Ports {
    fn reserve_reply(&self, chat: &str) -> Option<CancellationToken> {
        reserve_reply(&self.chains, chat, true)
    }

    fn discard_chain(&self, chat: &str) {
        if let Some(chain) = self.chains.borrow_mut().remove(chat) {
            chain.lifetime.cancel();
        }
    }
}

fn reserve_reply(chains: &ReplyChains, chat: &str, charge: bool) -> Option<CancellationToken> {
    let mut chains = chains.borrow_mut();
    if chains.len() >= MAX_REPLY_CHAINS && !chains.contains_key(chat) {
        return None;
    }
    let chain = chains.entry(chat.to_owned()).or_default();
    if charge && chain.replies >= MAX_FOLLOW_UPS {
        return None;
    }
    chain.replies += usize::from(charge);
    Some(chain.lifetime.clone())
}

#[async_trait(?Send)]
impl ScriptInvocationPorts for Ports {
    fn is_current(&self, origin: &ScriptInvocationOrigin) -> bool {
        self.scope.is_current(origin)
    }

    fn allows_chat_id(&self, origin: &ScriptInvocationOrigin) -> bool {
        self.scope.allows(origin, ScriptPermissionKey::ChatId)
    }

    fn allows_persist(&self, origin: &ScriptInvocationOrigin) -> bool {
        self.scope.allows(origin, ScriptPermissionKey::Persist)
    }

    async fn call(&self, request: ScriptHostRequest<'_>) -> ScriptHostOutcome {
        self.operations.call(request).await
    }

    async fn step(
        &self,
        origin: &ScriptInvocationOrigin,
        request: ScriptStepRequest,
        options: ExecutorCallOptions,
    ) -> ExecutorResult<ScriptStepReply> {
        if !self.is_current(origin) {
            return Err(LockAborted.into());
        }
        let executor = self
            .scope
            .executors
            .require_executor(&origin.scope.executor_id)?;
        let reply = executor
            .step_script(&origin.scope.instance_id, request, Some(options))
            .await?;
        if !self.is_current(origin) {
            return Err(LockAborted.into());
        }
        Ok(reply)
    }

    async fn finish(
        &self,
        invocation: &ScriptInvocation,
        result: ScriptResultEnvelope,
        disclosures: Vec<ScriptDisclosureGuard>,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        let origin = &invocation.origin;
        let chat = origin.ledger_key.chat_id();
        if signal.is_cancelled() || !self.is_current(origin) {
            return Ok(());
        }
        let Some(pin) = self
            .scope
            .store
            .probe_existing_pinned(&origin.ledger_key)
            .await?
        else {
            return Ok(());
        };
        if signal.is_cancelled() || !self.is_current(origin) {
            return Ok(());
        }
        let (summary, detail) = result.notice();
        self.ledger.append_notice(
            chat,
            &origin.view_id,
            TranscriptNoticeInput {
                title: Some("Garcon Script"),
                content: &summary,
                detail: Some(&detail),
                at: None,
            },
        )?;
        drop(pin);
        let Some(content) = result.to_control_input() else {
            return Ok(());
        };
        let Some(chain) = self.reserve_reply(chat) else {
            return Ok(());
        };
        let guard = ScriptControlGuard::from_turn(origin.profile, origin.managed, {
            let scope = self.scope.clone();
            let origin = origin.clone();
            move || {
                !chain.is_cancelled()
                    && scope.is_current(&origin)
                    && disclosures.iter().all(|guard| guard())
            }
        });
        self.coordinator
            .deliver_script_control_input(
                chat,
                &origin.run_id,
                ServerControlInput {
                    content,
                    transcript_view_id: origin.view_id.to_string(),
                    created_at: invocation.at.clone(),
                    receipt: None,
                },
                guard,
                ControlInputSignal {
                    token: signal,
                    reason: &|| LockAborted.into(),
                },
            )
            .await?;
        Ok(())
    }
}

impl ChatScripts {
    #[expect(
        clippy::too_many_arguments,
        reason = "compose existing chat, executor and permission ports without introducing new ownership"
    )]
    pub(super) fn bind(
        execution: &ExecutionHandles,
        ownership: Rc<AgentOwnershipJournal>,
        store: Rc<TranscriptLedgerStore>,
        ledger: Rc<TranscriptLedgerService>,
        settings: Rc<SettingsStore>,
        approvals: Rc<ScriptApprovalBroker>,
        messages: Rc<garcon_chats::agent_command_composition::InterAgentMessageComposition>,
        starts: Rc<garcon_execution::start_commands::DelegatedStartCommands>,
        selection: Rc<garcon_execution::agent_start_selection_service::AgentStartSelectionService>,
        ids: Rc<garcon_chats::chat_id_allocator::ChatIdAllocator>,
        scheduled: Rc<crate::scheduled_prompts::ScheduledPrompts>,
        tickets: Rc<garcon_stores::tickets::setup::TicketRuntime>,
        search: Rc<dyn garcon_chats::workspace_reads::ChatSearchDep>,
        pages: Rc<dyn garcon_chats::chat_message_reader::TranscriptPageReader>,
    ) -> Self {
        let chats = execution.session_commands.support.chats.clone();
        let scope = Rc::new(Scope {
            chats: chats.clone(),
            ownership,
            store,
            executors: execution.runtime.manager.clone(),
            settings,
        });
        let chains = ReplyChains::default();
        let children = Rc::new(children::ChildReplies::new(
            scope.clone(),
            ledger.clone(),
            execution.runtime.coordinator.clone(),
            execution.runtime.command_ledger.clone(),
            chains.clone(),
        ));
        let ports = Rc::new(Ports {
            scope: scope.clone(),
            ledger: ledger.clone(),
            coordinator: execution.runtime.coordinator.clone(),
            chains,
            operations: Operations {
                scope,
                approvals,
                messages,
                starts,
                selection,
                ids,
                chat_lock: execution
                    .session_commands
                    .support
                    .chat_mutation_lock
                    .clone(),
                directory: execution.runtime.directory.clone(),
                children,
                sessions: execution.session_commands.clone(),
                coordinator: execution.runtime.coordinator.clone(),
                scheduled,
                tickets,
                search,
                pages,
                projector: execution.command_chat_projection.projector.clone(),
            },
        });
        let driver = ScriptInvocations::with_persist(
            ports.clone(),
            Some(ScriptStateStore::new(ports.scope.store.clone())),
        );
        let registry = execution.runtime.registry.clone();
        let rows = ledger.subscribe_provider_rows_committed(Rc::new({
            let ports = ports.clone();
            let driver = driver.clone();
            let registry = registry.clone();
            move |event| {
                if event.emit_only || event.scripts.is_empty() {
                    return Ok(());
                }
                let Some(policy) = ports.scope.policy() else {
                    return Ok(());
                };
                let Some(run_id) = event.run_id else {
                    return Ok(());
                };
                let Some(authority) = ports.scope.chats.script_policy(event.chat_id) else {
                    return Ok(());
                };
                if authority.script_permissions.mode() == ScriptPermissionMode::Off {
                    return Ok(());
                }
                let Some(producer) = registry
                    .runtime_sessions()
                    .script_producer_origin(event.chat_id, run_id)
                else {
                    return Ok(());
                };
                let key = ports.scope.store.capture_chat_key(event.chat_id)?;
                let origin = ScriptInvocationOrigin {
                    ledger_key: key,
                    view_id: event.view_id.clone(),
                    run_id: run_id.into(),
                    ownership_epoch: producer.ownership_epoch.clone(),
                    scope: producer.scope.clone(),
                    lifetime: producer.lifetime.clone(),
                    managed: event.managed,
                    profile: if event.managed {
                        ScriptTurnProfile::Unattended
                    } else {
                        producer.profile
                    },
                    policy_revision: policy.policy_revision,
                    permissions: authority.script_permissions,
                };
                for script in &event.scripts {
                    if !producer.admit()
                        || !driver.enqueue(
                            &origin,
                            script.request_ordinal,
                            script.at,
                            script.source,
                        )
                    {
                        break;
                    }
                }
                Ok(())
            }
        }));
        let removed = chats.subscribe(Rc::new({
            let ports = ports.clone();
            let driver = driver.clone();
            move |event| {
                let chat = match event {
                    RegistryEvent::ChatRemoved(chat, _)
                    | RegistryEvent::ChatScriptPermissionsUpdated(chat) => chat.as_str(),
                    RegistryEvent::ChatProjectPathUpdated(change) => change.chat_id.as_str(),
                    _ => return Ok(()),
                };
                driver.discard_source(chat);
                ports.discard_chain(chat);
                Ok(())
            }
        }));
        let view = ledger.subscribe(Rc::new({
            let ports = ports.clone();
            let driver = driver.clone();
            move |event| {
                if let TranscriptCommitEvent::ViewReplaced { chat_id, .. } = event.as_ref() {
                    driver.discard_source(chat_id);
                    ports.discard_chain(chat_id);
                }
                TranscriptCommitWork::Complete(Ok(()))
            }
        }));
        let terminal = ledger.subscribe_run_ended_committed(Rc::new({
            let driver = driver.clone();
            move |run| {
                if !run.terminal.as_ref().is_some_and(|terminal| {
                    terminal.origin == RunOrigin::Provider
                        && terminal.outcome == RunOutcome::Finished
                }) {
                    driver.discard_run(&run.chat_id, &run.run_id);
                }
                Ok(())
            }
        }));
        let abandoned = ledger.subscribe_run_abandoned(Rc::new({
            let driver = driver.clone();
            move |run| {
                driver.discard_run(&run.chat_id, &run.run_id);
                TranscriptCommitWork::Complete(Ok(()))
            }
        }));
        let stop = execution.runtime.coordinator.on_stop_requested({
            let driver = driver.clone();
            let ports = ports.clone();
            move |chat| {
                if let Some(run) = ports.ledger.active_run_id(chat) {
                    registry
                        .runtime_sessions()
                        .fence_script_producer(chat, &run);
                }
                driver.discard_source(chat);
                ports.discard_chain(chat);
            }
        });
        let input = ledger.subscribe_input_committed(Rc::new({
            let ports = ports.clone();
            move |chat, _| {
                if let Some(chain) = ports.chains.borrow_mut().get_mut(chat) {
                    chain.replies = 0;
                }
            }
        }));
        Self {
            driver,
            ports,
            _subscriptions: vec![rows, removed, view, terminal, abandoned, stop, input],
        }
    }

    pub(super) fn shutdown(&self) {
        self.driver.shutdown();
        self.ports.operations.children.shutdown();
        for (_, chain) in self.ports.chains.borrow_mut().drain() {
            chain.lifetime.cancel();
        }
    }

    pub(super) async fn drain(&self) {
        self.driver.drain().await;
        self.ports.operations.children.drain().await;
    }
}
