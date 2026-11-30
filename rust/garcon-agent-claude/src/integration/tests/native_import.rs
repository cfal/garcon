use garcon_interface::{
    integration::AgentIntegration, services::AgentTranslateLegacyNativeSessionRequest,
};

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
        for importer in [
            integration.native_history_import.as_deref().unwrap(),
            integration.legacy_history_import.as_deref().unwrap(),
        ] {
            let rows = read_history(importer, chat.clone()).await.unwrap();
            assert!(
                matches!(&rows[..], [ChatMessage::User(user)] if user.content == "Synthetic native history")
            );
        }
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

#[cfg(unix)]
#[tokio::test]
async fn preserves_absent_legacy_history_but_rejects_native_reload_and_discovery_failures() {
    let root = tempfile::tempdir().unwrap();
    let (integration, _) = configured(root.path());
    let missing = root.path().join("missing.jsonl");
    let chat = chat(&integration, root.path(), Some(&missing));
    let legacy = integration.legacy_history_import.as_deref().unwrap();
    let native = integration.native_history_import.as_deref().unwrap();
    let assert_unavailable = |error: &(dyn std::error::Error + 'static)| {
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
        );
    };
    assert!(read_history(legacy, chat.clone()).await.unwrap().is_empty());
    assert_unavailable(
        read_history(native, chat.clone())
            .await
            .unwrap_err()
            .as_ref(),
    );
    fs::create_dir(&missing).await.unwrap();
    assert_unavailable(
        read_history(legacy, chat.clone())
            .await
            .unwrap_err()
            .as_ref(),
    );
    fs::remove_dir(&missing).await.unwrap();
    let projects = root.path().join("projects");
    fs::symlink(&projects, &projects).await.unwrap();
    let filesystem_error = fs::metadata(&projects).await.unwrap_err();
    let error = read_history(legacy, chat).await.unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .raw_os_error(),
        filesystem_error.raw_os_error(),
    );
}

#[tokio::test]
async fn tlv5_adopt_11_claude_legacy_import_rejects_ambiguity_and_retries_the_same_reference() {
    let root = tempfile::tempdir().unwrap();
    let stored = root.path().join("stored.jsonl");
    let (integration, _) = configured(root.path());
    let reference = chat(&integration, root.path(), Some(&stored));
    let legacy = integration.legacy_history_import.as_deref().unwrap();
    assert!(
        read_history(legacy, reference.clone())
            .await
            .unwrap()
            .is_empty()
    );

    let paths = ["first", "second"].map(|dir| {
        root.path()
            .join("projects")
            .join(dir)
            .join("synthetic-session.jsonl")
    });
    let prefix = "Synthetic rediscovered history";
    let row = json!({
        "type":"user","uuid":"synthetic-user","sessionId":"synthetic-session",
        "timestamp":"2026-08-16T00:00:00.000Z","message":{"role":"user","content":prefix},
    });
    fs::create_dir_all(paths[0].parent().unwrap())
        .await
        .unwrap();
    fs::write(&paths[0], format!("{row}\n")).await.unwrap();
    fs::create_dir(&stored).await.unwrap();
    for (error_text, expected) in [
        ("stored directory", "Claude native transcript is not a file"),
        (
            "multiple discovered candidates",
            "Multiple Claude native transcripts match the selected session",
        ),
    ] {
        let error = read_history(legacy, reference.clone()).await.unwrap_err();
        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(
            error.code,
            AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
            "{error_text}"
        );
        assert_eq!(error.to_string(), expected, "{error_text}");
        if error_text == "stored directory" {
            fs::remove_dir(&stored).await.unwrap();
            fs::create_dir_all(paths[1].parent().unwrap())
                .await
                .unwrap();
            fs::write(&paths[1], format!("{row}\n")).await.unwrap();
        }
    }
    fs::remove_file(&paths[1]).await.unwrap();
    let rows = read_history(legacy, reference).await.unwrap();
    assert!(matches!(&rows[..], [ChatMessage::User(user)] if user.content == prefix));
}

#[tokio::test]
async fn preserves_version_1_settings_and_native_session_migration_envelopes() {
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
    let native = integration
        .migration
        .translate_legacy_native_session(AgentTranslateLegacyNativeSessionRequest {
            chat_id: "synthetic-chat".into(),
            project_path: "/synthetic/repo".into(),
            model: "sonnet".into(),
            agent_session_id: Some("synthetic-session".into()),
            legacy_native_path: Some("/synthetic/claude-session.jsonl".into()),
            legacy_values: IndexMap::from([(
                "modelEndpointId".into(),
                json!("synthetic-endpoint").into(),
            )]),
            signal: CancellationToken::new(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        garcon_js::json::from_slice::<serde_json::Value>(&serde_json::to_vec(&native).unwrap())
            .unwrap(),
        json!({
            "ownerId": "claude", "schemaVersion": 1,
            "value": {
                "path": "/synthetic/claude-session.jsonl",
                "agentSessionId": "synthetic-session", "modelEndpointId": "synthetic-endpoint",
            }
        })
    );
}
