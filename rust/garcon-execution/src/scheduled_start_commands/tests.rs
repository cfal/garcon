use std::path::Path;

use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::{
    api_providers::ApiProtocol,
    chat_id::parse_chat_id,
    chat_modes::{PermissionMode, ThinkingMode},
    executors::ExecutorId,
    preambles::PreambleId,
};
use garcon_js::{OptionalNullable, json::Opaque};
use serde::Deserialize;
use serde_json::{Value, json};

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Overrides {
    title: Option<String>,
    raw_command: Option<String>,
    #[serde(default)]
    executor_id: OptionalNullable<ExecutorId>,
    agent_id: Option<String>,
    api_provider_id: Option<String>,
    model_endpoint_id: Option<String>,
    model_protocol: Option<ApiProtocol>,
    agent_settings_by_id: Option<Opaque>,
    tags: Option<Vec<String>>,
    ordered_preamble_ids: Option<Vec<PreambleId>>,
}

fn replay_case(overrides: Overrides) -> Value {
    let raw = overrides.raw_command.clone();
    let input = scheduled_start_input(ScheduledChatStartInput {
        raw_command: overrides.raw_command,
        chat_id: parse_chat_id(&json!("1000000000000001")).unwrap(),
        client_request_id: "scheduled-request".into(),
        client_message_id: "scheduled-message".into(),
        agent_id: overrides.agent_id.unwrap_or_else(|| "shell".into()),
        executor_id: overrides.executor_id,
        project_path: "/workspace/synthetic".into(),
        command: "  synthetic text \n".into(),
        title: overrides.title,
        model: "notes".into(),
        api_provider_id: overrides.api_provider_id,
        model_endpoint_id: overrides.model_endpoint_id,
        model_protocol: overrides.model_protocol,
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        agent_settings_by_id: overrides.agent_settings_by_id.unwrap_or_else(|| {
            Opaque::from_value(json!({
                "shell": {"ownerId": "shell", "schemaVersion": 1, "values": {"mode": "fixture"}},
            }))
        }),
        tags: overrides.tags.unwrap_or_else(|| vec!["synthetic".into()]),
        ordered_preamble_ids: overrides.ordered_preamble_ids,
    });
    assert_eq!(input.raw_command, raw);
    json!({
        "calls": [{
            "origin": input.origin,
            "title": input.title,
            "clientRequestId": input.client_request_id,
            "clientMessageId": input.client_message_id,
            "chatId": input.chat_id,
            "parentChatId": input.parent_chat_id,
            "agentId": input.agent_id,
            "projectPath": input.project_path,
            "executorId": input.executor_id,
            "model": input.model,
            "apiProviderId": input.routing.api_provider_id.as_option(),
            "modelEndpointId": input.routing.model_endpoint_id.as_option(),
            "modelProtocol": input.routing.model_protocol.as_option(),
            "permissionMode": input.permission_mode,
            "thinkingMode": input.thinking_mode,
            "agentSettings": input.agent_settings,
            "command": input.command,
            "images": input.images,
            "tags": input.tags,
            "orderedPreambleIds": input.ordered_preamble_ids,
        }],
        "chatId": input.chat_id,
    })
}

#[test]
fn scheduled_start_forwards_the_surrogate_source_to_admission() {
    replay_case(serde_json::from_value(json!({"rawCommand": r#""synthetic \ud800""#})).unwrap());
}

#[test]
fn scheduled_start_forwards_the_original_request_to_shared_admission() {
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/scheduled-start-commands");
    replay(cases, |function, args| {
        if function != "forwardScheduledStart" {
            return Err(CaseError::unhandled(function));
        }
        let input = unknown(function, args.first())?;
        let overrides = serde_json::from_value(input.into_owned())
            .map_err(|error| CaseError::undeliverable(error.to_string()))?;
        Ok(replay_case(overrides))
    });
}
