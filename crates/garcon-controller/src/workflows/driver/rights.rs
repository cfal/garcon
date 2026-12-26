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
    DelegatedScriptCeiling, delegated_authority, delegation_source, exact_target_approval,
    outside_project, unrestricted_script_parent,
};
use garcon_stores::workflows::records::WorkflowChatRights;

use super::{WorkflowDriver, attempt::Prepared, pass::RunContext, ports::ApprovedLaunch};

const UNAVAILABLE: &str = "The workflow could not verify the starting chat's script permissions.";
const SCOPE: &str = "The target is outside the starting chat's executor scope.";
const APPROVAL: &str = "This step requires approval that the workflow did not receive.";
const DENIED: &str = "The starting chat's script permissions forbid this step.";

pub(crate) struct Rights<'a> {
    driver: &'a WorkflowDriver,
    stored: &'a WorkflowChatRights,
    rules: ExecutorScriptRules,
    permissions: ScriptPermissions,
    current: Option<DelegatingChat>,
    stored_scope: ExecutorScope,
    current_scope: ExecutorScope,
}

pub(crate) fn resume_key(id: &str, prompt: Option<&str>, data: bool) -> String {
    workflow_json_digest(serde_json::json!(["resume", id, prompt, data]))
}

pub(crate) fn approval_key(
    id: &str,
    launch: &ApprovedLaunch,
    prompt: Option<&str>,
    data: bool,
    fork: bool,
) -> String {
    workflow_json_digest(serde_json::json!([
        id,
        super::super::launch::approved_settings(launch),
        prompt,
        data,
        fork
    ]))
}

impl WorkflowDriver {
    fn executor_rules(&self, id: &str) -> Result<ExecutorScriptRules, &'static str> {
        self.deps.workspace.rules(id).ok_or(UNAVAILABLE)
    }

    pub(crate) fn workflow_ceiling(
        &self,
        chat_id: &ChatId,
    ) -> Result<WorkflowChatRights, &'static str> {
        let registry = &self.deps.registry;
        let chat = registry.script_policy(chat_id).ok_or(UNAVAILABLE)?;
        let rules = self.executor_rules(&chat.executor_id)?;
        let stored = WorkflowChatRights {
            reference: None,
            chat_id: chat_id.clone(),
            epoch: chat.agent_ownership_epoch,
            source: delegation_source(&registry.get_chat(chat_id).ok_or(UNAVAILABLE)?),
            scope: rules.scope,
            permissions: rules.chat_limits(&chat.script_permissions),
            approved: Default::default(),
            approved_launches: Default::default(),
        };
        Ok(stored)
    }

    pub(crate) fn rights<'a>(
        &'a self,
        stored: &'a WorkflowChatRights,
    ) -> Result<Rights<'a>, &'static str> {
        let rights = self.command_rights(stored)?;
        rights.require(Key::RunChildChats)?;
        Ok(rights)
    }

    pub(crate) fn command_rights<'a>(
        &'a self,
        stored: &'a WorkflowChatRights,
    ) -> Result<Rights<'a>, &'static str> {
        let registry = &self.deps.registry;
        let source = &stored.source.executor_id;
        let mut rules = self.executor_rules(source)?;
        rules.scope = rules.scope.min(stored.scope);
        let mut permissions = rules.chat_limits(&stored.permissions);
        let stored_scope = rules.scope;
        let mut current_scope = ExecutorScope::AllExecutors;
        let mut current = None;
        if let Some(run_parent) = registry.get_chat(&stored.chat_id) {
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
        rights.permission(&[Key::RunChildChats])?;
        Ok(rights)
    }

    pub(super) fn may_run(&self, stored: Option<&WorkflowChatRights>) -> bool {
        stored.is_none_or(|stored| self.rights(stored).is_ok())
    }

    pub(super) fn authorize_child(
        &self,
        run_id: &str,
        stored: Option<&WorkflowChatRights>,
        chat_id: &ChatId,
    ) -> Result<(), &'static str> {
        if let Some(stored) = stored {
            self.rights(stored)?.child(run_id, chat_id)?;
        }
        Ok(())
    }

    pub(super) fn authorize_resume(
        &self,
        run: &str,
        stored: Option<&WorkflowChatRights>,
        id: &ChatId,
        allow_steer: bool,
    ) -> Result<(), &'static str> {
        let Some(stored) = stored else { return Ok(()) };
        let rights = self.rights(stored)?;
        rights.child(run, id)?;
        if allow_steer && self.deps.workspace.archived(&stored.chat_id) {
            return Err("An archived starting chat cannot steer a child chat.");
        }
        if self.deps.workspace.archived(id) {
            return Err("The workflow cannot resume an archived chat.");
        }
        let child = delegation_source(&self.deps.registry.get_chat(id).ok_or(UNAVAILABLE)?);
        let approved = stored
            .approved_launches
            .contains(&workflow_json_digest(serde_json::json!(child)));
        if !rights.sources().all(|(source, _)| {
            delegated_authority(
                self.deps.workspace.directory(),
                source,
                &child.agent_id,
                &child.executor_id,
                &child.route,
                child.permission_mode,
                approved,
            )
            .is_some()
        }) {
            return Err(
                "The child chat's permission mode exceeds the starting chat's permissions.",
            );
        }
        Ok(())
    }

    pub(super) fn authorize_destination(
        &self,
        run: &RunContext,
        action: &garcon_contract::workflows::WorkflowAction,
        data: &garcon_contract::workflows::WorkflowData,
    ) -> Result<(), String> {
        if let Some(stored) = &run.snapshot.chat_rights {
            let rights = self.rights(stored)?;
            let executor = super::super::launch::invocation_executor(&run.snapshot, action, data)
                .map_err(|e| e.message)?;
            rights.target(&executor)?;
            for other in super::super::launch::static_executors(&run.snapshot) {
                rights.target(&other)?;
            }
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
        let rights = self.rights(stored)?;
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
        let child = rights.launch_limits(launch, &child)?;
        let mut approval = rights.asks_for_launch(prepared.source.is_some())?;
        for (source, _) in rights.sources() {
            approval |= rights.needs_approval(source, launch)?;
        }
        if approval && !(prepared.approved_command && launch.agent_id == "shell") {
            if stored.approved_launches.is_empty() {
                return Err(APPROVAL);
            }
            let action = run.action(prepared.action_index).ok_or(DENIED)?;
            let prompt = action.prompt.as_deref().or(action.script.as_deref());
            let approved = |data| {
                stored.approved_launches.contains(&approval_key(
                    &action.id,
                    launch,
                    prompt.map(|literal| {
                        prepared
                            .data
                            .get("prompt")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or(literal)
                    }),
                    data,
                    prepared.source.is_some(),
                ))
            };
            if !(approved(prepared.data.contains_key("data"))
                || prepared.run_only && approved(false))
            {
                return Err(
                    "This step's destination, prompt or attached data does not match the approved plan.",
                );
            }
        }
        Ok(Some(child))
    }
}

impl Rights<'_> {
    pub(crate) fn launch_limits(
        &self,
        launch: &ApprovedLaunch,
        child: &ScriptPermissions,
    ) -> Result<ScriptPermissions, &'static str> {
        self.target(&launch.executor_id)?;
        let mut destination = self.driver.executor_rules(&launch.executor_id)?;
        if launch.executor_id == self.stored.source.executor_id
            && self
                .current
                .as_ref()
                .is_none_or(|c| c.executor_id == self.stored.source.executor_id)
        {
            destination.scope = self.stored_scope;
        }
        let requested = launch
            .script_permissions
            .clone()
            .map(ScriptPermissions::from)
            .unwrap_or_default();
        let child = child.intersect(&requested);
        if !DelegatedScriptCeiling::allows_child(
            &self.rules,
            &destination,
            &self.permissions,
            &child,
        ) {
            return Err("The child would have broader script rights than the starting chat.");
        }
        Ok(child)
    }
    pub(crate) fn permissions(&self) -> &ScriptPermissions {
        &self.permissions
    }

    pub(crate) fn permission(&self, keys: &[Key]) -> Result<Value, &'static str> {
        let policy = resolve_script_policy(
            &self.rules,
            &self.permissions,
            ScriptTurnProfile::Interactive,
        );
        script_policy_permission(&policy, keys).map_err(|_| DENIED)
    }

    fn require(&self, key: Key) -> Result<(), &'static str> {
        match self.permission(&[key]) {
            Ok(Value::Allow) => Ok(()),
            Ok(Value::Ask) if self.stored.approved.contains(&key) => Ok(()),
            Ok(Value::Ask) => Err(APPROVAL),
            _ => Err(DENIED),
        }
    }

    pub(crate) fn asks_for_launch(&self, fork: bool) -> Result<bool, &'static str> {
        let keys = if fork {
            &[Key::RunChildChats, Key::ForkChat][..]
        } else {
            &[Key::RunChildChats][..]
        };
        Ok(self.permission(keys)? == Value::Ask)
    }

    fn sources(&self) -> impl Iterator<Item = (&DelegatingChat, ExecutorScope)> {
        std::iter::once((&self.stored.source, self.stored_scope)).chain(
            self.current
                .as_ref()
                .map(|source| (source, self.current_scope)),
        )
    }

    pub(crate) fn target(&self, executor: &str) -> Result<(), &'static str> {
        if !self
            .sources()
            .all(|(source, scope)| scope.allows(&source.executor_id, executor))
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
        let mut ids = self
            .sources()
            .filter_map(|(source, scope)| filter(scope, &source.executor_id));
        let first = ids.next();
        if ids.any(|id| Some(&id) != first.as_ref()) {
            return Err(SCOPE);
        }
        Ok(first)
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

    fn unrestricted(source: &DelegatingChat, executor: &str) -> bool {
        unrestricted_script_parent(
            &source.agent_id,
            source.permission_mode,
            source.executor_id == executor,
        )
    }

    pub(crate) fn command_needs_approval(&self, executor: &str) -> bool {
        self.asks_for_launch(false).unwrap_or(true)
            || self
                .sources()
                .any(|(source, _)| !Self::unrestricted(source, executor))
    }

    pub(crate) fn needs_approval(
        &self,
        source: &DelegatingChat,
        launch: &ApprovedLaunch,
    ) -> Result<bool, &'static str> {
        let unrestricted = Self::unrestricted(source, &launch.executor_id);
        if launch.agent_id == "shell" {
            return Ok(!unrestricted);
        }
        let directory = self.driver.deps.workspace.directory();
        let authority = delegated_authority(
            directory,
            source,
            &launch.agent_id,
            &launch.executor_id,
            &launch.selection.model_selection,
            launch.selection.permission_mode,
            true,
        )
        .ok_or("The requested permission mode exceeds the starting chat's permissions.")?;
        let outside = outside_project(
            &source.executor_id,
            &source.project_path,
            &launch.executor_id,
            &launch.project_path,
        );
        Ok(exact_target_approval(
            source,
            &launch.executor_id,
            outside,
            authority,
        ))
    }
}
