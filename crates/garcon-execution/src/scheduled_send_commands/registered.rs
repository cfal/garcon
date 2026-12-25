use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::{
    chat_command_contracts::{AgentRunCommandRequest, CommandRoutingOverrides},
    chat_modes::PermissionMode,
    executors::{LOCAL_EXECUTOR_ID, effective_executor_id},
    script_permissions::{
        ExecutorScriptRules, ScriptPermissions, ScriptTurnProfile, resolve_script_policy,
    },
    trimmed_string::NonEmptyTrimmedString,
    workflows::workflow_json_digest,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::OptionalNullable;
use garcon_stores::scheduled_prompts::store::WorkflowPromptGrant;

use crate::{
    queue_commands::QueueCommands,
    registered_execution_commands::chat_execution_policy,
    session_commands::SessionCommands,
    start_commands::StartCommands,
    workflow_control::{
        WorkflowControlCheck, WorkflowControlFence, WorkflowControlIdentity, WorkflowControlTarget,
        require_workflow_conversation,
    },
};

use super::*;

pub(crate) struct ScheduledSendCommands {
    pub queue: Rc<QueueCommands>,
    pub session: Rc<SessionCommands>,
    pub start: Rc<StartCommands>,
}

impl ScheduledSendCommands {
    pub(crate) async fn submit_scheduled_existing_chat(
        self: &Rc<Self>,
        input: ScheduledExistingChatInput,
    ) -> ExecutionOperationResult<ScheduledExistingChatOutcome> {
        if let Some(grant) = &input.workflow_grant {
            let key = self.session.transcripts.capture_chat_key(&grant.chat_id)?;
            let _pin = self.session.transcripts.probe_existing_pinned(&key).await?;
            return submit(&self.queue.support, self.clone(), input).await;
        }
        submit(&self.queue.support, self.clone(), input).await
    }

    pub(crate) fn workflow_prompt_grant(
        &self,
        caller: WorkflowControlIdentity,
        target: &WorkflowControlTarget,
        fence: &WorkflowControlFence,
    ) -> ExecutionOperationResult<WorkflowPromptGrant> {
        caller.validate()?;
        let crate::workflow_control::WorkflowControlActor::ApprovedBy(approved_by) = caller.actor
        else {
            return Err(stale_workflow_prompt().into());
        };
        fence.check((self.queue.support.now)())?;
        let chat = self
            .queue
            .support
            .chats
            .get_chat(&target.chat_id)
            .ok_or_else(stale_workflow_prompt)?;
        let authority = self
            .queue
            .support
            .chats
            .script_policy(&target.chat_id)
            .ok_or_else(stale_workflow_prompt)?;
        let policy_revision = workflow_prompt_policy(
            &self.start,
            &target.executor_id,
            &authority.script_permissions,
        )?;
        let grant = WorkflowPromptGrant {
            run_id: caller.run_id,
            operation_id: caller.operation_id,
            attempt: caller.attempt,
            approved_by,
            chat_id: target.chat_id.to_string(),
            view_id: target.transcript_view_id.clone(),
            ownership_epoch: target.agent_ownership_epoch.clone(),
            executor_id: target.executor_id.clone(),
            permission_mode: chat.permission_mode,
            script_permissions: authority.script_permissions,
            policy_revision,
            api_provider_id: chat.api_provider_id.map(NonEmptyTrimmedString::into_string),
        };
        self.check_workflow_prompt(&grant, &target.executor_instance_id, fence)?;
        Ok(grant)
    }

    pub(crate) fn check_workflow_prompt(
        &self,
        grant: &WorkflowPromptGrant,
        instance: &str,
        fence: &WorkflowControlFence,
    ) -> ExecutionOperationResult<()> {
        fence.check((self.queue.support.now)())?;
        assert_workflow_prompt(&self.start, grant, instance)
    }
}

fn stale_workflow_prompt() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_CONFLICT,
        "The scheduled workflow prompt target or its approved permissions changed.",
        409,
        false,
    )
}

fn workflow_prompt_policy(
    start: &StartCommands,
    executor_id: &str,
    restriction: &ScriptPermissions,
) -> ExecutionOperationResult<String> {
    let rules = if executor_id == LOCAL_EXECUTOR_ID {
        start
            .settings
            .script_policy()
            .ok_or_else(stale_workflow_prompt)?
            .local_script
    } else {
        let config = start
            .manager
            .config
            .require(executor_id)
            .map_err(|_| stale_workflow_prompt())?;
        if !config.enabled {
            return Err(stale_workflow_prompt().into());
        }
        config.script
    };
    Ok(prompt_policy_revision(&rules, restriction))
}

fn prompt_policy_revision(rules: &ExecutorScriptRules, restriction: &ScriptPermissions) -> String {
    let effective = resolve_script_policy(rules, restriction, ScriptTurnProfile::Unattended);
    workflow_json_digest(serde_json::json!({"scope": rules.scope, "rules": effective}))
}

fn assert_workflow_prompt(
    start: &StartCommands,
    grant: &WorkflowPromptGrant,
    instance: &str,
) -> ExecutionOperationResult<()> {
    if start.ownership.has_pending(&grant.chat_id) {
        return Err(stale_workflow_prompt().into());
    }
    let chat = start
        .support
        .chats
        .get_chat(&grant.chat_id)
        .ok_or_else(stale_workflow_prompt)?;
    let authority = start
        .support
        .chats
        .script_policy(&grant.chat_id)
        .ok_or_else(stale_workflow_prompt)?;
    let view = start
        .transcript_store
        .existing_current_view(&grant.chat_id)?
        .ok_or_else(stale_workflow_prompt)?;
    if view.view_id.as_str() != grant.view_id
        || chat.agent_ownership_epoch != grant.ownership_epoch
        || effective_executor_id(chat.executor_id.as_deref()) != grant.executor_id
        || chat.permission_mode != grant.permission_mode
        || matches!(
            chat.permission_mode,
            PermissionMode::ManualBypass | PermissionMode::BypassPermissions
        )
        || authority.script_permissions != grant.script_permissions
        || chat.api_provider_id.as_deref() != grant.api_provider_id.as_deref()
        || workflow_prompt_policy(start, &grant.executor_id, &authority.script_permissions)?
            != grant.policy_revision
        || start.manager.ready_instance_id(&grant.executor_id)? != instance
    {
        return Err(stale_workflow_prompt().into());
    }
    require_workflow_conversation(
        &start.directory,
        &chat.agent_id,
        chat.executor_id.as_deref(),
        &chat.model,
    )
}

#[async_trait(?Send)]
impl LockedScheduledSend for ScheduledSendCommands {
    fn workflow_guard(
        &self,
        grant: WorkflowPromptGrant,
    ) -> ExecutionOperationResult<WorkflowControlCheck> {
        let worker = self.start.manager.ready_instance_id(&grant.executor_id)?;
        assert_workflow_prompt(&self.start, &grant, &worker)?;
        let start = self.start.clone();
        Ok(WorkflowControlCheck::new(move || {
            assert_workflow_prompt(&start, &grant, &worker)
        }))
    }
    fn selection(&self, chat: &str) -> Option<ScheduledPromptExecutionSelection> {
        let current = self.queue.support.chats.get_chat(chat)?;
        Some(ScheduledPromptExecutionSelection {
            agent_id: current.agent_id,
            agent_ownership_epoch: Some(current.agent_ownership_epoch),
            model: Some(current.model),
        })
    }

    fn execution_policy(&self, chat: &str) -> ExecutionOperationResult<AgentExecutionPolicy> {
        chat_execution_policy(&self.queue.support.chats, &self.queue.directory, chat)
    }

    async fn current_view(&self, chat: &str) -> ExecutionOperationResult<String> {
        Ok(self
            .queue
            .support
            .current_transcript_view(chat)
            .await?
            .view_id
            .as_str()
            .to_owned())
    }

    async fn assert_current_view(&self, chat: &str, view: &str) -> ExecutionOperationResult<()> {
        self.queue
            .support
            .assert_current_transcript_view(chat, view)
            .await
    }

    fn owns_execution(&self, chat: &str) -> bool {
        self.queue.queue.owns_execution(chat)
    }

    async fn read_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.queue.queue.read_chat_execution_control(chat).await
    }

    async fn enqueue(
        &self,
        input: QueueEntryCreateCommandRequest,
        deadline: f64,
    ) -> ExecutionOperationResult<String> {
        Ok(self
            .queue
            .create_scheduled_locked(input, deadline)
            .await?
            .entry_id)
    }

    async fn run(&self, input: ScheduledRun, deadline: f64) -> ExecutionOperationResult<()> {
        let request = AgentRunCommandRequest {
            client_request_id: input.client_request_id,
            client_message_id: input.client_message_id,
            chat_id: input.chat_id,
            transcript_view_id: input.transcript_view_id,
            command: input.command,
            excluded_resend_ordinals: None,
            images: None,
            permission_mode: None,
            thinking_mode: None,
            agent_settings: None,
            model: None,
            routing: CommandRoutingOverrides {
                api_provider_id: OptionalNullable::ABSENT,
                model_endpoint_id: OptionalNullable::ABSENT,
                model_protocol: OptionalNullable::ABSENT,
            },
            expected_agent_id: None,
            expected_agent_ownership_epoch: None,
            tags_to_add: None,
            permission_fallback_policy: None,
            handoff: None,
            user_message_presentation: None,
            inter_agent_message: None,
            question_reply: None,
        };
        if let Some(guard) = input.workflow_guard {
            self.session
                .submit_scheduled_workflow_prompt_locked(request, deadline, guard)
                .await?;
        } else {
            self.session
                .submit_http_run_locked(&request, Some(deadline))
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::script_permissions::{
        ExecutorScope, ScriptPermissionKey, ScriptPermissionValue,
    };

    #[test]
    fn saved_prompt_binds_effective_unattended_rules_and_scope() {
        let restriction = ScriptPermissions::default();
        let mut rules = ExecutorScriptRules::preset(
            garcon_contract::script_permissions::ScriptPreset::Standard,
        );
        let saved = prompt_policy_revision(&rules, &restriction);
        let effective = resolve_script_policy(&rules, &restriction, ScriptTurnProfile::Unattended);
        assert_eq!(
            effective.rules[&ScriptPermissionKey::Schedules].value,
            ScriptPermissionValue::Deny
        );
        assert_eq!(
            effective.rules[&ScriptPermissionKey::ReadChats].value,
            ScriptPermissionValue::Allow
        );
        assert_ne!(
            saved,
            prompt_policy_revision(&rules, &ScriptPermissions::OFF)
        );
        rules.scope = ExecutorScope::AllExecutors;
        assert_ne!(saved, prompt_policy_revision(&rules, &restriction));
        rules.scope = ExecutorScope::ThisExecutor;
        rules = ExecutorScriptRules::default();
        assert_ne!(saved, prompt_policy_revision(&rules, &restriction));
        let denied =
            ExecutorScriptRules::preset(garcon_contract::script_permissions::ScriptPreset::Off);
        assert_eq!(
            prompt_policy_revision(&denied, &restriction),
            prompt_policy_revision(&denied, &ScriptPermissions::OFF)
        );
    }
}
