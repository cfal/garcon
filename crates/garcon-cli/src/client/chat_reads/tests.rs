use garcon_contract::{
    agent_turn_receipt::AgentTurnReceipt,
    chat_export_contracts::{TranscriptExportCategory, TranscriptExportFormat},
    chat_snapshot::ChatSnapshotResponse,
};
use http::Method;
use serde_json::{Value, json};

use crate::{
    client::fake_runtime::{
        CHAT_ID, FakeRuntime, INSTANCE_ID, Reply, TIMESTAMP, amended, available_transcript,
        failure, snapshot,
    },
    errors::{CliErrorPhase, CliExitCode},
};

#[test]
fn snapshot_distinguishes_optional_executor_from_required_nullable_fields() {
    let mut reply = snapshot(1, available_transcript());
    reply["messageLimit"] = json!(1.0);
    reply["chat"]["futureField"] = json!([1]);
    let absent = ChatSnapshotResponse::decode(&reply).unwrap();
    assert!(absent.chat.executor_id.is_absent());
    reply["chat"]["executorId"] = Value::Null;
    assert!(
        ChatSnapshotResponse::decode(&reply)
            .unwrap()
            .chat
            .executor_id
            .is_null()
    );
    reply["chat"]["executorId"] = json!("local");
    assert_eq!(
        ChatSnapshotResponse::decode(&reply)
            .unwrap()
            .chat
            .executor_id
            .as_deref(),
        Some("local")
    );
    for (path, key) in [
        ("", "processingPhase"),
        ("/chat", "activityStatus"),
        ("/chat", "model"),
        ("/chat", "apiProviderId"),
        ("/chat", "modelEndpointId"),
        ("/chat", "modelProtocol"),
        ("/chat/activity", "createdAt"),
        ("/chat/activity", "lastActivityAt"),
        ("/transcript", "nextBeforeOrdinal"),
    ] {
        let mut missing = reply.clone();
        missing
            .pointer_mut(path)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(key)
            .unwrap();
        assert!(ChatSnapshotResponse::decode(&missing).is_err(), "{key}");
    }
}

#[test]
fn snapshot_rejects_invalid_nested_fields_and_mismatched_views() {
    for (path, invalid) in [
        ("/chat/executorId", json!("other")),
        ("/chat/permissionMode", json!({"acceptEdits": null})),
        ("/chat/tags", json!(["b", "a"])),
        ("/chat/activity/lastActivityAt", json!("not-a-time")),
        ("/processingPhase", json!(["running"])),
        ("/messageLimit", json!(201)),
        ("/transcript/transcriptViewId", json!("other")),
        ("/transcript/lastOrdinal", json!(1.5)),
        ("/transcript/nextBeforeOrdinal", json!(1)),
    ] {
        let mut reply = snapshot(1, available_transcript());
        reply["chat"]["executorId"] = Value::Null;
        *reply.pointer_mut(path).unwrap() = invalid;
        assert!(ChatSnapshotResponse::decode(&reply).is_err(), "{path}");
    }
}

#[tokio::test]
async fn reads_a_snapshot_pinned_to_the_captured_instance() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::ok(snapshot(1, available_transcript()))],
            client.get_chat_snapshot(CHAT_ID, 1, None),
        )
        .await;
    assert_eq!(result.unwrap().chat.id.as_str(), CHAT_ID);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::GET);
    assert_eq!(
        requests[0].target,
        format!("/api/v1/chats/snapshot?chatId={CHAT_ID}&limit=1")
    );
    assert_eq!(requests[0].instance.as_deref(), Some(INSTANCE_ID));
}

#[tokio::test]
async fn refuses_a_snapshot_of_another_instance_or_limit() {
    let mut other_instance = snapshot(1, available_transcript());
    other_instance["control"]["serverInstanceId"] = json!("instance-2");
    for reply in [other_instance, snapshot(2, available_transcript())] {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let (result, _) = runtime
            .serve(
                [Reply::ok(reply)],
                client.get_chat_snapshot(CHAT_ID, 1, None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::ChatStatus,
                "server returned an uncorrelated chat snapshot".into(),
                CliExitCode::ConnectionFailure
            )
        );
    }
}

#[tokio::test]
async fn refuses_an_invalid_snapshot() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::ok(json!({ "chat": null }))],
            client.get_chat_snapshot(CHAT_ID, 1, None),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatStatus,
            "server returned an invalid chat snapshot".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

fn export(format: &str, exclusions: Value) -> Value {
    json!({
        "success": true,
        "chatId": CHAT_ID,
        "format": format,
        "transcriptViewId": "view-1",
        "lastOrdinal": 12,
        "generatedAt": TIMESTAMP,
        "entryCount": 8,
        "totalEntryCount": 12,
        "exclusions": exclusions,
        "omitted": [
            { "category": "tool-calls", "count": 2 },
            { "category": "tool-results", "count": 2 },
        ],
        "document": "# Transcript\n",
    })
}

#[tokio::test]
async fn requests_an_export_with_each_exclusion_and_checks_its_correlation() {
    let exclusions = [
        TranscriptExportCategory::ToolCalls,
        TranscriptExportCategory::ToolResults,
    ];
    let excluded = json!(["tool-calls", "tool-results"]);
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::ok(export("markdown", excluded.clone()))],
            client.get_transcript_export(
                CHAT_ID,
                TranscriptExportFormat::Markdown,
                &exclusions,
                None,
            ),
        )
        .await;
    assert_eq!(result.unwrap().document, "# Transcript\n");
    assert_eq!(
        requests[0].target,
        format!(
            "/api/v1/chats/export?chatId={CHAT_ID}&format=markdown&exclude=tool-calls&exclude=tool-results"
        )
    );

    let (result, _) = runtime
        .serve(
            [Reply::ok(export("xml", excluded))],
            client.get_transcript_export(
                CHAT_ID,
                TranscriptExportFormat::Markdown,
                &exclusions,
                None,
            ),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Export,
            "server returned an uncorrelated transcript export".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn refuses_an_export_that_breaks_its_shape_or_count_rules() {
    let valid = export("markdown", json!(["tool-calls", "tool-results"]));
    let exclusions = [
        TranscriptExportCategory::ToolCalls,
        TranscriptExportCategory::ToolResults,
    ];
    for reply in [
        amended(&valid, "/lastOrdinal", Some(json!(-1))),
        amended(&valid, "/document", None),
        amended(&valid, "/success", Some(json!(false))),
        amended(&valid, "/entryCount", Some(json!(13))),
        amended(&valid, "/document", Some(json!("# Transcript"))),
    ] {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let (result, _) = runtime
            .serve(
                [Reply::ok(reply)],
                client.get_transcript_export(
                    CHAT_ID,
                    TranscriptExportFormat::Markdown,
                    &exclusions,
                    None,
                ),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Export,
                "server returned an invalid transcript export".into(),
                CliExitCode::ConnectionFailure
            )
        );
    }
}

fn handoff_artifact(context_window_tokens: u32, usable_token_budget: u32) -> Value {
    json!({
        "success": true,
        "chatId": CHAT_ID,
        "transcriptViewId": "view-1",
        "lastOrdinal": 42,
        "generatedAt": TIMESTAMP,
        "contextWindowTokens": context_window_tokens,
        "usableTokenBudget": usable_token_budget,
        "estimatedTokens": 1200,
        "fold": "handoff-v1",
        "gapUnit": "eligible-entry",
        "sourceEntryCount": 16,
        "eligibleEntryCount": 12,
        "excludedEntryCounts": [
            { "category": "tool-results", "count": 1 },
            { "category": "diagnostics", "count": 3 },
        ],
        "includedEntryCount": 9,
        "budgetOmittedEntryCount": 3,
        "abridgedEntryCount": 2,
        "gapCount": 2,
        "projectionTruncated": true,
        "documentCodeUnits": 7,
        "document": "<xml/>\n",
    })
}

#[tokio::test]
async fn requests_a_handoff_artifact_for_the_window_and_checks_its_correlation() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::ok(handoff_artifact(131_072, 98_304))],
            client.get_chat_handoff_artifact(CHAT_ID, 131_072, None),
        )
        .await;
    assert_eq!(result.unwrap().document, "<xml/>\n");
    assert_eq!(
        requests[0].target,
        format!("/api/v1/chats/handoff-artifact?chatId={CHAT_ID}&contextWindowTokens=131072")
    );

    let (result, _) = runtime
        .serve(
            [Reply::ok(handoff_artifact(131_072, 98_304))],
            client.get_chat_handoff_artifact(CHAT_ID, 200_000, None),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::HandoffArtifact,
            "server returned an uncorrelated handoff artifact".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn refuses_a_handoff_artifact_that_breaks_its_shape_or_count_rules() {
    let valid = handoff_artifact(131_072, 98_304);
    for reply in [
        amended(&valid, "/fold", None),
        amended(
            &valid,
            "/excludedEntryCounts/0/category",
            Some(json!("tool-output")),
        ),
        handoff_artifact(131_072, 98_303),
        amended(&valid, "/excludedEntryCounts/0/count", Some(json!(0))),
        amended(&valid, "/documentCodeUnits", Some(json!(8))),
    ] {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let (result, _) = runtime
            .serve(
                [Reply::ok(reply)],
                client.get_chat_handoff_artifact(CHAT_ID, 131_072, None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::HandoffArtifact,
                "server returned an invalid handoff artifact".into(),
                CliExitCode::ConnectionFailure
            )
        );
    }
}

#[tokio::test]
async fn reads_a_turn_receipt_and_refuses_an_invalid_one() {
    let receipt = json!({
        "chatId": CHAT_ID,
        "turnId": "turn 1",
        "clientRequestId": "request-1",
        "acceptedAt": TIMESTAMP,
        "updatedAt": TIMESTAMP,
        "state": "pending",
    });
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::ok(receipt)],
            client.get_turn_receipt(CHAT_ID, "turn 1", None),
        )
        .await;
    assert!(matches!(result.unwrap(), AgentTurnReceipt::Pending(_)));
    assert_eq!(
        requests[0].target,
        format!("/api/v1/chats/turn-receipt?chatId={CHAT_ID}&turnId=turn+1")
    );

    let (result, _) = runtime
        .serve(
            [Reply::ok(json!({ "state": "pending" }))],
            client.get_turn_receipt(CHAT_ID, "turn 1", None),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ReceiptPolling,
            "server returned an invalid turn receipt".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn reads_settled_turn_receipts_by_state_and_refuses_those_that_break_its_rules() {
    let failed = json!({
        "chatId": CHAT_ID,
        "turnId": "turn 1",
        "clientRequestId": "request-1",
        "acceptedAt": TIMESTAMP,
        "updatedAt": TIMESTAMP,
        "state": "failed",
        "settledAt": TIMESTAMP,
        "error": "the provider failed",
        "errorCode": "INTERNAL_ERROR",
        "output": { "availability": "unavailable", "reason": "no-final-response" },
    });
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::ok(failed.clone())],
            client.get_turn_receipt(CHAT_ID, "turn 1", None),
        )
        .await;
    assert!(matches!(result.unwrap(), AgentTurnReceipt::Failed(_)));

    let exposed = json!({ "availability": "available", "completeness": "complete", "text": "" });
    for reply in [
        amended(&failed, "/output", Some(exposed)),
        amended(&failed, "/errorCode", Some(json!("NOT_A_REGISTERED_CODE"))),
        amended(&failed, "/settledAt", Some(json!(""))),
        amended(&failed, "/state", Some(json!("interrupted"))),
        amended(&failed, "/output/availability", Some(json!("partial"))),
    ] {
        let (result, _) = runtime
            .serve(
                [Reply::ok(reply)],
                client.get_turn_receipt(CHAT_ID, "turn 1", None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::ReceiptPolling,
                "server returned an invalid turn receipt".into(),
                CliExitCode::ConnectionFailure
            )
        );
    }
}

#[tokio::test]
async fn status_keeps_the_snapshot_when_the_selection_reply_is_invalid() {
    use crate::commands::chat_status::{StatusCliCommand, run_chat_status};
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    for json in [false, true] {
        let command = StatusCliCommand {
            connection: crate::args::connection_options::CliConnectionOptions {
                config_dir: String::new(),
                runtime: garcon_contract::cli_runtime_paths::RuntimeSelection::Auto,
            },
            chat_id: CHAT_ID.parse().unwrap(),
            message_limit: 1,
            json,
        };
        let mut bytes = Vec::new();
        let mut output = crate::output::CliOutput::new(&mut bytes, std::io::sink(), false);
        let (result, _) = runtime
            .serve(
                [
                    Reply::ok(snapshot(1, available_transcript())),
                    Reply::ok(json!({})),
                ],
                run_chat_status(&command, &client, &mut output, None),
            )
            .await;
        result.unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains(CHAT_ID));
        if json {
            assert!(text.contains("\"promptsAndScripts\": null"));
        } else {
            assert!(text.contains("prompts & scripts: unavailable"));
        }
    }
}
