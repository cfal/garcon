use std::path::Path;

use futures::TryStreamExt;
use garcon_agent_factory::FactoryAgentIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_interface::{
    integration::{AgentIntegration, AgentIntegrationClass},
    native_history::{AgentHistoryImport, AgentHistoryImportRequest, AgentImportedTranscriptRow},
    resources::ExecutorResult,
    transcript::{AgentChatReference, AgentNativeSessionRef},
};
use garcon_js::json::Opaque;
use serde_json::{Value, json};
use tokio::fs;

fn integration(root: &Path) -> AgentIntegration {
    FactoryAgentIntegration.create(conformance_host("factory", root).unwrap())
}

fn chat(integration: &AgentIntegration, root: &Path, path: Option<&Path>) -> AgentChatReference {
    let session = "factory-synthetic";
    AgentChatReference {
        chat_id: "fixture-chat".into(),
        agent_id: "factory".into(),
        agent_session_id: path.map(|_| session.to_owned()),
        project_path: root.to_str().unwrap().into(),
        model: String::new(),
        native_session: path.map(|path| AgentNativeSessionRef {
            owner_id: "factory".into(),
            schema_version: 1,
            value: Opaque::from_value(json!({"path":path, "agentSessionId":session})),
        }),
        carry_over_revision: String::new(),
        native_seed_receipt: None,
        settings: integration.settings.defaults().unwrap(),
    }
}

async fn rows(
    importer: &dyn AgentHistoryImport,
    chat: &AgentChatReference,
) -> ExecutorResult<Vec<AgentImportedTranscriptRow>> {
    importer
        .load(
            AgentHistoryImportRequest {
                chat: chat.clone(),
                signal: Default::default(),
            },
            None,
        )
        .try_concat()
        .await
}

fn message(role: &str, content: Value) -> Value {
    json!({
        "type": "message", "timestamp": "2026-08-16T00:00:01.000Z",
        "message": { "role": role, "content": content },
    })
}

async fn verify_repair(
    importer: &dyn AgentHistoryImport,
    selected: &AgentChatReference,
    path: &Path,
) {
    fs::write(path, "{\"type\":\"message\"}\n").await.unwrap();
    assert!(rows(importer, selected).await.is_err());
    for (role, part) in [
        ("assistant", json!({"type":"text"})),
        ("assistant", json!({"type":"text","text":17})),
        ("user", json!({"type":"text"})),
        ("user", json!({"type":"text","text":17})),
        ("assistant", json!({"type":"thinking"})),
        ("assistant", json!({"type":"thinking","thinking":false})),
    ] {
        fs::write(path, format!("{}\n", message(role, json!([part]))))
            .await
            .unwrap();
        assert!(rows(importer, selected).await.is_err(), "{role}: {part}");
    }
    let header = json!({
        "type":"session_start", "id":"factory-synthetic", "timestamp":"2026-08-16T00:00:00.000Z",
    });
    let user = message("user", json!([{"type":"text","text":""}]));
    let assistant = message(
        "assistant",
        json!([{"type":"text","text":""},{"type":"thinking","thinking":""}]),
    );
    fs::write(path, format!("{header}\n{user}\n{assistant}\n"))
        .await
        .unwrap();
    assert!(rows(importer, selected).await.unwrap().is_empty());
    fs::write(path, "").await.unwrap();
    assert!(rows(importer, selected).await.unwrap().is_empty());
}

#[tokio::test]
async fn tlv5_adopt_07_factory_read_failure_unit_01_retries_the_same_source_after_an_unreadable_legacy_file()
 {
    let dir = tempfile::tempdir().unwrap();
    let integration = integration(dir.path());
    let importer = integration.legacy_history_import.as_deref().unwrap();
    assert!(
        rows(importer, &chat(&integration, dir.path(), None))
            .await
            .unwrap()
            .is_empty()
    );
    let path = dir.path().join("unreadable.jsonl");
    fs::create_dir(&path).await.unwrap();
    let selected = chat(&integration, dir.path(), Some(&path));
    assert!(rows(importer, &selected).await.is_err());
    fs::remove_dir(&path).await.unwrap();
    fs::write(&path, "").await.unwrap();
    assert!(rows(importer, &selected).await.unwrap().is_empty());
    integration.lifecycle.stop().await.unwrap();
}

#[tokio::test]
async fn tlv5_adopt_07_factory_unit_01_rejects_invalid_events_and_recognized_content_payloads_before_retry()
 {
    let dir = tempfile::tempdir().unwrap();
    let integration = integration(dir.path());
    let importer = integration.legacy_history_import.as_deref().unwrap();
    assert!(
        rows(importer, &chat(&integration, dir.path(), None))
            .await
            .unwrap()
            .is_empty()
    );
    let path = dir.path().join("repairable.jsonl");
    let selected = chat(&integration, dir.path(), Some(&path));
    verify_repair(importer, &selected, &path).await;
    integration.lifecycle.stop().await.unwrap();
}

#[tokio::test]
async fn tlv5_adopt_08_factory_native_unit_01_rejects_selected_source_failures_and_incomplete_content_payloads()
 {
    let dir = tempfile::tempdir().unwrap();
    let integration = integration(dir.path());
    let importer = integration.native_history_import.as_deref().unwrap();
    let empty = dir.path().join("empty.jsonl");
    fs::write(&empty, "").await.unwrap();
    assert!(
        rows(importer, &chat(&integration, dir.path(), Some(&empty)))
            .await
            .unwrap()
            .is_empty()
    );
    let missing = dir.path().join("missing.jsonl");
    assert!(
        rows(importer, &chat(&integration, dir.path(), Some(&missing)))
            .await
            .is_err()
    );
    let malformed = dir.path().join("malformed.jsonl");
    fs::write(&malformed, "{\"type\":\n").await.unwrap();
    assert!(
        rows(importer, &chat(&integration, dir.path(), Some(&malformed)))
            .await
            .is_err()
    );
    let path = dir.path().join("repairable.jsonl");
    let selected = chat(&integration, dir.path(), Some(&path));
    verify_repair(importer, &selected, &path).await;
    integration.lifecycle.stop().await.unwrap();
}
