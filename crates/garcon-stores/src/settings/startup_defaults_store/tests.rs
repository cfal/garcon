use std::{path::Path, rc::Rc};

use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    settings::default_execution_defaults,
};

use super::*;

#[path = "tests/executor_preferences.rs"]
mod executor_preferences;

async fn open(path: &Path) -> Rc<SettingsStore> {
    SettingsStore::open(path.to_str().unwrap(), Default::default())
        .await
        .unwrap()
}

fn codex_startup() -> Value {
    json!({"agentId": "codex", "projectPath": "/workspace/project-a", "model": "gpt-5.4",
        "permissionMode": "bypassPermissions", "thinkingMode": "medium", "agentSettingsById": {}})
}

fn assert_codex_startup(store: &SettingsStore, project: &str) {
    let state = store.snapshot();
    assert_eq!(
        json!(state.recent_agent_settings),
        json!([{"agentId": "codex", "model": "gpt-5.4",
        "apiProviderId": null, "modelEndpointId": null, "modelProtocol": null}])
    );
    assert_eq!(state.paths["recentProjectPaths"], json!([project]));
    assert_eq!(
        json!(state.execution_defaults.by_agent["codex"]),
        json!({"permissionMode": "bypassPermissions", "thinkingMode": "medium", "agentSettingsById": {}})
    );
}

#[tokio::test]
async fn defaults_to_empty_recents_and_initialized_execution_defaults() {
    let root = tempfile::tempdir().unwrap();
    let state = open(root.path()).await.snapshot();
    assert!(state.recent_agent_settings.is_empty());
    assert!(state.paths["recentProjectPaths"].is_null());
    assert_eq!(
        state.execution_defaults.global,
        default_execution_defaults()
    );
    assert!(state.execution_defaults.by_agent.is_empty());
}

#[tokio::test]
async fn record_chat_startup_persists_the_full_startup_selection() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    store.record_chat_startup(&codex_startup()).await;

    let reopened = open(root.path()).await;
    assert_codex_startup(&reopened, "/workspace/project-a");
    assert_eq!(reopened.snapshot().remote_settings_version, 1);
}

#[tokio::test]
async fn records_endpoint_backed_model_targets() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let target = json!({"agentId": "direct-openai-compatible", "model": "glm-5.1",
        "apiProviderId": "zai", "modelEndpointId": "zai_openai", "modelProtocol": "openai-compatible"});
    let mut startup = target.clone();
    startup["projectPath"] = json!("/workspace/project-a");
    store.record_chat_startup(&startup).await;
    assert_eq!(
        json!(store.snapshot().recent_agent_settings),
        json!([target])
    );
}

#[tokio::test]
async fn maps_a_chat_start_agent_settings_envelope_into_per_agent_execution_defaults() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let envelope = json!({"ownerId": "codex", "schemaVersion": 1, "values": {"effort": "high"}});
    let mut startup = codex_startup();
    startup
        .as_object_mut()
        .unwrap()
        .shift_remove("agentSettingsById");
    startup["origin"] = json!("interactive");
    startup["agentSettings"] = envelope.clone();
    store.record_chat_startup(&startup).await;
    assert_eq!(
        json!(store.snapshot().execution_defaults.by_agent["codex"]),
        json!({
            "permissionMode": "bypassPermissions", "thinkingMode": "medium", "agentSettingsById": {"codex": envelope}
        })
    );
}

#[tokio::test]
async fn keeps_record_chat_startup_best_effort_when_persistence_fails() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let path = root.path().join("project-settings.json");
    std::fs::create_dir(&path).unwrap();
    store.record_chat_startup(&codex_startup()).await;
    assert!(path.is_dir());
    assert!(store.snapshot().recent_agent_settings.is_empty());
    assert_eq!(store.snapshot().remote_settings_version, 0);
}

#[tokio::test]
async fn moves_duplicate_recent_targets_to_the_front_and_caps_the_list() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    for index in (0..21).chain([5]) {
        store
            .record_chat_startup(
                &json!({"agentId": "codex", "projectPath": format!("/workspace/project-{index}"),
            "model": format!("gpt-5.{index}")}),
            )
            .await;
    }
    let state = store.snapshot();
    let recents = &state.recent_agent_settings;
    assert_eq!(recents.len(), 20);
    assert_eq!(recents[0].model, "gpt-5.5");
    assert_eq!(
        recents
            .iter()
            .filter(|entry| entry.model == "gpt-5.5")
            .count(),
        1
    );
    let paths = state.paths["recentProjectPaths"].as_array().unwrap();
    assert_eq!(paths.len(), 10);
    assert_eq!(paths[0], "/workspace/project-5");
}

#[tokio::test]
async fn normalizes_invalid_execution_values_recorded_with_startup() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    store.record_chat_startup(&json!({"agentId": "claude", "projectPath": "/workspace/project-a",
        "model": "opus", "permissionMode": "bogus", "thinkingMode": "very-hard", "agentSettingsById": {"invalid": true}})).await;
    assert_eq!(
        json!(store.snapshot().execution_defaults.by_agent["claude"]),
        json!(default_execution_defaults())
    );
}

#[tokio::test]
async fn updates_execution_defaults_for_one_agent_without_changing_recents() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    store.record_chat_startup(&codex_startup()).await;
    let before = store.snapshot();
    let patch = ExecutionDefaultsPatch {
        permission_mode: Some(PermissionMode::ManualBypass),
        thinking_mode: Some(ThinkingMode::Medium),
        agent_settings_by_id: None,
    };
    store
        .update_execution_defaults_for_agent("codex", patch)
        .await
        .unwrap();
    let state = store.snapshot();
    assert_eq!(state.recent_agent_settings, before.recent_agent_settings);
    assert_eq!(
        json!(state.execution_defaults.by_agent["codex"]),
        json!({
            "permissionMode": "manualBypass", "thinkingMode": "medium", "agentSettingsById": {}
        })
    );
}

#[tokio::test]
async fn does_not_lose_ensure_in_normal_when_record_chat_startup_runs_concurrently() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let mut startup = codex_startup();
    startup["projectPath"] = json!("/workspace/chat-2");
    let (first_chat, second_chat) = (
        "1700000000000001".parse().unwrap(),
        "1700000000000002".parse().unwrap(),
    );
    let (first, (), second) = tokio::join!(biased;
        store.ensure_in_normal(&first_chat), store.record_chat_startup(&startup), store.ensure_in_normal(&second_chat)
    );
    first.unwrap();
    second.unwrap();
    let reopened = open(root.path()).await;
    assert_eq!(
        reopened.snapshot().normal_chat_ids,
        ["1700000000000002", "1700000000000001"]
    );
    assert_codex_startup(&reopened, "/workspace/chat-2");
}
