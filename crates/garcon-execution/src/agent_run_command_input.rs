use garcon_contract::chat_command_contracts::AgentRunCommandRequest;
use garcon_js::{Number, json::Opaque};
use serde_json::{Value, json};

use crate::{
    session_types::RunAgentTurnOptions,
    workflow_control::{WorkflowControlIdentity, WorkflowControlTarget},
};

pub(crate) fn run_options_for_command(input: &AgentRunCommandRequest) -> RunAgentTurnOptions {
    RunAgentTurnOptions {
        model: input.model.clone(),
        api_provider_id: input.routing.api_provider_id.clone(),
        model_endpoint_id: input.routing.model_endpoint_id.clone(),
        model_protocol: input.routing.model_protocol,
        permission_mode: input.permission_mode,
        thinking_mode: input.thinking_mode,
        agent_settings: input.agent_settings.clone(),
        question_reply: input.question_reply.clone(),
        inter_agent_message: input.inter_agent_message.clone(),
        ..Default::default()
    }
}

pub fn agent_run_command_payload(
    input: &AgentRunCommandRequest,
    client_message_id: &str,
) -> Result<Opaque, serde_json::Error> {
    attributed_run_payload(input, client_message_id, None)
}

pub(crate) fn attributed_run_payload(
    input: &AgentRunCommandRequest,
    client_message_id: &str,
    workflow: Option<(&WorkflowControlIdentity, &WorkflowControlTarget)>,
) -> Result<Opaque, serde_json::Error> {
    let mut fields = serde_json::Map::new();
    fields.insert("chatId".into(), json!(input.chat_id));
    fields.insert("transcriptViewId".into(), json!(input.transcript_view_id));
    if let Some(ordinals) = &input.excluded_resend_ordinals
        && !ordinals.is_empty()
    {
        fields.insert("excludedResendOrdinals".into(), json!(ordinals));
    }
    fields.insert("clientMessageId".into(), json!(client_message_id));
    fields.insert("command".into(), json!(input.command));
    option(&mut fields, "images", input.images.as_ref())?;
    if input.handoff.is_none() {
        option(&mut fields, "permissionMode", input.permission_mode)?;
        option(&mut fields, "thinkingMode", input.thinking_mode)?;
        option(&mut fields, "agentSettings", input.agent_settings.as_ref())?;
        option(&mut fields, "model", input.model.as_ref())?;
        let routing = &input.routing;
        option(
            &mut fields,
            "apiProviderId",
            (!routing.api_provider_id.is_absent()).then_some(&routing.api_provider_id),
        )?;
        option(
            &mut fields,
            "modelEndpointId",
            (!routing.model_endpoint_id.is_absent()).then_some(&routing.model_endpoint_id),
        )?;
        option(
            &mut fields,
            "modelProtocol",
            (!routing.model_protocol.is_absent()).then_some(routing.model_protocol),
        )?;
    }
    option(
        &mut fields,
        "expectedAgentId",
        input.expected_agent_id.as_ref(),
    )?;
    option(
        &mut fields,
        "expectedAgentOwnershipEpoch",
        input.expected_agent_ownership_epoch.as_ref(),
    )?;
    option(&mut fields, "tagsToAdd", input.tags_to_add.as_ref())?;
    option(
        &mut fields,
        "permissionFallbackPolicy",
        input.permission_fallback_policy,
    )?;
    option(&mut fields, "handoff", input.handoff.as_ref())?;
    fields.insert(
        "userMessagePresentation".into(),
        serde_json::to_value(input.user_message_presentation.as_ref())?,
    );
    let reply = if input.handoff.is_none() {
        input.question_reply.as_ref()
    } else {
        None
    };
    fields.insert("questionReply".into(), serde_json::to_value(reply)?);
    if let Some((identity, target)) = workflow {
        fields.insert("workflow".into(), serde_json::to_value(identity)?);
        fields.insert("workflowTarget".into(), serde_json::to_value(target)?);
    }
    Ok(Opaque::from_value(Value::Object(fields)))
}

fn option(
    fields: &mut serde_json::Map<String, Value>,
    key: &str,
    value: Option<impl serde::Serialize>,
) -> Result<(), serde_json::Error> {
    if let Some(value) = value {
        fields.insert(key.into(), serde_json::to_value(value)?);
    }
    Ok(())
}

pub(crate) fn run_exclusions(input: &AgentRunCommandRequest) -> Option<Vec<Number>> {
    input
        .excluded_resend_ordinals
        .as_deref()
        .filter(|ordinals| !ordinals.is_empty())
        .map(|ordinals| {
            ordinals
                .iter()
                .map(|ordinal| Number(*ordinal as f64))
                .collect()
        })
}
