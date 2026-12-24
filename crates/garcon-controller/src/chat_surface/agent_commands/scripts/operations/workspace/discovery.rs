use super::*;
use garcon_contract::{
    chat_types::ChatProcessingPhase,
    script::{
        SCRIPT_MAX_VALUE_BYTES, ScriptAgentItem, ScriptChatStatus, ScriptChatStatusResult,
        ScriptListAgents, ScriptListAgentsResult, ScriptListModels, ScriptListModelsResult,
        ScriptModelItem, script_encoded_len,
    },
};
use garcon_execution::catalog_service::{AgentModelQuery, CatalogQuerySignal};
use garcon_interface::domain_error::DomainError;

fn too_large() -> Box<dyn std::error::Error> {
    Box::new(DomainError::new(
        ErrorCode::CLI_RESULT_TOO_LARGE,
        "Discovery result exceeds the result limit.",
        413,
        false,
    ))
}

fn page<T: serde::Serialize>(
    values: impl Iterator<Item = T>,
    limit: Option<u32>,
    offset: Option<u32>,
    executor: &str,
) -> ExecutorResult<(Vec<T>, Option<u32>)> {
    let offset = offset.unwrap_or_default();
    let mut remaining = (SCRIPT_MAX_VALUE_BYTES - 512)
        .checked_sub(script_encoded_len(executor, SCRIPT_MAX_VALUE_BYTES).ok_or_else(too_large)?)
        .ok_or_else(too_large)?;
    let mut items = Vec::new();
    for item in values.skip(offset as usize) {
        let next = offset
            .checked_add(items.len() as u32)
            .ok_or_else(too_large)?;
        if items.len() >= limit.unwrap_or(25) as usize {
            return Ok((items, Some(next)));
        }
        let Some(bytes) =
            script_encoded_len(&item, remaining).and_then(|n| remaining.checked_sub(n + 1))
        else {
            if items.is_empty() {
                return Err(too_large());
            }
            return Ok((items, Some(next)));
        };
        remaining = bytes;
        items.push(item);
    }
    Ok((items, None))
}

fn selected_models(
    input: &ScriptListModels,
    models: Vec<garcon_contract::agents::AgentModelOption>,
) -> impl Iterator<Item = ScriptModelItem> {
    models
        .into_iter()
        .filter(move |m| {
            input
                .provider_id
                .as_ref()
                .is_none_or(|id| Some(id) == m.api_provider_id.as_ref())
                && input
                    .endpoint_id
                    .as_ref()
                    .is_none_or(|id| Some(id) == m.endpoint_id.as_ref())
        })
        .map(|m| ScriptModelItem {
            model: m.raw_model.unwrap_or(m.value),
            label: m.label,
            provider_id: m.api_provider_id,
            endpoint_id: m.endpoint_id,
        })
}

impl Operations {
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn chat_status(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptChatStatus,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let rule = ScriptPermissionKey::ChatStatus;
        self.preflight(request, &[rule])?;
        let refused = || read_error(request.index);
        let chat = match &input.chat_id {
            Some(id) => id.clone(),
            None => ChatId::parse_str(request.invocation.origin.ledger_key.chat_id())
                .map_err(|_| refused())?,
        };
        let scope = self.scope.clone();
        let target = ReturnedChat::capture(&scope.chats, &chat, None).map_err(|_| refused())?;
        let revision = scope
            .chats
            .script_policy(&chat)
            .ok_or_else(refused)?
            .revision;
        let key = scope.store.capture_chat_key(&chat).map_err(|_| refused())?;
        if scope.ownership.has_pending(&chat) {
            return Err(refused());
        }
        let pin = tokio::time::timeout_at(
            request.budget.deadline(),
            scope.store.probe_existing_pinned(&key),
        )
        .await
        .map_err(|_| refused())?
        .map_err(|_| refused())?;
        self.check_request(request)?;
        drop(pin);
        let view = scope
            .store
            .existing_current_view(&chat)
            .map_err(|_| refused())?
            .map(|v| v.view_id);
        let executor_id = target.executor_id.clone();
        let binding = digest(&(
            &chat,
            &executor_id,
            &target.epoch,
            revision,
            key.epoch,
            key.incarnation_id(),
            view.as_ref().map(|v| v.as_str()),
        ))
        .map_err(|_| refused())?;
        let current: ScriptDisclosureGuard = Rc::new(move || {
            target.is_current(&scope.chats)
                && scope
                    .chats
                    .script_policy(&target.id)
                    .is_some_and(|p| p.revision == revision)
                && !scope.ownership.has_pending(&target.id)
                && scope
                    .store
                    .capture_chat_key(&target.id)
                    .is_ok_and(|k| k == key)
                && scope
                    .store
                    .existing_current_view(&target.id)
                    .is_ok_and(|v| v.map(|v| v.view_id) == view)
        });
        if !current() {
            return Err(refused());
        }
        let authority = self
            .authorize_workspace(
                request,
                rule,
                "Read chat status",
                vec![chat.to_string(), executor_id.clone()],
                binding,
            )
            .await?;
        authority.admit().map_err(|_| refused())?;
        authority
            .run_read(request.index, current, |allowed| async move {
                let control = self.coordinator.read_chat_execution_control(&chat).await?;
                if !allowed() {
                    return Err(LockAborted.into());
                }
                let entry = self.scope.chats.get_chat(&chat).ok_or(LockAborted)?;
                let phase = match self.activity.phase(&chat) {
                    None => "idle",
                    Some(ChatProcessingPhase::Running) => "running",
                    Some(ChatProcessingPhase::Stopping) => "stopping",
                    Some(ChatProcessingPhase::Reconnecting) => "reconnecting",
                };
                let active_turn_id = self
                    .agents
                    .events()
                    .get_active_turn(&chat)
                    .and_then(|t| t.turn_id);
                let result = ScriptChatStatusResult {
                    chat_id: chat,
                    executor_id,
                    agent_id: entry.agent_id,
                    phase: phase.into(),
                    active_turn_id,
                    queue_count: control.entries.len(),
                    queue_paused: control.pause.is_some(),
                };
                if !result.is_valid() {
                    return Err(too_large());
                }
                Ok(ScriptCallResult::ChatStatus(result))
            })
            .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn list_agents(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptListAgents,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let rule = ScriptPermissionKey::DiscoverAgents;
        self.preflight(request, &[rule])?;
        let executor_id = request.invocation.origin.scope.executor_id.clone();
        let authority = self
            .read_authority(
                request,
                rule,
                "List executor agents",
                &(&executor_id, input),
            )
            .await?;
        let executors = self.scope.executors.clone();
        let id = executor_id.clone();
        authority
            .run_read(
                request.index,
                Rc::new(move || executors.is_ready(&id)),
                |_| async move {
                    let agents = self.directory.list(Some(&executor_id))?;
                    let (items, next_offset) = page(
                        agents.iter().map(|agent| {
                            let descriptor = &agent.descriptor;
                            ScriptAgentItem {
                                agent_id: descriptor.id.clone(),
                                label: descriptor.label.clone(),
                            }
                        }),
                        input.limit,
                        input.offset,
                        &executor_id,
                    )?;
                    Ok(ScriptCallResult::ListAgents(ScriptListAgentsResult {
                        executor_id,
                        items,
                        next_offset,
                    }))
                },
            )
            .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn list_models(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptListModels,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let rule = ScriptPermissionKey::DiscoverAgents;
        self.preflight(request, &[rule])?;
        let executor_id = request.invocation.origin.scope.executor_id.clone();
        let providers = self.selection.api_providers.clone();
        let id = executor_id.clone();
        let revisions = move || {
            providers.get_catalog(&id).map(|entries| {
                entries
                    .into_iter()
                    .map(|p| (p.id, p.revision))
                    .collect::<Vec<_>>()
            })
        };
        let before = revisions().map_err(|_| read_error(request.index))?;
        let binding =
            digest(&(&executor_id, input, &before)).map_err(|_| read_error(request.index))?;
        let executors = self.scope.executors.clone();
        let id = executor_id.clone();
        let current =
            Rc::new(move || executors.is_bulk_ready(&id) && revisions().is_ok_and(|r| r == before));
        let authority = self
            .authorize_workspace(
                request,
                rule,
                "List executor models",
                vec![
                    executor_id.clone(),
                    serde_json::to_string(input).map_err(|_| read_error(request.index))?,
                ],
                binding,
            )
            .await?;
        authority.admit().map_err(|_| read_error(request.index))?;
        authority
            .run_read(request.index, current, |_| async move {
                let query = AgentModelQuery {
                    executor_id: Some(&executor_id),
                    strict: true,
                    signal: Some(CatalogQuerySignal {
                        token: request.signal,
                        reason: &|| Box::new(LockAborted),
                    }),
                    ..Default::default()
                };
                let entry = self
                    .selection
                    .agents
                    .get_agent_catalog_entry(&input.agent_id, query)
                    .await?
                    .ok_or(LockAborted)?;
                let models = selected_models(input, entry.models);
                let (items, next_offset) = page(models, input.limit, input.offset, &executor_id)?;
                Ok(ScriptCallResult::ListModels(ScriptListModelsResult {
                    executor_id,
                    items,
                    next_offset,
                }))
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_both_route_ids_and_returns_raw_model() {
        let input = ScriptListModels {
            agent_id: "test".into(),
            provider_id: Some("alpha".into()),
            endpoint_id: Some("first".into()),
            limit: None,
            offset: None,
        };
        let models=[("alpha","first"),("alpha","other"),("beta","first")].map(|(provider,endpoint)|serde_json::from_value(serde_json::json!({"value":"encoded","label":"Model","rawModel":"raw","apiProviderId":provider,"endpointId":endpoint})).unwrap());
        let items = selected_models(&input, models.into()).collect::<Vec<_>>();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].model, "raw");
    }

    #[test]
    fn page_resumes_at_first_unreturned_item() {
        assert_eq!(
            page(0..5, Some(2), Some(1), "local").unwrap(),
            (vec![1, 2], Some(3))
        );
        assert_eq!(
            page(0..5, Some(2), Some(3), "local").unwrap(),
            (vec![3, 4], None)
        );
        let large = "\n".repeat(SCRIPT_MAX_VALUE_BYTES);
        assert_eq!(
            page(["ok", large.as_str()].into_iter(), None, None, "local").unwrap(),
            (vec!["ok"], Some(1))
        );
        assert!(page([large].into_iter(), None, None, "local").is_err());
    }
}
