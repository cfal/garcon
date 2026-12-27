use garcon_base::errors::{SharedDiagnosticError, abort_error_with_message};
use garcon_contract::agent_execution::AgentAttachmentKind;
use garcon_interface::diagnostics::error_metadata;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};
use tokio::{sync::oneshot, task::LocalSet};

use super::*;
use crate::{
    direct_chat_runtime_base::{DirectChatRuntimeBase, DirectChatRuntimeBaseConfig},
    openai_compatible_responses_protocol::{
        ResponsesStreamState, ResponsesTerminal, consume_responses_stream_event,
        extract_responses_output_text,
    },
    runtime_types::{DirectExecutionRequest, DirectResumeRequest, DirectStartedSession},
    session_store::{
        DirectAssistantInput, DirectSessionRecordV1, DirectSessionStore, DirectUserInput,
        tests::Fixture,
    },
    test_http::{Reply, Wire},
    test_runtime::{SESSION_ID, endpoint, execution_request, start},
};
use garcon_agents_common::execution::runtime_events::{AgentRuntimeEvent, ProviderRunOutcome};

const ENDPOINT_ID: &str = "synthetic-endpoint";
const MODEL: &str = "selected-model";

fn protocol(wire: &Wire) -> OpenAiCompatibleResponsesProtocol {
    OpenAiCompatibleResponsesProtocol {
        endpoint: ProviderHttpEndpoint {
            runtime_label: "Direct (Responses)".into(),
            default_model: "synthetic-model".into(),
            base_url: format!("{}/v1", wire.base_url),
            credential: None,
        },
        endpoint_id: ENDPOINT_ID.into(),
        endpoint_fingerprint: "a".repeat(64),
    }
}

fn options() -> DirectSingleQueryOptions {
    DirectSingleQueryOptions {
        proxy: Default::default(),
        model: String::new(),
        thinking_mode: ThinkingMode::None,
        timeout_ms: None,
        signal: Default::default(),
    }
}

async fn query(reply: Reply) -> ExecutorResult<String> {
    let wire = Wire::start([reply]).await;
    run_open_ai_responses_single_query(&protocol(&wire), "hi".into(), options()).await
}

fn completed() -> Value {
    json!({"type":"response.completed","response":{"status":"completed"}})
}

fn failed(detail: &str) -> Value {
    json!({"type":"response.failed","response":{"error":{"message":detail}}})
}

fn incomplete(reason: &str) -> Value {
    json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":reason}}})
}

#[test]
fn builds_text_and_image_input_content_for_the_responses_api() {
    let content = build_open_ai_responses_user_content(
        "hello",
        &[AgentAttachment {
            kind: AgentAttachmentKind::Image,
            name: Some("screen.png".into()),
            data: "data:image/png;base64,abc".into(),
            mime_type: "image/png".into(),
        }],
    );
    assert_eq!(
        serde_json::to_value(&content).unwrap(),
        json!([
            {"type":"input_text","text":"hello"},
            {"type":"input_image","image_url":"data:image/png;base64,abc","detail":"auto"},
        ])
    );
    assert_eq!(extract_open_ai_responses_text_content(&content), "hello");
}

#[test]
fn extracts_text_from_common_responses_payload_shapes() {
    assert_eq!(
        extract_responses_output_text(&json!({"output_text":" hello "})),
        "hello"
    );
    assert_eq!(
        extract_responses_output_text(&json!({"output":[{"type":"message","content":[
            {"type":"output_text","text":"hel"}, {"type":"output_text","text":"lo"},
        ]}]})),
        "hello"
    );
}

#[test]
fn tracks_streaming_deltas_errors_and_terminal_state() {
    let mut state = ResponsesStreamState {
        text: "hel".into(),
        ..Default::default()
    };
    consume_responses_stream_event(&mut state, &delta("lo"));
    assert_eq!(
        state,
        ResponsesStreamState {
            text: "hello".into(),
            output_accepted: true,
            ..Default::default()
        }
    );
    consume_responses_stream_event(
        &mut state,
        &json!({"type":"response.failed","response":{"status_details":{"error":{"message":"bad request"}}}}),
    );
    assert_eq!(
        state,
        ResponsesStreamState {
            text: "hello".into(),
            output_accepted: true,
            terminal: Some(ResponsesTerminal::Failed),
            error_message: Some("Responses stream ended with response.failed.".into()),
            ..Default::default()
        }
    );
}

#[tokio::test]
async fn posts_streaming_single_queries_to_responses_and_extracts_output_text() {
    let mut wire = Wire::start([Reply::sse([
        json!({"type":"response.reasoning_summary_text.delta","delta":"hidden"}),
        delta("<thi"),
        delta("nk>private</think>"),
        delta("\n single"),
        delta(" response "),
        completed(),
    ])])
    .await;
    let reply = run_open_ai_responses_single_query(
        &protocol(&wire),
        "hi".into(),
        DirectSingleQueryOptions {
            model: MODEL.into(),
            thinking_mode: ThinkingMode::Ultra,
            timeout_ms: Some(110_000.0),
            ..options()
        },
    )
    .await
    .unwrap();
    assert_eq!(reply, "single response");
    let request = wire.next().await;
    assert_eq!(request.line, "POST /v1/responses HTTP/1.1");
    assert_eq!(
        request.body,
        json!({"model":MODEL,"input":[{"role":"user","content":"hi"}],"stream":true,"store":false,"reasoning":{"effort":"ultra"}})
    );
    wire.assert_no_more_requests();
}

#[tokio::test]
async fn omits_one_shot_reasoning_for_provider_default() {
    let mut wire = Wire::start([Reply::json(json!({"output_text":"single response"}))]).await;
    assert_eq!(
        run_open_ai_responses_single_query(&protocol(&wire), "hi".into(), options())
            .await
            .unwrap(),
        "single response"
    );
    let body = wire.next().await.body;
    assert!(body.get("reasoning").is_none());
    assert_eq!(body["stream"], true);
}

#[tokio::test]
async fn accepts_buffered_json_when_a_responses_provider_ignores_streaming() {
    let reply = Reply::json(
        json!({"output":[{"type":"message","content":[{"type":"output_text","text":"<think>private</think>\n buffered response "}]}]}),
    );
    assert_eq!(query(reply).await.unwrap(), "buffered response");
}

#[tokio::test]
async fn names_buffered_responses_json_that_does_not_parse_without_echoing_it() {
    let reply = Reply::raw(
        "200 OK",
        "application/json",
        r#"{"output": SYNTHETIC_SENTINEL"#,
    );
    assert_eq!(
        query(reply).await.unwrap_err().to_string(),
        "Direct (Responses) response is not valid JSON."
    );
}

#[tokio::test]
async fn rejects_failed_and_incomplete_buffered_responses_payloads() {
    for (body, detail) in [
        (
            json!({"status":"failed","output_text":"partial","error":{"message":"generation failed"}}),
            "Responses API returned status failed.",
        ),
        (
            json!({"status":"incomplete","output_text":"partial","incomplete_details":{"reason":"max_output_tokens"}}),
            "Responses API returned status incomplete. (max_output_tokens)",
        ),
        (
            json!({"error":{"message":"buffered provider error"}}),
            "Responses API returned an error.",
        ),
    ] {
        assert_eq!(
            query(Reply::json(body)).await.unwrap_err().to_string(),
            format!("Direct (Responses) response error: {detail}")
        );
    }
}

#[tokio::test]
async fn failures_that_report_only_an_error_type_keep_their_classification() {
    use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};

    let error = json!({"message":"synthetic upstream text","type":"authentication_error"});
    for reply in [
        Reply::json(json!({"status":"failed","error":error})),
        Reply::sse([json!({"type":"response.failed","response":{"error":error}})]),
        Reply::sse([json!({"type":"error","error":error})]),
    ] {
        let failure =
            crate::errors::classify_direct_integration_error(query(reply).await.unwrap_err());
        let failure = failure.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(failure.code, AgentIntegrationErrorCode::AUTH_REQUIRED);
        assert!(!failure.message.contains("synthetic upstream text"));
    }
}

#[tokio::test]
async fn rejects_a_stream_error_after_partial_one_shot_output() {
    let reply = Reply::sse([
        delta("partial"),
        json!({"type":"error","error":{"message":"generation failed"}}),
        completed(),
    ]);
    assert_eq!(
        query(reply).await.unwrap_err().to_string(),
        "Direct (Responses) stream error: Responses stream returned an error."
    );
}

#[tokio::test]
async fn rejects_failed_and_incomplete_one_shot_streams_after_partial_output() {
    for (event, detail) in [
        (
            failed("provider failed"),
            "Responses stream ended with response.failed.",
        ),
        (
            incomplete("max_output_tokens"),
            "Responses stream ended with response.incomplete. (max_output_tokens)",
        ),
    ] {
        assert_eq!(
            query(Reply::sse([delta("partial"), event]))
                .await
                .unwrap_err()
                .to_string(),
            format!("Direct (Responses) stream error: {detail}")
        );
    }
}

#[tokio::test]
async fn rejects_failed_and_incomplete_one_shot_streams_before_visible_output() {
    for (event, detail) in [
        (
            failed("provider failed before output"),
            "Responses stream ended with response.failed.",
        ),
        (
            incomplete("content_filter"),
            "Responses stream ended with response.incomplete. (content_filter)",
        ),
    ] {
        assert_eq!(
            query(Reply::sse([event])).await.unwrap_err().to_string(),
            format!("Direct (Responses) stream error: {detail}")
        );
    }
}

#[tokio::test]
async fn requires_response_completed_for_one_shot_streams() {
    let reply = Reply::sse([delta("partial")]);
    assert_eq!(
        query(reply).await.unwrap_err().to_string(),
        "Direct (Responses) stream ended before response.completed."
    );
}

#[tokio::test]
async fn skips_malformed_and_reasoning_events_before_valid_one_shot_output() {
    let hidden = json!({"type":"response.reasoning_text.delta","delta":"hidden"});
    let body = format!(
        "data: {{malformed}}\n\ndata: {hidden}\n\ndata: {}\n\ndata: {}\n\n",
        delta("visible"),
        completed()
    );
    assert_eq!(
        query(Reply::raw("200 OK", "text/event-stream", body))
            .await
            .unwrap(),
        "visible"
    );
}

#[tokio::test]
async fn preserves_caller_abort_while_reading_a_one_shot_stream() {
    let (entered, body_started) = oneshot::channel();
    let mut wire = Wire::start([Reply::sse([
        json!({"type":"response.output_text.delta","delta":"partial"}),
    ])
    .hold_body(entered)])
    .await;
    let protocol = protocol(&wire);
    let options = DirectSingleQueryOptions {
        proxy: Default::default(),
        model: String::new(),
        thinking_mode: ThinkingMode::None,
        timeout_ms: None,
        signal: Default::default(),
    };
    let caller = options.signal.clone();
    let (result, ()) = tokio::join!(
        run_open_ai_responses_single_query(&protocol, "synthetic input".into(), options),
        async {
            tokio::time::timeout(Duration::from_secs(10), body_started)
                .await
                .unwrap()
                .unwrap();
            caller.abort(SharedDiagnosticError::from_diagnostic(
                abort_error_with_message("Stopped"),
            ));
        },
    );
    let error = result.unwrap_err();
    assert_eq!(error.to_string(), "Stopped");
    assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
    assert_eq!(wire.next().await.line, "POST /v1/responses HTTP/1.1");
    wire.assert_no_more_requests();
}

fn checkpoint(id: &str) -> DirectResponsesCheckpointV1 {
    DirectResponsesCheckpointV1 {
        response_id: id.into(),
        endpoint_id: ENDPOINT_ID.into(),
        endpoint_fingerprint: "a".repeat(64),
        model: MODEL.into(),
    }
}

async fn seed(sessions: &DirectSessionStore) {
    seed_with(sessions, Some(checkpoint("resp-seeded"))).await;
}

async fn seed_with(sessions: &DirectSessionStore, checkpoint: Option<DirectResponsesCheckpointV1>) {
    sessions
        .create(DirectUserInput {
            session_id: SESSION_ID.into(),
            run_id: "seed".into(),
            content: "first message".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    sessions
        .append_assistant(DirectAssistantInput {
            session_id: SESSION_ID.into(),
            run_id: "seed".into(),
            content: "first response".into(),
            checkpoint,
        })
        .await
        .unwrap();
}

fn delta(text: &str) -> Value {
    json!({"type":"response.output_text.delta","delta":text})
}

fn completion(reply: &str, id: &str) -> Reply {
    Reply::sse([
        delta(reply),
        json!({"type":"response.completed","response":{"id":id,"status":"completed"}}),
    ])
}

fn missing_checkpoint() -> Reply {
    Reply::raw("404 Not Found", "application/json", json!({
        "error":{"code":"previous_response_not_found","message":"The previous response cannot be resolved.","param":"previous_response_id","type":"invalid_request_error"}
    }).to_string())
}

fn full_context(prompt: &str) -> Value {
    json!([
        {"role":"user","content":"first message"},
        {"role":"assistant","content":"first response"},
        {"role":"user","content":prompt},
    ])
}

fn runtime(
    sessions: &DirectSessionStore,
    protocol: OpenAiCompatibleResponsesProtocol,
) -> DirectChatRuntimeBase<OpenAiCompatibleResponsesProtocol> {
    DirectChatRuntimeBase::new(
        DirectChatRuntimeBaseConfig {
            runtime_label: protocol.endpoint.runtime_label.clone(),
            default_model: protocol.endpoint.default_model.clone(),
            sessions: sessions.clone(),
            max_messages_per_session: None,
        },
        protocol,
    )
    .unwrap()
}

fn execution(id: &str, model: &str, prompt: &str, effort: ThinkingMode) -> DirectExecutionRequest {
    let mut execution = execution_request(endpoint(ENDPOINT_ID));
    execution.model = model.into();
    execution.command = prompt.into();
    execution.thinking_mode = effort;
    execution.operation.run_id = id.into();
    execution
}

async fn resume(
    sessions: &DirectSessionStore,
    protocol: OpenAiCompatibleResponsesProtocol,
    model: &str,
    prompt: &str,
) -> ExecutorResult<()> {
    runtime(sessions, protocol)
        .run_turn(DirectResumeRequest {
            execution: execution("resumed", model, prompt, ThinkingMode::None),
            agent_session_id: SESSION_ID.into(),
            native_session: Some(sessions.native_reference(SESSION_ID)?),
        })
        .await
}

async fn stored_checkpoints(
    sessions: &DirectSessionStore,
) -> Vec<Option<DirectResponsesCheckpointV1>> {
    sessions
        .load(SESSION_ID)
        .await
        .unwrap()
        .records
        .into_iter()
        .filter_map(|row| match row {
            DirectSessionRecordV1::Assistant(assistant) => Some(assistant.checkpoint),
            DirectSessionRecordV1::User(_) => None,
        })
        .collect()
}

fn for_started(
    execution: DirectExecutionRequest,
    started: &DirectStartedSession,
) -> DirectResumeRequest {
    DirectResumeRequest {
        execution,
        agent_session_id: started.agent_session_id.clone(),
        native_session: Some(started.native_session.clone()),
    }
}

async fn last_checkpoint(
    sessions: &DirectSessionStore,
    id: &str,
) -> Option<DirectResponsesCheckpointV1> {
    let mut snapshot = sessions.load(id).await.unwrap();
    let Some(DirectSessionRecordV1::Assistant(last)) = snapshot.records.pop() else {
        panic!("expected durable assistant response")
    };
    last.checkpoint
}

#[tokio::test]
async fn stores_first_turn_sse_response_ids_before_emitting_assistant_text() {
    LocalSet::new().run_until(async {
        let fixture = Rc::new(Fixture::new());
        let mut wire = Wire::start([Reply::sse([
            delta("<think>private</think>\n"), delta("hello"), delta(" world "),
            json!({"type":"response.completed","response":{"id":"resp-first","status":"completed"}}),
        ])]).await;
        let runtime = runtime(&fixture.store, protocol(&wire));
        let path = Rc::new(RefCell::new(None));
        let on_active = Rc::new({
            let path = path.clone();
            let fixture = fixture.clone();
            move |started: &DirectStartedSession| {
                path.replace(Some(fixture.path_for(&started.agent_session_id)));
                Ok(())
            }
        });
        let (started, messages, outcome) = start(&runtime, execution("first", MODEL, "hi", ThinkingMode::None), Some(on_active), move |event| {
            if matches!(event, AgentRuntimeEvent::Rows { .. }) {
                let raw = std::fs::read_to_string(path.borrow().as_ref().unwrap()).unwrap();
                let durable: Value = garcon_js::json::from_str(raw.lines().last().unwrap()).unwrap();
                assert_eq!(durable["content"], "hello world");
                assert_eq!(durable["checkpoint"], serde_json::to_value(checkpoint("resp-first")).unwrap());
            }
        }).await;
        assert_eq!(wire.next().await.body, json!({
            "model":MODEL,"input":[{"role":"user","content":"hi"}],"previous_response_id":null,"stream":true,"store":true,
        }));
        assert_eq!(messages, ["hello world"]);
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        assert_eq!(last_checkpoint(&fixture.store, &started.agent_session_id).await, Some(checkpoint("resp-first")));
    }).await;
}

#[tokio::test]
async fn continues_from_the_durable_checkpoint_with_only_the_current_input() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let mut wire = Wire::start([completion("response 1","resp-1"), completion("response 2","resp-2")]).await;
        let runtime = runtime(&fixture.store, protocol(&wire));
        let (started, _, outcome) = start(&runtime, execution("first", MODEL, "first message", ThinkingMode::None), None, |_| {}).await;
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        runtime.run_turn(for_started(execution("second", MODEL, "second message", ThinkingMode::None), &started)).await.unwrap();
        for (prompt, reference) in [("first message", Value::Null),("second message",json!("resp-1"))] {
            assert_eq!(wire.next().await.body, json!({
                "model":MODEL,"input":[{"role":"user","content":prompt}],"previous_response_id":reference,"stream":true,"store":true,
            }));
        }
        wire.assert_no_more_requests();
        assert_eq!(last_checkpoint(&fixture.store, &started.agent_session_id).await, Some(checkpoint("resp-2")));
    }).await;
}

#[tokio::test]
async fn changes_proxy_between_turns_without_losing_the_checkpoint() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let mut a = Wire::start([completion("first", "resp-1")]).await;
            let mut b = Wire::start([completion("second", "resp-2")]).await;
            let mut protocol = protocol(&a);
            protocol.endpoint.base_url = "http://provider.invalid/v1".into();
            let runtime = runtime(&fixture.store, protocol);
            let turn = |id: &str, wire: &Wire| {
                let mut request = execution(id, MODEL, id, ThinkingMode::None);
                request.endpoint.selection.proxy = ProviderProxyPolicy::Custom {
                    http_proxy: Some(wire.base_url.clone()),
                    https_proxy: None,
                    no_proxy: String::new(),
                };
                request
            };
            let (started, _, outcome) = start(&runtime, turn("first", &a), None, |_| {}).await;
            assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
            runtime
                .run_turn(for_started(turn("second", &b), &started))
                .await
                .unwrap();
            let line = "POST http://provider.invalid/v1/responses HTTP/1.1";
            assert_eq!(a.next().await.line, line);
            let second = b.next().await;
            assert_eq!(second.line, line);
            assert_eq!(second.body["previous_response_id"], "resp-1");
            assert!(second.body.get("proxy").is_none());
        })
        .await;
}

#[tokio::test]
async fn falls_back_to_full_local_history_after_a_completion_without_an_id() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let mut wire = Wire::start([
                Reply::sse([delta("first response"), completed()]),
                completion("second response", "resp-2"),
            ])
            .await;
            let runtime = runtime(&fixture.store, protocol(&wire));
            let (started, _, outcome) = start(
                &runtime,
                execution("first", MODEL, "first message", ThinkingMode::None),
                None,
                |_| {},
            )
            .await;
            assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
            assert_eq!(
                last_checkpoint(&fixture.store, &started.agent_session_id).await,
                None
            );
            runtime
                .run_turn(for_started(
                    execution("second", MODEL, "second message", ThinkingMode::None),
                    &started,
                ))
                .await
                .unwrap();
            wire.next().await;
            let body = wire.next().await.body;
            assert_eq!(body["input"], full_context("second message"));
            assert_eq!(body.get("previous_response_id"), Some(&Value::Null));
            wire.assert_no_more_requests();
        })
        .await;
}

#[tokio::test]
async fn accepts_a_buffered_json_response_for_an_interactive_responses_session() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let wire = Wire::start([Reply::json(
                json!({"id":"resp-json","output_text":"session response"}),
            )])
            .await;
            let runtime = runtime(&fixture.store, protocol(&wire));
            let (started, messages, outcome) = start(
                &runtime,
                execution("first", MODEL, "hi", ThinkingMode::None),
                None,
                |_| {},
            )
            .await;
            assert_eq!(messages, ["session response"]);
            assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
            assert_eq!(
                last_checkpoint(&fixture.store, &started.agent_session_id).await,
                Some(checkpoint("resp-json"))
            );
        })
        .await;
}

#[tokio::test]
async fn does_not_emit_partial_session_output_after_a_stream_failure() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let wire = Wire::start([Reply::sse([delta("partial"),failed("failed")])]).await;
        let runtime = runtime(&fixture.store, protocol(&wire));
        let (started, messages, outcome) = start(&runtime, execution("first", MODEL, "hi", ThinkingMode::None), None, |_| {}).await;
        assert!(messages.is_empty());
        assert!(matches!(outcome, ProviderRunOutcome::Failed {error:Some(error)} if error.message.as_deref() == Some("Direct (Responses) stream error: Responses stream ended with response.failed.")));
        assert_eq!(fixture.store.load(&started.agent_session_id).await.unwrap().records.len(), 1);
    }).await;
}

#[tokio::test]
async fn forwards_the_current_interactive_effort_and_removes_it_for_default() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let mut wire =
                Wire::start((0..3).map(|_| Reply::sse([delta("done"), completed()]))).await;
            let runtime = runtime(&fixture.store, protocol(&wire));
            let (started, _, outcome) = start(
                &runtime,
                execution("first", MODEL, "first", ThinkingMode::High),
                None,
                |_| {},
            )
            .await;
            assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
            for (run, mode) in [("second", ThinkingMode::Low), ("third", ThinkingMode::None)] {
                runtime
                    .run_turn(for_started(execution(run, MODEL, run, mode), &started))
                    .await
                    .unwrap();
            }
            for effort in [Some("high"), Some("low"), None] {
                let body = wire.next().await.body;
                assert_eq!(
                    body.get("reasoning").cloned(),
                    effort.map(|effort| json!({"effort":effort}))
                );
                assert_eq!(body["stream"], true);
                assert_eq!(body["store"], true);
                assert_eq!(body.get("previous_response_id"), Some(&Value::Null));
            }
            wire.assert_no_more_requests();
        })
        .await;
}

#[tokio::test]
async fn hydrates_an_unknown_session_from_persisted_native_history() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            seed_with(&fixture.store, None).await;
            let mut wire = Wire::start([Reply::sse([delta("second response"), completed()])]).await;
            let runtime = runtime(&fixture.store, protocol(&wire));
            runtime
                .run_turn(DirectResumeRequest {
                    execution: execution("hydrated", MODEL, "second message", ThinkingMode::Max),
                    native_session: Some(fixture.store.native_reference(SESSION_ID).unwrap()),
                    agent_session_id: SESSION_ID.into(),
                })
                .await
                .unwrap();
            let body = wire.next().await.body;
            assert_eq!(body.get("previous_response_id"), Some(&Value::Null));
            assert_eq!(body["input"], full_context("second message"));
            assert_eq!(body["reasoning"], json!({"effort":"max"}));
            assert_eq!(body["store"], true);
            wire.assert_no_more_requests();
        })
        .await;
}

#[tokio::test]
async fn continues_from_a_persisted_checkpoint_after_runtime_restart() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            seed(&fixture.store).await;
            let mut wire = Wire::start([completion("resumed response", "resp-resumed")]).await;
            resume(&fixture.store, protocol(&wire), MODEL, "resumed message")
                .await
                .unwrap();
            assert_eq!(
                wire.next().await.body,
                json!({
                    "model":MODEL,"input":[{"role":"user","content":"resumed message"}],
                    "previous_response_id":"resp-seeded","stream":true,"store":true,
                })
            );
            assert_eq!(
                stored_checkpoints(&fixture.store).await,
                [
                    Some(checkpoint("resp-seeded")),
                    Some(checkpoint("resp-resumed"))
                ]
            );
            wire.assert_no_more_requests();
        })
        .await;
}

#[tokio::test]
async fn starts_a_full_context_chain_when_checkpoint_endpoint_fingerprint_or_model_changes() {
    LocalSet::new()
        .run_until(async {
            for mismatch in ["endpoint", "fingerprint", "model"] {
                let fixture = Fixture::new();
                seed(&fixture.store).await;
                let mut wire = Wire::start([completion("new response", "resp-new")]).await;
                let mut protocol = protocol(&wire);
                let model = match mismatch {
                    "endpoint" => {
                        protocol.endpoint_id = "other-endpoint".into();
                        MODEL
                    }
                    "fingerprint" => {
                        protocol.endpoint_fingerprint = "b".repeat(64);
                        MODEL
                    }
                    _ => "changed-model",
                };
                resume(&fixture.store, protocol, model, "new message")
                    .await
                    .unwrap();
                let body = wire.next().await.body;
                assert_eq!(
                    body.get("previous_response_id"),
                    Some(&Value::Null),
                    "{mismatch}"
                );
                assert_eq!(body["input"], full_context("new message"), "{mismatch}");
                assert_eq!(body["model"], model);
                wire.assert_no_more_requests();
            }
        })
        .await;
}

#[tokio::test]
async fn retries_an_unresolved_checkpoint_once_with_full_local_history() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            seed(&fixture.store).await;
            let mut wire = Wire::start([
                missing_checkpoint(),
                completion("recovered response", "resp-recovered"),
            ])
            .await;
            resume(&fixture.store, protocol(&wire), MODEL, "recover message")
                .await
                .unwrap();
            let attempt = wire.next().await.body;
            assert_eq!(attempt["previous_response_id"], "resp-seeded");
            assert_eq!(
                attempt["input"],
                json!([{"role":"user","content":"recover message"}])
            );
            assert_eq!(attempt["store"], true);
            let retry = wire.next().await.body;
            assert_eq!(retry.get("previous_response_id"), Some(&Value::Null));
            assert_eq!(retry["input"], full_context("recover message"));
            assert_eq!(retry["store"], true);
            assert_eq!(
                stored_checkpoints(&fixture.store).await,
                [
                    Some(checkpoint("resp-seeded")),
                    Some(checkpoint("resp-recovered"))
                ]
            );
            wire.assert_no_more_requests();
        })
        .await;
}

#[tokio::test]
async fn does_not_loop_when_full_context_checkpoint_recovery_also_fails() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            seed(&fixture.store).await;
            let mut wire = Wire::start([missing_checkpoint(), missing_checkpoint()]).await;
            let error = resume(&fixture.store, protocol(&wire), MODEL, "retry once")
                .await
                .unwrap_err();
            assert!(error.to_string().contains("(previous_response_not_found)"));
            assert_eq!(
                wire.next().await.body["previous_response_id"],
                "resp-seeded"
            );
            assert_eq!(
                wire.next().await.body.get("previous_response_id"),
                Some(&Value::Null)
            );
            wire.assert_no_more_requests();
            assert_eq!(
                stored_checkpoints(&fixture.store).await,
                [Some(checkpoint("resp-seeded"))]
            );
        })
        .await;
}

#[tokio::test]
async fn does_not_retry_unrelated_failures_or_checkpoint_errors_after_output() {
    LocalSet::new().run_until(async {
        for (reply, message) in [
            (Reply::raw("429 Too Many Requests", "application/json", r#"{"error":{"code":"rate_limit_exceeded","message":"rate limited"}}"#), "(rate_limit_exceeded)"),
            (Reply::sse([delta("partial"),json!({"type":"error","error":{"code":"previous_response_not_found","message":"checkpoint disappeared after output"}})]), "(previous_response_not_found)"),
        ] {
            let fixture = Fixture::new();
            seed(&fixture.store).await;
            let mut wire = Wire::start([reply]).await;
            let error = resume(&fixture.store, protocol(&wire), MODEL, "continue").await.unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
            assert_eq!(wire.next().await.body["previous_response_id"], "resp-seeded");
            wire.assert_no_more_requests();
            assert_eq!(stored_checkpoints(&fixture.store).await, [Some(checkpoint("resp-seeded"))]);
        }
    }).await;
}
