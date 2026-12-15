use garcon_base::errors::{SharedDiagnosticError, abort_error_with_message};
use garcon_contract::{agent_execution::AgentAttachmentKind, chat_types::ChatMessage};
use garcon_interface::diagnostics::error_metadata;
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::LocalSet,
    time::timeout,
};

use super::*;
use crate::{
    direct_chat_runtime_base::{DirectChatRuntimeBase, DirectChatRuntimeBaseConfig},
    runtime_types::{DirectExecutionRequest, DirectResumeRequest, DirectStartRequest},
    session_store::{DirectAssistantInput, DirectUserInput, tests::Fixture},
    test_http::{Reply, Wire},
    test_runtime::{SESSION_ID, endpoint, execution_request},
};
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, ProviderRunOutcome, runtime_operation,
};
use std::rc::Rc;

fn protocol(wire: &Wire) -> AnthropicCompatibleChatProtocol {
    AnthropicCompatibleChatProtocol {
        endpoint: ProviderHttpEndpoint {
            runtime_label: "Direct (Anthropic)".into(),
            default_model: "synthetic-model".into(),
            base_url: wire.base_url.clone(),
            credential: Some("synthetic-key".into()),
        },
        max_tokens: None,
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

fn text(content: &str) -> Value {
    json!({"type":"content_block_delta","delta":{"type":"text_delta","text":content}})
}

fn stop() -> Value {
    json!({"type":"message_stop"})
}

fn failure() -> Value {
    json!({"type":"error","error":{"message":"generation failed"}})
}

fn thinking() -> Value {
    json!({"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"hidden"}})
}

fn buffered(content: &str) -> Reply {
    Reply::json(
        json!({"content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":content}]}),
    )
}

async fn query(reply: Reply) -> ExecutorResult<String> {
    let wire = Wire::start([reply]).await;
    run_anthropic_compatible_single_query(&protocol(&wire), "synthetic input".into(), options())
        .await
}

#[tokio::test]
async fn rejects_partial_one_shot_text_followed_by_an_anthropic_error_event() {
    let error = query(Reply::sse([text("partial"), failure(), stop()]))
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Direct (Anthropic) stream error: generation failed"
    );
}

#[tokio::test]
async fn rejects_a_one_shot_stream_that_closes_before_message_stop() {
    let error = query(Reply::sse([text("partial")])).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "Direct (Anthropic) stream ended before message_stop."
    );
}

#[tokio::test]
async fn names_buffered_json_that_does_not_parse_without_echoing_it() {
    let error = query(Reply::raw(
        "200 OK",
        "application/json",
        r#"{"content": SYNTHETIC_SENTINEL"#,
    ))
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Direct (Anthropic) response is not valid JSON."
    );
}

#[tokio::test]
async fn does_not_retry_a_provider_rejected_effort() {
    let mut wire = Wire::start([Reply::raw(
        "400 Bad Request",
        "text/plain",
        "unsupported effort",
    )])
    .await;
    let error = run_anthropic_compatible_single_query(
        &protocol(&wire),
        "synthetic input".into(),
        DirectSingleQueryOptions {
            thinking_mode: ThinkingMode::Ultra,
            ..options()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Direct (Anthropic) API error 400: unsupported effort"
    );
    assert_eq!(
        wire.next().await.body["output_config"],
        json!({"effort":"ultra"})
    );
    wire.assert_no_more_requests();
}

#[tokio::test]
async fn streams_one_shot_prompts_through_anthropic_messages() {
    let mut wire = Wire::start([Reply::sse([
        text("<thi"),
        text("nk>private</think>"),
        text("\n commit"),
        text(" message "),
        stop(),
    ])])
    .await;
    let output = run_anthropic_compatible_single_query(
        &protocol(&wire),
        "Generate a commit message".into(),
        DirectSingleQueryOptions {
            model: "synthetic-selected".into(),
            ..options()
        },
    )
    .await
    .unwrap();
    assert_eq!(output, "commit message");
    let request = wire.next().await;
    assert_eq!(request.line, "POST /v1/messages HTTP/1.1");
    assert_eq!(request.header("x-api-key"), Some("synthetic-key"));
    assert_eq!(
        request.body,
        json!({"model":"synthetic-selected","max_tokens":4096,"messages":[{"role":"user","content":"Generate a commit message"}],"stream":true})
    );
    wire.assert_no_more_requests();
}

#[tokio::test]
async fn forwards_explicit_one_shot_effort_through_anthropic_output_config() {
    let mut wire = Wire::start([buffered("OK")]).await;
    let output = run_anthropic_compatible_single_query(
        &protocol(&wire),
        "synthetic input".into(),
        DirectSingleQueryOptions {
            thinking_mode: ThinkingMode::Max,
            ..options()
        },
    )
    .await
    .unwrap();
    assert_eq!(output, "OK");
    let body = wire.next().await.body;
    assert_eq!(body["stream"], true);
    assert_eq!(body["output_config"], json!({"effort":"max"}));
    assert!(body.get("thinking").is_none());
    wire.assert_no_more_requests();
}

#[tokio::test]
async fn ignores_one_shot_thinking_and_signature_deltas_before_visible_text() {
    let signature = json!({"type":"content_block_delta","delta":{"type":"signature_delta","signature":"secret"}});
    assert_eq!(
        query(Reply::sse([thinking(), signature, text("visible"), stop()]))
            .await
            .unwrap(),
        "visible"
    );
}

#[tokio::test]
async fn returns_no_visible_one_shot_text_for_a_completed_thinking_only_stream() {
    assert_eq!(query(Reply::sse([thinking(), stop()])).await.unwrap(), "");
}

#[tokio::test]
async fn accepts_buffered_json_when_anthropic_ignores_the_streaming_request() {
    assert_eq!(
        query(buffered("<think>private</think>\n visible "))
            .await
            .unwrap(),
        "visible"
    );
}

#[tokio::test]
async fn skips_malformed_one_shot_events_before_valid_text_and_message_stop() {
    let body = format!(
        "data: {{malformed}}\n\ndata: {}\n\ndata: {}\n\n",
        text("valid"),
        stop()
    );
    assert_eq!(
        query(Reply::raw("200 OK", "text/event-stream", body))
            .await
            .unwrap(),
        "valid"
    );
}

#[tokio::test]
async fn preserves_caller_abort_while_reading_a_one_shot_stream() {
    let (entered, body_started) = oneshot::channel();
    let mut wire = Wire::start([Reply::sse([text("partial")]).hold_body(entered)]).await;
    let protocol = protocol(&wire);
    let options = options();
    let caller = options.signal.clone();
    let (result, ()) = tokio::join!(
        run_anthropic_compatible_single_query(&protocol, "synthetic input".into(), options),
        async {
            timeout(Duration::from_secs(10), body_started)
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
    wire.next().await;
    wire.assert_no_more_requests();
}

#[test]
fn builds_anthropic_endpoint_urls_from_root_and_v1_base_urls() {
    for (base, expected) in [
        (
            "https://api.anthropic.com",
            "https://api.anthropic.com/v1/messages",
        ),
        (
            "https://api.anthropic.com/v1",
            "https://api.anthropic.com/v1/messages",
        ),
        (
            "https://api.example.test/custom/",
            "https://api.example.test/custom/v1/messages",
        ),
    ] {
        assert_eq!(anthropic_messages_url(base), expected);
    }
}

#[test]
fn builds_anthropic_headers_and_omits_x_api_key_when_blank() {
    for credential in ["synthetic-key", ""] {
        let headers = build_anthropic_compatible_headers(Some(credential)).unwrap();
        assert_eq!(headers.len(), 2 + usize::from(!credential.is_empty()));
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        if credential.is_empty() {
            assert!(!headers.contains_key("x-api-key"));
        } else {
            assert_eq!(headers["x-api-key"], credential);
        }
    }
}

fn attachment(name: &str, mime_type: &str, encoded: &str) -> AgentAttachment {
    AgentAttachment {
        kind: AgentAttachmentKind::Image,
        data: format!("data:{mime_type};base64,{encoded}"),
        name: Some(name.into()),
        mime_type: mime_type.into(),
    }
}

#[test]
fn maps_data_url_images_to_anthropic_content_blocks() {
    let content = build_anthropic_compatible_user_content(
        "describe",
        &[attachment("image.png", "image/png", "abc123")],
    );
    assert_eq!(
        serde_json::to_value(content).unwrap(),
        json!([
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":"abc123"}},
            {"type":"text","text":"describe"},
        ])
    );
}

#[test]
fn maps_pdf_attachments_to_anthropic_document_content_blocks() {
    let content = build_anthropic_compatible_user_content(
        "summarize",
        &[attachment("report.pdf", "application/pdf", "JVBERi0x")],
    );
    assert_eq!(
        serde_json::to_value(content).unwrap(),
        json!([
            {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"JVBERi0x"},"title":"report.pdf"},
            {"type":"text","text":"summarize"},
        ])
    );
}

#[test]
fn inlines_markdown_attachments_as_text_and_keeps_a_plain_string_content() {
    let content = build_anthropic_compatible_user_content(
        "read this",
        &[attachment("notes.md", "text/markdown", "IyBUaXRsZQpib2R5")],
    );
    assert_eq!(
        serde_json::to_value(content).unwrap(),
        json!(
            "read this\n\n<attached-file name=\"notes.md\" mime=\"text/markdown\">\n# Title\nbody\n\n</attached-file>"
        )
    );
}

fn runtime(
    fixture: &Fixture,
    wire: &Wire,
) -> DirectChatRuntimeBase<AnthropicCompatibleChatProtocol> {
    let protocol = protocol(wire);
    DirectChatRuntimeBase::new(
        DirectChatRuntimeBaseConfig {
            runtime_label: protocol.endpoint.runtime_label.clone(),
            default_model: protocol.endpoint.default_model.clone(),
            sessions: fixture.store.clone(),
            max_messages_per_session: None,
        },
        protocol,
    )
    .unwrap()
}

struct Run {
    id: String,
    events: mpsc::UnboundedReceiver<AgentRuntimeEvent>,
}

fn execution(
    id: &str,
    command: &str,
    thinking_mode: ThinkingMode,
) -> (DirectExecutionRequest, Run) {
    let (sink, events) = mpsc::unbounded_channel();
    let mut request = execution_request(endpoint("anthropic"));
    request.command = command.into();
    request.model = "selected-model".into();
    request.thinking_mode = thinking_mode;
    request.operation =
        runtime_operation(id.into(), Rc::new(move |event| sink.send(event).unwrap()));
    (
        request,
        Run {
            id: id.into(),
            events,
        },
    )
}

impl Run {
    async fn finish(mut self) -> (Vec<String>, ProviderRunOutcome) {
        timeout(Duration::from_secs(10), async {
            let mut assistant = Vec::new();
            loop {
                match self
                    .events
                    .recv()
                    .await
                    .expect("run ended without terminal outcome")
                {
                    AgentRuntimeEvent::Rows { rows } => {
                        assistant.extend(rows.into_iter().map(|row| {
                            let ChatMessage::Assistant(message) = row.message else {
                                panic!("expected an assistant row")
                            };
                            message.content
                        }))
                    }
                    AgentRuntimeEvent::RunEnded {
                        run_id, outcome, ..
                    } => {
                        assert_eq!(run_id, self.id);
                        return (assistant, outcome);
                    }
                    _ => panic!("unexpected Direct runtime event"),
                }
            }
        })
        .await
        .unwrap()
    }
}

async fn interactive(reply: Reply) -> (Value, Vec<String>, ProviderRunOutcome) {
    let mut wire = Wire::start([reply]).await;
    let fixture = Fixture::new();
    let runtime = runtime(&fixture, &wire);
    let (execution, run) = execution("run", "hello?", ThinkingMode::None);
    runtime
        .start_session(DirectStartRequest {
            execution,
            on_session_activated: None,
        })
        .await
        .unwrap();
    let (assistant, outcome) = run.finish().await;
    let body = wire.next().await.body;
    wire.assert_no_more_requests();
    (body, assistant, outcome)
}

#[tokio::test]
async fn rejects_partial_streamed_text_followed_by_an_anthropic_error_event() {
    LocalSet::new().run_until(async {
        let (_, rows, outcome) = interactive(Reply::sse([text("partial"), failure(), stop()])).await;
        assert!(rows.is_empty());
        assert!(matches!(outcome, ProviderRunOutcome::Failed {error:Some(error)} if error.message.as_deref() == Some("Direct (Anthropic) stream error: generation failed")));
    }).await;
}

#[tokio::test]
async fn rejects_a_valid_partial_stream_that_closes_before_message_stop() {
    LocalSet::new().run_until(async {
        let (_, rows, outcome) = interactive(Reply::sse([text("partial")])).await;
        assert!(rows.is_empty());
        assert!(matches!(outcome, ProviderRunOutcome::Failed {error:Some(error)} if error.message.as_deref() == Some("Direct (Anthropic) stream ended before message_stop.")));
    }).await;
}

#[tokio::test]
async fn streams_text_deltas_and_emits_the_final_assistant_message() {
    LocalSet::new().run_until(async {
        let (body, rows, outcome) = interactive(Reply::sse([text("<think>private</think>\n"), text("hello"), text(" world "), stop()])).await;
        assert_eq!(body, json!({"model":"selected-model","max_tokens":4096,"stream":true,"messages":[{"role":"user","content":"hello?"}]}));
        assert_eq!(rows, ["hello world"]);
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
    }).await;
}

#[tokio::test]
async fn accepts_buffered_json_for_an_interactive_anthropic_session() {
    LocalSet::new()
        .run_until(async {
            let (body, rows, outcome) = interactive(buffered("session response")).await;
            assert_eq!(body["stream"], true);
            assert_eq!(rows, ["session response"]);
            assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        })
        .await;
}

#[tokio::test]
async fn forwards_the_current_interactive_effort_and_removes_it_for_default() {
    LocalSet::new()
        .run_until(async {
            let mut wire = Wire::start((0..3).map(|_| Reply::sse([text("done"), stop()]))).await;
            let fixture = Fixture::new();
            let runtime = runtime(&fixture, &wire);
            let (first, run) = execution("run-first", "first", ThinkingMode::High);
            let started = runtime
                .start_session(DirectStartRequest {
                    execution: first,
                    on_session_activated: None,
                })
                .await
                .unwrap();
            assert!(matches!(
                run.finish().await.1,
                ProviderRunOutcome::Finished { .. }
            ));
            for (id, mode) in [
                ("run-second", ThinkingMode::Low),
                ("run-third", ThinkingMode::None),
            ] {
                let (execution, run) = execution(id, "continue", mode);
                runtime
                    .run_turn(DirectResumeRequest {
                        execution,
                        agent_session_id: started.agent_session_id.clone(),
                        native_session: Some(started.native_session.clone()),
                    })
                    .await
                    .unwrap();
                assert!(matches!(
                    run.finish().await.1,
                    ProviderRunOutcome::Finished { .. }
                ));
            }
            for effort in [Some("high"), Some("low"), None] {
                let body = wire.next().await.body;
                assert_eq!(
                    body.get("output_config").cloned(),
                    effort.map(|effort| json!({"effort":effort}))
                );
                assert!(body.get("thinking").is_none());
            }
            wire.assert_no_more_requests();
        })
        .await;
}

#[tokio::test]
async fn hydrates_an_unknown_session_from_persisted_native_history() {
    LocalSet::new()
        .run_until(async {
            let mut wire = Wire::start([Reply::sse([text("second response"), stop()])]).await;
            let fixture = Fixture::new();
            fixture
                .store
                .create(DirectUserInput {
                    session_id: SESSION_ID.into(),
                    run_id: "run-first".into(),
                    content: "first message".into(),
                    attachments: vec![],
                })
                .await
                .unwrap();
            fixture
                .store
                .append_assistant(DirectAssistantInput {
                    session_id: SESSION_ID.into(),
                    run_id: "run-first".into(),
                    content: "first response".into(),
                    checkpoint: None,
                })
                .await
                .unwrap();
            let runtime = runtime(&fixture, &wire);
            let (execution, run) = execution("run-hydrated", "second message", ThinkingMode::Max);
            runtime
                .run_turn(DirectResumeRequest {
                    execution,
                    agent_session_id: SESSION_ID.into(),
                    native_session: Some(fixture.store.native_reference(SESSION_ID).unwrap()),
                })
                .await
                .unwrap();
            assert!(matches!(
                run.finish().await.1,
                ProviderRunOutcome::Finished { .. }
            ));
            let body = wire.next().await.body;
            assert_eq!(
                body["messages"],
                json!([
                    {"role":"user","content":"first message"},
                    {"role":"assistant","content":"first response"},
                    {"role":"user","content":"second message"},
                ])
            );
            assert_eq!(body["model"], "selected-model");
            assert_eq!(body["output_config"], json!({"effort":"max"}));
            assert!(body.get("thinking").is_none());
        })
        .await;
}
