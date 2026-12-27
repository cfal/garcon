use std::{cell::RefCell, rc::Rc};

use serde_json::json;
use tokio::{
    sync::oneshot,
    task::LocalSet,
    time::{Instant, advance, pause, timeout},
};

use super::*;
use crate::{
    direct_chat_runtime_base::{DirectChatRuntimeBase, DirectChatRuntimeBaseConfig},
    runtime_types::{DirectExecutionRequest, DirectResumeRequest, DirectStartedSession},
    session_store::{DirectAssistantInput, DirectSessionStore, DirectUserInput, tests::Fixture},
    test_http::{Reply, Wire},
    test_runtime::{SESSION_ID, endpoint, execution_request, start},
};
use garcon_agents_common::execution::runtime_events::{AgentRuntimeEvent, ProviderRunOutcome};

fn protocol(wire: &Wire) -> OpenAiCompatibleChatProtocol {
    OpenAiCompatibleChatProtocol(ProviderHttpEndpoint {
        runtime_label: "Direct (Chat Completions)".into(),
        default_model: "fallback-model".into(),
        base_url: wire.base_url.clone(),
        credential: None,
    })
}

fn options() -> DirectSingleQueryOptions {
    DirectSingleQueryOptions {
        proxy: Default::default(),
        model: "reasoning-model".into(),
        thinking_mode: ThinkingMode::None,
        timeout_ms: None,
        signal: Default::default(),
    }
}

fn delta(content: &str) -> Value {
    json!({"choices":[{"delta":{"content":content}}]})
}

fn completed(events: impl IntoIterator<Item = Value>) -> Reply {
    let mut body = events
        .into_iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>();
    body.push_str("data: [DONE]\n\n");
    Reply::raw("200 OK", "text/event-stream", body)
}

fn buffered(content: &str) -> Reply {
    Reply::json(json!({"choices":[{"message":{"content":content}}]}))
}

async fn query(reply: Reply) -> ExecutorResult<String> {
    let wire = Wire::start([reply]).await;
    run_open_ai_compatible_single_query(&protocol(&wire), "Describe the change.".into(), options())
        .await
}

#[tokio::test]
async fn rejects_a_valid_partial_stream_that_closes_before_the_completion_sentinel() {
    let error = query(Reply::sse([delta("partial")])).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "Direct (Chat Completions) stream ended before [DONE]"
    );
}

#[tokio::test]
async fn rejects_partial_one_shot_output_followed_by_a_provider_stream_error() {
    let reply = Reply::sse([
        delta("partial"),
        json!({"error":{"message":"generation failed"}}),
    ]);
    assert_eq!(
        query(reply).await.unwrap_err().to_string(),
        "Direct (Chat Completions) stream error"
    );
}

#[tokio::test]
async fn surfaces_a_provider_error_from_an_empty_one_shot_stream() {
    let reply = completed([json!({"error":{"message":"request rejected"}})]);
    assert_eq!(
        query(reply).await.unwrap_err().to_string(),
        "Direct (Chat Completions) stream error"
    );
}

#[tokio::test]
async fn names_a_buffered_json_response_that_does_not_parse_without_echoing_it() {
    let reply = Reply::raw(
        "200 OK",
        "application/json",
        r#"{"choices": SYNTHETIC_SENTINEL"#,
    );
    assert_eq!(
        query(reply).await.unwrap_err().to_string(),
        "Direct (Chat Completions) response is not valid JSON."
    );
}

#[tokio::test]
async fn ignores_reasoning_only_deltas_before_visible_one_shot_content() {
    let reply = completed([
        json!({"choices":[{"delta":{"reasoning_content":"hidden"}}]}),
        delta("visible"),
    ]);
    assert_eq!(query(reply).await.unwrap(), "visible");
}

#[tokio::test]
async fn aggregates_streamed_one_shot_response_chunks_before_returning() {
    let reply = completed(
        [
            "<thi",
            "nk>private reasoning",
            "</think>",
            "\n generated",
            " message ",
        ]
        .map(delta),
    );
    assert_eq!(query(reply).await.unwrap(), "generated message");
}

#[tokio::test]
async fn accepts_a_buffered_json_response_from_providers_that_ignore_streaming() {
    assert_eq!(
        query(buffered("<think>private</think>\n generated message "))
            .await
            .unwrap(),
        "generated message"
    );
}

#[tokio::test]
async fn forwards_explicit_one_shot_effort_and_omits_provider_default() {
    let mut wire = Wire::start([completed([delta("OK")]), completed([delta("OK")])]).await;
    let protocol = protocol(&wire);
    for (mode, timeout_ms) in [
        (ThinkingMode::Max, Some(110_000.0)),
        (ThinkingMode::None, None),
    ] {
        assert_eq!(
            run_open_ai_compatible_single_query(
                &protocol,
                "test".into(),
                DirectSingleQueryOptions {
                    model: "glm-5.2".into(),
                    thinking_mode: mode,
                    timeout_ms,
                    ..options()
                }
            )
            .await
            .unwrap(),
            "OK"
        );
    }
    assert_eq!(
        wire.next().await.body,
        json!({
            "model":"glm-5.2","messages":[{"role":"user","content":"test"}],"stream":true,"reasoning_effort":"max",
        })
    );
    let body = wire.next().await.body;
    assert!(body.get("reasoning_effort").is_none());
    assert_eq!(body["stream"], true);
    wire.assert_no_more_requests();
}

#[tokio::test]
async fn honors_a_five_minute_explicit_one_shot_timeout() {
    let (entered, body_started) = oneshot::channel();
    let wire = Wire::start([Reply::sse([delta("partial")]).hold_body(entered)]).await;
    let provider = protocol(&wire);
    let mut run = std::pin::pin!(run_open_ai_compatible_single_query(
        &provider,
        "test".into(),
        DirectSingleQueryOptions {
            timeout_ms: Some(300_000.0),
            ..options()
        }
    ));
    let earliest_start = Instant::now();
    assert!(futures::poll!(&mut run).is_pending());
    let latest_start = Instant::now();
    tokio::select! {
        early = &mut run => panic!("query ended before reading: {early:?}"),
        body = timeout(Duration::from_secs(10), body_started) => body.unwrap().unwrap(),
    }
    pause();
    advance((earliest_start + Duration::from_secs(299)).duration_since(Instant::now())).await;
    assert!(futures::poll!(&mut run).is_pending());
    let deadline = latest_start + Duration::from_millis(300_002);
    advance(deadline.duration_since(Instant::now())).await;
    let error = run.await.unwrap_err();
    assert_eq!(Instant::now(), deadline);
    assert_eq!(
        garcon_interface::diagnostics::error_metadata(error.as_ref()).name,
        "AbortError"
    );
}

fn runtime(
    sessions: &DirectSessionStore,
    wire: &Wire,
) -> DirectChatRuntimeBase<OpenAiCompatibleChatProtocol> {
    let provider = protocol(wire);
    DirectChatRuntimeBase::new(
        DirectChatRuntimeBaseConfig {
            runtime_label: provider.0.runtime_label.clone(),
            default_model: provider.0.default_model.clone(),
            sessions: sessions.clone(),
            max_messages_per_session: None,
        },
        provider,
    )
    .unwrap()
}

fn execution(id: &str, command: &str, effort: ThinkingMode) -> DirectExecutionRequest {
    let mut execution = execution_request(endpoint("chat-endpoint"));
    execution.model = "selected-model".into();
    execution.operation.run_id = id.into();
    execution.command = command.into();
    execution.thinking_mode = effort;
    execution
}

#[tokio::test]
async fn strips_think_blocks_before_emitting_interactive_text() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let wire = Wire::start([completed(
                [
                    "<think>private",
                    " reasoning</think>",
                    "\n visible response ",
                ]
                .map(delta),
            )])
            .await;
            let runtime = runtime(&fixture.store, &wire);
            let (_, rows, outcome) = start(
                &runtime,
                execution("start", "hello", ThinkingMode::None),
                None,
                |_| {},
            )
            .await;
            assert_eq!(rows, ["visible response"]);
            assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        })
        .await;
}

#[tokio::test]
async fn accepts_a_buffered_json_response_for_an_interactive_session() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let wire = Wire::start([buffered("session response")]).await;
            let runtime = runtime(&fixture.store, &wire);
            let (_, rows, outcome) = start(
                &runtime,
                execution("start", "hello", ThinkingMode::None),
                None,
                |_| {},
            )
            .await;
            assert_eq!(rows, ["session response"]);
            assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        })
        .await;
}

#[tokio::test]
async fn marks_direct_sessions_idle_before_emitting_finished() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let wire = Wire::start([completed([delta("done")])]).await;
            let runtime = Rc::new(runtime(&fixture.store, &wire));
            let id = Rc::new(RefCell::new(String::new()));
            let active = Rc::new({
                let id = id.clone();
                move |session: &DirectStartedSession| {
                    id.replace(session.agent_session_id.clone());
                    Ok(())
                }
            });
            let terminal = Rc::new(RefCell::new(None));
            let (started, _, outcome) = start(
                &runtime,
                execution("start", "hello", ThinkingMode::None),
                Some(active),
                {
                    let weak = Rc::downgrade(&runtime);
                    let terminal = terminal.clone();
                    move |event| {
                        if matches!(event, AgentRuntimeEvent::RunEnded { .. }) {
                            let id = id.borrow().clone();
                            let running = weak.upgrade().unwrap().is_running(&id);
                            terminal.replace(Some((id, running)));
                        }
                    }
                },
            )
            .await;
            assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
            assert_eq!(terminal.take(), Some((started.agent_session_id, false)));
        })
        .await;
}

#[tokio::test]
async fn forwards_the_current_interactive_effort_and_removes_it_for_default() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let mut wire = Wire::start((0..3).map(|_| completed([delta("done")]))).await;
            let runtime = runtime(&fixture.store, &wire);
            let (started, _, outcome) = start(
                &runtime,
                execution("first", "first", ThinkingMode::High),
                None,
                |_| {},
            )
            .await;
            assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
            for (run, mode) in [("second", ThinkingMode::Low), ("third", ThinkingMode::None)] {
                runtime
                    .run_turn(DirectResumeRequest {
                        execution: execution(run, run, mode),
                        agent_session_id: started.agent_session_id.clone(),
                        native_session: Some(started.native_session.clone()),
                    })
                    .await
                    .unwrap();
            }
            for effort in [Some("high"), Some("low"), None] {
                let body = wire.next().await.body;
                assert_eq!(body.get("reasoning_effort").and_then(Value::as_str), effort);
                assert_eq!(body["stream"], true);
            }
            wire.assert_no_more_requests();
        })
        .await;
}

#[tokio::test]
async fn hydrates_an_unknown_session_from_persisted_native_history() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        fixture.store.create(DirectUserInput {session_id:SESSION_ID.into(),run_id:"seed".into(),content:"first message".into(),attachments:vec![]}).await.unwrap();
        fixture.store.append_assistant(DirectAssistantInput {session_id:SESSION_ID.into(),run_id:"seed".into(),content:"first response".into(),checkpoint:None}).await.unwrap();
        let mut wire = Wire::start([completed([delta("second response")])]).await;
        let runtime = runtime(&fixture.store, &wire);
        runtime.run_turn(DirectResumeRequest {
            execution:execution("resume","second message",ThinkingMode::Max), agent_session_id:SESSION_ID.into(),
            native_session:Some(fixture.store.native_reference(SESSION_ID).unwrap()),
        }).await.unwrap();
        let body = wire.next().await.body;
        assert_eq!(body["model"], "selected-model");
        assert_eq!(body["reasoning_effort"], "max");
        assert_eq!(body["messages"], json!([
            {"role":"user","content":"first message"},{"role":"assistant","content":"first response"},{"role":"user","content":"second message"},
        ]));
        wire.assert_no_more_requests();
    }).await;
}

#[tokio::test]
async fn sanitized_provider_failures_keep_their_authentication_and_retry_classification() {
    use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};

    for (code, expected, retryable) in [
        (
            "invalid_api_key",
            AgentIntegrationErrorCode::AUTH_REQUIRED,
            false,
        ),
        (
            "authentication_error",
            AgentIntegrationErrorCode::AUTH_REQUIRED,
            false,
        ),
        (
            "permission_error",
            AgentIntegrationErrorCode::AUTH_REQUIRED,
            false,
        ),
        (
            "rate_limit_exceeded",
            AgentIntegrationErrorCode::RATE_LIMITED,
            true,
        ),
        (
            "rate_limit_error",
            AgentIntegrationErrorCode::RATE_LIMITED,
            true,
        ),
        (
            "insufficient_quota",
            AgentIntegrationErrorCode::RATE_LIMITED,
            true,
        ),
        ("timeout_error", AgentIntegrationErrorCode::TIMEOUT, true),
        (
            "server_error",
            AgentIntegrationErrorCode::PROVIDER_FAILURE,
            true,
        ),
    ] {
        let failure = json!({"error":{"message":"Synthetic upstream text","code":code}});
        for reply in [Reply::json(failure.clone()), completed([failure.clone()])] {
            let error =
                crate::errors::classify_direct_integration_error(query(reply).await.unwrap_err());
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(error.code, expected, "{code}");
            assert_eq!(error.retryable, retryable, "{code}");
        }
    }
}

#[tokio::test]
async fn sanitized_http_failures_are_classified_by_status() {
    use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};

    for (status, expected) in [
        ("403 Forbidden", AgentIntegrationErrorCode::AUTH_REQUIRED),
        (
            "429 Too Many Requests",
            AgentIntegrationErrorCode::RATE_LIMITED,
        ),
        (
            "503 Service Unavailable",
            AgentIntegrationErrorCode::UNAVAILABLE,
        ),
        ("504 Gateway Timeout", AgentIntegrationErrorCode::TIMEOUT),
        (
            "500 Internal Server Error",
            AgentIntegrationErrorCode::PROVIDER_FAILURE,
        ),
    ] {
        let reply = Reply::raw(status, "text/plain", "synthetic upstream text".to_owned());
        let error =
            crate::errors::classify_direct_integration_error(query(reply).await.unwrap_err());
        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(error.code, expected, "{status}");
    }
}

#[tokio::test]
async fn provider_failures_never_echo_credential_material() {
    const CANARY: &str = "sk-synthetic-direct-canary-4b90";
    let echoed = json!({"error":{"message":format!("Incorrect API key provided: {CANARY}"),"type":"invalid_request_error","code":"invalid_api_key"}});
    for (reply, expected) in [
        (
            Reply::raw("401 Unauthorized", "application/json", echoed.to_string()),
            "Direct (Chat Completions) API error 401 (invalid_api_key)",
        ),
        (
            Reply::raw(
                "401 Unauthorized",
                "text/plain",
                format!("Authorization: Bearer {CANARY}"),
            ),
            "Direct (Chat Completions) API error 401",
        ),
        (
            Reply::json(echoed.clone()),
            "Direct (Chat Completions) response error (invalid_api_key)",
        ),
        (
            completed([echoed.clone()]),
            "Direct (Chat Completions) stream error (invalid_api_key)",
        ),
    ] {
        let message = query(reply).await.unwrap_err().to_string();
        assert_eq!(message, expected);
        assert!(!message.contains(CANARY));
    }
}
