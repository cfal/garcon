use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use async_trait::async_trait;
use garcon_base::{keyed_lock::LockAborted, subscription::Subscription};
use garcon_chats::{
    agent_command_usage::{ScriptFollowUpSuppression, ScriptUsage, ScriptUsageKind},
    agent_ownership_journal::AgentOwnershipJournal,
    script_invocations::{
        ScriptBudget, ScriptDisclosureGuard, ScriptHostOutcome, ScriptHostRequest,
        ScriptInvocation, ScriptInvocationOrigin, ScriptInvocationPorts, ScriptInvocations,
        ScriptReplyChain,
    },
    script_state::ScriptStateStore,
    store::{ChatRegistry, RegistryEvent},
};
use garcon_contract::{
    executors::effective_executor_id,
    garcon_commands::GarconEdgeCommand,
    script::{ScriptStepReply, ScriptStepRequest},
    script_library::ScriptLibrary,
    script_permissions::{
        ExecutorScriptLimits, ScriptPermissionKey, ScriptPermissionMode, ScriptPermissionValue,
        ScriptTurnProfile, WorkspaceScriptPolicySnapshot, resolve_script_policy,
    },
    script_result::ScriptResultEnvelope,
};
use garcon_execution::{
    agent_registry::AgentRegistry, chat_execution_coordinator::ChatExecutionCoordinator,
    control_input_delivery::ControlInputSignal, control_state::ScriptControlCheck,
    types::ServerControlInput,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_ledger::{
    contracts::{RunOrigin, RunOutcome, TranscriptViewId},
    garcon_command_publication::{CommittedLegacyCommand, CommittedScript, GarconCommandDispatch},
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
mod legacy;
mod operations;
mod preamble;
use operations::Operations;

const MAX_REPLY_CHAINS: usize = 1024;

fn retains_roles(libraries: &[ScriptLibrary], selection: &[String]) -> bool {
    let mut selected = selection
        .iter()
        .filter_map(|id| garcon_contract::preambles::split_preamble_selection(id));
    libraries
        .iter()
        .all(|library| selected.any(|(id, group)| library.id == id && library.group == group))
}

#[derive(Default)]
struct ReplyChains {
    active: RefCell<HashMap<String, Weak<ScriptReplyChain>>>,
    selected: RefCell<Vec<(String, Weak<[ScriptLibrary]>)>>,
}

impl ReplyChains {
    fn acquire(&self, chat: &str) -> Option<Rc<ScriptReplyChain>> {
        let mut active = self.active.borrow_mut();
        if let Some(chain) = active.get(chat).and_then(Weak::upgrade) {
            return Some(chain);
        }
        if active.len() >= MAX_REPLY_CHAINS {
            active.retain(|_, chain| chain.strong_count() > 0);
            if active.len() >= MAX_REPLY_CHAINS {
                return None;
            }
        }
        let chain = Rc::new(ScriptReplyChain::default());
        active.insert(chat.to_owned(), Rc::downgrade(&chain));
        Some(chain)
    }

    fn track(&self, chat: &str, libraries: &Rc<[ScriptLibrary]>) {
        if !libraries.is_empty() {
            let mut selected = self.selected.borrow_mut();
            selected.retain(|(_, snapshot)| snapshot.strong_count() > 0);
            selected.push((chat.to_owned(), Rc::downgrade(libraries)));
        }
    }

    fn revoked(
        &self,
        scope: &Scope,
        changed_chat: Option<&str>,
    ) -> std::collections::HashSet<String> {
        let mut revoked = std::collections::HashSet::new();
        self.selected.borrow_mut().retain(|(chat, snapshot)| {
            let Some(libraries) = snapshot.upgrade() else {
                return false;
            };
            if changed_chat.is_some_and(|id| id != chat)
                || scope.chats.get_chat(chat).is_some_and(|entry| {
                    retains_roles(&libraries, &entry.preamble_selection.ordered_preamble_ids)
                        && scope.preambles.scripts_still_selected(
                            &libraries,
                            &entry.project_path,
                            entry.executor_id.as_deref(),
                        )
                })
            {
                return true;
            }
            revoked.insert(chat.clone());
            false
        });
        revoked
    }

    fn discard(&self, chat: &str) {
        self.selected
            .borrow_mut()
            .retain(|(source, _)| source != chat);
        if let Some(chain) = self
            .active
            .borrow_mut()
            .remove(chat)
            .and_then(|entry| entry.upgrade())
        {
            chain.lifetime().cancel();
        }
    }

    fn note_input(&self, chat: &str) {
        if let Some(chain) = self.active.borrow().get(chat).and_then(Weak::upgrade) {
            chain.restart_budget();
        }
    }

    fn cancel_all(&self) {
        self.selected.borrow_mut().clear();
        for (_, chain) in self.active.borrow_mut().drain() {
            if let Some(chain) = chain.upgrade() {
                chain.lifetime().cancel();
            }
        }
    }
}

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
    preambles: Rc<garcon_stores::preambles::store::PreambleStore>,
}

impl Scope {
    fn policy(&self, legacy: bool) -> Option<WorkspaceScriptPolicySnapshot> {
        let mut policy = self.settings.script_policy()?;
        if !policy.master_enabled || !(policy.scripts_enabled || legacy) {
            return None;
        }
        policy.policy_revision = self.settings.script_authority_generation()?;
        Some(policy)
    }

    fn allows(&self, origin: &ScriptInvocationOrigin, key: ScriptPermissionKey) -> bool {
        if !self.is_current(origin) {
            return false;
        }
        let Some(policy) = self.policy(origin.legacy) else {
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
        self.policy(origin.legacy)
            .is_some_and(|policy| policy.policy_revision == origin.policy_revision)
            && !origin.lifetime.is_cancelled()
            && !origin.reply_chain.lifetime().is_cancelled()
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
                    && origin.libraries.as_deref().is_none_or(|libraries| {
                        libraries.is_empty()
                            || ((entry.preamble_selection.revision == origin.selection_revision
                                || retains_roles(
                                    libraries,
                                    &entry.preamble_selection.ordered_preamble_ids,
                                ))
                                && self.preambles.scripts_still_selected(
                                    libraries,
                                    &entry.project_path,
                                    entry.executor_id.as_deref(),
                                ))
                    })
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
    fn capture_origin(
        &self,
        registry: &AgentRegistry,
        chat: &str,
        view: &TranscriptViewId,
        run: Option<&str>,
        managed: bool,
        legacy: bool,
    ) -> Option<(
        ScriptInvocationOrigin,
        garcon_execution::runtime_router::session_lifecycle::ScriptProducerOrigin,
    )> {
        let run = run?;
        let policy = self.scope.policy(legacy)?;
        let authority = self.scope.chats.script_policy(chat)?;
        if authority.script_permissions.mode() == ScriptPermissionMode::Off {
            return None;
        }
        let producer = registry
            .runtime_sessions()
            .script_producer_origin(chat, run)?;
        let key = self.scope.store.capture_chat_key(chat).ok()?;
        let reply_chain = producer.reserve_reply_chain(|| self.chains.acquire(chat))?;
        let entry = self.scope.chats.get_chat(chat)?;
        let libraries =
            if legacy || managed || entry.preamble_selection.ordered_preamble_ids.is_empty() {
                Some(Rc::default())
            } else {
                self.scope
                    .preambles
                    .script_libraries(
                        &entry.preamble_selection,
                        &entry.project_path,
                        entry.executor_id.as_deref(),
                    )
                    .ok()
                    .map(Rc::from)
            };
        if let Some(selected) = &libraries {
            self.chains.track(chat, selected);
        }
        let origin = ScriptInvocationOrigin {
            selection_revision: entry.preamble_selection.revision,
            libraries,
            ledger_key: key,
            view_id: view.clone(),
            run_id: run.into(),
            ownership_epoch: producer.ownership_epoch.clone(),
            scope: producer.scope.clone(),
            lifetime: producer.lifetime.clone(),
            reply_chain,
            managed,
            legacy,
            profile: if managed {
                ScriptTurnProfile::Unattended
            } else {
                producer.profile
            },
            policy_revision: policy.policy_revision,
            permissions: authority.script_permissions,
        };
        Some((origin, producer))
    }

    fn legacy_compatibility(&self, chat: &str) -> bool {
        self.scope
            .settings
            .script_policy()
            .is_some_and(|workspace| {
                self.scope.chats.script_policy(chat).is_some_and(|chat| {
                    workspace.uses_legacy_categories_for(chat.script_permissions.mode())
                })
            })
    }

    async fn deliver_follow_up(
        &self,
        invocation: &ScriptInvocation,
        signal: &CancellationToken,
        kind: ScriptUsageKind,
        content: String,
        disclosure_current: impl Fn() -> bool + 'static,
    ) -> ExecutorResult<()> {
        let origin = &invocation.origin;
        let suppress = |reason| self.operations.usage.suppressed(kind, reason);
        if !origin.reply_chain.reserve_follow_up() {
            suppress(ScriptFollowUpSuppression::Limit);
            return Ok(());
        }
        let guard = ScriptControlCheck::for_reply(
            origin.profile,
            origin.managed,
            origin.reply_chain.clone(),
            {
                let scope = self.scope.clone();
                let origin = origin.clone();
                move || scope.is_current(&origin) && disclosure_current()
            },
        );
        self.coordinator
            .deliver_script_control_input(
                origin.ledger_key.chat_id(),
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
            .await
            .inspect_err(|_| suppress(ScriptFollowUpSuppression::Unavailable))?;
        Ok(())
    }
}

enum CommittedOperation<'a> {
    Script(&'a CommittedScript<'a>),
    Legacy(&'a CommittedLegacyCommand<'a>),
}

fn merge_operations<'a>(
    scripts: &'a [CommittedScript<'a>],
    legacy: &'a [CommittedLegacyCommand<'a>],
) -> impl Iterator<Item = CommittedOperation<'a>> {
    let mut scripts = scripts.iter().peekable();
    let mut legacy = legacy.iter().peekable();
    std::iter::from_fn(move || match (scripts.peek(), legacy.peek()) {
        (Some(script), Some(command)) if command.request_ordinal < script.request_ordinal => {
            legacy.next().map(CommittedOperation::Legacy)
        }
        (Some(_), _) => scripts.next().map(CommittedOperation::Script),
        (None, _) => legacy.next().map(CommittedOperation::Legacy),
    })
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

    async fn legacy(
        &self,
        invocation: &ScriptInvocation,
        command: GarconEdgeCommand,
        budget: &ScriptBudget,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        self.deliver_legacy(invocation, command, budget, signal)
            .await
    }

    async fn step(
        &self,
        origin: &ScriptInvocationOrigin,
        request: ScriptStepRequest,
        options: ExecutorCallOptions,
    ) -> ExecutorResult<ScriptStepReply> {
        let executors = &self.scope.executors;
        let executor_id = &origin.scope.executor_id;
        let ready = || self.is_current(origin) && executors.is_script_ready(executor_id);
        if request.answers.is_empty()
            && (!self.is_current(origin) || !executors.ensure_script_ready(executor_id).await)
        {
            return Err(LockAborted.into());
        }
        if !ready() {
            return Err(LockAborted.into());
        }
        let executor = executors.require_executor(executor_id)?;
        let reply = executor
            .step_script(&origin.scope.instance_id, request, Some(options))
            .await?;
        if !ready() {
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
        let kind = ScriptUsageKind::from_legacy(origin.legacy);
        let expects_reply = result.status != garcon_contract::script_result::ScriptResultStatus::Ok
            || !matches!(&result.value, garcon_contract::script::ScriptReturn::Silent);
        let suppress = |reason| {
            if expects_reply {
                self.operations.usage.suppressed(kind, reason);
            }
        };
        if signal.is_cancelled() || !self.is_current(origin) {
            suppress(ScriptFollowUpSuppression::Stale);
            return Ok(());
        }
        let Some(pin) = self
            .scope
            .store
            .probe_existing_pinned(&origin.ledger_key)
            .await
            .inspect_err(|_| suppress(ScriptFollowUpSuppression::Unavailable))?
        else {
            suppress(ScriptFollowUpSuppression::Stale);
            return Ok(());
        };
        if signal.is_cancelled() || !self.is_current(origin) {
            suppress(ScriptFollowUpSuppression::Stale);
            return Ok(());
        }
        let (summary, detail) = result.notice();
        self.ledger
            .append_notice(
                chat,
                &origin.view_id,
                TranscriptNoticeInput {
                    title: Some("Garcon Script"),
                    content: &summary,
                    detail: Some(&detail),
                    at: None,
                },
            )
            .inspect_err(|_| suppress(ScriptFollowUpSuppression::Unavailable))?;
        drop(pin);
        let Some(content) = result.to_control_input() else {
            suppress(ScriptFollowUpSuppression::Unavailable);
            return Ok(());
        };
        self.deliver_follow_up(invocation, signal, kind, content, move || {
            disclosures.iter().all(|guard| guard())
        })
        .await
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
        preambles: Rc<garcon_stores::preambles::store::PreambleStore>,
        approvals: Rc<ScriptApprovalBroker>,
        messages: Rc<garcon_chats::agent_command_composition::InterAgentMessageComposition>,
        starts: Rc<garcon_execution::start_commands::DelegatedStartCommands>,
        selection: Rc<garcon_execution::agent_start_selection_service::AgentStartSelectionService>,
        ids: Rc<garcon_chats::chat_id_allocator::ChatIdAllocator>,
        scheduled: Rc<crate::scheduled_prompts::ScheduledPrompts>,
        tickets: Rc<garcon_stores::tickets::setup::TicketRuntime>,
        search: Rc<dyn garcon_chats::workspace_reads::ChatSearchDep>,
        services: super::super::ScriptChatServices,
        forks: Rc<garcon_execution::fork_commands::ForkCommands>,
    ) -> Self {
        let chats = execution.session_commands.support.chats.clone();
        let scope = Rc::new(Scope {
            chats: chats.clone(),
            ownership,
            store,
            executors: execution.runtime.manager.clone(),
            preambles,
            settings,
        });
        let usage = Rc::new(ScriptUsage::default());
        let children = Rc::new(children::ChildReplies::new(
            scope.clone(),
            ledger.clone(),
            execution.runtime.coordinator.clone(),
            execution.runtime.command_ledger.clone(),
            usage.clone(),
        ));
        let ports = Rc::new(Ports {
            scope: scope.clone(),
            ledger: ledger.clone(),
            coordinator: execution.runtime.coordinator.clone(),
            chains: ReplyChains::default(),
            operations: Operations {
                agents: execution.runtime.registry.clone(),
                chat_tags: execution.chat_tags.clone(),
                activity: services.activity,
                chat_rows: services.rows,
                export_service: services.documents.export,
                handoff_service: services.documents.handoff,
                forks,
                usage: usage.clone(),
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
                handoffs: execution.handoffs.clone(),
                coordinator: execution.runtime.coordinator.clone(),
                scheduled,
                tickets,
                search,
                projector: execution.command_chat_projection.projector.clone(),
            },
        });
        let driver = ScriptInvocations::with_usage(
            ports.clone(),
            Some(ScriptStateStore::new(ports.scope.store.clone())),
            usage,
        );
        let registry = execution.runtime.registry.clone();
        let rows = ledger.subscribe_provider_rows_committed(Rc::new({
            let ports = ports.clone();
            let driver = driver.clone();
            let registry = registry.clone();
            move |event| {
                if event.emit_only {
                    return Ok(());
                }
                let legacy = if event.managed || ports.legacy_compatibility(event.chat_id) {
                    &[][..]
                } else {
                    &event.legacy_commands
                };
                for operation in merge_operations(&event.scripts, legacy) {
                    let is_legacy = matches!(operation, CommittedOperation::Legacy(_));
                    let Some((origin, producer)) = ports.capture_origin(
                        &registry,
                        event.chat_id,
                        event.view_id,
                        event.run_id,
                        event.managed,
                        is_legacy,
                    ) else {
                        continue;
                    };
                    if !producer.admit() {
                        break;
                    }
                    let queued = match operation {
                        CommittedOperation::Script(script) => driver.enqueue(
                            &origin,
                            script.request_ordinal,
                            script.at,
                            script.source,
                        ),
                        CommittedOperation::Legacy(command) => driver.enqueue_legacy(
                            &origin,
                            command.request_ordinal,
                            command.at,
                            command.command.clone(),
                        ),
                    };
                    if !queued {
                        break;
                    }
                }
                Ok(())
            }
        }));
        let revoke_roles = {
            let ports = Rc::downgrade(&ports);
            let driver = Rc::downgrade(&driver);
            move |chat: Option<&str>| {
                let (Some(ports), Some(driver)) = (ports.upgrade(), driver.upgrade()) else {
                    return;
                };
                for chat in ports.chains.revoked(&ports.scope, chat) {
                    driver.discard_source(&chat);
                    ports.chains.discard(&chat);
                    if let Ok(chat) = garcon_contract::chat_id::ChatId::parse_str(&chat) {
                        ports.operations.approvals.invalidate_chat(&chat);
                    }
                }
            }
        };
        let preamble_changes = ports.scope.preambles.on_changed(Rc::new({
            let revoke_roles = revoke_roles.clone();
            move |_| revoke_roles(None)
        }));
        let removed = chats.subscribe(Rc::new({
            let ports = ports.clone();
            let driver = driver.clone();
            move |event| {
                let chat = match event {
                    RegistryEvent::ChatPreambleSelectionUpdated(chat) => {
                        revoke_roles(Some(chat));
                        return Ok(());
                    }
                    RegistryEvent::ChatRemoved(chat, _)
                    | RegistryEvent::ChatScriptLaunchRevoked(chat)
                    | RegistryEvent::ChatParentUpdated(chat)
                    | RegistryEvent::ChatScriptPermissionsUpdated(chat)
                    | RegistryEvent::ChatScriptAuthorityUpdated(chat) => chat.as_str(),
                    RegistryEvent::ChatProjectPathUpdated(change) => change.chat_id.as_str(),
                    _ => return Ok(()),
                };
                driver.discard_source(chat);
                ports.chains.discard(chat);
                Ok(())
            }
        }));
        let view = ledger.subscribe(Rc::new({
            let ports = ports.clone();
            let driver = driver.clone();
            move |event| {
                if let TranscriptCommitEvent::ViewReplaced { chat_id, .. } = event.as_ref() {
                    driver.discard_source(chat_id);
                    ports.chains.discard(chat_id);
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
            let registry = registry.clone();
            move |chat| {
                if let Some(run) = ports.ledger.active_run_id(chat) {
                    registry
                        .runtime_sessions()
                        .fence_script_producer(chat, &run);
                }
                driver.discard_source(chat);
                ports.chains.discard(chat);
            }
        });
        let input = ledger.subscribe_input_committed(Rc::new({
            let ports = ports.clone();
            move |chat, _| {
                ports.chains.note_input(chat);
            }
        }));
        Self {
            driver,
            ports,
            _subscriptions: vec![
                rows,
                removed,
                preamble_changes,
                view,
                terminal,
                abandoned,
                stop,
                input,
            ],
        }
    }

    pub(super) fn legacy_compatibility(&self, dispatch: &GarconCommandDispatch<'_>) -> bool {
        let chat = match dispatch {
            GarconCommandDispatch::Request { source, .. } => source.chat_id,
            GarconCommandDispatch::ChatIdRequest { chat_id, .. }
            | GarconCommandDispatch::Rejected { chat_id, .. } => chat_id,
            GarconCommandDispatch::InterAgentMessage { source_chat_id, .. } => source_chat_id,
        };
        self.ports.legacy_compatibility(chat)
    }

    pub(super) fn shutdown(&self) {
        self.driver.shutdown();
        self.ports.operations.children.shutdown();
        self.ports.chains.cancel_all();
    }

    pub(super) async fn drain(&self) {
        self.driver.drain().await;
        self.ports.operations.children.drain().await;
    }
}

#[cfg(test)]
mod reply_chain_tests {
    use super::*;

    #[test]
    fn legacy_and_script_requests_are_offered_in_committed_ordinal_order() {
        let scripts = [2, 4].map(|request_ordinal| CommittedScript {
            request_ordinal,
            at: "synthetic-time",
            source: Ok("return chat_id()"),
        });
        let legacy = [1, 3, 5].map(|request_ordinal| CommittedLegacyCommand {
            request_ordinal,
            at: "synthetic-time",
            command: &GarconEdgeCommand::GetChatId,
        });
        let observed: Vec<_> = merge_operations(&scripts, &legacy)
            .map(|operation| match operation {
                CommittedOperation::Script(script) => (script.request_ordinal, false),
                CommittedOperation::Legacy(command) => (command.request_ordinal, true),
            })
            .collect();
        assert_eq!(
            observed,
            [(1, true), (2, false), (3, true), (4, false), (5, true)]
        );
    }

    #[test]
    fn text_selection_changes_keep_the_pinned_roles_in_order() {
        let a = "a36c6714-cf19-4eb9-b4fb-bbd3c49c41ba";
        let b = "22f8bee9-2e21-4ba1-83e2-c72cc3c19f94";
        let text = "4b391f3c-dbad-4f46-8b51-640778aff299";
        let libraries = [(a, "default"), (b, "member")].map(|(id, group)| ScriptLibrary {
            id: id.into(),
            group: group.into(),
            source: String::new(),
            exports: Vec::new(),
        });
        assert!(retains_roles(
            &libraries,
            &[a.into(), text.into(), format!("{b}:member")]
        ));
        assert!(!retains_roles(&libraries, &[a.into(), b.into()]));
        assert!(!retains_roles(
            &libraries,
            &[format!("{b}:member"), a.into()]
        ));
        assert!(!retains_roles(&libraries, &[a.into()]));
    }

    #[test]
    fn sequential_finished_chats_do_not_exhaust_live_chain_capacity() {
        let chains = ReplyChains::default();
        for chat in 0..=MAX_REPLY_CHAINS {
            let chain = chains.acquire(&chat.to_string()).unwrap();
            assert!(chain.reserve_follow_up());
        }
        assert!(chains.acquire("next-chat").is_some());
        assert!(chains.active.borrow().len() <= MAX_REPLY_CHAINS);
    }

    #[test]
    fn pending_child_and_synthetic_turn_keep_the_limit_until_real_input_or_stop() {
        let chains = ReplyChains::default();
        let parent = chains.acquire("parent").unwrap();
        let pending_child = parent.clone();
        for _ in 0..5 {
            assert!(parent.reserve_follow_up());
        }
        let queued = ScriptControlCheck::for_reply(
            ScriptTurnProfile::Unattended,
            true,
            parent.clone(),
            || true,
        );
        drop(parent);
        let other_chats: Vec<_> = (1..MAX_REPLY_CHAINS)
            .map(|id| chains.acquire(&id.to_string()).unwrap())
            .collect();
        assert!(chains.acquire("overflow").is_none());
        let synthetic = chains.acquire("parent").unwrap();
        assert!(Rc::ptr_eq(&synthetic, &pending_child));
        assert!(!synthetic.reserve_follow_up());
        chains.note_input("parent");
        assert!(synthetic.reserve_follow_up());
        chains.discard("parent");
        assert!(!queued.is_current());
        assert!(pending_child.lifetime().is_cancelled());
        assert!(chains.acquire("parent").unwrap().reserve_follow_up());
        assert_eq!(other_chats.len(), MAX_REPLY_CHAINS - 1);
    }
}
