use garcon_contract::{
    agent_settings::create_empty_agent_settings,
    script::{ScriptForkChat, ScriptForkChatResult, ScriptFunction},
    start_selection::ResolvedStartSelection,
};
use garcon_execution::agent_start_selection_service::{
    DelegatedScriptCeiling, delegated_provider_mode_allowed,
};
use garcon_interface::domain_error::DomainError;

use super::*;

pub(super) fn fork_launch_permissions(
    entry: &garcon_chats::registry_contracts::ChatRegistryEntry,
) -> garcon_contract::script_permissions::ScriptPermissions {
    entry
        .script_permissions
        .intersect(&entry.chat_script_permissions)
}

pub(super) fn fork_source_configuration(
    entry: &garcon_chats::registry_contracts::ChatRegistryEntry,
) -> Option<[u8; 32]> {
    digest(&(
        &entry.script_permissions,
        &entry.chat_script_permissions,
        &entry.agent_session_id,
        &entry.agent_settings_by_id,
        entry.thinking_mode,
        &entry.preamble_selection.ordered_preamble_ids,
    ))
    .ok()
}

#[derive(PartialEq, Eq)]
struct ForkSource {
    caller: MessageTarget,
    source: MessageTarget,
    ownership: ChatOwnership,
    ceiling: DelegatedScriptCeiling,
    configuration: [u8; 32],
}

impl ForkSource {
    fn capture(
        scope: &Scope,
        directory: &garcon_remote_client::directory::AgentDirectory,
        origin: &ScriptInvocationOrigin,
        id: &ChatId,
    ) -> Option<Self> {
        let caller_id = ChatId::parse_str(origin.ledger_key.chat_id()).ok()?;
        let caller = capture_target(scope, &caller_id)?;
        let source = capture_target(scope, id)?;
        let ownership = scope.chats.chat_ownership(id, &source.executor_id)?;
        let parent = scope.chats.get_chat(&caller_id)?;
        let entry = scope.chats.get_chat(id)?;
        let workspace = scope.policy()?;
        let parent_ceiling =
            DelegatedScriptCeiling::capture(&scope.executors, &workspace, &caller.executor_id)?;
        let ceiling =
            DelegatedScriptCeiling::capture(&scope.executors, &workspace, &source.executor_id)?;
        let configuration = fork_source_configuration(&entry)?;
        let launch_permissions = fork_launch_permissions(&entry);
        let selection = ResolvedStartSelection {
            model_selection: source.route.clone(),
            permission_mode: source.permission_mode,
            thinking_mode: entry.thinking_mode,
            agent_settings: entry
                .agent_settings_by_id
                .get(&entry.agent_id)
                .cloned()
                .unwrap_or_else(|| create_empty_agent_settings(&entry.agent_id)),
        };
        (parent_ceiling.permits_child(
            &ceiling,
            &origin.permissions,
            origin.profile,
            &launch_permissions.intersect(&origin.permissions),
        ) && delegated_provider_mode_allowed(
            directory,
            &parent,
            &entry.agent_id,
            &source.executor_id,
            &selection,
        ))
        .then_some(Self {
            caller,
            source,
            ownership,
            configuration,
            ceiling,
        })
    }
}

fn unknown_fork(index: u32, target: &ChatId) -> ScriptResultError {
    workspace_error(
        index,
        "FORK_UNKNOWN",
        &format!("The fork outcome is unknown. Inspect chat {target} before retrying."),
    )
}

impl Operations {
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn fork_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptForkChat,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let index = request.index;
        let refuse = || {
            workspace_error(
                index,
                "FORK_REFUSED",
                "The selected chat could not be forked.",
            )
        };
        let rules = workspace_rules(ScriptFunction::ForkChat);
        self.preflight(request, &rules)?;
        let origin = &request.invocation.origin;
        if origin.legacy || !(request.prior_disclosure)() {
            return Err(refuse());
        }
        let scope = &self.scope;
        let id = &input.chat_id;
        let owner = ReturnedChat::capture(&scope.chats, id, None).map_err(|_| refuse())?;
        let key = scope.store.capture_chat_key(id).map_err(|_| refuse())?;
        let pin = tokio::select! {
            biased;
            () = request.signal.cancelled() => None,
            result = tokio::time::timeout_at(request.budget.deadline(), scope.store.probe_existing_pinned(&key)) => result.ok().and_then(Result::ok).flatten(),
        }.ok_or_else(refuse)?;
        self.check_request(request)?;
        let captured =
            ForkSource::capture(scope, &self.directory, origin, id).ok_or_else(refuse)?;
        if captured.source.ledger_key != key
            || !owner.is_current(&scope.chats)
            || !(request.prior_disclosure)()
        {
            return Err(refuse());
        }
        let watermark = scope.store.high_watermark(id).map_err(|_| refuse())?;
        drop(pin);
        let ordinal = watermark.ordinal;
        let exact = digest(&(
            input,
            &captured.caller,
            &captured.source,
            &captured.ceiling,
            captured.configuration,
            key.epoch,
            key.incarnation_id(),
            ordinal,
            scope.chats.ownership_revision(),
        ))
        .map_err(|_| refuse())?;
        let authority = self
            .authorize_workspace_rules(
                request,
                rules,
                "Fork a whole chat and copy its history without starting a turn",
                vec![
                    format!("Chat {id} through row {ordinal}"),
                    format!(
                        "{} on {}",
                        captured.source.agent_id, captured.source.executor_id
                    ),
                    captured.source.project.clone(),
                    format!(
                        "Provider permissions: {}",
                        captured.source.permission_mode.as_str()
                    ),
                    format!("Allow handoff fork: {}", input.allow_handoff_fork),
                ],
                exact,
            )
            .await?;
        let source_current: ScriptDisclosureGuard = Rc::new({
            let scope = scope.clone();
            let directory = self.directory.clone();
            let origin = origin.clone();
            move || {
                ForkSource::capture(&scope, &directory, &origin, &captured.source.chat_id).as_ref()
                    == Some(&captured)
            }
        });
        if !source_current() {
            return Err(refuse());
        }
        let target = self
            .ids
            .allocate(|chat| scope.chats.has_chat(chat))
            .map_err(|_| refuse())?;
        authority.admit().map_err(|_| refuse())?;
        let disclosure = authority
            .take_disclosure(source_current)
            .ok_or_else(refuse)?;
        let guard = Rc::new({
            let disclosure = disclosure.clone();
            let store = scope.store.clone();
            let id = id.clone();
            move || {
                if authority.check().is_ok()
                    && disclosure()
                    && store
                        .high_watermark(&id)
                        .is_ok_and(|mark| mark == watermark)
                {
                    Ok(())
                } else {
                    Err(DomainError::new_validation("Fork authority expired"))
                }
            }
        });
        let result = self
            .forks
            .fork_script_chat(
                key,
                target.clone(),
                origin.permissions.clone(),
                input.allow_handoff_fork,
                request.signal.clone(),
                guard,
            )
            .await;
        let (answer, status) = match result {
            Ok(()) => (
                Ok(ScriptCallResult::ForkChat(ScriptForkChatResult {
                    chat_id: target.clone(),
                })),
                ScriptEffectStatus::Accepted,
            ),
            Err(error)
                if as_domain_error(error.as_ref()).is_some() && !scope.chats.has_chat(&target) =>
            {
                (Err(refuse()), ScriptEffectStatus::Rejected)
            }
            Err(_) => (
                Err(unknown_fork(index, &target)),
                ScriptEffectStatus::Unknown,
            ),
        };
        let disclosure: ScriptDisclosureGuard = if answer.is_ok() {
            let scope = scope.clone();
            let created = capture_target(&scope, &target);
            Rc::new(move || {
                disclosure() && created.is_some() && capture_target(&scope, &target) == created
            })
        } else {
            disclosure
        };
        Ok(ScriptHostOutcome {
            answer,
            disclosure: Some(disclosure),
            after_result: None,
            effect: Some(workspace_effect(index, ScriptFunction::ForkChat, status)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_fork_identifies_the_generated_chat() {
        let target = ChatId::parse_str("1700000000000002").unwrap();
        let error = unknown_fork(3, &target);
        assert_eq!(error.code, "FORK_UNKNOWN");
        assert_eq!(error.call_index, Some(3));
        assert!(error.message.contains(target.as_str()));
    }
}
