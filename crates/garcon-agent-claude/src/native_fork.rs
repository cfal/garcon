use std::rc::Rc;

use async_trait::async_trait;
use garcon_agents_common::native_session::path_native_session::PathNativeSessionCodec;
use garcon_contract::{
    api_providers::ApiProtocol,
    transcript_seed::{NativeSeedReceipt, parse_native_seed_receipt, retarget_native_seed_receipt},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    producer::AgentEstablishedSession,
    resources::{AgentInstanceCallOptions, ExecutorResult},
};
use garcon_js::{
    is_safe_integer,
    json::{Opaque, as_number},
};
use serde::{Deserialize, Deserializer, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::execution::check_signal;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ClaudeNativeForkPlan {
    pub target_chat_id: String,
    pub source_session_id: String,
    pub target_session_id: String,
    pub checkpoint_entry_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_endpoint_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_native_seed_receipt"
    )]
    pub native_seed_receipt: Option<NativeSeedReceipt>,
}

fn deserialize_native_seed_receipt<'de, D>(
    deserializer: D,
) -> Result<Option<NativeSeedReceipt>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<Opaque>::deserialize(deserializer)?
        .map(|value| {
            parse_native_seed_receipt(value.as_value())
                .ok_or_else(|| serde::de::Error::custom("invalid native seed receipt"))
        })
        .transpose()
}

pub(crate) struct ClaudeNativeForking {
    jsonl: Rc<dyn AgentNativeFork>,
    native_sessions: Rc<PathNativeSessionCodec>,
    new_session_id: Rc<dyn Fn() -> String>,
}

impl ClaudeNativeForking {
    pub(crate) fn new(
        jsonl: Rc<dyn AgentNativeFork>,
        native_sessions: Rc<PathNativeSessionCodec>,
        new_session_id: Rc<dyn Fn() -> String>,
    ) -> Self {
        Self {
            jsonl,
            native_sessions,
            new_session_id,
        }
    }

    fn prompted_plan(&self, request: &AgentNativeForkRequest) -> ExecutorResult<Option<Opaque>> {
        check_signal(&request.signal)?;
        if request.source.agent_id != "claude"
            || request.source.project_path != request.project_path
            || request
                .endpoint
                .as_ref()
                .is_some_and(|endpoint| endpoint.protocol != ApiProtocol::AnthropicMessages)
        {
            return Ok(None);
        }
        let native = self
            .native_sessions
            .decode(request.source.native_session.as_ref())?;
        let endpoint_id = request
            .endpoint
            .as_ref()
            .map(|endpoint| endpoint.endpoint_id.as_str());
        if native.model_endpoint_id.as_deref() != endpoint_id {
            return Ok(None);
        }
        let Some(source_session_id) = request
            .source
            .agent_session_id
            .as_deref()
            .filter(|id| is_canonical_uuid(id))
        else {
            return Ok(None);
        };
        if native
            .agent_session_id
            .as_deref()
            .is_some_and(|id| id != source_session_id)
        {
            return Ok(None);
        }
        let metadata = match (
            request.provider_meta.as_ref(),
            request.prompted_tip_meta.as_ref(),
        ) {
            (Some(point), None) => point,
            (None, Some(tip)) => tip,
            _ => return Ok(None),
        };
        if request.at_user_input {
            return Ok(None);
        }
        let Some(checkpoint_entry_id) = metadata
            .get("entryId")
            .and_then(|value| value.as_str())
            .filter(|id| is_canonical_uuid(id))
            .map(str::to_owned)
        else {
            return Ok(None);
        };
        if request
            .source
            .native_seed_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.agent_session_id != source_session_id)
        {
            return Ok(None);
        }
        let target_session_id = (self.new_session_id)();
        if !is_canonical_uuid(&target_session_id) || target_session_id == source_session_id {
            return Err(invalid_native_fork_plan().into());
        }
        let native_seed_receipt = retarget_native_seed_receipt(
            request.source.native_seed_receipt.as_ref(),
            &target_session_id,
        )?;
        let plan = ClaudeNativeForkPlan {
            target_chat_id: request.chat_id.clone(),
            source_session_id: source_session_id.to_owned(),
            target_session_id,
            checkpoint_entry_id,
            model_endpoint_id: endpoint_id.map(str::to_owned),
            native_seed_receipt,
        };
        Ok(Some(Opaque::from_value(serde_json::to_value(&plan)?)))
    }
}

#[async_trait(?Send)]
impl AgentNativeFork for ClaudeNativeForking {
    async fn fork(
        &self,
        mut request: AgentNativeForkRequest,
        options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        if request.prompted
            && let Some(fork) = self.prompted_plan(&request)?
        {
            return Ok(AgentNativeForkOutcome::OnStart { fork });
        }
        use_claude_jsonl_point_identity(&mut request);
        self.jsonl.fork(request, options).await
    }

    async fn discard(
        &self,
        session: AgentEstablishedSession,
        signal: CancellationToken,
        options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        self.jsonl.discard(session, signal, options).await
    }
}

fn use_claude_jsonl_point_identity(request: &mut AgentNativeForkRequest) {
    let Some(metadata) = request.provider_meta.as_ref() else {
        return;
    };
    let reliable_entry = metadata
        .get("entryId")
        .and_then(|value| value.as_str())
        .is_some_and(is_canonical_uuid);
    let reliable_ordinal = metadata
        .get("withinSourceOrdinal")
        .and_then(as_number)
        .is_some_and(|ordinal| is_safe_integer(ordinal) && ordinal >= 0.0);
    let valid_line = metadata.get("lineNumber").is_none_or(|value| {
        as_number(value).is_some_and(|line| is_safe_integer(line) && line > 0.0)
    });
    let valid_offset = metadata.get("byteOffset").is_none_or(|value| {
        as_number(value).is_some_and(|offset| is_safe_integer(offset) && offset >= 0.0)
    });
    if !reliable_entry || !reliable_ordinal || !valid_line || !valid_offset {
        return;
    }
    if metadata.get("lineNumber").is_none() && metadata.get("byteOffset").is_none() {
        return;
    }
    let mut normalized = metadata.as_value().clone();
    let Some(object) = normalized.as_object_mut() else {
        return;
    };
    object.remove("lineNumber");
    object.remove("byteOffset");
    request.provider_meta = Some(Opaque::from_value(normalized));
}

pub(crate) fn decode_native_fork_plan(
    value: &Opaque,
    target_chat_id: &str,
    model_endpoint_id: Option<&str>,
    has_carried_context: bool,
) -> ExecutorResult<ClaudeNativeForkPlan> {
    let plan: ClaudeNativeForkPlan =
        serde_json::from_value(value.as_value().clone()).map_err(|_| invalid_native_fork_plan())?;
    if plan.target_chat_id != target_chat_id
        || !is_canonical_uuid(&plan.source_session_id)
        || !is_canonical_uuid(&plan.target_session_id)
        || plan.source_session_id == plan.target_session_id
        || !is_canonical_uuid(&plan.checkpoint_entry_id)
        || plan.model_endpoint_id.as_deref() != model_endpoint_id
        || plan
            .native_seed_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.agent_session_id != plan.target_session_id)
        || has_carried_context
    {
        return Err(invalid_native_fork_plan().into());
    }
    Ok(plan)
}

fn is_canonical_uuid(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|parsed| parsed.hyphenated().to_string() == value)
}

fn invalid_native_fork_plan() -> AgentIntegrationError {
    AgentIntegrationError::new(
        AgentIntegrationErrorCode::INVALID_SETTINGS,
        "Claude native fork plan does not match the initial start",
        false,
        None,
    )
}

#[cfg(test)]
mod tests;
