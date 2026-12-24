use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::integration::AgentIntegration;
use serde_json::Value;

use super::*;

const SESSION: &str = "11111111-1111-4111-8111-111111111111";

async fn fixture(
    root: &Path,
    entries: &[Value],
) -> (AgentIntegration, AgentNativeForkRequest, String) {
    let config = root.join("config");
    let environment = Rc::new(Environment {
        values: IndexMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            config.to_string_lossy().into_owned(),
        )]),
        ..Default::default()
    });
    let integration = ClaudeAgentIntegration.create(host(root, environment));
    let path = root.join(format!("{SESSION}.jsonl"));
    let payload: String = entries
        .iter()
        .cloned()
        .map(|mut entry| {
            entry["sessionId"] = json!(SESSION);
            format!("{entry}\n")
        })
        .collect();
    fs::write(&path, &payload).await.unwrap();
    let settings = integration.settings.defaults().unwrap();
    let project = root.to_string_lossy().into_owned();
    let source = AgentChatReference {
        chat_id: "synthetic-source-chat".into(),
        agent_id: "claude".into(),
        agent_session_id: Some(SESSION.into()),
        project_path: project.clone(),
        model: "sonnet".into(),
        native_session: Some(AgentNativeSessionRef {
            owner_id: "claude".into(),
            schema_version: 1,
            value: json!({"path": path, "agentSessionId": SESSION}).into(),
        }),
        native_seed_receipt: None,
        carry_over_revision: String::new(),
        settings: settings.clone(),
    };
    let request = AgentNativeForkRequest {
        expected_project_path: None,
        chat_id: "synthetic-fork-chat".into(),
        project_path: project,
        model: "sonnet".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        settings,
        endpoint: None,
        signal: CancellationToken::new(),
        source,
        at_user_input: false,
        provider_meta: None,
        prompted_tip_meta: None,
        prompted: false,
    };
    (integration, request, payload)
}

#[tokio::test]
async fn writes_and_verifies_an_independently_resumable_transcript_graph() {
    let root = tempfile::tempdir().unwrap();
    let (integration, request, payload) = fixture(root.path(), &[
        json!({
            "type": "user", "uuid": "source-user", "parentUuid": null, "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {"role": "user", "content": "Synthetic prompt"},
        }),
        json!({
            "type": "attachment", "uuid": "source-success", "parentUuid": "source-error", "timestamp": "2026-01-01T00:00:01.200Z",
            "attachment": {"type": "hook_success"},
        }),
        json!({
            "type": "attachment", "uuid": "source-error", "parentUuid": "source-user", "timestamp": "2026-01-01T00:00:01.100Z",
            "attachment": {"type": "hook_non_blocking_error"},
        }),
        json!({
            "type": "assistant", "uuid": "source-answer", "parentUuid": "source-success", "timestamp": "2026-01-01T00:00:02.000Z",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "Synthetic answer"}]},
        }),
        json!({
            "type": "attachment", "uuid": "source-queued", "parentUuid": "source-answer", "timestamp": "2026-01-01T00:00:03.000Z",
            "attachment": {"type": "queued_command", "prompt": "Synthetic queued prompt", "commandMode": "prompt", "timestamp": "2026-01-01T00:00:03.000Z"},
        }),
    ]).await;
    let source = request.source.clone();
    let provider = integration.forking.as_ref().unwrap();
    let AgentNativeForkOutcome::Materialized { session } =
        provider.fork(request, None).await.unwrap()
    else {
        panic!("expected a materialized fork");
    };
    let fork_path = session.native_session.as_ref().unwrap().value["path"]
        .as_str()
        .unwrap();
    let disk = fs::read_to_string(fork_path).await.unwrap();
    let entries: Vec<Value> = disk
        .lines()
        .map(|line| garcon_js::json::from_str(line).unwrap())
        .collect();
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[1]["forkedFrom"]["messageUuid"], "source-success");
    assert_eq!(entries[2]["forkedFrom"]["messageUuid"], "source-error");
    assert_eq!(entries[1]["parentUuid"], entries[2]["uuid"]);
    for entry in &entries {
        assert_eq!(entry["sessionId"], session.agent_session_id);
        assert_ne!(entry["uuid"], entry["forkedFrom"]["messageUuid"]);
        assert!(
            entry["parentUuid"].is_null()
                || entries
                    .iter()
                    .any(|parent| parent["uuid"] == entry["parentUuid"])
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(fork_path).await.unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let original = root.path().join(format!("{SESSION}.jsonl"));
    assert_eq!(fs::read_to_string(&original).await.unwrap(), payload);
    let rows = read_history(
        integration.native_history_import.as_deref().unwrap(),
        AgentChatReference {
            agent_session_id: Some(session.agent_session_id.clone()),
            native_session: session.native_session.clone(),
            ..source
        },
    )
    .await
    .unwrap();
    assert!(matches!(rows.as_slice(),
        [ChatMessage::User(first), ChatMessage::Assistant(answer), ChatMessage::User(queued)]
        if first.content == "Synthetic prompt" && answer.content == "Synthetic answer"
            && queued.content == "Synthetic queued prompt"));
    provider
        .discard(session.clone(), CancellationToken::new(), None)
        .await
        .unwrap();
    assert!(!fs::try_exists(fork_path).await.unwrap());
    assert!(fs::try_exists(original).await.unwrap());
}

#[tokio::test]
async fn prompted_whole_fork_pins_the_selected_tip_without_copying_the_source() {
    let root = tempfile::tempdir().unwrap();
    let (integration, mut request, payload) = fixture(
        root.path(),
        &[json!({
            "type": "assistant", "uuid": "33333333-3333-4333-8333-333333333333", "parentUuid": null,
            "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "Synthetic answer"}]},
        })],
    )
    .await;
    request.prompted = true;
    request.prompted_tip_meta =
        Some(json!({"entryId": "33333333-3333-4333-8333-333333333333"}).into());
    let outcome = integration
        .forking
        .as_ref()
        .unwrap()
        .fork(request, None)
        .await
        .unwrap();
    let AgentNativeForkOutcome::OnStart { fork } = outcome else {
        panic!("expected an on-start native fork plan");
    };
    assert_eq!(fork["sourceSessionId"], SESSION);
    assert_eq!(fork["targetChatId"], "synthetic-fork-chat");
    assert!(fork["targetSessionId"].as_str().unwrap() != SESSION);
    assert_eq!(
        fork["checkpointEntryId"],
        "33333333-3333-4333-8333-333333333333"
    );
    assert_eq!(
        fs::read_to_string(root.path().join(format!("{SESSION}.jsonl")))
            .await
            .unwrap(),
        payload
    );
    let mut files = fs::read_dir(root.path()).await.unwrap();
    assert!(files.next_entry().await.unwrap().is_some());
    assert!(files.next_entry().await.unwrap().is_none());
}

#[tokio::test]
async fn leaves_a_source_containing_only_task_state_unmaterialized() {
    let root = tempfile::tempdir().unwrap();
    let (integration, request, payload) = fixture(
        root.path(),
        &[
            json!({"type": "mode"}),
            json!({"type": "queue-operation"}),
            json!({"type": "last-prompt"}),
        ],
    )
    .await;
    let provider = integration.forking.as_ref().unwrap();
    let outcome = provider.fork(request, None).await.unwrap();
    assert!(matches!(outcome, AgentNativeForkOutcome::Unmaterialized));
    let mut files = fs::read_dir(root.path()).await.unwrap();
    let entry = files.next_entry().await.unwrap().unwrap();
    assert_eq!(entry.file_name(), format!("{SESSION}.jsonl").as_str());
    assert_eq!(fs::read_to_string(entry.path()).await.unwrap(), payload);
    assert!(files.next_entry().await.unwrap().is_none());
}

#[tokio::test]
async fn standalone_point_fork_matches_uuid_and_ordinal_when_physical_positions_shift() {
    let root = tempfile::tempdir().unwrap();
    let (integration, mut request, payload) = fixture(
        root.path(),
        &[
            json!({
                "type": "user", "uuid": "22222222-2222-4222-8222-222222222222", "parentUuid": null,
                "timestamp": "2026-01-01T00:00:00.000Z",
                "message": {"role": "user", "content": "Synthetic first prompt"},
            }),
            json!({
                "type": "assistant", "uuid": "33333333-3333-4333-8333-333333333333",
                "parentUuid": "22222222-2222-4222-8222-222222222222",
                "timestamp": "2026-01-01T00:00:01.000Z",
                "message": {"role": "assistant", "content": [{"type": "text", "text": "Synthetic selected answer"}]},
            }),
            json!({
                "type": "user", "uuid": "44444444-4444-4444-8444-444444444444",
                "parentUuid": "33333333-3333-4333-8333-333333333333",
                "timestamp": "2026-01-01T00:00:02.000Z",
                "message": {"role": "user", "content": "Synthetic later prompt"},
            }),
        ],
    )
    .await;
    let provider = integration.forking.as_ref().unwrap();
    request.provider_meta = Some(
        json!({"entryId":"33333333-3333-4333-8333-333333333333","lineNumber":1,"byteOffset":0})
            .into(),
    );
    let error = provider.fork(request.clone(), None).await.unwrap_err();
    assert_eq!(
        error.downcast_ref::<AgentIntegrationError>().unwrap().code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    request.provider_meta = Some(
        json!({"entryId":"33333333-3333-4333-8333-333333333333","lineNumber":1,"byteOffset":0,"withinSourceOrdinal":0}).into(),
    );
    let AgentNativeForkOutcome::Materialized { session } =
        provider.fork(request, None).await.unwrap()
    else {
        panic!("expected a materialized fork at the shifted native position");
    };
    let fork_path = session.native_session.as_ref().unwrap().value["path"]
        .as_str()
        .unwrap();
    let forked = fs::read_to_string(fork_path).await.unwrap();
    assert_eq!(forked.lines().count(), 2);
    assert!(!forked.contains("Synthetic later prompt"));
    assert_eq!(
        fs::read_to_string(root.path().join(format!("{SESSION}.jsonl")))
            .await
            .unwrap(),
        payload
    );
}
