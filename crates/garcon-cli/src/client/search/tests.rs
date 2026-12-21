use garcon_contract::{
    chat_search::{ChatSearchRequest, TranscriptSearchPhase},
    native_session_lookup::NativeSessionLookupRequest,
    workspace_reads::{CHAT_SEARCH_PAGE_PATH, SearchTranscriptsRequest},
};
use http::Method;
use serde_json::{Value, json};

use crate::{
    client::fake_runtime::{CHAT_ID, FakeRuntime, Reply, amended, failure},
    errors::{CliErrorPhase, CliExitCode},
};

const FAILED_CHAT_ID: &str = "1785337200000000";
const UNKNOWN_OUTCOME: &str = "mutation outcome is unknown; inspect the current value or operation status before retrying. No automatic retry was made.";

fn search_status() -> Value {
    json!({
        "version": 1,
        "phase": "ready",
        "chats": {"total": 3, "indexed": 2, "pending": 0, "failed": 1, "unindexed": 0},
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
    })
}

fn search_request() -> ChatSearchRequest {
    serde_json::from_value(json!({"query": "needle"})).unwrap()
}

fn search_page() -> Value {
    json!({
        "query": "needle",
        "mode": "page",
        "snippetLimit": 3,
        "results": [{
            "chatId": CHAT_ID,
            "transcriptViewId": "view-1",
            "score": 1.25,
            "matchedMessageCount": 2,
            "snippets": [{
                "ordinal": 84,
                "role": "assistant",
                "timestamp": "2026-09-07T00:00:00.000Z",
                "text": "the needle"
            }]
        }],
        "page": {"offset": 0, "limit": 20, "total": 1, "hasMore": false, "nextOffset": null},
        "index": {
            "indexedChatCount": 1, "pendingChatCount": 0, "failedChatCount": 1,
            "unindexedChatCount": 0, "unsupportedChatCount": 0, "resultsTruncated": false,
            "failedChats": [{
                "chatId": FAILED_CHAT_ID,
                "transcriptViewId": "view-9",
                "stage": "indexing",
                "errorCode": "SEARCH_ROW_INVALID",
                "indexedThroughOrdinal": 2,
                "targetThroughOrdinal": 3,
                "recovery": "index-retry"
            }],
            "failedChatsOmittedCount": 0
        },
        "removedStaleResultCount": 0
    })
}

#[tokio::test]
async fn reads_a_transcript_search_status_only_from_a_canonical_body() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::ok(search_status())],
            client.get_transcript_search_status(None),
        )
        .await;
    let status = result.unwrap();
    assert_eq!(status.status.phase, TranscriptSearchPhase::Ready);
    assert_eq!(status.query_stats.served, 4);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::GET);
    assert_eq!(requests[0].path(), "/api/v1/chats/search/status");
    let invalid = "server returned an invalid transcript search status";
    for (member, replacement) in [
        ("/version", Some(json!(0))),
        ("/version", None),
        ("/phase", Some(json!("unknown"))),
        ("/chats/indexed", Some(json!(1))),
        ("/chats/extra", Some(json!(1))),
        ("/chats/total", None),
        (
            "/resync",
            Some(json!({"completedChats": 4, "totalChats": 3})),
        ),
        (
            "/resync",
            Some(json!({"completedChats": 1, "totalChats": 3, "extra": 0})),
        ),
        ("/resync", None),
        ("/activeChat", Some(json!({"position": 6, "total": 5}))),
        ("/activeChat", None),
        ("/lastErrorCode", Some(json!("invalid code"))),
        ("/lastErrorCode", Some(json!(""))),
        ("/lastErrorCode", None),
        ("/updatedAt", Some(json!("2026-09-08"))),
        ("/updatedAt", Some(json!("2026-09-08T01:00:00.000+01:00"))),
        ("/queryStats/served", Some(json!(-1))),
        ("/queryStats/p50Ms", Some(json!(9_007_199_254_740_992_u64))),
        ("/queryStats/extra", Some(json!(1))),
        ("/queryStats/totalMaxMs", None),
        ("/queuedJobs", Some(json!(1.5))),
        ("/extra", Some(json!(true))),
    ] {
        let body = amended(&search_status(), member, replacement);
        let (result, requests) = runtime
            .serve([Reply::ok(body)], client.get_transcript_search_status(None))
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::ChatSearch,
                invalid.into(),
                CliExitCode::ConnectionFailure,
            ),
            "{member}"
        );
        assert_eq!(requests.len(), 1, "{member}");
    }
    let (result, _) = runtime
        .serve(
            [Reply::ok(json!([]))],
            client.get_transcript_search_status(None),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatSearch,
            invalid.into(),
            CliExitCode::ConnectionFailure,
        )
    );
}

#[tokio::test]
async fn reports_an_unconfirmed_rebuild_once_as_an_unknown_outcome() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let accepted = json!({"success": true, "status": search_status()});
    let (result, requests) = runtime
        .serve(
            [Reply::ok(accepted.clone())],
            client.rebuild_transcript_search(None),
        )
        .await;
    assert!(result.unwrap().success);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::POST);
    assert_eq!(requests[0].path(), "/api/v1/chats/search/rebuild");
    for (member, replacement) in [
        ("/success", Some(json!(false))),
        ("/success", None),
        ("/success", Some(json!("true"))),
        ("/status", None),
        ("/status", Some(json!(null))),
        ("/status/version", Some(json!(0))),
        ("/status/phase", Some(json!("unknown"))),
        ("/status/updatedAt", Some(json!(""))),
        ("/status/queryStats/served", Some(json!(-1))),
        ("/status/extra", Some(json!(0))),
        ("/extra", Some(json!(0))),
    ] {
        let body = amended(&accepted, member, replacement);
        let (result, requests) = runtime
            .serve([Reply::ok(body)], client.rebuild_transcript_search(None))
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::ChatSearch,
                UNKNOWN_OUTCOME.into(),
                CliExitCode::ConnectionFailure,
            ),
            "{member}"
        );
        assert_eq!(requests.len(), 1, "{member}");
    }
    let (result, requests) = runtime
        .serve(
            [Reply::ok(json!("accepted"))],
            client.rebuild_transcript_search(None),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatSearch,
            UNKNOWN_OUTCOME.into(),
            CliExitCode::ConnectionFailure,
        )
    );
    assert_eq!(requests.len(), 1);
}

#[tokio::test]
async fn filtered_search_validates_the_page_against_its_index_request() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request: SearchTranscriptsRequest = serde_json::from_value(json!({
        "query": "needle", "sort": "activity", "limit": 20, "offset": 0, "snippetLimit": 3
    }))
    .unwrap();
    let mut reply = json!({"search": search_page(), "candidateChatCount": 1, "metadata": []});
    let (result, requests) = runtime
        .serve(
            [Reply::ok(reply.clone())],
            client.search_transcripts(&request, None),
        )
        .await;
    assert_eq!(result.unwrap().candidate_chat_count, 1);
    assert_eq!(requests[0].path(), CHAT_SEARCH_PAGE_PATH);
    reply["search"]["query"] = json!("other");
    let (result, requests) = runtime
        .serve(
            [Reply::ok(reply)],
            client.search_transcripts(&request, None),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatSearch,
            "server returned an invalid filtered search page".into(),
            CliExitCode::ConnectionFailure,
        )
    );
    assert_eq!(requests.len(), 1);
}

#[tokio::test]
async fn accepts_a_search_page_only_when_it_confirms_the_request() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = search_request();
    let (result, requests) = runtime
        .serve(
            [Reply::ok(search_page())],
            client.search_chats(&request, None),
        )
        .await;
    let page = result.unwrap();
    assert_eq!(page.results.len(), 1);
    assert_eq!(page.index.failed_chats.len(), 1);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::POST);
    assert_eq!(requests[0].path(), "/api/v1/chats/search");
    assert_eq!(requests[0].body, serde_json::to_value(&request).unwrap());
    let invalid = "server returned an invalid search response";
    for (member, replacement) in [
        ("/mode", Some(json!("prefix"))),
        ("/snippetLimit", Some(json!(4))),
        ("/page/limit", Some(json!(0))),
        ("/page/limit", Some(json!(21))),
        ("/page/total", Some(json!(0))),
        ("/page/hasMore", Some(json!(true))),
        ("/removedStaleResultCount", Some(json!(20))),
        ("/results", None),
        ("/results/0/chatId", Some(json!(""))),
        ("/results/0/transcriptViewId", None),
        ("/results/0/score", Some(json!("1.25"))),
        ("/results/0/snippets/0/ordinal", Some(json!(0))),
        ("/results/0/snippets/0/ordinal", None),
        ("/results/0/snippets/0/role", Some(json!(["assistant"]))),
        ("/results/0/snippets/0/role", Some(json!([["assistant"]]))),
        (
            "/results/0/snippets/0/role",
            Some(json!({"toString": null})),
        ),
        ("/results/0/snippets/0/timestamp", None),
        ("/index/failedChatCount", Some(json!(2))),
        ("/index/failedChats", None),
        (
            "/index/failedChats/0/chatId",
            Some(json!("178533720000000")),
        ),
        ("/index/failedChats/0/transcriptViewId", None),
        ("/index/failedChats/0/stage", Some(json!("provider"))),
        ("/index/failedChats/0/errorCode", Some(json!("not bounded"))),
        ("/index/failedChats/0/targetThroughOrdinal", Some(json!(1))),
        (
            "/index/indexedChatCount",
            Some(json!(9_007_199_254_740_992_u64)),
        ),
    ] {
        let body = amended(&search_page(), member, replacement);
        let (result, requests) = runtime
            .serve([Reply::ok(body)], client.search_chats(&request, None))
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::ChatSearch,
                invalid.into(),
                CliExitCode::ConnectionFailure,
            ),
            "{member}"
        );
        assert_eq!(requests.len(), 1, "{member}");
    }
    let (result, _) = runtime
        .serve([Reply::ok(json!([]))], client.search_chats(&request, None))
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatSearch,
            invalid.into(),
            CliExitCode::ConnectionFailure,
        )
    );
}

#[tokio::test]
async fn reads_a_native_session_lookup_only_from_a_body_with_a_chat_id() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = NativeSessionLookupRequest {
        native_session_id: "synthetic-session".into(),
        executor_id: None,
        agent: None,
    };
    let (result, requests) = runtime
        .serve(
            [Reply::ok(json!({"chatId": CHAT_ID, "extra": true}))],
            client.lookup_native_session(&request, None),
        )
        .await;
    assert_eq!(result.unwrap().as_str(), CHAT_ID);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::POST);
    assert_eq!(requests[0].path(), "/api/v1/chats/lookup-native-session");
    assert_eq!(
        requests[0].body,
        json!({"executorId": "local", "nativeSessionId": "synthetic-session"})
    );
    let invalid = "server returned an invalid native session lookup response";
    for body in [
        json!([]),
        json!({}),
        json!({"nativeSessionId": CHAT_ID}),
        json!({"chatId": "123"}),
        json!({"chatId": ""}),
        json!({"chatId": " 1785337200123456"}),
        json!({"chatId": 1785337200123456_u64}),
        json!({"chatId": true}),
        json!({"chatId": [CHAT_ID]}),
    ] {
        let (result, requests) = runtime
            .serve(
                [Reply::ok(body.clone())],
                client.lookup_native_session(&request, None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::NativeSessionLookup,
                invalid.into(),
                CliExitCode::ConnectionFailure,
            ),
            "{body}"
        );
        assert_eq!(requests.len(), 1, "{body}");
    }
}

#[tokio::test]
async fn search_settings_require_success_and_the_requested_value_without_retrying() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let settings = json!({"version":1,"features":{"transcriptSearch":{"enabled":true}}});
    let accepted = json!({"success":true,"settings":settings,"extra":true});
    let (result, requests) = runtime
        .serve(
            [Reply::ok(accepted.clone())],
            client.set_transcript_search_enabled(true, None),
        )
        .await;
    assert!(result.unwrap().features.transcript_search.enabled);
    assert_eq!(requests.len(), 1);
    for invalid in [
        amended(&accepted, "/success", Some(json!(false))),
        amended(&accepted, "/success", None),
        amended(&accepted, "/settings", None),
        amended(
            &accepted,
            "/settings/features/transcriptSearch/enabled",
            Some(json!(false)),
        ),
        json!([true, settings]),
    ] {
        let (result, requests) = runtime
            .serve(
                [Reply::ok(invalid)],
                client.set_transcript_search_enabled(true, None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::ChatSearch,
                UNKNOWN_OUTCOME.into(),
                CliExitCode::ConnectionFailure
            )
        );
        assert_eq!(requests.len(), 1);
    }
}
