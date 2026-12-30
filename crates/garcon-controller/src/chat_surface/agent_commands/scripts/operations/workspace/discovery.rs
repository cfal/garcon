use super::*;
use futures::future::try_join_all;
use garcon_contract::{
    api_providers::ApiProviderCatalogEntry,
    preambles::{Preamble, PreambleScope},
    script::{
        SCRIPT_MAX_VALUE_BYTES, ScriptAgentItem, ScriptChatStatus, ScriptChatStatusResult,
        ScriptListAgents, ScriptListAgentsResult, ScriptListModels, ScriptListModelsResult,
        ScriptListPreambles, ScriptListPreamblesResult, ScriptModelItem, ScriptPreambleItem,
        ScriptQuestion, ScriptQuestionOption, script_chat_phase, script_encoded_len,
    },
};
use garcon_execution::catalog_service::{
    AgentModelQuery, CatalogQuerySignal, is_catalog_executor_failure,
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentIntegrationErrorCode, executor_disconnect::as_agent_integration_error},
};

async fn agent_defaults<'a>(
    ids: impl Iterator<Item = &'a str>,
    signal: &CancellationToken,
    lookup: impl AsyncFn(&'a str) -> Option<String>,
) -> ExecutorResult<Vec<String>> {
    let lookup = &lookup;
    try_join_all(ids.map(|id| async move {
        match tokio::time::timeout(std::time::Duration::from_secs(5), lookup(id)).await {
            Ok(Some(model)) => Ok(model),
            _ if signal.is_cancelled() => Err(LockAborted.into()),
            _ => Ok(String::new()),
        }
    }))
    .await
}

fn too_large() -> Box<dyn std::error::Error> {
    Box::new(DomainError::new(
        ErrorCode::CLI_RESULT_TOO_LARGE,
        "Discovery result exceeds the result limit.",
        413,
        false,
    ))
}

const DEFAULT_PAGE: u32 = 25;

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
        if items.len() >= limit.unwrap_or(DEFAULT_PAGE) as usize {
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
    providers: &[ApiProviderCatalogEntry],
) -> Vec<ScriptModelItem> {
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
        .map(|m| {
            let provider_id = m.api_provider_id;
            let provider_name = provider_id.as_deref().and_then(|id| {
                providers
                    .iter()
                    .find(|provider| provider.id == id)
                    .map(|provider| provider.label.clone())
                    .filter(|label| !label.is_empty())
            });
            ScriptModelItem {
                model: m.raw_model.unwrap_or(m.value),
                label: m.label,
                provider_id,
                provider_name,
                endpoint_id: m.endpoint_id,
            }
        })
        .collect()
}

fn preamble_selectable_on(preamble: &Preamble, executor_id: &str) -> bool {
    if preamble.definition.unavailable() {
        return false;
    }
    match &preamble.definition.scope {
        PreambleScope::Global => true,
        PreambleScope::ProjectPaths { rules } => rules.iter().any(|rule| {
            garcon_contract::executors::effective_executor_id(rule.executor_id.as_deref())
                == executor_id
        }),
    }
}

fn pending_question(q: &garcon_contract::chat_types::AskUserQuestionPrompt) -> ScriptQuestion {
    ScriptQuestion {
        question_id: q.id.clone(),
        text: approval_preview(q.prompt.clone()),
        secret: q.is_secret.unwrap_or(false),
        multiple: q.allow_multiple.unwrap_or(false),
        free_text: q.allow_free_text.unwrap_or(false),
        notes: q.allow_notes.unwrap_or(false),
        options: q
            .options
            .iter()
            .map(|o| ScriptQuestionOption {
                option_id: o.id.clone(),
                label: approval_preview(o.label.clone()),
            })
            .collect(),
    }
}

impl Operations {
    fn pending_requests(
        &self,
        chat: &str,
    ) -> ExecutorResult<Vec<garcon_contract::script::ScriptPendingRequest>> {
        use garcon_contract::{chat_types::ToolUseChatMessage, script::ScriptPendingRequest};
        let Some(snapshot) = self.feeds.current_snapshot(chat) else {
            return Ok(Vec::new());
        };
        let mut pending = Vec::new();
        for row in snapshot.rows {
            let tool = &row.message.requested_tool;
            if matches!(tool, ToolUseChatMessage::GarconScript { .. }) {
                continue;
            }
            let request_id = answers::request_id(&snapshot.server_instance_id, chat, &row)?;
            pending.push(match tool {
                ToolUseChatMessage::AskUserQuestion { questions, .. } => {
                    ScriptPendingRequest::Question {
                        request_id,
                        questions: questions.iter().map(pending_question).collect(),
                    }
                }
                _ => ScriptPendingRequest::Permission {
                    request_id,
                    tool: tool.message_type().into(),
                    summary: row.message.reason.map(approval_preview),
                    input: approval_preview(serde_json::to_string(tool)?),
                },
            });
        }
        Ok(pending)
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn chat_status(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptChatStatus,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let rule = ScriptPermissionKey::ReadChats;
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
        let replaced = request.replaced.clone();
        let current: ScriptDisclosureGuard = Rc::new(move || {
            let revision = match replaced.change(&target.id, &target.epoch) {
                OwnChange::Deleted => return !scope.chats.has_chat(&target.id),
                OwnChange::HandedOff(successor) => successor.policy_revision,
                OwnChange::None => revision,
            };
            target.is_current(&scope.chats, &replaced)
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
                let phase = script_chat_phase(self.activity.phase(&chat));
                let active_turn_id = self
                    .agents
                    .events()
                    .get_active_turn(&chat)
                    .and_then(|t| t.turn_id);
                let result = ScriptChatStatusResult {
                    pending_requests: self.pending_requests(&chat)?,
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
        let rule = None;
        self.preflight(request, &[])?;
        let executor_id = input
            .executor_id
            .clone()
            .unwrap_or_else(|| request.invocation.origin.scope.executor_id.clone());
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
                move |_| async move {
                    let agents = self.directory.list(Some(&executor_id))?;
                    let mut agents = agents
                        .iter()
                        .map(|integration| ScriptAgentItem {
                            agent_id: integration.descriptor.id.clone(),
                            label: integration.descriptor.label.clone(),
                            permission_modes: integration
                                .descriptor
                                .supported_permission_modes
                                .clone(),
                            reasoning_efforts: integration
                                .descriptor
                                .supported_thinking_modes
                                .clone(),
                            default_model: String::new(),
                            supports_steering: integration.steering.is_some(),
                            supports_fork: integration.forking.is_some(),
                        })
                        .collect::<Vec<_>>();
                    let total = agents.len();
                    let skip = input.offset.unwrap_or_default() as usize;
                    let take = input.limit.unwrap_or(DEFAULT_PAGE) as usize;
                    let models = agent_defaults(
                        agents
                            .iter()
                            .skip(skip)
                            .take(take)
                            .map(|agent| agent.agent_id.as_str()),
                        request.signal,
                        async |id| {
                            let query = AgentModelQuery {
                                executor_id: Some(&executor_id),
                                signal: Some(CatalogQuerySignal {
                                    token: request.signal,
                                    reason: &|| Box::new(LockAborted),
                                }),
                                ..Default::default()
                            };
                            let entry = self
                                .selection
                                .agents
                                .get_agent_catalog_entry(id, query)
                                .await
                                .ok()??;
                            Some(
                                entry
                                    .models
                                    .iter()
                                    .find(|model| model.value == entry.default_model)
                                    .and_then(|model| model.raw_model.clone())
                                    .unwrap_or(entry.default_model),
                            )
                        },
                    )
                    .await?;
                    for (agent, default_model) in agents.iter_mut().skip(skip).zip(models) {
                        agent.default_model = default_model;
                    }
                    let (items, next_offset) =
                        page(agents.into_iter(), input.limit, input.offset, &executor_id)?;
                    Ok(ScriptCallResult::ListAgents(ScriptListAgentsResult {
                        executor_id,
                        items,
                        total,
                        next_offset,
                    }))
                },
            )
            .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn list_preambles(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptListPreambles,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.preflight(request, &[])?;
        let executor_id = request.invocation.origin.scope.executor_id.clone();
        let store = self.scope.preambles.clone();
        let current_store = store.clone();
        let revision = store.revision();
        let authority = self
            .read_authority(request, None, "List preambles", input)
            .await?;
        authority
            .run_read(
                request.index,
                Rc::new(move || current_store.revision() == revision),
                move |_| async move {
                    let catalog = store.snapshot();
                    let items = catalog
                        .preambles
                        .into_iter()
                        .filter(|entry| preamble_selectable_on(entry, &executor_id))
                        .filter_map(|entry| {
                            let (description, groups) = match &entry.definition.script {
                                Some(source) => {
                                    let library = source.library().ok()?;
                                    (
                                        library.description.clone(),
                                        Some(library.groups.keys().cloned().collect()),
                                    )
                                }
                                None => (None, None),
                            };
                            Some(ScriptPreambleItem {
                                id: entry.id,
                                title: entry.definition.title,
                                description,
                                groups,
                                scope: garcon_contract::script::ScriptPreambleScope::for_executor(
                                    entry.definition.scope,
                                    &executor_id,
                                ),
                                is_default: entry.definition.enabled,
                            })
                        })
                        .collect::<Vec<_>>();
                    let total = items.len();
                    let (items, next_offset) =
                        page(items.into_iter(), input.limit, input.offset, &executor_id)?;
                    Ok(ScriptCallResult::ListPreambles(ScriptListPreamblesResult {
                        items,
                        total,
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
        let rule = None;
        self.preflight(request, &[])?;
        let executor_id = input
            .executor_id
            .clone()
            .unwrap_or_else(|| request.invocation.origin.scope.executor_id.clone());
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
                let entry = match self
                    .selection
                    .agents
                    .get_agent_catalog_entry(&input.agent_id, query)
                    .await
                {
                    Ok(entry) => entry.ok_or(LockAborted)?,
                    Err(error)
                        if !request.signal.is_cancelled()
                            && !is_catalog_executor_failure(error.as_ref())
                            && as_agent_integration_error(error.as_ref()).is_some_and(
                                |failure| {
                                    failure.code != AgentIntegrationErrorCode::PERMISSION_DENIED
                                },
                            ) =>
                    {
                        return Ok(ScriptCallResult::ListModels(ScriptListModelsResult {
                            executor_id,
                            items: Vec::new(),
                            total: 0,
                            next_offset: None,
                            unavailable: Some("The agent model catalog could not be read.".into()),
                        }));
                    }
                    Err(error) => return Err(error),
                };
                let provider_catalog = self
                    .selection
                    .api_providers
                    .get_catalog(&executor_id)
                    .map_err(|_| LockAborted)?;
                let models = selected_models(input, entry.models, &provider_catalog);
                let total = models.len();
                let (items, next_offset) =
                    page(models.into_iter(), input.limit, input.offset, &executor_id)?;
                Ok(ScriptCallResult::ListModels(ScriptListModelsResult {
                    unavailable: None,
                    executor_id,
                    items,
                    total,
                    next_offset,
                }))
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn list_agents_keeps_agents_with_slow_catalogs() {
        let start = Instant::now();
        let models = agent_defaults(
            ["fast", "slow", "also-slow"].into_iter(),
            &CancellationToken::new(),
            async |id| {
                if id == "fast" {
                    Some("example".into())
                } else {
                    std::future::pending().await
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(5));
        assert_eq!(models, ["example", "", ""]);
    }

    #[test]
    fn pending_question_marks_secrets_and_limits_text() {
        let q = serde_json::from_value(serde_json::json!({"id":"q","prompt":"🌍".repeat(20000),"isSecret":true,"options":[{"id":"o","label":"界".repeat(30000)}]})).unwrap();
        let question = pending_question(&q);
        assert!(question.text.contains("truncated"));
        assert!(question.options[0].label.contains("truncated"));
        assert_eq!(serde_json::to_value(question).unwrap()["secret"], true);
    }

    #[test]
    fn filters_both_route_ids_and_returns_raw_model_with_provider_name() {
        let input = ScriptListModels {
            agent_id: "test".into(),
            provider_id: Some("alpha".into()),
            endpoint_id: Some("first".into()),
            limit: None,
            offset: None,
            executor_id: None,
        };
        let models=[("alpha","first"),("alpha","other"),("beta","first")].map(|(provider,endpoint)|serde_json::from_value(serde_json::json!({"value":"encoded","label":"Model","rawModel":"raw","apiProviderId":provider,"endpointId":endpoint})).unwrap());
        let providers: Vec<ApiProviderCatalogEntry> = vec![
            serde_json::from_value(serde_json::json!({
                "id":"alpha","revision":1,"label":"Alpha provider",
                "createdAt":"2030-01-01T00:00:00Z","updatedAt":"2030-01-01T00:00:00Z","endpoints":[]
            }))
            .unwrap(),
        ];
        let items = selected_models(&input, models.into(), &providers);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].model, "raw");
        assert_eq!(items[0].provider_name.as_deref(), Some("Alpha provider"));
    }

    #[test]
    fn preamble_selectability_checks_executor_rules_not_default_flag() {
        let global_disabled: Preamble = serde_json::from_value(serde_json::json!({
            "id":"11111111-1111-4111-8111-111111111111","enabled":false,"title":"Off default",
            "content":"text","scope":{"type":"global"},"createdAt":"2030-01-01T00:00:00.000Z",
            "updatedAt":"2030-01-01T00:00:00.000Z","agentIds":[],"tagFilter":{"mode":"any","tags":[]}
        }))
        .unwrap();
        assert!(preamble_selectable_on(&global_disabled, "local"));
        assert!(!global_disabled.definition.enabled);
        let mut broken = global_disabled.clone();
        broken.definition.text_error = Some("Missing".into());
        assert!(!preamble_selectable_on(&broken, "local"));
        let remote_only: Preamble = serde_json::from_value(serde_json::json!({
            "id":"11111111-1111-4111-8111-111111111112","enabled":true,"title":"Remote",
            "content":"text",
            "scope":{"type":"project-paths","rules":[{"projectPath":"/other","includeNested":true,"executorId":"22222222-2222-4222-8222-222222222222"}]},
            "createdAt":"2030-01-01T00:00:00.000Z","updatedAt":"2030-01-01T00:00:00.000Z",
            "agentIds":[],"tagFilter":{"mode":"any","tags":[]}
        }))
        .unwrap();
        assert!(!preamble_selectable_on(&remote_only, "local"));
        assert!(preamble_selectable_on(
            &remote_only,
            "22222222-2222-4222-8222-222222222222"
        ));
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
