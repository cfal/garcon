use garcon_base::errors::{SharedDiagnosticError, abort_error_with_message};
use garcon_outbound::provider_http::ProviderHttpEndpoint;
use serde_json::json;

use super::*;
use crate::{
    direct::{
        anthropic_compatible_chat_runtime::{
            AnthropicCompatibleChatProtocol, run_anthropic_compatible_single_query,
        },
        openai_compatible_chat_runtime::{
            OpenAiCompatibleChatProtocol, run_open_ai_compatible_single_query,
        },
        openai_compatible_responses_runtime::{
            OpenAiCompatibleResponsesProtocol, run_open_ai_responses_single_query,
        },
        test_http::{Reply, Wire},
    },
};

fn options() -> DirectSingleQueryOptions {
    DirectSingleQueryOptions {
        model: String::new(),
        thinking_mode: ThinkingMode::None,
        timeout_ms: None,
        signal: Default::default(),
    }
}

#[tokio::test(start_paused = true)]
async fn combines_a_caller_deadline_with_the_adapter_timeout_signal() {
    let controls = options();
    let mut query = std::pin::pin!(until_single_query_done(
        &controls,
        std::future::pending::<ExecutorResult<()>>()
    ));
    assert!(futures::poll!(&mut query).is_pending());
    controls
        .signal
        .abort(SharedDiagnosticError::from_diagnostic(
            abort_error_with_message("Caller deadline expired"),
        ));
    assert_eq!(
        query.await.unwrap_err().to_string(),
        "Caller deadline expired"
    );

    let controls = options();
    let start = tokio::time::Instant::now();
    let error = until_single_query_done(&controls, std::future::pending::<ExecutorResult<()>>())
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "The operation was aborted.");
    assert!((Duration::from_secs(30)..=Duration::from_millis(30_001)).contains(&start.elapsed()));
    assert!(!controls.signal.aborted());
}

#[tokio::test]
async fn keeps_direct_single_queries_alive_beyond_bun_client_idle_timeouts() {
    let silence = Duration::from_secs(9);
    let mut chat = Wire::start([Reply::raw(
        "200 OK",
        "text/event-stream",
        concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"chat\"}}]}\n\n",
            "data: [DONE]\n\n",
        ),
    )
    .after(silence)])
    .await;
    let mut anthropic = Wire::start([Reply::sse([
        json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"anthropic"}}),
        json!({"type":"message_stop"}),
    ])
    .after(silence)])
    .await;
    let mut responses = Wire::start([Reply::sse([
        json!({"type":"response.output_text.delta","delta":"responses"}),
        json!({"type":"response.completed","response":{"status":"completed"}}),
    ])
    .after(silence)])
    .await;
    let endpoint = |wire: &Wire| ProviderHttpEndpoint {
        runtime_label: "Synthetic direct".into(),
        default_model: "model".into(),
        base_url: wire.base_url.clone(),
        credential: None,
    };
    let chat_protocol = OpenAiCompatibleChatProtocol(endpoint(&chat));
    let anthropic_protocol = AnthropicCompatibleChatProtocol {
        endpoint: endpoint(&anthropic),
        max_tokens: None,
    };
    let responses_protocol = OpenAiCompatibleResponsesProtocol {
        endpoint: endpoint(&responses),
        endpoint_id: "endpoint".into(),
        endpoint_fingerprint: "a".repeat(64),
    };
    let (chat_answer, anthropic_answer, responses_answer) = tokio::join!(
        run_open_ai_compatible_single_query(&chat_protocol, "test".into(), options()),
        run_anthropic_compatible_single_query(&anthropic_protocol, "test".into(), options()),
        run_open_ai_responses_single_query(&responses_protocol, "test".into(), options()),
    );
    assert_eq!(chat_answer.unwrap(), "chat");
    assert_eq!(anthropic_answer.unwrap(), "anthropic");
    assert_eq!(responses_answer.unwrap(), "responses");
    for (wire, path) in [
        (&mut chat, "/chat/completions"),
        (&mut anthropic, "/v1/messages"),
        (&mut responses, "/responses"),
    ] {
        assert_eq!(wire.next().await.line, format!("POST {path} HTTP/1.1"));
        wire.assert_no_more_requests();
    }
}
