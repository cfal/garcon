use garcon_contract::{
    chat_id::ChatId,
    executors::effective_executor_id,
    script_permissions::{
        ExecutorScope, ExecutorScriptRules, ScriptPermissionKey as Key,
        ScriptPermissionValue as Value, ScriptPermissions, ScriptTurnProfile,
        resolve_script_policy, script_policy_permission,
    },
    start_selection::DelegatingChat,
    workflow_workspace::WorkflowWorkspaceCall as Call,
    workflows::workflow_json_digest,
};
use garcon_execution::agent_start_selection_service::{
    DelegatedAuthority, DelegatedScriptCeiling, delegated_mode_allowed, delegation_source,
    outside_project, unrestricted_script_parent,
};
use garcon_stores::workflows::records::WorkflowChatRights;

use super::{WorkflowDriver, attempt::Prepared, pass::RunContext, ports::ApprovedLaunch};

const UNAVAILABLE: &str = "The workflow could not verify the starting chat's script permissions.";
const SCOPE: &str = "The target is outside the starting chat's executor scope.";
const APPROVAL: &str = "This step requires approval that the workflow did not receive.";
const DENIED: &str = "The starting chat's script permissions forbid this step.";

pub(super) struct Rights<'a> {
    driver: &'a WorkflowDriver,
    stored: &'a WorkflowChatRights,
    rules: ExecutorScriptRules,
    permissions: ScriptPermissions,
    current: Option<DelegatingChat>,
    stored_scope: ExecutorScope,
    current_scope: ExecutorScope,
}

impl WorkflowDriver {
    fn executor_rules(&self, id: &str) -> Result<ExecutorScriptRules, &'static str> {
        self.deps.workspace.rules(id).ok_or(UNAVAILABLE)
    }

    pub(crate) fn capture_rights(
        &self,
        chat_id: &ChatId,
    ) -> Result<WorkflowChatRights, &'static str> {
        let registry = &self.deps.registry;
        let chat = registry.script_policy(chat_id).ok_or(UNAVAILABLE)?;
        let rules = self.executor_rules(&chat.executor_id)?;
        let stored = WorkflowChatRights {
            chat_id: chat_id.clone(),
            epoch: chat.agent_ownership_epoch,
            source: delegation_source(&registry.get_chat(chat_id).ok_or(UNAVAILABLE)?),
            scope: rules.scope,
            permissions: rules.chat_limits(&chat.script_permissions),
            approved: Default::default(),
            approved_launches: Default::default(),
        };
        self.rights(&stored, None)?;
        Ok(stored)
    }

    pub(super) fn rights<'a>(
        &'a self,
        stored: &'a WorkflowChatRights,
        run: Option<&str>,
    ) -> Result<Rights<'a>, &'static str> {
        let registry = &self.deps.registry;
        let source = &stored.source.executor_id;
        let mut rules = self.executor_rules(source)?;
        rules.scope = rules.scope.min(stored.scope);
        let mut permissions = rules.chat_limits(&stored.permissions);
        let stored_scope = rules.scope;
        let mut current_scope = ExecutorScope::AllExecutors;
        let mut current = None;
        if let Some(run_parent) = registry.get_chat(&stored.chat_id)
            && (run_parent.agent_ownership_epoch == stored.epoch
                || run.is_some_and(|id| {
                    registry
                        .snapshot()
                        .workflow_runs
                        .get(id)
                        .and_then(|entry| entry.parent_chat_id.as_ref())
                        == Some(&stored.chat_id)
                }))
        {
            let policy = registry.script_policy(&stored.chat_id).ok_or(UNAVAILABLE)?;
            let live = self.executor_rules(&policy.executor_id)?;
            current_scope = live.scope;
            rules.scope = rules.scope.min(live.scope);
            permissions = permissions.intersect(&live.chat_limits(&policy.script_permissions));
            current = Some(delegation_source(&run_parent));
        }
        let rights = Rights {
            driver: self,
            stored,
            rules,
            permissions,
            current,
            stored_scope,
            current_scope,
        };
        rights.require(Key::RunChildChats)?;
        Ok(rights)
    }

    pub(super) fn authorize_child(
        &self,
        run_id: &str,
        stored: Option<&WorkflowChatRights>,
        chat_id: &ChatId,
    ) -> Result<(), &'static str> {
        if let Some(stored) = stored {
            self.rights(stored, Some(run_id))?.child(run_id, chat_id)?;
        }
        Ok(())
    }

    pub(super) fn authorize_launch(
        &self,
        run: &RunContext,
        prepared: &Prepared,
    ) -> Result<Option<ScriptPermissions>, &'static str> {
        let Some(stored) = &run.snapshot.chat_rights else {
            return Ok(None);
        };
        let rights = self.rights(stored, Some(&run.run_id))?;
        let mut child = rights.permissions.clone();
        if let Some(source) = &prepared.source {
            rights.require(Key::ForkChat)?;
            let id = ChatId::parse_str(&source.chat_id).map_err(|_| DENIED)?;
            rights.child(&run.run_id, &id)?;
            let policy = self.deps.registry.script_policy(&id).ok_or(UNAVAILABLE)?;
            let limits = self.executor_rules(&policy.executor_id)?;
            child = child.intersect(&limits.chat_limits(&policy.script_permissions));
        }
        let launch = &prepared.launch;
        rights.target(&launch.executor_id)?;
        let destination = self.executor_rules(&launch.executor_id)?;
        let requested = launch
            .script_permissions
            .clone()
            .map(ScriptPermissions::from)
            .unwrap_or_default();
        let child = child.intersect(&requested);
        if !DelegatedScriptCeiling::allows_child(
            &rights.rules,
            &destination,
            &rights.permissions,
            &child,
        ) {
            return Err("The child would have broader script rights than the starting chat.");
        }
        let mut approval = rights.permissions.narrowing(Key::RunChildChats) == Value::Ask
            || (prepared.source.is_some()
                && rights.permissions.narrowing(Key::ForkChat) == Value::Ask);
        for source in std::iter::once(&stored.source).chain(rights.current.as_ref()) {
            approval |= rights.needs_approval(source, launch)?;
        }
        if approval {
            let action = run.action(prepared.action_index).ok_or(DENIED)?;
            let digest = workflow_json_digest(serde_json::json!([
                action.id,
                super::super::launch::approved_settings(launch),
                action.prompt,
                action.script,
                prepared.data
            ]));
            if !stored.approved_launches.contains(&digest) {
                return Err(APPROVAL);
            }
        }
        Ok(Some(child))
    }
}

impl Rights<'_> {
    fn require(&self, key: Key) -> Result<(), &'static str> {
        let policy = resolve_script_policy(
            &self.rules,
            &self.permissions,
            ScriptTurnProfile::Interactive,
        );
        match script_policy_permission(&policy, &[key]) {
            Ok(Value::Allow) => Ok(()),
            Ok(Value::Ask) if self.stored.approved.contains(&key) => Ok(()),
            Ok(Value::Ask) => Err(APPROVAL),
            _ => Err(DENIED),
        }
    }

    fn target(&self, executor: &str) -> Result<(), &'static str> {
        if !self
            .stored_scope
            .allows(&self.stored.source.executor_id, executor)
            || self
                .current
                .as_ref()
                .is_some_and(|source| !self.current_scope.allows(&source.executor_id, executor))
        {
            return Err(SCOPE);
        }
        Ok(())
    }

    pub(super) fn read_scope(&self, call: &Call) -> Result<Option<String>, &'static str> {
        let filter = |scope: ExecutorScope, id: &str| match call {
            Call::ListChats { .. } | Call::SearchTranscripts { .. } => scope.list_executor(id),
            Call::ReadChat { .. } if scope == ExecutorScope::ThisExecutor => Some(id.to_owned()),
            _ => None,
        };
        let stored = filter(self.stored_scope, &self.stored.source.executor_id);
        let live = self
            .current
            .as_ref()
            .and_then(|source| filter(self.current_scope, &source.executor_id));
        match (stored, live) {
            (Some(a), Some(b)) if a != b => Err(SCOPE),
            (a, b) => Ok(a.or(b)),
        }
    }

    fn child(&self, run: &str, id: &ChatId) -> Result<(), &'static str> {
        let snapshot = self.driver.deps.registry.snapshot();
        let child = snapshot.workflow_child(run, id)?;
        self.target(&effective_executor_id(child.executor_id.as_deref()))
    }

    pub(super) fn workspace(&self, run: &str, call: &Call) -> Result<(), &'static str> {
        match call {
            Call::ListChats { .. } | Call::SearchTranscripts { .. } | Call::ReadChat { .. } => {
                self.require(Key::ReadChats)
            }
            Call::TicketRead { .. } => self.require(Key::ReadTickets),
            Call::StopAgent { chat_id, .. } => self.child(run, chat_id),
            Call::CaptureCheckpoint { chat_id } => {
                self.require(Key::ForkChat)?;
                self.child(run, chat_id)
            }
            Call::TicketWrite { .. } => Err("Workflows started by chats cannot change tickets."),
            Call::SchedulePrompt { .. } => {
                Err("Workflows started by chats cannot schedule prompts.")
            }
        }
    }

    fn needs_approval(
        &self,
        source: &DelegatingChat,
        launch: &ApprovedLaunch,
    ) -> Result<bool, &'static str> {
        let unrestricted = unrestricted_script_parent(
            &source.agent_id,
            source.permission_mode,
            source.executor_id == launch.executor_id,
        );
        if launch.agent_id == "shell" {
            return Ok(!unrestricted);
        }
        let directory = self.driver.deps.workspace.directory().ok_or(UNAVAILABLE)?;
        let permits = |authority| {
            delegated_mode_allowed(
                directory,
                source,
                &launch.agent_id,
                &launch.executor_id,
                &launch.selection,
                authority,
            )
        };
        if !permits(DelegatedAuthority::Policy) && !permits(DelegatedAuthority::UnrestrictedParent)
        {
            if !permits(DelegatedAuthority::ExactTarget) {
                return Err(
                    "The requested permission mode exceeds the starting chat's permissions.",
                );
            }
            return Ok(true);
        }
        Ok(!unrestricted
            && (source.agent_id != launch.agent_id
                || outside_project(
                    &source.executor_id,
                    &source.project_path,
                    &launch.executor_id,
                    &launch.project_path,
                )))
    }
}
