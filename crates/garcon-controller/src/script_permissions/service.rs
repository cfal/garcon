use std::{rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_base::{KeyedLock, subscription::Subscription};
use garcon_chats::store::{
    ChatRegistry, RegistryDurability, RegistryError, RegistryEvent, ScriptChatAuthority,
};
use garcon_contract::{
    chat_id::ChatId,
    error_codes::ErrorCode,
    executors::LOCAL_EXECUTOR_ID,
    script_permissions::{
        ChatScriptPolicySnapshot, DecideScriptApprovalRequest, EffectiveScriptPolicy,
        ExecutorScriptPolicySnapshot, ExecutorScriptRules, RevokeScriptGrantRequest,
        ScriptActivityPhase, ScriptTurnProfile, SetChatScriptPermissionsRequest,
        SetExecutorScriptPermissionsRequest, SetWorkspaceScriptPermissionsRequest,
        WorkspaceScriptPolicyEditor, WorkspaceScriptPolicySnapshot, resolve_script_policy,
    },
};
use garcon_http::{
    routes::script_permissions::ScriptPermissionRoutes, server_event_wiring::ServerEventWiring,
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use garcon_ledger::{
    service::{TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService},
    store::TranscriptLedgerStore,
};
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::settings::{SettingsChange, SettingsStore};
use tokio_util::sync::CancellationToken;

use super::broker::{
    CurrentScriptPolicy, ScriptApprovalBroker, ScriptOrigin, ScriptPolicyError, ScriptPolicyStamp,
};

#[cfg(test)]
mod tests;

const VIEW_LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

struct Authority {
    chats: Rc<ChatRegistry>,
    settings: Rc<SettingsStore>,
    executors: Rc<ExecutorManager>,
    transcripts: Rc<TranscriptLedgerStore>,
}

pub(crate) struct ScriptPermissionService {
    authority: Rc<Authority>,
    pub(crate) broker: Rc<ScriptApprovalBroker>,
    activities: Rc<garcon_chats::script_activities::ScriptActivityStore>,
    chat_lock: Rc<KeyedLock>,
    editor_epoch: String,
    _subscriptions: [Subscription; 6],
}

pub(crate) struct ScriptPermissionServiceDeps<'a> {
    pub chats: Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub executors: Rc<ExecutorManager>,
    pub transcripts: Rc<TranscriptLedgerStore>,
    pub ledger: &'a Rc<TranscriptLedgerService>,
    pub wiring: &'a Rc<ServerEventWiring>,
    pub chat_lock: Rc<KeyedLock>,
    pub clock: Rc<dyn Clock>,
    pub activities: Rc<garcon_chats::script_activities::ScriptActivityStore>,
}

impl ScriptPermissionService {
    pub(crate) fn new(deps: ScriptPermissionServiceDeps<'_>) -> Rc<Self> {
        let ScriptPermissionServiceDeps {
            chats,
            settings,
            executors,
            transcripts,
            ledger,
            wiring,
            chat_lock,
            clock,
            activities,
        } = deps;
        let authority = Rc::new(Authority {
            chats,
            settings,
            executors,
            transcripts,
        });
        let broker = Rc::new(ScriptApprovalBroker::with_activities(
            Rc::new({
                let authority = authority.clone();
                move |origin| authority.current(origin)
            }),
            Rc::new({
                let wiring = Rc::downgrade(wiring);
                move |chat| {
                    if let Some(wiring) = wiring.upgrade() {
                        wiring.notify_chat_script_permissions_invalidated(chat);
                    }
                }
            }),
            clock,
            activities.clone(),
        ));
        wiring.bind_pending_script_approval({
            let broker = Rc::downgrade(&broker);
            move |chat| {
                broker
                    .upgrade()
                    .is_some_and(|broker| broker.has_pending_approval(chat, None))
            }
        });
        let registry_changes = authority.chats.subscribe(Rc::new({
            let broker = Rc::downgrade(&broker);
            move |event| {
                if let RegistryEvent::ChatRemoved(chat, _)
                | RegistryEvent::ChatScriptPermissionsUpdated(chat)
                | RegistryEvent::ChatParentUpdated(chat)
                | RegistryEvent::ChatScriptAuthorityUpdated(chat) = event
                    && let Some(broker) = broker.upgrade()
                {
                    broker.invalidate_chat(chat);
                }
                Ok(())
            }
        }));
        let ledger_changes = ledger.subscribe(Rc::new({
            let broker = Rc::downgrade(&broker);
            move |event| {
                if let TranscriptCommitEvent::ViewReplaced { chat_id, .. } = event.as_ref()
                    && let (Some(broker), Ok(chat)) = (broker.upgrade(), ChatId::parse_str(chat_id))
                {
                    broker.invalidate_chat(&chat);
                }
                TranscriptCommitWork::Complete(Ok(()))
            }
        }));
        let approval_opened = broker.opened.subscribe(Rc::new({
            let settings = authority.settings.clone();
            let broker = Rc::downgrade(&broker);
            move |chat, id, _| {
                if settings.is_archived(chat)
                    && let Some(broker) = broker.upgrade()
                {
                    broker.withdraw_pending(chat, id);
                }
            }
        }));
        let settings_changes = authority.settings.on_change(Rc::new({
            let settings = Rc::downgrade(&authority.settings);
            let broker = Rc::downgrade(&broker);
            move |change| {
                let Some(broker) = broker.upgrade() else {
                    return Ok(());
                };
                match change {
                    SettingsChange::RemoteSettings => broker.invalidate_stale(),
                    SettingsChange::List { chat_id, .. }
                        if settings.upgrade().is_some_and(|s| s.is_archived(chat_id))
                            && let Ok(id) = ChatId::parse_str(chat_id) =>
                    {
                        broker.cancel_pending(&id)
                    }
                    _ => {}
                }
                Ok(())
            }
        }));
        let executor_changes = authority.executors.on_changed(Rc::new({
            let broker = Rc::downgrade(&broker);
            move || {
                if let Some(broker) = broker.upgrade() {
                    broker.invalidate_stale();
                }
            }
        }));
        let dial_changes = authority.executors.on_availability_changed(Rc::new({
            let broker = Rc::downgrade(&broker);
            move |_, _| {
                if let Some(broker) = broker.upgrade() {
                    broker.invalidate_stale();
                }
            }
        }));
        Rc::new(Self {
            authority,
            broker,
            activities,
            chat_lock,
            editor_epoch: uuid::Uuid::new_v4().to_string(),
            _subscriptions: [
                registry_changes,
                ledger_changes,
                approval_opened,
                settings_changes,
                executor_changes,
                dial_changes,
            ],
        })
    }

    pub(crate) fn close(&self) {
        self.broker.seal();
    }

    async fn ensure_view(&self, id: &ChatId, signal: &CancellationToken) -> ExecutorResult<()> {
        if !self.authority.chats.has_chat(id) {
            return Err(chat_missing().into());
        }
        if self
            .authority
            .transcripts
            .existing_current_view(id)
            .is_err()
        {
            let key = self.authority.transcripts.capture_chat_key(id)?;
            tokio::select! {
                biased;
                _ = signal.cancelled() => return Err(unavailable().into()),
                result = tokio::time::timeout(VIEW_LOOKUP_TIMEOUT, self.authority.transcripts.probe_existing_pinned(&key)) => {
                    let _pin = result.map_err(|_| unavailable())??;
                }
            }
        }
        Ok(())
    }

    fn chat_snapshot(&self, chat_id: &ChatId) -> ExecutorResult<ChatScriptPolicySnapshot> {
        let chat = self.authority.chat(chat_id)?;
        let workspace = self
            .authority
            .settings
            .script_policy()
            .ok_or_else(unavailable)?;
        let policy_revision = self
            .authority
            .chat_policy_revision(&self.editor_epoch, &chat)
            .ok_or_else(unavailable)?;
        let view = self.authority.transcripts.existing_current_view(chat_id)?;
        let origin = ScriptOrigin {
            chat_id: chat_id.clone(),
            transcript_view_id: view
                .as_ref()
                .map_or_else(String::new, |view| view.view_id.as_str().into()),
            agent_ownership_epoch: chat.agent_ownership_epoch.clone(),
            executor_id: chat.executor_id.clone(),
            turn_id: String::new(),
            profile: ScriptTurnProfile::Interactive,
            legacy: false,
        };
        let (policy, ceiling) = self
            .authority
            .resolve_with_ceiling(&origin, &chat, workspace, false)
            .ok_or_else(unavailable)?;
        let (mut approval, session_grants) = if view.is_some() {
            self.broker.views(&origin, &policy.stamp)
        } else {
            (None, Vec::new())
        };
        let mut activities = match view.as_ref() {
            Some(view) => self.activities.snapshot(
                chat_id.as_str(),
                view.view_id.as_str(),
                &origin.agent_ownership_epoch,
            ),
            None => Vec::new(),
        };
        if let Some(approval) = &mut approval {
            let matching_waiting = approval.tool_id.as_deref().is_some_and(|tool_id| {
                activities.iter().any(|activity| {
                    activity.tool_id == tool_id && activity.phase == ScriptActivityPhase::Waiting
                })
            });
            if !matching_waiting {
                approval.tool_id = None;
            }
        }
        let approval_tool_id = approval
            .as_ref()
            .and_then(|approval| approval.tool_id.as_deref());
        activities.retain(|activity| {
            activity.phase != ScriptActivityPhase::Waiting
                || approval_tool_id == Some(activity.tool_id.as_str())
        });
        Ok(ChatScriptPolicySnapshot {
            chat_id: chat_id.clone(),
            transcript_view_id: view.map(|_| origin.transcript_view_id),
            agent_ownership_epoch: chat.agent_ownership_epoch,
            policy_revision,
            chat_script_permissions: chat.chat_script_permissions,
            ceiling,
            effective: policy.effective,
            approval,
            session_grants,
            activities,
        })
    }
}

impl Authority {
    fn chat(&self, id: &ChatId) -> Result<ScriptChatAuthority, DomainError> {
        self.chats.script_policy(id).ok_or_else(|| {
            if self.chats.has_chat(id) {
                unavailable()
            } else {
                chat_missing()
            }
        })
    }

    fn chat_policy_revision(
        &self,
        editor_epoch: &str,
        chat: &ScriptChatAuthority,
    ) -> Option<String> {
        let workspace_generation = self.local_generation(&chat.executor_id)?;
        let executor_generation = self.chat_editor_executor_generation(&chat.executor_id);
        Some(format!(
            "{editor_epoch}:{workspace_generation}:{executor_generation}:{}",
            chat.revision
        ))
    }

    fn local_generation(&self, id: &str) -> Option<String> {
        if id == LOCAL_EXECUTOR_ID {
            self.settings.script_authority_generation()
        } else {
            Some(String::new())
        }
    }

    fn chat_editor_executor_generation(&self, executor_id: &str) -> String {
        if executor_id == LOCAL_EXECUTOR_ID {
            return String::new();
        }
        self.executors.config.require(executor_id).map_or_else(
            |_| String::new(),
            |config| {
                if config.enabled {
                    config.script_policy_revision
                } else {
                    format!("disabled-{}", config.script_policy_revision)
                }
            },
        )
    }

    fn current(&self, origin: &ScriptOrigin) -> Option<CurrentScriptPolicy> {
        let chat = self.chats.script_policy(&origin.chat_id)?;
        let view = self
            .transcripts
            .existing_current_view(&origin.chat_id)
            .ok()??;
        if origin.agent_ownership_epoch != chat.agent_ownership_epoch
            || origin.executor_id != chat.executor_id
            || origin.transcript_view_id != view.view_id.as_str()
            || origin.turn_id.is_empty()
        {
            return None;
        }
        self.resolve(origin, &chat, self.settings.script_policy()?, true)
    }

    fn resolve(
        &self,
        origin: &ScriptOrigin,
        chat: &ScriptChatAuthority,
        workspace: WorkspaceScriptPolicySnapshot,
        for_execution: bool,
    ) -> Option<CurrentScriptPolicy> {
        self.resolve_with_ceiling(origin, chat, workspace, for_execution)
            .map(|(policy, _)| policy)
    }

    fn resolve_with_ceiling(
        &self,
        origin: &ScriptOrigin,
        chat: &ScriptChatAuthority,
        workspace: WorkspaceScriptPolicySnapshot,
        for_execution: bool,
    ) -> Option<(CurrentScriptPolicy, EffectiveScriptPolicy)> {
        let instance = self.executors.ready_instance_id(&chat.executor_id);
        let (limits, executor_generation) =
            match super::executor_policy(&self.executors, &workspace, &chat.executor_id) {
                Some(policy) => policy,
                None if !for_execution => {
                    let rules = self
                        .executors
                        .config
                        .require(&chat.executor_id)
                        .map_or_else(
                            |_| {
                                ExecutorScriptRules::preset(
                                    garcon_contract::script_permissions::ScriptPreset::Off,
                                )
                            },
                            |config| config.script,
                        );
                    (rules, String::new())
                }
                None => return None,
            };
        if for_execution && instance.is_err() {
            return None;
        }
        let executor_generation = format!("{}:{executor_generation}", instance.unwrap_or_default());
        let ceiling =
            resolve_script_policy(&limits, &chat.launch_script_restriction, origin.profile);
        let effective = resolve_script_policy(&limits, &chat.script_permissions, origin.profile);
        Some((
            CurrentScriptPolicy {
                stamp: ScriptPolicyStamp {
                    workspace_generation: self.local_generation(&chat.executor_id)?,
                    executor_generation,
                    chat_generation: chat.revision,
                },
                effective,
            },
            ceiling,
        ))
    }
}

#[async_trait(?Send)]
impl ScriptPermissionRoutes for ScriptPermissionService {
    fn workspace(&self) -> ExecutorResult<WorkspaceScriptPolicyEditor> {
        Ok(self
            .authority
            .settings
            .script_policy_editor()
            .ok_or_else(unavailable)?)
    }

    async fn set_workspace(
        &self,
        request: SetWorkspaceScriptPermissionsRequest,
    ) -> ExecutorResult<WorkspaceScriptPolicyEditor> {
        Ok(self
            .authority
            .settings
            .set_script_policy_editor(request)
            .await?)
    }

    fn executor(&self, id: &str) -> ExecutorResult<ExecutorScriptPolicySnapshot> {
        let config = self.authority.executors.config.require(id)?;
        Ok(config.into_script_policy())
    }

    async fn set_executor(
        &self,
        id: String,
        request: SetExecutorScriptPermissionsRequest,
    ) -> ExecutorResult<ExecutorScriptPolicySnapshot> {
        self.authority
            .executors
            .set_script_policy(id, request, Rc::new(|| Ok(())))
            .await
    }

    async fn chat(
        &self,
        id: &ChatId,
        cancellation: &CancellationToken,
    ) -> ExecutorResult<ChatScriptPolicySnapshot> {
        self.ensure_view(id, cancellation).await?;
        self.chat_snapshot(id)
    }

    async fn set_chat(
        &self,
        request: SetChatScriptPermissionsRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot> {
        let id = &request.chat_id;
        self.chat_lock
            .run_exclusive(
                &format!("chat:{id}"),
                || async {
                    self.ensure_view(id, &CancellationToken::new()).await?;
                    let current = self.chat_snapshot(id)?;
                    if request.transcript_view_id != current.transcript_view_id {
                        return Err(DomainError::new(
                            ErrorCode::STALE_TRANSCRIPT_VIEW,
                            "Chat transcript changed",
                            409,
                            false,
                        )
                        .into());
                    }
                    if request.agent_ownership_epoch != current.agent_ownership_epoch {
                        return Err(DomainError::new(
                            ErrorCode::STALE_CHAT_OWNERSHIP,
                            "Chat ownership changed",
                            409,
                            false,
                        )
                        .into());
                    }
                    if request.policy_revision != current.policy_revision {
                        return Err(policy_changed().into());
                    }
                    let revision = self.authority.chat(id)?.revision;
                    let authority = self.authority.clone();
                    let editor_epoch = self.editor_epoch.clone();
                    let expected_revision = request.policy_revision.clone();
                    let chat_id = id.clone();
                    let updated = self
                        .authority
                        .chats
                        .set_chat_script_permissions_with_authority(
                            id,
                            revision,
                            request.chat_script_permissions,
                            Some(Rc::new(move || {
                                let chat = authority.chat(&chat_id)?;
                                let current = authority
                                    .chat_policy_revision(&editor_epoch, &chat)
                                    .ok_or_else(unavailable)?;
                                if current != expected_revision {
                                    return Err(policy_changed());
                                }
                                Ok(())
                            })),
                        )
                        .await
                        .map_err(chat_write_error)?
                        .ok_or_else(chat_missing)?;
                    if updated.durability != RegistryDurability::Durable {
                        self.broker.invalidate_chat(id);
                        return Err(unavailable().into());
                    }
                    self.chat_snapshot(id)
                },
                None,
            )
            .await
            .map_err(|_| unavailable())?
    }

    async fn decide(
        &self,
        request: DecideScriptApprovalRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot> {
        let id = request.chat_id.clone();
        self.broker.decide(request).map_err(approval_error)?;
        self.chat_snapshot(&id)
    }

    async fn revoke(
        &self,
        request: RevokeScriptGrantRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot> {
        let id = request.chat_id.clone();
        self.broker.revoke(request).map_err(approval_error)?;
        self.chat_snapshot(&id)
    }
}

fn policy_changed() -> DomainError {
    DomainError::new(
        ErrorCode::SCRIPT_POLICY_CHANGED,
        "Script policy changed",
        409,
        false,
    )
}

fn unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::SCRIPT_POLICY_UNAVAILABLE,
        "Script policy is unavailable",
        503,
        true,
    )
}

fn chat_missing() -> DomainError {
    DomainError::new(ErrorCode::SESSION_NOT_FOUND, "Chat not found", 404, false)
}

fn approval_error(error: ScriptPolicyError) -> DomainError {
    DomainError::new(
        ErrorCode::SCRIPT_POLICY_CHANGED,
        error.to_string(),
        409,
        false,
    )
}

fn chat_write_error(error: RegistryError) -> Box<dyn std::error::Error> {
    match error {
        RegistryError::Domain(error) => error.into(),
        RegistryError::DurabilityUnknown(_) => unavailable().into(),
        error => error.into(),
    }
}
