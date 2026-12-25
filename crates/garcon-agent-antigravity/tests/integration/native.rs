use std::path::PathBuf;

use futures::TryStreamExt;
use garcon_agent_antigravity::AntigravityAgentIntegration;
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::ChatMessage,
    transcript_seed::{
        NativeSeedPlacement, NativeSeedReceipt, NativeSeedReceiptInput, create_native_seed_receipt,
    },
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    integration::{AgentIntegration, AgentIntegrationDefinition},
    native_fork::{AgentNativeForkOutcome, AgentNativeForkRequest},
    native_history::{AgentHistoryImportRequest, AgentImportedTranscriptRow},
    producer::AgentEstablishedSession,
    transcript::{AgentChatReference, AgentNativeSessionRef},
};
use garcon_js::json::Opaque;
use garcon_test_doubles::conformance_host;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::support::{bounded, environment, executable};

const PARENT: &str = "11111111-1111-4111-8111-111111111111";
const CHILD: &str = "22222222-2222-4222-8222-222222222222";
const NON_CANONICAL_CHILD: &str = "AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA";

struct Peer {
    root: tempfile::TempDir,
    binary: PathBuf,
}

impl Peer {
    fn new(scenario: Value) -> Self {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy.ts");
        executable(&binary, include_str!("../fixtures/agy-peer.ts"));
        std::fs::write(root.path().join("scenario.json"), scenario.to_string()).unwrap();
        Self { root, binary }
    }

    fn work(&self) -> String {
        self.root.path().to_string_lossy().into_owned()
    }

    fn integration(&self) -> AgentIntegration {
        let mut host = conformance_host("antigravity", self.root.path()).unwrap();
        host.environment = environment(&self.binary, None, None);
        AntigravityAgentIntegration.create(host)
    }

    fn lines(&self, name: &str) -> Vec<Value> {
        std::fs::read_to_string(self.root.path().join(name))
            .map(|lines| {
                lines
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(|line| garcon_js::json::from_str(line).unwrap())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn methods(&self) -> Vec<String> {
        self.lines("received.jsonl")
            .into_iter()
            .filter_map(|frame| frame["method"].as_str().map(str::to_owned))
            .collect()
    }

    fn fork_params(&self) -> Vec<Value> {
        self.lines("received.jsonl")
            .into_iter()
            .filter(|frame| frame["method"] == "session/fork")
            .map(|frame| frame["params"].clone())
            .collect()
    }
}

fn settings() -> AgentSettingsEnvelope {
    AgentSettingsEnvelope {
        owner_id: "antigravity".into(),
        schema_version: 1,
        values: json!({}).into(),
    }
}

fn chat(
    peer: &Peer,
    session_id: Option<&str>,
    receipt: Option<NativeSeedReceipt>,
) -> AgentChatReference {
    AgentChatReference {
        chat_id: "chat-1".into(),
        agent_id: "antigravity".into(),
        agent_session_id: session_id.map(str::to_owned),
        project_path: peer.work(),
        model: "default".into(),
        native_session: None,
        carry_over_revision: "0".into(),
        native_seed_receipt: receipt,
        settings: settings(),
    }
}

fn history_request(
    peer: &Peer,
    session_id: Option<&str>,
    receipt: Option<NativeSeedReceipt>,
) -> AgentHistoryImportRequest {
    AgentHistoryImportRequest {
        chat: chat(peer, session_id, receipt),
        signal: CancellationToken::new(),
    }
}

fn fork_request(
    peer: &Peer,
    meta: Option<Value>,
    receipt: Option<NativeSeedReceipt>,
) -> AgentNativeForkRequest {
    AgentNativeForkRequest {
        expected_project_path: None,
        chat_id: "chat-2".into(),
        project_path: peer.work(),
        model: "default".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        settings: settings(),
        endpoint: None,
        signal: CancellationToken::new(),
        source: chat(peer, Some(PARENT), receipt),
        at_user_input: false,
        prompted: false,
        prompted_tip_meta: None,
        provider_meta: meta.map(Opaque::from_value),
    }
}

fn integration_error(error: Box<dyn std::error::Error>) -> AgentIntegrationError {
    *error
        .downcast::<AgentIntegrationError>()
        .expect("an integration error")
}

async fn history_rows(
    integration: &AgentIntegration,
    request: AgentHistoryImportRequest,
) -> Result<Vec<AgentImportedTranscriptRow>, Box<dyn std::error::Error>> {
    integration
        .native_history_import
        .as_ref()
        .unwrap()
        .load(request, None)
        .try_concat()
        .await
}

fn receipt(prefix: &str) -> NativeSeedReceipt {
    create_native_seed_receipt(NativeSeedReceiptInput {
        agent_session_id: PARENT,
        placement: NativeSeedPlacement::UserPrefix,
        prefix,
        format: None,
    })
    .unwrap()
}

fn fork_peer(child: &str) -> Peer {
    Peer::new(json!({"agentVersion": "1.5.28", "forkSessionId": child}))
}

async fn fork_error(
    peer: &Peer,
    meta: Option<Value>,
    receipt: Option<NativeSeedReceipt>,
) -> AgentIntegrationError {
    let integration = peer.integration();
    integration_error(
        integration
            .forking
            .as_ref()
            .unwrap()
            .fork(fork_request(peer, meta, receipt), None)
            .await
            .err()
            .unwrap(),
    )
}

fn assert_unsettled(error: &AgentIntegrationError, reason: &str) {
    assert_eq!(
        error.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert!(error.retryable);
    assert_eq!(
        error
            .details
            .as_ref()
            .and_then(|details| details.get("nativeForkReason"))
            .and_then(Value::as_str),
        Some(reason)
    );
}

async fn discard_session(
    integration: &AgentIntegration,
    id: String,
) -> Result<(), Box<dyn std::error::Error>> {
    integration
        .forking
        .as_ref()
        .unwrap()
        .discard(
            AgentEstablishedSession {
                agent_session_id: id,
                native_session: None,
                native_seed_receipt: None,
            },
            CancellationToken::new(),
            None,
        )
        .await
}

#[tokio::test]
async fn availability_requires_a_consistent_canonical_binding_and_an_open_runtime() {
    use garcon_interface::native_history::NativeSessionAvailability::Unknown;

    bounded(async {
        let peer = Peer::new(json!({}));
        let integration = peer.integration();
        integration.lifecycle.start().await.unwrap();
        let probe = integration.native_availability.as_ref().unwrap();
        let bound = |session_id: &str, path_id: &str| {
            let mut request = history_request(&peer, Some(session_id), None);
            let path = format!("!antigravity:{path_id}");
            request.chat.native_session = Some(AgentNativeSessionRef {
                owner_id: "antigravity".into(),
                schema_version: 1,
                value: json!({"path": path, "agentSessionId": session_id}).into(),
            });
            request
        };

        let mut mismatched = bound(PARENT, PARENT);
        mismatched.chat.agent_session_id = Some(CHILD.into());
        for request in [
            history_request(&peer, None, None),
            mismatched,
            bound(PARENT, "other"),
            bound(NON_CANONICAL_CHILD, NON_CANONICAL_CHILD),
            bound("../other", "../other"),
        ] {
            assert_eq!(probe.availability(request).await.unwrap(), Unknown);
        }

        let cancelled = bound(PARENT, PARENT);
        cancelled.signal.cancel();
        assert!(probe.availability(cancelled).await.is_err());
        integration.lifecycle.stop().await.unwrap();
        let stopped = bound(PARENT, PARENT);
        assert!(probe.availability(stopped).await.is_err());
        assert!(peer.methods().is_empty());
    })
    .await;
}

#[tokio::test]
async fn history_import_replays_updates_and_strips_only_resolved_file_context() {
    bounded(async {
        let prefix = "<carried-context>carried</carried-context>\n<garcon-preamble>p</garcon-preamble>\n";
        let user_text = format!(
            "{prefix}Ask\n\nReferenced file contents from @file mentions:\n\n<file>"
        );
        let peer = Peer::new(json!({
            "agentVersion": "1.5.28",
            "loadUpdates": [
                {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": user_text}},
                {"sessionId": "other", "update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "Ignored."}}},
                {"sessionUpdate": "agent_message_chunk", "messageId": "step-1", "content": {"type": "text", "text": "Answer."}},
                {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "Second"}},
                {"sessionUpdate": "agent_message_chunk", "messageId": "step-3", "content": {"type": "text", "text": "Reply."}},
                {"sessionUpdate": "user_message_chunk", "content": {"type": "image", "mimeType": "image/png", "data":"AA=="}},
                {"sessionUpdate": "agent_message_chunk", "messageId": "step-5", "content": {"type": "text", "text": "Image reply."}},
            ],
        }));
        let integration = peer.integration();
        let rows = history_rows(
            &integration,
            history_request(&peer, Some("session-1"), None),
        )
        .await
        .unwrap();

        assert_eq!(rows.len(), 5);
        assert!(matches!(&rows[0].message, ChatMessage::User(user) if user.content == format!("{prefix}Ask")));
        assert!(rows[0].provider_meta.is_none());
        assert!(matches!(&rows[1].message, ChatMessage::Assistant(answer) if answer.content == "Answer."));
        assert_eq!(rows[1].provider_meta.as_ref().unwrap()["entryId"], "step-1");
        assert!(matches!(&rows[2].message, ChatMessage::User(user) if user.content == "Second"));
        assert!(matches!(&rows[3].message, ChatMessage::Assistant(answer) if answer.content == "Reply."));
        assert_eq!(rows[3].provider_meta.as_ref().unwrap()["entryId"], "step-3");
        assert!(matches!(&rows[4].message, ChatMessage::Assistant(answer) if answer.content == "Image reply."));
        assert_eq!(rows[4].provider_meta.as_ref().unwrap()["entryId"], "step-5");
        assert!(peer.methods().iter().any(|method| method == "session/load"));
        assert!(peer.methods().iter().any(|method| method == "authenticate"));
    })
    .await;
}

#[tokio::test]
async fn history_import_requires_a_selected_session() {
    bounded(async {
        let peer = Peer::new(json!({}));
        let integration = peer.integration();
        let error = history_rows(&integration, history_request(&peer, None, None))
            .await
            .err()
            .unwrap();
        assert_eq!(
            integration_error(error).code,
            AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
        );
        assert!(peer.methods().is_empty());
    })
    .await;
}

#[tokio::test]
async fn whole_fork_distinguishes_no_session_from_no_fork_capability() {
    bounded(async {
        let peer = Peer::new(json!({}));
        let mut request = fork_request(&peer, None, None);
        request.source.agent_session_id = None;
        let integration = peer.integration();
        let outcome = integration
            .forking
            .unwrap()
            .fork(request, None)
            .await
            .unwrap();
        assert!(matches!(outcome, AgentNativeForkOutcome::Unmaterialized));
        assert!(peer.methods().is_empty());
        assert_eq!(
            fork_error(&peer, None, None).await.code,
            AgentIntegrationErrorCode::OPERATION_UNSUPPORTED
        );
        assert!(peer.fork_params().is_empty());
    })
    .await;
}

#[tokio::test]
async fn point_fork_refuses_unsupported_version_and_missing_meta_without_tipping() {
    bounded(async {
        let peer = fork_peer(CHILD);
        let mut prompt = fork_request(&peer, Some(json!({"entryId": "step-1"})), None);
        prompt.at_user_input = true;
        let error = peer
            .integration()
            .forking
            .unwrap()
            .fork(prompt, None)
            .await
            .unwrap_err();
        assert_unsettled(&integration_error(error), "not-settled");
        assert!(peer.methods().is_empty());

        for (version, meta) in [
            ("1.5.27", json!({"entryId": "step-1"})),
            ("1.6.0-beta", json!({"entryId": "step-1"})),
            ("1.5.28", json!({})),
            ("1.5.28", json!({"entryId": "step-0"})),
            ("1.5.28", json!({"entryId": "step-01"})),
            ("1.5.28", json!({"entryId": "step-+1"})),
        ] {
            let peer = Peer::new(json!({"agentVersion": version, "forkSessionId": CHILD}));
            assert_unsettled(&fork_error(&peer, Some(meta), None).await, "not-settled");
            assert!(peer.fork_params().is_empty());
            assert!(peer.lines("clean.jsonl").is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn whole_and_point_fork_materialize_and_retarget_the_seed_receipt() {
    bounded(async {
        let peer = fork_peer(CHILD);
        let integration = peer.integration();
        let source_receipt = receipt("Synthetic prefix\n");
        let outcome = integration
            .forking
            .as_ref()
            .unwrap()
            .fork(
                fork_request(&peer, None, Some(source_receipt.clone())),
                None,
            )
            .await
            .unwrap();
        let AgentNativeForkOutcome::Materialized { session } = outcome else {
            panic!("expected a materialized fork");
        };
        assert_eq!(session.agent_session_id, CHILD);
        assert_eq!(
            session.native_session.as_ref().unwrap().value.as_value(),
            &json!({"path": format!("!antigravity:{CHILD}"), "agentSessionId": CHILD})
        );
        let retargeted = session.native_seed_receipt.unwrap();
        assert_eq!(retargeted.agent_session_id, CHILD);
        assert_eq!(retargeted.sha256, source_receipt.sha256);
        let whole = peer.fork_params();
        assert_eq!(whole.len(), 1);
        assert_eq!(whole[0]["sessionId"], PARENT);
        assert_eq!(whole[0]["cwd"], json!(peer.work()));
        assert!(whole[0].get("_meta").is_none());

        let peer = fork_peer(CHILD);
        let integration = peer.integration();
        let outcome = integration
            .forking
            .as_ref()
            .unwrap()
            .fork(
                fork_request(&peer, Some(json!({"entryId": "step-1"})), None),
                None,
            )
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            AgentNativeForkOutcome::Materialized { session } if session.agent_session_id == CHILD
        ));
        let point = peer.fork_params();
        assert_eq!(point.len(), 1);
        assert_eq!(
            point[0]["_meta"],
            json!({"jetbrains":{"air":{"fork":{"messageId":"step-1"}}}})
        );
        assert!(point[0].get("messageId").is_none());
    })
    .await;
}

#[tokio::test]
async fn malformed_fork_responses_cannot_authorize_handoff() {
    bounded(async {
        for reply in [
            json!({"error":true}),
            json!({"error":{"code":-32602}}),
            json!({"result":{"sessionId":CHILD},"error":{"code":-32602,"message":"invalid"}}),
        ] {
            let peer = Peer::new(json!({"agentVersion":"1.6.0","forkReply":reply}));
            let error = fork_error(&peer, Some(json!({"entryId":"step-1"})), None).await;
            assert_eq!(error.code, AgentIntegrationErrorCode::OUTCOME_UNKNOWN);
            assert!(peer.lines("clean.jsonl").is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn a_lost_fork_reply_leaves_materialization_unknown() {
    bounded(async {
        let peer = Peer::new(json!({"agentVersion":"1.6.0","lostForkReply":true}));
        let error = fork_error(&peer, Some(json!({"entryId":"step-1"})), None).await;
        assert_eq!(error.code, AgentIntegrationErrorCode::OUTCOME_UNKNOWN);
        assert_eq!(peer.fork_params().len(), 1);
        assert!(peer.lines("clean.jsonl").is_empty());
    })
    .await;
}

#[tokio::test]
async fn fork_classifies_unsettled_rpc_errors_and_rejects_invalid_children() {
    bounded(async {
        for (scenario, meta, reason) in [
            (
                json!({"agentVersion": "1.5.28", "forkError": {"code": -32002, "message": "Source unavailable"}}),
                None,
                "source-missing",
            ),
            (
                json!({"agentVersion": "1.5.28", "forkError": {"code": -32002, "message": "Source unavailable"}}),
                Some(json!({"entryId": "step-1"})),
                "source-missing",
            ),
            (
                json!({"agentVersion": "1.5.28", "forkError": {"code": -32602, "message": "Invalid params"}}),
                Some(json!({"entryId": "step-1"})),
                "not-settled",
            ),
            (
                json!({"agentVersion": "1.6.0", "forkError": {
                    "code": -32603,
                    "message": format!("Failed to fork session {PARENT}: failed to fork conversation {PARENT}: failed to fork trajectory")
                }}),
                Some(json!({"entryId": "step-1"})),
                "not-settled",
            ),
        ] {
            let peer = Peer::new(scenario);
            assert_unsettled(&fork_error(&peer, meta, None).await, reason);
            assert!(peer.lines("clean.jsonl").is_empty());
        }

        let peer = Peer::new(json!({"agentVersion": "1.6.0", "forkError": {
            "code": -32603, "message": "Unexpected internal error"
        }}));
        let error = peer.integration().forking.as_ref().unwrap()
            .fork(fork_request(&peer, Some(json!({"entryId": "step-1"})), None), None)
            .await.unwrap_err();
        assert_eq!(error.to_string(), "Unexpected internal error");

        for child in [PARENT, "not-a-uuid"] {
            let peer = fork_peer(child);
            let error = fork_error(&peer, None, None).await;
            assert_eq!(error.code, AgentIntegrationErrorCode::OUTCOME_UNKNOWN);
            assert!(peer.lines("clean.jsonl").is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn discard_cleans_only_the_exact_canonical_child() {
    bounded(async {
        let peer = Peer::new(json!({}));
        discard_session(&peer.integration(), CHILD.into())
            .await
            .unwrap();
        assert_eq!(
            peer.lines("clean.jsonl"),
            [json!(["conversations", "clean", "--yes", CHILD])]
        );
        assert!(peer.methods().is_empty());

        for invalid in ["not-a-uuid".to_owned(), NON_CANONICAL_CHILD.to_owned()] {
            let peer = Peer::new(json!({}));
            let error = discard_session(&peer.integration(), invalid)
                .await
                .err()
                .unwrap();
            assert_eq!(
                integration_error(error).code,
                AgentIntegrationErrorCode::PROVIDER_FAILURE
            );
            assert!(peer.lines("clean.jsonl").is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn shutdown_interrupts_child_cleanup() {
    bounded(async {
        let peer = Peer::new(json!({"lateFork":true}));
        let integration = peer.integration();
        integration.lifecycle.start().await.unwrap();
        let stop = async {
            while !peer.root.path().join("clean.jsonl").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            integration.lifecycle.stop().await.unwrap();
        };
        let (result, ()) = tokio::join!(discard_session(&integration, CHILD.into()), stop);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("shutting down"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn replay_preserves_partial_tool_updates_until_the_result() {
    bounded(async {
        let peer = Peer::new(json!({"loadUpdates": [
            {"sessionUpdate":"tool_call","toolCallId":"command","name":"run_command","status":"pending"},
            {"sessionUpdate":"tool_call_update","toolCallId":"command","status":"in_progress","content":[
                {"type":"terminal","terminalId":"term"},
                {"type":"content","content":{"type":"image","data":"AA==","mimeType":"image/png"}}
            ]},
            {"sessionUpdate":"tool_call_update","toolCallId":"command","rawOutput":{"output":"result"}},
            {"sessionUpdate":"tool_call_update","toolCallId":"command","status":"completed"}
        ]}));
        let rows = history_rows(&peer.integration(), history_request(&peer, Some(PARENT), None)).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[0].message, ChatMessage::ToolUse(_)));
        let ChatMessage::ToolResult(result) = &rows[1].message else { panic!() };
        assert_eq!(result.tool_id, "command");
        assert_eq!(result.content["raw"], "result");
    })
    .await;
}

#[tokio::test]
async fn replay_keeps_a_question_without_inventing_its_missing_answer() {
    bounded(async {
        let input = json!({"questions": [{
            "question": "Pick color", "options": ["Blue", "Green"], "is_multi_select": false,
        }]});
        let peer = Peer::new(json!({"loadUpdates": [{
            "sessionUpdate": "tool_call", "toolCallId": "ask", "name": "ask_question",
            "title": "ask_question", "kind": "other", "status": "completed",
            "args": input, "rawInput": input,
        }]}));
        let rows = history_rows(
            &peer.integration(),
            history_request(&peer, Some(PARENT), None),
        )
        .await
        .unwrap();
        assert_eq!(rows.len(), 2);
        let question = serde_json::to_value(&rows[0].message).unwrap();
        assert_eq!(question["type"], "ask-user-question-tool-use");
        assert_eq!(question["toolId"], "ask");
        assert_eq!(question["questions"][0]["prompt"], "Pick color");
        assert_eq!(question["questions"][0]["options"][1]["label"], "Green");
        let result = serde_json::to_value(&rows[1].message).unwrap();
        assert_eq!(result["type"], "tool-result");
        assert_eq!(result["toolId"], "ask");
        assert!(result["content"].is_object());
        assert!(result["content"].get("toolUseResult").is_none());
    })
    .await;
}

#[tokio::test]
async fn replay_uses_the_latest_command_output_with_combined_or_split_completion() {
    bounded(async {
        let text = json!({"type":"text","text":"Operation refused"});
        let mut updates = Vec::new();
        let mut expected = Vec::new();
        for (content, message) in [
            (json!([text]), "Operation refused"),
            (json!([{"type":"content","content":text}]), "Operation refused"),
            (json!([{"type":"text","text":"In progress"}, text]), "In progress\nOperation refused"),
        ] {
            for (split, null_output) in [(false, false), (true, false), (true, true)] {
                let id = format!("command-{}", updates.len());
                updates.push(json!({"sessionUpdate":"tool_call","toolCallId":id,"name":"run_command","status":"pending"}));
                updates.push(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"rawOutput":{"output":"In progress"}}));
                let mut terminal = json!({"sessionUpdate":"tool_call_update","toolCallId":id,"status":"failed"});
                if split {
                    updates.push(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"content":content}));
                } else {
                    terminal["content"] = content.clone();
                }
                if null_output {
                    terminal["rawOutput"] = Value::Null;
                }
                updates.push(terminal);
                expected.push(message);
            }
        }
        let peer = Peer::new(json!({"loadUpdates": updates}));
        let rows = history_rows(&peer.integration(), history_request(&peer, Some(PARENT), None)).await.unwrap();
        let outputs = rows.iter().filter_map(|row| match &row.message {
            ChatMessage::ToolResult(result) => Some(&result.content["raw"]),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(outputs, expected);
    })
    .await;
}

#[tokio::test]
async fn replay_streams_before_load_returns_and_rejects_late_malformed_updates() {
    bounded(async {
        for malformed in [
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":42}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"command","status":42,"rawOutput":"result"}),
            json!({"sessionUpdate":"tool_call","toolCallId":"command","status":"invalid"}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"command","status":"completed",
                "content":[{"type":"content","content":{"type":"text","text":42}}]}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"command","content":{}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"command","content":[null]}),
        ] {
            let peer = Peer::new(json!({
                "loadUpdates": [
                    {"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"First"}},
                    malformed
                ],
                "paceReplay":true,
            }));
            let integration = peer.integration();
            let mut rows = integration
                .native_history_import
                .as_ref()
                .unwrap()
                .load(history_request(&peer, Some(PARENT), None), None);
            let page = rows.try_next().await.unwrap().unwrap();
            assert!(matches!(&page[0].message, ChatMessage::User(user) if user.content == "First"));
            std::fs::write(peer.root.path().join("continue"), "").unwrap();
            assert!(rows.try_next().await.is_err());
        }
    })
    .await;
}

#[tokio::test]
async fn shutdown_releases_a_paused_replay_without_waiting_for_the_next_page() {
    bounded(async {
        let peer = Peer::new(json!({
            "loadUpdates": [
                {"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"First"}}
            ],
            "paceReplay":true,
        }));
        let integration = peer.integration();
        integration.lifecycle.start().await.unwrap();
        let mut rows = integration
            .native_history_import
            .as_ref()
            .unwrap()
            .load(history_request(&peer, Some(PARENT), None), None);
        assert!(rows.try_next().await.unwrap().is_some());
        integration.lifecycle.stop().await.unwrap();
        assert!(rows.try_next().await.is_err());
    })
    .await;
}

#[tokio::test]
async fn replay_resumes_after_each_batch_and_keeps_row_order() {
    bounded(async {
        let updates: Vec<_> = (0..1024).map(|index|
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":index.to_string()}})
        ).collect();
        let peer = Peer::new(json!({"loadUpdates":updates}));
        let rows = history_rows(&peer.integration(), history_request(&peer, Some(PARENT), None)).await.unwrap();
        assert_eq!(rows.len(), 1024);
        for (index, row) in rows.iter().enumerate() {
            assert!(matches!(&row.message, ChatMessage::User(user) if user.content == index.to_string()));
        }
    }).await;
}

#[tokio::test]
async fn shutdown_stops_delivery_of_buffered_replay_rows() {
    bounded(async {
        let update =
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"queued"}});
        let peer = Peer::new(json!({"loadUpdates":vec![update; 1024]}));
        let integration = peer.integration();
        integration.lifecycle.start().await.unwrap();
        let mut rows = integration
            .native_history_import
            .as_ref()
            .unwrap()
            .load(history_request(&peer, Some(PARENT), None), None);
        let page = rows.try_next().await.unwrap().unwrap();
        assert!(!page.is_empty() && page.len() <= 256);
        integration.lifecycle.stop().await.unwrap();
        assert!(rows.try_next().await.is_err());
    })
    .await;
}

#[tokio::test]
async fn shutdown_interrupts_history_waiting_for_proxy_resolution() {
    struct WaitingProxy(tokio::sync::Notify);
    #[async_trait::async_trait(?Send)]
    impl garcon_interface::host::AgentProxyReader for WaitingProxy {
        async fn resolve(
            &self,
            _signal: CancellationToken,
        ) -> garcon_interface::resources::ExecutorResult<
            garcon_contract::provider_proxy::ProviderProxyPolicy,
        > {
            self.0.notify_one();
            std::future::pending().await
        }
    }
    bounded(async {
        let peer = Peer::new(json!({}));
        let mut host = conformance_host("antigravity", peer.root.path()).unwrap();
        host.environment = environment(&peer.binary, None, None);
        let proxy = std::rc::Rc::new(WaitingProxy(tokio::sync::Notify::new()));
        host.proxy = proxy.clone();
        let integration = AntigravityAgentIntegration.create(host);
        integration.lifecycle.start().await.unwrap();
        let load = history_rows(&integration, history_request(&peer, Some(PARENT), None));
        let stop = async {
            proxy.0.notified().await;
            integration.lifecycle.stop().await.unwrap();
        };
        let (result, ()) = tokio::join!(load, stop);
        assert!(result.is_err());
        assert!(peer.methods().is_empty());
    })
    .await;
}

#[tokio::test]
async fn replay_rejects_an_update_without_a_method_before_load_success() {
    bounded(async {
        let peer = Peer::new(json!({
            "loadUpdates":[{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"First"}}],
            "malformedEnvelope":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Missing"}}
        }));
        let result = history_rows(&peer.integration(), history_request(&peer, Some(PARENT), None)).await;
        assert!(result.err().unwrap().to_string().contains("invalid JSON-RPC"));
    }).await;
}

#[tokio::test]
async fn replay_stops_at_the_load_reply_in_the_same_stdout_write() {
    bounded(async {
        let peer = Peer::new(json!({
            "loadUpdates":[{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"First"}}],
            "afterLoad":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Late"}}
        }));
        let rows = history_rows(&peer.integration(), history_request(&peer, Some(PARENT), None)).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(matches!(&rows[0].message, ChatMessage::User(user) if user.content == "First"));
    }).await;
}

#[tokio::test]
async fn replay_rejects_invalid_utf8_inside_a_text_value() {
    bounded(async {
        let peer = Peer::new(json!({"invalidUtf8": true}));
        let result = history_rows(
            &peer.integration(),
            history_request(&peer, Some(PARENT), None),
        )
        .await;
        assert!(result.err().unwrap().to_string().contains("invalid UTF-8"));
    })
    .await;
}

#[tokio::test]
async fn replay_rejects_truncated_json_before_a_successful_load_response() {
    bounded(async {
        let peer = Peer::new(json!({
            "loadUpdates": [
                {"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"First"}}
            ],
            "truncatedUpdate":true,
        }));
        let result = history_rows(
            &peer.integration(),
            history_request(&peer, Some(PARENT), None),
        )
        .await;
        assert!(result.err().unwrap().to_string().contains("invalid JSON"));
    })
    .await;
}

#[tokio::test]
async fn image_only_handoff_preserves_the_entire_receipted_prefix_on_reload() {
    bounded(async {
        let prefix = "<carried-context>before\n\nReferenced file contents from @file mentions:\n\nafter</carried-context>\n\n";
        let image = serde_json::from_value(json!({
            "kind":"image","data":"data:image/png;base64,YQ==","mimeType":"image/png"
        }))
        .unwrap();
        let prompt =
            garcon_agent_antigravity::acp_policy::antigravity_prompt(prefix, &[image]).unwrap();
        let peer = Peer::new(json!({"loadUpdates":[
            {"sessionUpdate":"user_message_chunk","content":prompt[0]},
            {"sessionUpdate":"user_message_chunk","content":prompt[1]}
        ]}));
        let rows = history_rows(
            &peer.integration(),
            history_request(&peer, Some(PARENT), Some(receipt(prefix))),
        )
        .await
        .unwrap();
        let ChatMessage::User(user) = &rows[0].message else {
            panic!()
        };
        assert_eq!(receipt(&user.content), receipt(prefix));
    })
    .await;
}

#[tokio::test]
async fn cancelled_fork_bounds_cleanup_of_a_late_child() {
    bounded(async {
        let peer = Peer::new(json!({"agentVersion":"1.6.0","forkSessionId":CHILD,"lateFork":true}));
        let integration = peer.integration();
        let request = fork_request(&peer, None, None);
        let signal = request.signal.clone();
        let cancel = async {
            while !peer.methods().iter().any(|method| method == "session/fork") {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            signal.cancel();
            std::fs::write(peer.root.path().join("continue"), "").unwrap();
        };
        let (outcome, ()) = tokio::join!(
            integration.forking.as_ref().unwrap().fork(request, None),
            cancel
        );
        let error = integration_error(outcome.unwrap_err());
        assert_eq!(error.code, AgentIntegrationErrorCode::OUTCOME_UNKNOWN);
        assert!(error.to_string().contains("cleanup timed out"));
        assert_eq!(
            peer.lines("clean.jsonl"),
            [json!(["conversations", "clean", "--yes", CHILD])]
        );
    })
    .await;
}
