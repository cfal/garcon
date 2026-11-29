use garcon_contract::chat_command_contracts::ChatStartOrigin;
use serde_json::json;

use super::*;

const CHAT: &str = "1767225600000001";

fn input(target: serde_json::Value) -> ScheduledReviewStart {
    ScheduledReviewStart {
        chat_id: CHAT.into(),
        client_request_id: "pull-request-review:run-1".into(),
        client_message_id: "pull-request-review-message:run-1".into(),
        command: "Review acme/app#7 comprehensively.".into(),
        target: serde_json::from_value(target).unwrap(),
    }
}

#[test]
fn starts_with_the_agents_own_settings_an_empty_image_list_and_no_title() {
    let start = scheduled_start(input(json!({
        "executorId": null, "agentId": "claude", "projectPath": "/work/app", "model": "model",
        "apiProviderId": "provider", "modelEndpointId": null, "modelProtocol": null,
        "permissionMode": "plan", "thinkingMode": "none",
        "agentSettingsById": {
            "claude": {"ownerId": "claude", "schemaVersion": 1, "values": {"thinking": "high"}},
            "codex": {"ownerId": "codex", "schemaVersion": 1, "values": {}},
        },
        "tags": ["auto-review"], "preambleChoice": {"mode": "defaults"},
    })))
    .unwrap();
    assert_eq!(start.origin, ChatStartOrigin::Scheduled);
    assert_eq!(start.title, None);
    assert_eq!(start.parent_chat_id, None);
    assert_eq!(start.chat_id.as_str(), CHAT);
    assert_eq!(start.client_request_id, "pull-request-review:run-1");
    assert_eq!(start.client_message_id, "pull-request-review-message:run-1");
    assert_eq!(start.agent_id, "claude");
    assert_eq!(start.project_path, "/work/app");
    assert_eq!(start.executor_id, None);
    assert_eq!(start.model, "model");
    assert_eq!(start.routing.api_provider_id.as_deref(), Some("provider"));
    assert!(start.routing.model_endpoint_id.is_null());
    assert!(start.routing.model_protocol.is_null());
    assert_eq!(start.command, "Review acme/app#7 comprehensively.");
    assert!(start.images.is_some_and(|images| images.is_empty()));
    assert_eq!(start.tags, ["auto-review"]);
    assert_eq!(start.user_message_presentation, None);
    assert_eq!(start.ordered_preamble_ids, None);
    let settings = start.agent_settings.unwrap();
    assert_eq!(settings.owner_id, "claude");
    assert_eq!(settings.schema_version, 1);
    assert_eq!(settings.values.as_value()["thinking"], json!("high"));
}

#[test]
fn passes_explicit_preambles_and_leaves_a_missing_settings_envelope_to_the_start() {
    let start = scheduled_start(input(json!({
        "executorId": "11111111-1111-4111-8111-111111111111",
        "agentId": "claude", "projectPath": "/work/app", "model": "model",
        "apiProviderId": null, "modelEndpointId": "endpoint", "modelProtocol": null,
        "permissionMode": "plan", "thinkingMode": "none", "agentSettingsById": {},
        "tags": [], "preambleChoice": {"mode": "explicit", "orderedPreambleIds": ["b", "a"]},
    })))
    .unwrap();
    assert_eq!(
        start.executor_id.as_deref(),
        Some("11111111-1111-4111-8111-111111111111")
    );
    assert!(start.routing.api_provider_id.is_null());
    assert_eq!(start.routing.model_endpoint_id.as_deref(), Some("endpoint"));
    assert_eq!(start.agent_settings, None);
    assert_eq!(start.tags, Vec::<String>::new());
    assert_eq!(
        start.ordered_preamble_ids,
        Some(vec!["b".to_owned(), "a".to_owned()])
    );
    assert_eq!(start.permission_mode.as_str(), "plan");
    assert_eq!(start.thinking_mode.as_str(), "none");
}
