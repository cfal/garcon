use garcon_interface::integration::AgentIntegration;

use super::*;

fn configured(root: &Path) -> (AgentIntegration, Rc<Environment>) {
    let environment = Rc::new(Environment {
        values: IndexMap::from([("CLAUDE_CONFIG_DIR".into(), root.to_str().unwrap().into())]),
        ..Default::default()
    });
    let integration = ClaudeAgentIntegration.create(host(root, environment.clone()));
    (integration, environment)
}

fn chat(integration: &AgentIntegration, root: &Path, path: Option<&Path>) -> AgentChatReference {
    AgentChatReference {
        chat_id: "synthetic-chat".into(),
        agent_id: "claude".into(),
        agent_session_id: Some("synthetic-session".into()),
        project_path: root.to_str().unwrap().into(),
        model: "haiku".into(),
        native_session: Some(AgentNativeSessionRef {
            owner_id: "claude".into(),
            schema_version: 1,
            value: json!({"path": path, "agentSessionId": "synthetic-session"}).into(),
        }),
        native_seed_receipt: None,
        carry_over_revision: String::new(),
        settings: integration.settings.defaults().unwrap(),
    }
}

#[tokio::test]
async fn resolves_s_native_locations_only_when_history_is_consumed() {
    let root = tempfile::tempdir().unwrap();
    let discovered = root
        .path()
        .join("projects/moved-project/synthetic-session.jsonl");
    fs::create_dir_all(discovered.parent().unwrap())
        .await
        .unwrap();
    fs::write(&discovered, concat!(
        r#"{"type":"user","sessionId":"synthetic-session","uuid":"synthetic-user","timestamp":"2026-08-16T00:00:00.000Z","message":{"role":"user","content":"Synthetic native history"}}"#,
        "\n",
    )).await.unwrap();
    let stale = root.path().join("stale.jsonl");
    for path in [Some(stale.as_path()), None] {
        let (integration, environment) = configured(root.path());
        let chat = chat(&integration, root.path(), path);
        assert!(environment.reads.borrow().is_empty());
        let importer = integration.native_history_import.as_deref().unwrap();
        let rows = read_history(importer, chat.clone()).await.unwrap();
        assert!(
            matches!(&rows[..], [ChatMessage::User(user)] if user.content == "Synthetic native history")
        );
        let described = integration
            .native_sessions
            .as_ref()
            .unwrap()
            .describe_source(AgentHistoryImportRequest {
                chat: chat.clone(),
                signal: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert_eq!(
            described,
            Some(AgentTranscriptSourceLocation::FilesystemPath {
                value: discovered.to_str().unwrap().into(),
            })
        );
        assert_eq!(
            chat.native_session.as_ref().unwrap().value["path"],
            json!(path)
        );
    }
}

#[tokio::test]
async fn preserves_version_1_settings_envelopes() {
    let root = tempfile::tempdir().unwrap();
    let (integration, _) = configured(root.path());
    let settings = integration.settings.defaults().unwrap();
    assert_eq!(
        serde_json::to_value(settings).unwrap(),
        json!({
            "ownerId": "claude", "schemaVersion": 1,
            "values": {"claudeThinkingMode": "auto"},
        })
    );
}
