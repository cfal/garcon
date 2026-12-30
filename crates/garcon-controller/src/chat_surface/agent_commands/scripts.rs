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
        MAX_COMMANDS_PER_INPUT, PreambleSnapshot, ScriptAdmission, ScriptBudget,
        ScriptDisclosureGuard, ScriptHostOutcome, ScriptHostRequest, ScriptInvocation,
        ScriptInvocationOrigin, ScriptInvocationPorts, ScriptInvocations, ScriptReplyChain,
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
        DenialCause, EffectiveScriptPolicy, ScriptTurnProfile, WorkspaceScriptPolicySnapshot,
        resolve_script_policy, script_policy_permission,
    },
    script_result::{
        ScriptOutcomeStored, ScriptResultEnvelope, ScriptResultStatus, ScriptReturnKind,
    },
};
use garcon_execution::{
    agent_registry::AgentRegistry, chat_execution_coordinator::ChatExecutionCoordinator,
    control_input_delivery::ControlInputSignal, control_state::ScriptControlCheck,
    types::ServerControlInput,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_ledger::{
    contracts::{RunOrigin, RunOutcome, TranscriptViewId},
    garcon_command_publication::{CommittedLegacyCommand, CommittedScript},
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
mod reports;
use operations::Operations;

const MAX_REPLY_CHAINS: usize = 1024;
const COMMAND_LIMIT_NOTICE_TITLE: &str = "Agent commands";

fn command_limit_notice() -> String {
    format!(
        "Garcon did not run this agent command. An agent can run {MAX_COMMANDS_PER_INPUT} commands before the chat receives a new message."
    )
}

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
    chat_lock: Rc<garcon_base::keyed_lock::KeyedLock>,
    chats: Rc<ChatRegistry>,
    ownership: Rc<AgentOwnershipJournal>,
    store: Rc<TranscriptLedgerStore>,
    executors: Rc<ExecutorManager>,
    settings: Rc<SettingsStore>,
    preambles: Rc<garcon_stores::preambles::store::PreambleStore>,
}

fn chat_id_policy_denial(
    effective: &EffectiveScriptPolicy,
    profile: ScriptTurnProfile,
) -> Option<DenialCause> {
    if profile == ScriptTurnProfile::EmitOnly {
        return Some(DenialCause::TurnProfile);
    }
    script_policy_permission(effective, &[]).err()
}

impl Scope {
    fn policy(&self) -> Option<WorkspaceScriptPolicySnapshot> {
        let mut policy = self.settings.script_policy()?;
        policy.policy_revision = self.settings.script_authority_generation()?;
        Some(policy)
    }
    fn generation(&self, executor: &str) -> Option<String> {
        if executor == garcon_contract::executors::LOCAL_EXECUTOR_ID {
            return self.settings.script_authority_generation();
        }
        let config = self.executors.config.require(executor).ok()?;
        config.enabled.then_some(config.script_policy_revision)
    }

    fn scripts_enabled(&self, chat: &str) -> Option<bool> {
        let authority = self.chats.script_policy(chat)?;
        let workspace = self.policy()?;
        let (rules, _) = crate::script_permissions::executor_policy(
            &self.executors,
            &workspace,
            &authority.executor_id,
        )?;
        Some(
            resolve_script_policy(
                &rules,
                &authority.script_permissions,
                ScriptTurnProfile::Interactive,
            )
            .enabled,
        )
    }

    fn policy_denial(&self, chat: &str) -> Option<DenialCause> {
        (!self.scripts_enabled(chat)?).then_some(DenialCause::Rule)
    }
    fn allows(&self, origin: &ScriptInvocationOrigin) -> bool {
        if !self.is_current(origin) {
            return false;
        }
        let Some(policy) = self.policy() else {
            return false;
        };
        let Some((limits, _)) = crate::script_permissions::executor_policy(
            &self.executors,
            &policy,
            &origin.scope.executor_id,
        ) else {
            return false;
        };
        let effective = resolve_script_policy(&limits, &origin.permissions, origin.profile);
        effective.enabled && origin.profile != ScriptTurnProfile::EmitOnly
    }

    fn chat_id_denial(&self, origin: &ScriptInvocationOrigin) -> Option<DenialCause> {
        if !self.is_current_for_authority(origin) {
            return None;
        }
        let policy = self.policy()?;
        if self.generation(&origin.scope.executor_id)? != origin.policy_revision {
            return None;
        }
        let (rules, _) = crate::script_permissions::executor_policy(
            &self.executors,
            &policy,
            &origin.scope.executor_id,
        )?;
        let effective = resolve_script_policy(&rules, &origin.permissions, origin.profile);
        chat_id_policy_denial(&effective, origin.profile)
    }
    async fn publish<T>(
        &self,
        origin: &ScriptInvocationOrigin,
        signal: &CancellationToken,
        authorized: impl Fn() -> bool,
        append: impl FnOnce() -> ExecutorResult<T>,
    ) -> ExecutorResult<Option<T>> {
        let publication = crate::script_publication::ScriptPublication {
            lock: &self.chat_lock,
            store: &self.store,
            key: &origin.ledger_key,
            view: &origin.view_id,
            signal,
            shutdown: &origin.lifetime,
        };
        tokio::select! {
            biased;
            () = origin.reply_chain.lifetime().cancelled() => Ok(None),
            result = publication.publish(|| self.is_current(origin) && authorized(), append) => result,
        }
    }

    fn is_current(&self, origin: &ScriptInvocationOrigin) -> bool {
        self.generation(&origin.scope.executor_id)
            .is_some_and(|generation| generation == origin.policy_revision)
            && self.is_current_for_authority(origin)
    }

    fn is_current_for_authority(&self, origin: &ScriptInvocationOrigin) -> bool {
        let chat = origin.ledger_key.chat_id();
        !origin.lifetime.is_cancelled()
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
    reports: Rc<reports::ReportWakes>,
    scope: Rc<Scope>,
    ledger: Rc<TranscriptLedgerService>,
    coordinator: Rc<ChatExecutionCoordinator>,
    chains: ReplyChains,
    operations: Operations,
}

enum OriginRefusal {
    PolicyDenied {
        cause: DenialCause,
        reply_chain: Rc<ScriptReplyChain>,
    },
    Unavailable,
}

fn policy_denial_outcome(
    view: &TranscriptViewId,
    script: &CommittedScript<'_>,
    cause: DenialCause,
) -> ScriptOutcomeStored {
    ScriptOutcomeStored {
        invocation_id: Some(script.invocation_id.to_owned()),
        request_view_id: view.to_string(),
        request_ordinal: script.request_ordinal,
        status: ScriptResultStatus::Error,
        return_kind: ScriptReturnKind::Silent,
        effect_count: 0,
        code: Some("PERMISSION_DENIED".into()),
        line: None,
        denial_cause: Some(cause),
        executor_id: None,
        native_result_input: false,
    }
}

impl Ports {
    fn observe_script(
        &self,
        origin: &mut ScriptInvocationOrigin,
        ordinal: u64,
    ) -> Option<Subscription> {
        self.coordinator.managed_observer()?.track_script(
            origin.ledger_key.chat_id(),
            &origin.run_id,
            ordinal,
            &mut origin.lifetime,
        )
    }

    fn observe_limit_script(
        &self,
        origin: &mut ScriptInvocationOrigin,
        ordinal: u64,
    ) -> Option<Subscription> {
        let observation = self.observe_script(origin, ordinal);
        if let Some(script) = self.coordinator.managed_observer().and_then(|observer| {
            observer.script(origin.ledger_key.chat_id(), &origin.run_id, ordinal)
        }) {
            script.complete_when_dropped();
        }
        observation
    }

    fn denyable_producer(
        &self,
        registry: &AgentRegistry,
        chat: &str,
        view: &TranscriptViewId,
        run: Option<&str>,
    ) -> Option<garcon_execution::runtime_router::session_lifecycle::ScriptProducerOrigin> {
        let run = run?;
        let producer = registry
            .runtime_sessions()
            .script_producer_origin(chat, run)?;
        let entry = self.scope.chats.get_chat(chat)?;
        let current = !producer.lifetime.is_cancelled()
            && !self.scope.ownership.has_pending(chat)
            && entry.agent_ownership_epoch == producer.ownership_epoch
            && entry.agent_id == producer.scope.integration_id
            && effective_executor_id(entry.executor_id.as_deref()) == producer.scope.executor_id
            && self
                .scope
                .executors
                .instance_id(&producer.scope.executor_id)
                .is_ok_and(|instance| instance == producer.scope.instance_id)
            && self
                .scope
                .store
                .existing_current_view(chat)
                .is_ok_and(|current| current.is_some_and(|current| current.view_id == *view));
        current.then_some(producer)
    }

    fn capture_origin(
        &self,
        registry: &AgentRegistry,
        chat: &str,
        view: &TranscriptViewId,
        run: Option<&str>,
        managed: bool,
        legacy: bool,
    ) -> Result<ScriptInvocationOrigin, OriginRefusal> {
        let authority = self.scope.chats.script_policy(chat);
        if let Some(cause) = self.scope.policy_denial(chat) {
            let producer = self
                .denyable_producer(registry, chat, view, run)
                .ok_or(OriginRefusal::Unavailable)?;
            let reply_chain = producer
                .reserve_reply_chain(|| self.chains.acquire(chat))
                .ok_or(OriginRefusal::Unavailable)?;
            return Err(OriginRefusal::PolicyDenied { cause, reply_chain });
        }
        let Some(authority) = authority else {
            return Err(OriginRefusal::Unavailable);
        };
        let Some(run) = run else {
            return Err(OriginRefusal::Unavailable);
        };
        let Some(producer) = registry
            .runtime_sessions()
            .script_producer_origin(chat, run)
        else {
            return Err(OriginRefusal::Unavailable);
        };
        if producer.lifetime.is_cancelled() {
            return Err(OriginRefusal::Unavailable);
        }
        let Ok(key) = self.scope.store.capture_chat_key(chat) else {
            return Err(OriginRefusal::Unavailable);
        };
        let Some(reply_chain) = producer.reserve_reply_chain(|| self.chains.acquire(chat)) else {
            return Err(OriginRefusal::Unavailable);
        };
        let Some(entry) = self.scope.chats.get_chat(chat) else {
            return Err(OriginRefusal::Unavailable);
        };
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
            profile: producer.profile,
            policy_revision: self
                .scope
                .generation(&producer.scope.executor_id)
                .ok_or(OriginRefusal::Unavailable)?,
            permissions: authority.script_permissions,
        };
        Ok(origin)
    }

    fn admit_command(
        &self,
        chain: &ScriptReplyChain,
        chat: &str,
        view: &TranscriptViewId,
    ) -> ScriptAdmission {
        let admission = chain.admit();
        if let ScriptAdmission::LimitReached = admission {
            let content = command_limit_notice();
            let _ = self.ledger.append_notice(
                chat,
                view,
                TranscriptNoticeInput {
                    title: Some(COMMAND_LIMIT_NOTICE_TITLE),
                    content: &content,
                    detail: None,
                    at: None,
                },
            );
        }
        admission
    }

    fn commit_policy_denials(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        mut outcomes: Vec<ScriptOutcomeStored>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.scope.chats.get_chat(chat).is_none()
            || self.scope.ownership.has_pending(chat)
            || !self
                .scope
                .store
                .existing_current_view(chat)
                .is_ok_and(|current| current.is_some_and(|current| current.view_id == *view))
        {
            return Ok(());
        }
        let Some(cause) = self.scope.policy_denial(chat) else {
            return Ok(());
        };
        outcomes.retain(|outcome| outcome.denial_cause == Some(cause));
        if outcomes.is_empty() {
            return Ok(());
        }
        self.ledger.append_script_outcomes(chat, view, &outcomes)?;
        Ok(())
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
        let mut guard = ScriptControlCheck::for_reply(
            origin.profile,
            origin.managed,
            origin.reply_chain.clone(),
            {
                let scope = self.scope.clone();
                let origin = origin.clone();
                move || scope.is_current(&origin) && disclosure_current()
            },
        );
        let script = self.coordinator.managed_observer().and_then(|observer| {
            observer.script(
                origin.ledger_key.chat_id(),
                &origin.run_id,
                invocation.ordinal,
            )
        });
        guard.managed_script = script.clone();
        let disposition = self
            .coordinator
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
        if matches!(
            disposition,
            garcon_execution::types::ServerControlDisposition::Delivered
        ) && let Some(script) = script
        {
            script.complete();
        }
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
    fn on_scripts_idle(&self, chat: &str) {
        self.reports.chat(chat);
    }

    fn is_current(&self, origin: &ScriptInvocationOrigin) -> bool {
        self.scope.is_current(origin)
    }

    fn allows_chat_id(&self, origin: &ScriptInvocationOrigin) -> bool {
        self.scope.allows(origin)
    }

    fn pending_approval_summary(&self, chat: &str) -> Option<String> {
        self.operations.approvals.pending_summary(chat)
    }

    fn chat_id_denial_cause(&self, origin: &ScriptInvocationOrigin) -> Option<DenialCause> {
        self.scope.chat_id_denial(origin)
    }

    fn preamble_change(&self, library: &ScriptLibrary) -> Option<String> {
        self.scope.preambles.data_access(library).err()
    }

    async fn preamble_snapshot(
        &self,
        library: &ScriptLibrary,
    ) -> std::result::Result<Option<PreambleSnapshot>, String> {
        let store = &self.scope.preambles;
        let Some(access) = store.data_access(library)? else {
            return Ok(None);
        };
        let values = store.preamble_values(&library.id).await.map_err(|_| {
            format!(
                "Cannot read data for preamble {:?}. Check it in Settings.",
                access.title
            )
        })?;
        Ok(Some(PreambleSnapshot {
            access,
            current_values: values,
        }))
    }

    fn allows_chat_data(&self, origin: &ScriptInvocationOrigin) -> bool {
        self.scope.allows(origin)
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
        denial_cause: Option<DenialCause>,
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
        let published = self
            .scope
            .publish(
                origin,
                signal,
                || true,
                || {
                    let Some(outcome) = result.stored_outcome(
                        &invocation.invocation_id,
                        denial_cause,
                        Some(origin.scope.executor_id.as_str()),
                        false,
                    ) else {
                        return Ok(false);
                    };
                    self.ledger
                        .append_script_outcome(chat, &origin.view_id, &outcome)?;
                    Ok(true)
                },
            )
            .await
            .inspect_err(|_| suppress(ScriptFollowUpSuppression::Unavailable))?;
        match published {
            Some(true) => {}
            Some(false) => {
                suppress(ScriptFollowUpSuppression::Unavailable);
                return Ok(());
            }
            None => {
                suppress(ScriptFollowUpSuppression::Stale);
                return Ok(());
            }
        }
        if !expects_reply {
            if let Some(script) = self
                .coordinator
                .managed_observer()
                .and_then(|observer| observer.script(chat, &origin.run_id, invocation.ordinal))
            {
                script.complete();
            }
            return Ok(());
        }
        let Some(content) = result.to_control_input() else {
            suppress(ScriptFollowUpSuppression::Unavailable);
            return Ok(());
        };
        self.deliver_follow_up(invocation, signal, kind, content, move || {
            disclosures.iter().all(|guard| guard())
        })
        .await
    }

    async fn limit(
        &self,
        invocation: &ScriptInvocation,
        result: ScriptResultEnvelope,
        mut checks: Vec<ScriptDisclosureGuard>,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        let origin = &invocation.origin;
        let chat = origin.ledger_key.chat_id();
        let kind = ScriptUsageKind::from_legacy(origin.legacy);
        let suppress = |reason| self.operations.usage.suppressed(kind, reason);
        let settings = self.scope.settings.clone();
        let archived_chat = chat.to_owned();
        checks.push(Rc::new(move || !settings.is_archived(&archived_chat)));
        let publish_checks = checks.clone();
        let published = self
            .scope
            .publish(
                origin,
                signal,
                move || publish_checks.iter().all(|guard| guard()),
                || {
                    let Some(outcome) = result.stored_outcome(
                        &invocation.invocation_id,
                        None,
                        Some(origin.scope.executor_id.as_str()),
                        false,
                    ) else {
                        return Ok(false);
                    };
                    self.ledger
                        .append_script_outcome(chat, &origin.view_id, &outcome)?;
                    Ok(true)
                },
            )
            .await
            .inspect_err(|_| suppress(ScriptFollowUpSuppression::Unavailable))?;
        match published {
            Some(true) => {}
            Some(false) => {
                suppress(ScriptFollowUpSuppression::Unavailable);
                return Ok(());
            }
            None => {
                suppress(ScriptFollowUpSuppression::Stale);
                return Ok(());
            }
        }
        let Some(content) = result.to_control_input() else {
            suppress(ScriptFollowUpSuppression::Unavailable);
            return Ok(());
        };
        self.deliver_follow_up(invocation, signal, kind, content, move || {
            checks.iter().all(|guard| guard())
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
        activities: Rc<garcon_chats::script_activities::ScriptActivityStore>,
        messages: Rc<garcon_chats::agent_command_composition::InterAgentMessageComposition>,
        starts: Rc<garcon_execution::start_commands::DelegatedStartCommands>,
        selection: Rc<garcon_execution::agent_start_selection_service::AgentStartSelectionService>,
        ids: Rc<garcon_chats::chat_id_allocator::ChatIdAllocator>,
        scheduled: Rc<crate::scheduled_prompts::ScheduledPrompts>,
        tickets: Rc<garcon_stores::tickets::setup::TicketRuntime>,
        search: Rc<dyn garcon_chats::workspace_reads::ChatSearchDep>,
        services: super::super::ScriptChatServices,
        forks: Rc<garcon_execution::fork_commands::ForkCommands>,
        terminals: Rc<dyn garcon_chats::agent_child_turn_replies::ChildTurnTerminals>,
    ) -> Self {
        let chats = execution.session_commands.support.chats.clone();
        let scope = Rc::new(Scope {
            chat_lock: execution
                .session_commands
                .support
                .chat_mutation_lock
                .clone(),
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
            terminals,
            activities.clone(),
            usage.clone(),
        ));
        let ports = Rc::new(Ports {
            reports: Default::default(),
            scope: scope.clone(),
            ledger: ledger.clone(),
            coordinator: execution.runtime.coordinator.clone(),
            chains: ReplyChains::default(),
            operations: Operations {
                workflows: Default::default(),
                feeds: services.feeds,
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
                runs: Rc::new(garcon_execution::handoff_commands::HandoffCommands {
                    session: execution.session_commands.clone(),
                    coordinator: execution.runtime.coordinator.clone(),
                    service: execution.handoffs.clone(),
                    projector: execution.command_chat_projection.clone(),
                }),
                sessions: execution.session_commands.clone(),
                handoffs: execution.handoffs.clone(),
                coordinator: execution.runtime.coordinator.clone(),
                scheduled,
                tickets,
                search,
                projector: execution.command_chat_projection.projector.clone(),
            },
        });
        let driver = ScriptInvocations::with_usage_and_activities(
            ports.clone(),
            Some(ScriptStateStore::new(ports.scope.store.clone())),
            usage,
            activities,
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
                let legacy = if event.managed {
                    &[][..]
                } else {
                    &event.legacy_commands
                };
                let mut denials = Vec::new();
                for operation in merge_operations(&event.scripts, legacy) {
                    let is_legacy = matches!(operation, CommittedOperation::Legacy(_));
                    match ports.capture_origin(
                        &registry,
                        event.chat_id,
                        event.view_id,
                        event.run_id,
                        event.managed,
                        is_legacy,
                    ) {
                        Ok(mut origin) => {
                            match ports.admit_command(
                                &origin.reply_chain,
                                event.chat_id,
                                event.view_id,
                            ) {
                                ScriptAdmission::Run => {
                                    let _ = match operation {
                                        CommittedOperation::Script(script) => {
                                            let observation = ports.observe_script(
                                                &mut origin,
                                                script.request_ordinal,
                                            );
                                            driver.enqueue_script(
                                                &origin,
                                                script.invocation_id,
                                                script.request_ordinal,
                                                script.at,
                                                script.source,
                                                observation,
                                            )
                                        }
                                        CommittedOperation::Legacy(command) => driver
                                            .enqueue_legacy(
                                                &origin,
                                                command.request_ordinal,
                                                command.at,
                                                command.command.clone(),
                                            ),
                                    };
                                }
                                ScriptAdmission::LimitReached => {
                                    if let CommittedOperation::Script(script) = operation {
                                        let generation = origin.reply_chain.generation();
                                        let observation = ports.observe_limit_script(
                                            &mut origin,
                                            script.request_ordinal,
                                        );
                                        let _ = driver.enqueue_limit_answer(
                                            &origin,
                                            script.invocation_id,
                                            script.request_ordinal,
                                            script.at,
                                            generation,
                                            observation,
                                        );
                                    }
                                    break;
                                }
                                ScriptAdmission::Refused => break,
                            }
                        }
                        Err(OriginRefusal::PolicyDenied { cause, reply_chain }) => {
                            if let CommittedOperation::Script(script) = operation {
                                if !matches!(
                                    ports.admit_command(&reply_chain, event.chat_id, event.view_id),
                                    ScriptAdmission::Run
                                ) {
                                    break;
                                }
                                if script.source.is_ok() {
                                    denials.push(policy_denial_outcome(
                                        event.view_id,
                                        script,
                                        cause,
                                    ));
                                }
                            }
                        }
                        Err(OriginRefusal::Unavailable) => {}
                    }
                }
                if !denials.is_empty() {
                    ports.commit_policy_denials(event.chat_id, event.view_id, denials)?;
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
                    | RegistryEvent::ChatParentUpdated(chat)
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
    fn emit_only_denies_chat_id_with_turn_profile() {
        let profile = ScriptTurnProfile::EmitOnly;
        let effective = resolve_script_policy(&Default::default(), &Default::default(), profile);
        assert_eq!(
            chat_id_policy_denial(&effective, profile),
            Some(DenialCause::TurnProfile)
        );
    }

    #[test]
    fn legacy_and_script_requests_are_offered_in_committed_ordinal_order() {
        let scripts = [2, 4].map(|request_ordinal| CommittedScript {
            request_ordinal,
            invocation_id: "00000000-0000-4000-8000-000000000001",
            at: "synthetic-time",
            source: Ok("return chat_id()"),
            kind: garcon_contract::script_frame::ScriptKind::Ordinary,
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
            data_unavailable: false,
            data: None,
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

    fn runs(admission: ScriptAdmission) -> bool {
        matches!(admission, ScriptAdmission::Run)
    }

    #[test]
    fn sequential_finished_chats_do_not_exhaust_live_chain_capacity() {
        let chains = ReplyChains::default();
        for chat in 0..=MAX_REPLY_CHAINS {
            let chain = chains.acquire(&chat.to_string()).unwrap();
            assert!(runs(chain.admit()));
        }
        assert!(chains.acquire("next-chat").is_some());
        assert!(chains.active.borrow().len() <= MAX_REPLY_CHAINS);
    }

    #[test]
    fn a_turn_started_by_a_result_keeps_the_count_until_real_input_or_stop() {
        let chains = ReplyChains::default();
        let parent = chains.acquire("parent").unwrap();
        for _ in 0..MAX_COMMANDS_PER_INPUT {
            assert!(runs(parent.admit()));
        }
        let queued = ScriptControlCheck::for_reply(
            ScriptTurnProfile::Unattended,
            true,
            parent.clone(),
            || true,
        );
        drop(parent);
        let started = chains.acquire("parent").unwrap();
        assert!(
            matches!(started.admit(), ScriptAdmission::LimitReached),
            "a turn started by a result must continue the count of its chain"
        );
        assert!(matches!(started.admit(), ScriptAdmission::Refused));
        let other_chats: Vec<_> = (1..MAX_REPLY_CHAINS)
            .map(|id| chains.acquire(&id.to_string()).unwrap())
            .collect();
        assert!(chains.acquire("overflow").is_none());
        chains.note_input("parent");
        assert!(runs(started.admit()));
        chains.discard("parent");
        assert!(!queued.is_current());
        assert!(matches!(started.admit(), ScriptAdmission::Refused));
        assert!(runs(chains.acquire("parent").unwrap().admit()));
        assert_eq!(other_chats.len(), MAX_REPLY_CHAINS - 1);
    }
}
