use garcon_js::trim;
use garcon_ledger::store::TranscriptReadSignal;
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionInput;

use crate::session_types::CompactSessionOptions;

use super::{
    AgentResumeRequestV5, DispatchingRun, DomainError, ErrorCode, ExecutionOperationResult,
    RegisteredTurnRunner, RunAgentTurnOptions, TurnCommandType, admission_signal,
    require_chat_for_launch, sending, validate_endpoint,
};

impl RegisteredTurnRunner {
    pub async fn compact_session(
        &self,
        chat: &str,
        options: CompactSessionOptions,
    ) -> ExecutionOperationResult<()> {
        let CompactSessionOptions {
            instructions,
            client_request_id,
            turn_id,
            execution_admission,
        } = options;
        let run_options = RunAgentTurnOptions {
            client_request_id,
            turn_id,
            execution_admission,
            ..Default::default()
        };
        let mut state = DispatchingRun::default();
        let result = async {
            Self::assert_admission(&run_options)?;
            let key = self.options.ledger.capture_chat_key_if_managed(chat)?;
            let signal = admission_signal(&run_options).map(TranscriptReadSignal::new);
            match &key {
                Some(key) => self.options.adoption.ensure(key, signal).await?,
                None => self.options.adoption.ensure_unmanaged(chat, signal).await?,
            };
            let pin = self.options.ledger.ensure_open_pinned_if_managed(key.as_ref()).await?;
            if pin.is_some() {
                Self::assert_admission(&run_options)?;
            }
            let entry = require_chat_for_launch(&self.options.chats, chat, None)?;
            let agent_session_id = entry.agent_session_id.clone()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| format!("Session missing agent session ID: {chat}"))?;
            let integration = self.options.directory.require(&entry.agent_id, entry.executor_id.as_deref())?;
            let selection = self.options.endpoints.resolve_selection(ModelSelectionInput {
                executor_id: entry.executor_id.as_deref(),
                agent_id: Some(&entry.agent_id),
                model: &entry.model,
                api_provider_id: entry.api_provider_id.as_deref(),
                model_endpoint_id: entry.model_endpoint_id.as_deref(),
            })?;
            validate_endpoint(
                &self.options.endpoints, &integration, &selection,
                run_options.execution_admission.as_deref(), None,
            ).await?;
            let compaction = integration.compaction.as_ref().ok_or_else(|| DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                format!("{} does not support native compaction. Use /handoff to continue in a new chat instead.", entry.agent_id),
                400,
                false,
            ))?;
            let prompt = match instructions.as_deref().map(trim).filter(|text| !text.is_empty()) {
                Some(instructions) => format!("/compact {instructions}"),
                None => "/compact".into(),
            };
            let (lease, run_id) = self.begin(chat, &entry, &run_options, TurnCommandType::AgentCompact, None)?;
            state.id = Some(run_id.clone());
            drop(pin);
            let call = sending(&run_options, None);
            let context = self.context(
                chat, &entry, &run_options, &selection, &run_id,
                &integration, lease, call.clone(), None,
            ).await?;
            let request = AgentResumeRequestV5 {
                context,
                agent_session_id,
                native_session: entry.native_session,
                prompt,
                prompt_had_unpaired_surrogate: false,
                raw_prompt: None,
                attachments: vec![],
            };
            Self::assert_admission(&run_options)?;
            self.options.endpoints.resolve_endpoint_reference(&selection)?;
            state.invoked = true;
            self.options.registry.runtime_sessions().mark_launch_dispatched(chat, &run_id);
            let outcome = compaction.compact_with_admission(
                request, Some(call), run_options.execution_admission.clone(),
            ).await;
            self.launch_settled(chat, &entry.agent_id, &run_id, outcome).await
        }.await;
        self.finish_dispatch(chat, state, result)
    }
}
