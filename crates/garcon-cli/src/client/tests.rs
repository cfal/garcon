use garcon_contract::{
    chat_order_contracts::SetChatPinnedRequest,
    chat_parent_contracts::SetChatParentRequest,
    chat_row_contracts::{AddChatRowRequest, AddChatRowResponse},
    chat_search::ChatSearchRequest,
    chat_tags_contracts::SetChatTagsRequest,
    cli_presentation::CliPresentation,
    native_session_lookup::{NativeSessionLookupRequest, NativeSessionLookupResponse},
    strict_json,
    workspace_reads::ListChatsRequest,
};
use garcon_ipc::Generation;
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::errors::{CliErrorPhase, CliExitCode};

use super::{
    GarconClientError, decode_response_json,
    fake_runtime::{CHAT_ID, FakeRuntime, Reply, failure},
};

fn catalog_request() -> ListChatsRequest {
    ListChatsRequest {
        filter: None,
        limit: 1,
        offset: 0,
    }
}

#[tokio::test]
async fn reports_an_http_error_with_its_code_phase_and_exit_status() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::error(404, "SESSION_NOT_FOUND", "Chat not found")],
            client.chat_catalog(&catalog_request(), None),
        )
        .await;
    let Err(GarconClientError::Http(error)) = result else {
        panic!("expected an HTTP error, got {result:?}");
    };
    assert_eq!(error.status, 404);
    assert_eq!(error.error_code.as_deref(), Some("SESSION_NOT_FOUND"));
    assert_eq!(error.response_error.as_deref(), Some("Chat not found"));
    assert!(!error.retryable);
    assert_eq!(error.diagnostic.phase, CliErrorPhase::ChatDiscovery);
    assert_eq!(
        error.diagnostic.message,
        "Chat not found (HTTP 404, SESSION_NOT_FOUND)"
    );
    assert_eq!(error.diagnostic.exit_code, CliExitCode::InvalidArguments);
}

#[tokio::test]
async fn reports_an_http_error_without_a_body_as_a_retryable_connection_failure() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::text(500, "")],
            client.chat_catalog(&catalog_request(), None),
        )
        .await;
    let Err(GarconClientError::Http(error)) = result else {
        panic!("expected an HTTP error, got {result:?}");
    };
    assert!(error.retryable);
    assert_eq!(error.error_code, None);
    assert_eq!(
        error.diagnostic.message,
        "Garcon server returned HTTP 500 (HTTP 500)"
    );
    assert_eq!(error.diagnostic.exit_code, CliExitCode::ConnectionFailure);
}

#[tokio::test]
async fn reports_refused_authority_in_the_authentication_phase() {
    for status in [401, 403] {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let (result, _) = runtime
            .serve(
                [Reply::error(status, "CLI_FORBIDDEN", "Denied")],
                client.chat_catalog(&catalog_request(), None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Authentication,
                format!("Denied (HTTP {status}, CLI_FORBIDDEN)"),
                CliExitCode::ConnectionFailure
            )
        );
    }
}

#[tokio::test]
async fn reads_retry_after_as_bounded_milliseconds() {
    for (header, expected) in [
        ("2", 2_000),
        ("0.25", 250),
        ("10", 5_000),
        ("Thu, 01 Jan 1970 00:00:00 GMT", 0),
    ] {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let (result, _) = runtime
            .serve(
                [Reply::error(503, "SERVICE_BUSY", "Busy").with_header("retry-after", header)],
                client.chat_catalog(&catalog_request(), None),
            )
            .await;
        let Err(GarconClientError::Http(error)) = result else {
            panic!("expected an HTTP error, got {result:?}");
        };
        assert_eq!(error.retry_after_ms, Some(expected), "{header}");
    }
}

#[tokio::test]
async fn reports_an_unknown_outcome_as_a_transport_failure() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::error(
                502,
                "CLI_OUTCOME_UNKNOWN",
                "Delivery is unknown",
            )],
            client.chat_catalog(&catalog_request(), None),
        )
        .await;
    assert!(matches!(&result, Err(GarconClientError::Transport(_))));
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatDiscovery,
            "Delivery is unknown".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn refuses_a_success_body_that_is_not_json() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::text(200, "not json")],
            client.chat_catalog(&catalog_request(), None),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatDiscovery,
            "server returned invalid JSON".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn preserves_the_invalid_json_diagnostic_for_typed_reads() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = NativeSessionLookupRequest {
        native_session_id: "synthetic-session".into(),
        executor_id: None,
        agent: None,
    };
    for (body, expected) in [
        ("null", "server returned invalid JSON"),
        (
            r#"{"chatId":true} trailing"#,
            "server returned invalid JSON",
        ),
        (
            r#"{"chatId":true}"#,
            "server returned an invalid native session lookup response",
        ),
    ] {
        let (result, _) = runtime
            .serve(
                [Reply::text(200, body)],
                client.lookup_native_session(&request, None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::NativeSessionLookup,
                expected.into(),
                CliExitCode::ConnectionFailure
            ),
        );
    }
}

#[tokio::test]
async fn reports_a_lost_response_as_unconfirmed() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::hang_up()],
            client.chat_catalog(&catalog_request(), None),
        )
        .await;
    assert_eq!(requests.len(), 1);
    assert!(matches!(&result, Err(GarconClientError::Transport(_))));
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatDiscovery,
            "no confirmed response from the Garcon server".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn sends_nothing_after_cancellation() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let signal = CancellationToken::new();
    signal.cancel();
    let (result, requests) = runtime
        .serve([], client.chat_catalog(&catalog_request(), Some(&signal)))
        .await;
    assert!(requests.is_empty());
    assert!(matches!(&result, Err(GarconClientError::BeforeDispatch(_))));
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatDiscovery,
            "terminal interrupted".into(),
            CliExitCode::Interrupted
        )
    );
}

#[tokio::test]
async fn sends_nothing_to_a_replaced_endpoint() {
    let mut runtime = FakeRuntime::start().await;
    let mut client = runtime.client().await;
    client.generation = Generation::new_v4();
    let (result, requests) = runtime
        .serve([], client.chat_catalog(&catalog_request(), None))
        .await;
    assert!(requests.is_empty());
    let error = result.unwrap_err();
    assert!(error.is_generation_mismatch());
    assert!(!error.is_retryable_before_dispatch());
    assert_eq!(error.diagnostic().exit_code, CliExitCode::ConnectionFailure);
}

#[tokio::test]
async fn treats_a_changed_controller_as_a_generation_mismatch() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::json(
                409,
                json!({ "error": "Changed", "errorCode": "CLI_CONTROLLER_CHANGED" }),
            )],
            client.chat_catalog(&catalog_request(), None),
        )
        .await;
    assert!(result.unwrap_err().is_generation_mismatch());
}

#[tokio::test]
async fn malformed_tag_recovery_does_not_submit_a_write() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = SetChatTagsRequest {
        chat_id: "1000000000000001".into(),
        tags: vec!["review".into()],
    };
    let (result, requests) = runtime
        .serve(
            [Reply::json(
                200,
                json!({"success":true,"chatId":request.chat_id,"tags":["NOT-canonical"]}),
            )],
            client.set_chat_tags(&request, None),
        )
        .await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Submission,
            "server returned an invalid tag recovery response".into(),
            CliExitCode::ConnectionFailure,
        )
    );
}

#[tokio::test]
async fn clearing_a_parent_requires_an_explicit_null_in_the_response() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = SetChatParentRequest {
        chat_id: "1000000000000001".parse().unwrap(),
        parent_chat_id: None,
    };
    let (result, requests) = runtime
        .serve(
            [Reply::json(
                200,
                json!({"success":true,"chatId":request.chat_id,"changed":false}),
            )],
            client.set_chat_parent(&request, None),
        )
        .await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].body,
        json!({"chatId":"1000000000000001","parentChatId":null})
    );
    let error = result.unwrap_err();
    assert!(
        error
            .diagnostic()
            .message
            .starts_with("mutation outcome is unknown")
    );
    assert_eq!(error.diagnostic().exit_code, CliExitCode::ConnectionFailure);
}

#[tokio::test]
async fn rejects_typed_search_responses_with_a_mismatched_query_or_cursor() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request: ChatSearchRequest = serde_json::from_value(json!({"query":"review"})).unwrap();
    let page = json!({
        "query":"review", "mode":"page", "snippetLimit":3, "results":[],
        "page":{"offset":0, "limit":20, "total":0, "hasMore":false, "nextOffset":null},
        "index":{
            "indexedChatCount":0, "pendingChatCount":0, "failedChatCount":0,
            "unindexedChatCount":0, "unsupportedChatCount":0,
            "resultsTruncated":false, "failedChats":[], "failedChatsOmittedCount":0
        },
        "removedStaleResultCount":0
    });
    for (field, replacement) in [
        ("/query", json!("other")),
        ("/page/nextOffset", json!(1)),
        ("/index/indexedChatCount", json!(9_007_199_254_740_992_u64)),
    ] {
        let mut malformed = page.clone();
        *malformed.pointer_mut(field).unwrap() = replacement;
        let (result, _) = runtime
            .serve(
                [Reply::json(200, malformed)],
                client.search_chats(&request, None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::ChatSearch,
                "server returned an invalid search response".into(),
                CliExitCode::ConnectionFailure,
            ),
            "{field}",
        );
    }
}
fn invalid_native_lookup() -> crate::errors::CliError {
    crate::errors::CliError::new(
        CliErrorPhase::NativeSessionLookup,
        "server returned an invalid native session lookup response",
        CliExitCode::ConnectionFailure,
    )
}

fn add_row_body(presentation: serde_json::Value) -> String {
    json!({
        "success": true,
        "commandType": "chat-row-add",
        "clientRequestId": "request-1",
        "clientMessageId": "message-1",
        "chatId": "1787000000000000",
        "transcriptViewId": "view-1",
        "ordinal": 7,
        "presentation": presentation,
        "format": "markdown",
        "disclosure": "collapsed",
        "status": "appended",
        "timestamp": "2026-08-18T00:00:00.000Z"
    })
    .to_string()
}

#[test]
fn strict_response_decode_preserves_last_duplicate_keys() {
    for (text, expected) in [
        (
            r#"{"chatId":"1783725900000200","chatId":"1783725900000201"}"#,
            "1783725900000201",
        ),
        (
            r#"{"chatId":"1783725900000201","chatId":"1783725900000200"}"#,
            "1783725900000200",
        ),
    ] {
        let response: NativeSessionLookupResponse =
            decode_response_json(text, invalid_native_lookup()).unwrap();
        assert_eq!(response.chat_id.as_str(), expected);
    }
    let error = decode_response_json::<NativeSessionLookupResponse>(
        r#"{"chatId":"1783725900000200","chatId":null}"#,
        invalid_native_lookup(),
    )
    .unwrap_err();
    assert_eq!(
        error.message,
        "server returned an invalid native session lookup response"
    );

    let response: garcon_contract::chat_parent_contracts::SetChatParentResponse =
        decode_response_json(
            r#"{"success":true,"chatId":"1783725900000200","parentChatId":"1783725900000201","parentChatId":null,"changed":false}"#,
            invalid_native_lookup(),
        )
        .unwrap();
    assert_eq!(response.parent_chat_id, None);

    let duplicated = add_row_body(json!({"style": "info"})).replacen(
        "\"presentation\":",
        "\"presentation\":{\"style\":\"notice\"},\"presentation\":",
        1,
    );
    let response: AddChatRowResponse =
        decode_response_json(&duplicated, invalid_native_lookup()).unwrap();
    assert_eq!(response.presentation, CliPresentation::Info);

    let duplicated = add_row_body(json!({"style": "info"})).replacen(
        "\"format\":\"markdown\"",
        "\"format\":\"html\",\"format\":\"markdown\"",
        1,
    );
    let response: AddChatRowResponse =
        decode_response_json(&duplicated, invalid_native_lookup()).unwrap();
    assert_eq!(
        response.format,
        garcon_contract::cli_presentation::CliRowFormat::Markdown
    );

    let duplicated = add_row_body(json!({"style": "info"})).replacen(
        "\"ordinal\":7",
        "\"ordinal\":0,\"ordinal\":7",
        1,
    );
    let response: AddChatRowResponse =
        decode_response_json(&duplicated, invalid_native_lookup()).unwrap();
    assert_eq!(response.ordinal, 7);

    for duplicated in [
        add_row_body(json!({"style": "info"}))
            .replacen("\"ordinal\":7", "\"ordinal\":7,\"ordinal\":0", 1),
        add_row_body(json!({"style": "info"}))
            .replacen("\"format\":\"markdown\"", "\"format\":\"markdown\",\"format\":\"html\"", 1),
        add_row_body(json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd"}}))
            .replacen(
                "\"customStyle\":{\"lightAccent\":\"#7c3aed\",\"darkAccent\":\"#c4b5fd\"}",
                "\"customStyle\":{\"lightAccent\":\"#7c3aed\",\"darkAccent\":\"#c4b5fd\"},\"customStyle\":null",
                1,
            ),
    ] {
        let error = decode_response_json::<AddChatRowResponse>(&duplicated, invalid_native_lookup())
            .unwrap_err();
        assert_eq!(error.message, "server returned an invalid native session lookup response");
    }
}

#[test]
fn strict_response_decode_keeps_invalid_json_and_schema_diagnostics() {
    for text in ["not json", "null"] {
        let error =
            decode_response_json::<NativeSessionLookupResponse>(text, invalid_native_lookup())
                .unwrap_err();
        assert_eq!(error.phase, CliErrorPhase::NativeSessionLookup);
        assert_eq!(error.message, "server returned invalid JSON");
        assert_eq!(error.exit_code, CliExitCode::ConnectionFailure);
    }
    let error = decode_response_json::<NativeSessionLookupResponse>("[]", invalid_native_lookup())
        .unwrap_err();
    assert_eq!(
        error.message,
        "server returned an invalid native session lookup response"
    );
    assert!(error.cause.is_some());

    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum Unsupported {
        Boolean(bool),
    }

    let result = decode_response_json::<Unsupported>("true", invalid_native_lookup());
    if let Ok(Unsupported::Boolean(value)) = &result {
        panic!("an unsupported shape was accepted as {value}");
    }
    let error = result.unwrap_err();
    assert_eq!(
        error.message,
        "server returned an invalid native session lookup response"
    );
    let cause = error
        .cause
        .as_deref()
        .and_then(|cause| cause.downcast_ref::<strict_json::StrictJsonError>())
        .unwrap();
    assert!(cause.is_unsupported_shape());
}

#[test]
fn strict_response_decode_drops_deep_values_on_small_stacks() {
    let nested = format!("{}0{}", "[".repeat(400), "]".repeat(400));
    for (chat_id, expected) in [
        ("\"1783725900000200\"", "1783725900000200".to_owned()),
        (
            "null",
            "server returned an invalid native session lookup response".to_owned(),
        ),
    ] {
        let body = format!("{{\"chatId\":{chat_id},\"extra\":{nested}}}");
        let joined = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                match decode_response_json::<NativeSessionLookupResponse>(
                    &body,
                    invalid_native_lookup(),
                ) {
                    Ok(response) => response.chat_id.to_string(),
                    Err(error) => error.message,
                }
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(joined, expected);
    }
}

#[tokio::test]
async fn strict_response_methods_reject_array_and_object_forms_without_retry() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = SetChatPinnedRequest {
        chat_id: CHAT_ID.into(),
        is_pinned: true,
    };
    let body = json!([true, CHAT_ID, "pinned", true, false, false]);
    let (result, requests) = runtime
        .serve([Reply::ok(body)], client.set_chat_pinned(&request, None))
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Submission,
            "mutation outcome is unknown; inspect the current value or operation status before retrying. No automatic retry was made.".into(),
            CliExitCode::ConnectionFailure,
        )
    );
    assert_eq!(requests.len(), 1);

    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let body = json!({
        "version": 1,
        "phase": "ready",
        "chats": [3, 1, 1, 0, 1],
        "queuedJobs": 0,
        "resync": null,
        "backlogRows": 0,
        "activeChat": null,
        "lastErrorCode": null,
        "updatedAt": "2026-09-08T00:00:00.000Z",
        "queryStats": {
            "served": 4, "timedOut": 1, "rejectedBusy": 2, "p50Ms": 10, "p95Ms": 20, "maxMs": 30,
            "admissionP50Ms": 1, "admissionP95Ms": 2, "admissionMaxMs": 3,
            "totalP50Ms": 11, "totalP95Ms": 22, "totalMaxMs": 33
        }
    });
    let (result, requests) = runtime
        .serve([Reply::ok(body)], client.get_transcript_search_status(None))
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatSearch,
            "server returned an invalid transcript search status".into(),
            CliExitCode::ConnectionFailure,
        )
    );
    assert_eq!(requests.len(), 1);

    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request: ChatSearchRequest = serde_json::from_value(json!({"query": "review"})).unwrap();
    let mut body = json!({
        "query": "review",
        "mode": "page",
        "snippetLimit": 3,
        "results": [],
        "page": {"offset": 0, "limit": 20, "total": 0, "hasMore": false, "nextOffset": null},
        "index": {
            "indexedChatCount": 0, "pendingChatCount": 0, "failedChatCount": 0,
            "unindexedChatCount": 0, "unsupportedChatCount": 0,
            "resultsTruncated": false, "failedChats": [], "failedChatsOmittedCount": 0
        },
        "removedStaleResultCount": 0
    });
    body["mode"] = json!({"page": null});
    let (result, requests) = runtime
        .serve([Reply::ok(body)], client.search_chats(&request, None))
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatSearch,
            "server returned an invalid search response".into(),
            CliExitCode::ConnectionFailure,
        )
    );
    assert_eq!(requests.len(), 1);
}

fn add_row_request() -> AddChatRowRequest {
    AddChatRowRequest::decode(&json!({
        "clientRequestId": "request-1",
        "clientMessageId": "message-1",
        "chatId": "1787000000000000",
        "transcriptViewId": "view-1",
        "presentation": {"style": "info"},
        "format": "markdown",
        "disclosure": "collapsed",
        "content": "Deployed"
    }))
    .unwrap()
}

#[tokio::test]
async fn strict_add_row_rejection_exhausts_correlated_recovery() {
    let request = add_row_request();
    let body = add_row_body(json!(["info"]));
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let replies = (0..3).map(|_| Reply::text(200, &body)).collect::<Vec<_>>();
    let (result, requests) = runtime
        .serve(replies, client.add_chat_row(&request, None))
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::TransportRecovery,
            "the add-row command for chat 1787000000000000 may still be running in Garcon; exact submission recovery was exhausted".into(),
            CliExitCode::ConnectionFailure,
        )
    );
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|sent| sent.body == requests[0].body));
}

#[tokio::test]
async fn client_chat_ids_advance_through_clock_reversal_without_affecting_other_clients() {
    let runtime = FakeRuntime::start().await;
    let first = runtime.client().await;
    let second = runtime.client().await;
    let ahead = 8_000_000_000_000.0;
    first
        .chat_ids
        .borrow_mut()
        .create(Some(ahead), &garcon_js::SystemClock)
        .unwrap();
    assert_eq!(first.create_chat_id().unwrap().as_str(), "8000000000000001");
    assert!(second.create_chat_id().unwrap().as_str() < "8000000000000000");
}

#[tokio::test]
async fn malformed_error_fields_do_not_discard_valid_siblings() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    for (body, code, detail, retry) in [
        (
            json!({"errorCode": [], "error": "busy", "retryable": false}),
            None,
            Some("busy"),
            false,
        ),
        (
            json!({"errorCode":"BUSY", "error":{}, "retryable":"false"}),
            Some("BUSY"),
            None,
            true,
        ),
        (json!(["busy", "BUSY", false]), None, None, true),
    ] {
        let (result, _) = runtime
            .serve(
                [Reply::json(503, body)],
                client.chat_catalog(&catalog_request(), None),
            )
            .await;
        let Err(GarconClientError::Http(error)) = result else {
            panic!("expected HTTP error");
        };
        assert_eq!(error.error_code.as_deref(), code);
        assert_eq!(error.response_error.as_deref(), detail);
        assert_eq!(error.retryable, retry);
    }
}
