use garcon_contract::{
    chat_filter_query::parse_chat_search,
    chat_order_sort::{ChatOrderSortKey, compare_chat_order_newest_first},
    chat_search::{ChatSearchResult, compile_chat_search_query},
};
use http::Request;
use tokio::{sync::Notify, time::timeout};
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::{RequestBody, panic_child},
};

use super::*;

const SEARCH: &str = "/api/v1/chats/search";
const NAVIGATE: &str = "/api/v1/chats/search/navigate";
const STATUS: &str = "/api/v1/chats/search/status";
const REBUILD: &str = "/api/v1/chats/search/rebuild";

struct Wire {
    _root: tempfile::TempDir,
    routes: RouteMap<Route>,
}

impl Wire {
    async fn new(
        index: Option<Rc<dyn ChatSearchDep>>,
        maintenance: Option<Rc<dyn TranscriptSearchMaintenanceDep>>,
    ) -> Self {
        Self::with_metadata(index, maintenance, None).await
    }

    async fn with_metadata(
        index: Option<Rc<dyn ChatSearchDep>>,
        maintenance: Option<Rc<dyn TranscriptSearchMaintenanceDep>>,
        metadata: Option<SearchPreviews>,
    ) -> Self {
        let (_root, deps) = fixture_with_metadata(index, maintenance, metadata).await;
        Self {
            _root,
            routes: create_chat_search_routes(Rc::new(deps)),
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        value: Value,
        signal: CancellationToken,
    ) -> (StatusCode, Value) {
        let (status, _, body) = self.exchange(method, path, value, signal).await;
        let body = match body {
            Some(body) => garcon_js::json::from_slice(&body).unwrap(),
            None => Value::Null,
        };
        (status, body)
    }

    async fn exchange(
        &self,
        method: Method,
        path: &str,
        value: Value,
        signal: CancellationToken,
    ) -> (StatusCode, http::HeaderMap, Option<Vec<u8>>) {
        let url = Url::parse(&format!("http://localhost{path}")).unwrap();
        let request = Request::builder()
            .method(&method)
            .uri(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(serde_json::to_vec(&value).unwrap().into()),
                signal,
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &self.routes[path][&method],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let body = match reply.body() {
            RouteBody::Buffered(body) => body.as_ref().map(|body| body.to_vec()),
            _ => panic!("expected buffered reply"),
        };
        (reply.status(), reply.headers().clone(), body)
    }

    async fn search(&self, value: Value) -> (StatusCode, Value) {
        self.request(Method::POST, SEARCH, value, CancellationToken::new())
            .await
    }
}

fn ready() -> Rc<Index> {
    Rc::new(Index {
        state: "ready".into(),
        calls: RefCell::default(),
    })
}

#[derive(Default)]
struct Probe {
    entered: Notify,
    wait: bool,
    failure: Option<ErrorCode>,
    cause: RefCell<Option<CancellationToken>>,
    rebuild_calls: std::cell::Cell<usize>,
    unavailable: bool,
    rebuild_delay: Duration,
    page: Option<ChatSearchPage>,
}

#[async_trait(?Send)]
impl ChatSearchDep for Probe {
    fn validate_result_view(&self, _: &str, _: &str) -> ExecutorResult<bool> {
        unreachable!()
    }

    fn enabled(&self) -> bool {
        true
    }

    fn status(&self) -> TranscriptSearchStatusV1 {
        let mut status = current_search_status(None).status;
        status.phase = if self.rebuild_calls.get() == 0 {
            TranscriptSearchPhase::Ready
        } else {
            TranscriptSearchPhase::Rebuilding
        };
        status.chats.total = 2;
        status.chats.indexed = 1;
        status.chats.pending = 1;
        status.backlog_rows = 11;
        status
    }

    fn query_stats(&self) -> TranscriptSearchQueryStatsV1 {
        let mut stats = current_search_status(None).query_stats;
        stats.served = 7;
        stats.admission_max_ms = 9;
        stats
    }

    async fn search(
        &self,
        request: &NormalizedChatSearchRequest,
        candidates: &[String],
        signal: &CancellationToken,
    ) -> ExecutorResult<ChatSearchResponse> {
        if let Some(page) = &self.page {
            assert_eq!(candidates, &[B, A]);
            assert_eq!(request.offset, 50);
            assert_eq!(request.limit, Some(50));
            assert_eq!(request.sort, ChatSearchSort::Created);
            let mut response = search_reply(request);
            response.page = page.clone();
            return Ok(response);
        }
        assert_eq!(candidates, &[A, B]);
        assert!(!signal.is_cancelled());
        self.cause.replace(Some(signal.clone()));
        self.entered.notify_one();
        if self.wait {
            signal.cancelled().await;
            return Err(abort_error_with_message("request cancelled").into());
        }
        if let Some(code) = self.failure {
            return Err(DomainError::new(code, "Search is not ready", 503, true).into());
        }
        let mut reply = search_reply(request);
        reply.results.push(ChatSearchResult {
            chat_id: A.into(),
            transcript_view_id: "view-1".into(),
            score: Number(3.0),
            matched_message_count: 1,
            snippets: vec![],
        });
        reply.index.indexed_chat_count = 1;
        reply.index.pending_chat_count = 1;
        Ok(reply)
    }
}

#[async_trait(?Send)]
impl TranscriptSearchMaintenanceDep for Probe {
    async fn rebuild(&self) -> Result<(), SearchRebuildError> {
        self.rebuild_calls.set(self.rebuild_calls.get() + 1);
        if !self.rebuild_delay.is_zero() {
            tokio::time::sleep(self.rebuild_delay).await;
        }
        if self.unavailable {
            return Err(SearchRebuildError::Settings {
                code: "TRANSCRIPT_SEARCH_DISABLED",
                message: "Transcript search must be enabled before rebuilding the index".into(),
            });
        }
        Ok(())
    }
}

#[tokio::test]
async fn forwards_request_cancellation_to_transcript_search() {
    let index = Rc::new(Probe {
        wait: true,
        ..Default::default()
    });
    let wire = Wire::new(Some(index.clone()), None).await;
    let signal = CancellationToken::new();
    let cancel = async {
        index.entered.notified().await;
        assert!(!index.cause.borrow().as_ref().unwrap().is_cancelled());
        signal.cancel();
    };
    let (reply, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(
            wire.request(
                Method::POST,
                SEARCH,
                json!({"query":"needle"}),
                signal.clone()
            ),
            cancel
        )
    })
    .await
    .unwrap();
    assert_eq!(reply, (StatusCode::from_u16(499).unwrap(), Value::Null));
    assert!(index.cause.borrow().as_ref().unwrap().is_cancelled());
}

#[tokio::test]
async fn returns_a_quiet_client_closed_response_for_caller_cancellation() {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    let signal = CancellationToken::new();
    signal.cancel();
    assert_eq!(
        wire.request(Method::POST, SEARCH, json!({"query":"needle"}), signal)
            .await,
        (StatusCode::from_u16(499).unwrap(), Value::Null)
    );
    assert!(index.calls.borrow().is_empty());
}

#[tokio::test]
async fn retains_original_literal_spelling_after_http_trims_padded_browser_tokens() {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    let expected = &compile_chat_search_query("#K\u{130}-123", None).clauses[0];
    for query in [
        "\" #K\u{130}-123 \"",
        "\"#K\u{130}-123 \"",
        "foo \u{a0} #K\u{130}-123",
    ] {
        let parsed = parse_chat_search(query);
        let (status, body) = wire
            .search(json!({"query":query,"textTokens":parsed.text_tokens}))
            .await;
        assert_eq!(status, 200, "{body}");
        let calls = index.calls.borrow();
        let call = calls.last().unwrap();
        let tokens: Vec<String> = serde_json::from_value(call["textTokens"].clone()).unwrap();
        assert!(
            compile_chat_search_query(call["query"].as_str().unwrap(), Some(&tokens))
                .clauses
                .contains(expected)
        );
    }
}

async fn rejects_without_dispatch(body: Value, message: &str) {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    let (status, error) = wire.search(body).await;
    assert_eq!(status, 400, "{error}");
    assert_eq!(error["errorCode"], "VALIDATION_FAILED");
    assert_eq!(error["error"], message);
    assert!(index.calls.borrow().is_empty());
}

#[tokio::test]
async fn rejects_compiled_clause_overflow_before_dispatching_search() {
    let query: serde_json::Map<String, Value> = (0..9)
        .map(|i| (format!("key{i}"), json!(format!("value{i}"))))
        .collect();
    rejects_without_dispatch(
        json!({"query":Value::Object(query).to_string()}),
        "search must contain at most 16 terms",
    )
    .await;
}

#[tokio::test]
async fn rejects_compiled_utf_8_overflow_before_dispatching_search() {
    let token = "\u{754c}".repeat(1_023) + "?";
    rejects_without_dispatch(
        json!({"query":"","textTokens":vec![token;8]}),
        "search query is too large",
    )
    .await;
}

#[tokio::test]
async fn applies_the_same_searchable_term_limit_to_raw_and_browser_requests() {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    let query = "alpha - beta - gamma - delta - epsilon - zeta - eta - theta - iota";
    for input in [
        json!({"query":query}),
        json!({"query":query,"textTokens":parse_chat_search(query).text_tokens}),
    ] {
        let (status, body) = wire.search(input).await;
        assert_eq!(status, 200, "{body}");
    }
    assert_eq!(index.calls.borrow().len(), 2);
}

#[tokio::test]
async fn rejects_search_inputs_that_exceed_bounded_parsing_limits() {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    let mut malformed = vec![
        json!({"query":"x".repeat(4_097)}),
        json!({"textTokens":vec!["token";17]}),
        json!({"query":"needle","textTokens":vec!["";8_193]}),
        json!({"query":vec!["word";33].join(" ")}),
        json!({"textTokens":vec!["one two three";16]}),
        json!({"query":"needle","chatIds":vec![A;10_001]}),
        json!({"query":"needle","mode":"prefix","snippetLimit":1,"offset":1}),
        json!({"query":"needle","mode":"prefix","limit":500}),
        json!({"query":"needle","mode":"prefix","snippetLimit":1,"limit":501}),
    ];
    for (k, values) in [
        ("sort", vec![json!("oldest"), json!([])]),
        (
            "offset",
            vec![json!(-1), json!(1.5), json!("0"), json!(10_000)],
        ),
        (
            "limit",
            vec![json!(-1), json!(0), json!(1.5), json!("50"), json!(101)],
        ),
        ("mode", vec![json!("batch"), json!([])]),
        (
            "snippetLimit",
            vec![json!(0), json!(4), json!(1.5), json!("1")],
        ),
    ] {
        malformed.extend(
            values
                .into_iter()
                .map(|value| json!({"query":"needle",(k):value})),
        );
    }
    for input in malformed {
        let (status, error) = wire.search(input.clone()).await;
        assert_eq!(
            status,
            400,
            "unexpected response to {}: {error}",
            input
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert_eq!(error["errorCode"], "VALIDATION_FAILED");
    }
    assert!(index.calls.borrow().is_empty());
}

#[tokio::test]
async fn includes_chats_without_checking_project_path_availability() {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    assert_eq!(
        wire.search(json!({"query":"needle","chatIds":[A,B]}))
            .await
            .0,
        200
    );
    assert_eq!(index.calls.borrow()[0]["allowedChatIds"], json!([A, B]));
}

#[tokio::test]
async fn searches_all_visible_chats_when_chat_ids_is_omitted() {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    assert_eq!(wire.search(json!({"query":"needle"})).await.0, 200);
    let calls = index.calls.borrow();
    assert_eq!(calls[0]["allowedChatIds"], json!([A, B]));
    assert_eq!(calls[0]["sort"], "relevance");
    assert_eq!(calls[0]["offset"], 0);
}

#[tokio::test]
async fn orders_activity_search_candidates_by_recent_activity() {
    let index = ready();
    let wire = Wire::with_metadata(
        Some(index.clone()),
        None,
        Some(SearchPreviews([
            ("2026-01-01T00:00:00.000Z", "2026-01-02T00:00:00.000Z"),
            ("2026-01-01T00:00:00.000Z", "2026-07-01T00:00:00.000Z"),
        ])),
    )
    .await;
    assert_eq!(
        wire.search(json!({"query":"needle","sort":"activity"}))
            .await
            .0,
        200
    );
    assert_eq!(index.calls.borrow()[0]["allowedChatIds"], json!([B, A]));
}

#[tokio::test]
async fn matches_the_shared_time_comparator_for_decorated_server_ordering() {
    let times = [
        ("invalid", "2026-08-01T00:00:00.000Z"),
        ("2026-07-01T00:00:00.000Z", "2026-01-01T00:00:00.000Z"),
    ];
    let timestamps = [A, B]
        .into_iter()
        .zip(times)
        .map(|(id, (created_at, last_activity_at))| ChatOrderTimestamps {
            id: id.into(),
            created_at: Some(created_at.into()),
            last_activity_at: Some(last_activity_at.into()),
        })
        .collect::<Vec<_>>();
    let index = ready();
    let wire = Wire::with_metadata(Some(index.clone()), None, Some(SearchPreviews(times))).await;
    for sort in [ChatOrderSortKey::Activity, ChatOrderSortKey::Created] {
        let (status, body) = wire.search(json!({"query":"needle","sort":sort})).await;
        assert_eq!(status, 200, "{body}");
        let mut expected = timestamps.clone();
        let compare = compare_chat_order_newest_first(sort);
        expected.sort_by(|a, b| compare(a, b).total_cmp(&0.0).then_with(|| a.id.cmp(&b.id)));
        let calls = index.calls.borrow();
        assert_eq!(
            calls.last().unwrap()["allowedChatIds"],
            json!(expected.into_iter().map(|chat| chat.id).collect::<Vec<_>>())
        );
    }
}

#[tokio::test]
async fn orders_explicit_candidates_by_creation_time_and_preserves_page_metadata() {
    let page = ChatSearchPage {
        offset: 50,
        limit: 50,
        total: 80,
        has_more: true,
        next_offset: Some(75),
    };
    let index = Rc::new(Probe {
        page: Some(page),
        ..Default::default()
    });
    let wire = Wire::with_metadata(
        Some(index),
        None,
        Some(SearchPreviews([
            ("2026-01-01T00:00:00.000Z", "2026-01-02T00:00:00.000Z"),
            ("2026-07-01T00:00:00.000Z", "2026-07-01T00:00:00.000Z"),
        ])),
    )
    .await;
    let (status, body) = wire
        .search(json!({"query":"needle","chatIds":[A,"missing",B],
        "sort":"created","offset":50,"limit":50}))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["mode"], "page");
    assert_eq!(body["snippetLimit"], 3);
    assert_eq!(
        body["page"],
        json!({"offset":50,"limit":50,"total":80,"hasMore":true,"nextOffset":75})
    );
}

#[tokio::test]
async fn forwards_a_compact_bounded_prefix_projection() {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    let (status, body) = wire
        .search(json!({"query":"needle","mode":"prefix","offset":0,"limit":500,"snippetLimit":1}))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["mode"], "prefix");
    assert_eq!(body["snippetLimit"], 1);
    let calls = index.calls.borrow();
    let call = &calls[0];
    assert_eq!(call["mode"], "prefix");
    assert_eq!(call["offset"], 0);
    assert_eq!(call["limit"], 500);
    assert_eq!(call["snippetLimit"], 1);
}

#[tokio::test]
async fn returns_distinct_retryable_search_failures() {
    for code in [
        ErrorCode::SEARCH_TIMEOUT,
        ErrorCode::SEARCH_INDEX_UNAVAILABLE,
        ErrorCode::SEARCH_INDEX_BUSY,
    ] {
        let index = Rc::new(Probe {
            failure: Some(code),
            ..Default::default()
        });
        let wire = Wire::new(Some(index), None).await;
        let (status, body) = wire.search(json!({"query":"needle"})).await;
        assert_eq!(status, 503, "{body}");
        assert_eq!(body["errorCode"], code.as_str());
        assert_eq!(body["retryable"], true);
    }
}

#[tokio::test]
async fn preserves_committed_prefix_results_during_indexing() {
    let wire = Wire::new(Some(Rc::new(Probe::default())), None).await;
    let (status, body) = wire.search(json!({"query":"needle","chatIds":[A,B]})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["results"],
        json!([{"chatId":A,"transcriptViewId":"view-1","score":3,"matchedMessageCount":1,"snippets":[]}])
    );
    assert_eq!(body["index"]["pendingChatCount"], 1);
    assert_eq!(body["index"]["indexedChatCount"], 1);
}

#[tokio::test]
async fn resolves_a_view_qualified_ledger_row() {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    let response = wire
        .request(
            Method::POST,
            NAVIGATE,
            json!({"chatId":A,"transcriptViewId":"live-view","ordinal":3}),
            CancellationToken::new(),
        )
        .await;
    assert_eq!(response, (StatusCode::OK, json!({"chatId":A,"ordinal":3})));
    assert_eq!(*index.calls.borrow(), [json!({"id":A,"view":"live-view"})]);
}

const MISSING_SEARCH_CHAT: &str = "1000000000009999";

struct NavigateRefusal {
    index: bool,
    chat: &'static str,
    view: &'static str,
    status: StatusCode,
    reply: &'static str,
}

fn navigate_refusal_cases() -> [NavigateRefusal; 3] {
    let stale = r#"{"success":false,"error":"The search result no longer matches the chat","errorCode":"SEARCH_RESULT_STALE","retryable":false}"#;
    [
        NavigateRefusal {
            index: true,
            chat: MISSING_SEARCH_CHAT,
            view: "live-view",
            status: StatusCode::NOT_FOUND,
            reply: r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
        },
        NavigateRefusal {
            index: true,
            chat: A,
            view: "stale-view",
            status: StatusCode::CONFLICT,
            reply: stale,
        },
        NavigateRefusal {
            index: false,
            chat: A,
            view: "live-view",
            status: StatusCode::CONFLICT,
            reply: stale,
        },
    ]
}

async fn navigate_refusals() -> Vec<(StatusCode, http::HeaderMap, Option<Vec<u8>>)> {
    let mut replies = Vec::new();
    for case in navigate_refusal_cases() {
        let index: Option<Rc<dyn ChatSearchDep>> =
            case.index.then(|| ready() as Rc<dyn ChatSearchDep>);
        let wire = Wire::new(index, None).await;
        replies.push(
            wire.exchange(
                Method::POST,
                NAVIGATE,
                json!({"chatId":case.chat,"transcriptViewId":case.view,"ordinal":3}),
                CancellationToken::new(),
            )
            .await,
        );
    }
    replies
}

#[tokio::test]
async fn navigate_refusals_keep_their_reply_bytes_status_and_headers() {
    let replies = navigate_refusals().await;
    let cases = navigate_refusal_cases();
    assert_eq!(replies.len(), cases.len());
    for ((status, headers, body), case) in replies.into_iter().zip(cases) {
        let body = String::from_utf8(body.unwrap()).unwrap();
        assert_eq!(status, case.status, "{body}");
        assert_eq!(headers.len(), 1, "{headers:?}");
        assert_eq!(
            headers[http::header::CONTENT_TYPE],
            "application/json;charset=utf-8"
        );
        assert_eq!(body, case.reply);
    }
}

#[test]
fn navigate_refusals_are_never_reported_as_unhandled() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::chat_search_routes::tests::http_boundary::navigate_refusals_are_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        navigate_refusals().await;
    });
}

#[tokio::test]
async fn returns_exact_status_and_query_statistics() {
    let index = Rc::new(Probe::default());
    let wire = Wire::new(Some(index.clone()), None).await;
    let (status, body) = wire
        .request(Method::GET, STATUS, Value::Null, CancellationToken::new())
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        serde_json::to_value(TranscriptSearchStatusResponse {
            status: index.status(),
            query_stats: index.query_stats(),
        })
        .unwrap()
    );
    assert_eq!(body["phase"], "ready");
    assert_eq!(body["queryStats"]["served"], 7);
    assert_eq!(body["queryStats"]["admissionMaxMs"], 9);
}

#[tokio::test]
async fn returns_the_stable_disabled_snapshot_when_search_is_not_configured() {
    let wire = Wire::new(None, None).await;
    let (status, body) = wire
        .request(Method::GET, STATUS, Value::Null, CancellationToken::new())
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!({"version":1,"phase":"disabled","chats":{"total":0,"indexed":0,"pending":0,"failed":0,"unindexed":0},
        "queuedJobs":0,"resync":null,"backlogRows":0,"activeChat":null,"lastErrorCode":null,"updatedAt":"1970-01-01T00:00:00.000Z",
        "queryStats":{"served":0,"timedOut":0,"rejectedBusy":0,"p50Ms":0,"p95Ms":0,"maxMs":0,
            "admissionP50Ms":0,"admissionP95Ms":0,"admissionMaxMs":0,"totalP50Ms":0,"totalP95Ms":0,"totalMaxMs":0}})
    );
    let decoded: TranscriptSearchStatusResponse = serde_json::from_value(body).unwrap();
    assert_eq!(decoded.status.phase, TranscriptSearchPhase::Disabled);
}

#[tokio::test]
async fn rebuilds_the_index_and_returns_its_immediate_typed_status() {
    LocalSet::new().run_until(async {
        let index = Rc::new(Probe::default());
        let wire = Wire::new(Some(index.clone()),Some(index.clone())).await;
        let (status,body) = wire.request(Method::POST,REBUILD,Value::Null,CancellationToken::new()).await;
        assert_eq!(status,200,"{body}");
        assert_eq!(index.rebuild_calls.get(),1);
        assert_eq!(body,json!({"success":true,"status":TranscriptSearchStatusResponse{status:index.status(),query_stats:index.query_stats()}}));
        assert_eq!(body["status"]["phase"],"rebuilding");
    }).await;
}

#[tokio::test]
async fn completes_beyond_a_short_bun_idle_timeout() {
    use std::{cell::Cell, net::SocketAddr};

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };

    use crate::{
        http_route::{HttpRouteOptions, HttpRouter},
        http_route_types::{AuthenticateHttpRequest, RouteFuture, RouteResponse, ServerPrincipal},
        listener::{HttpRequest, Listener},
    };

    struct NoAuth;
    impl AuthenticateHttpRequest for NoAuth {
        fn authenticate<'a>(
            &'a self,
            _: &'a HttpRequest,
        ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
            panic!("fixture disables authentication");
        }
    }

    LocalSet::new().run_until(async {
        let index = Rc::new(Probe { rebuild_delay:Duration::from_millis(4_500),..Default::default() });
        let Wire {_root, routes} = Wire::new(Some(index.clone()),Some(index.clone())).await;
        let router = Rc::new(HttpRouter::new(routes,HttpRouteOptions {
            auth_disabled:true,compression_enabled:false,base_path:String::new(),
            shutting_down:Rc::new(Cell::new(false)),server_instance_id:None,
        },Rc::new(NoAuth)));
        let listener = Listener::bind("0.0.0.0", 0, 4096, std::time::Duration::from_secs(1)).await.unwrap();
        let address = SocketAddr::from(([127,0,0,1],listener.local_addr().unwrap().port()));
        let shutdown = CancellationToken::new();
        let listener = tokio::task::spawn_local(listener.serve(move |request,peer| {
            let router = router.clone();
            async move { router.handle(request,peer).await }
        },shutdown.clone()));
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket.write_all(format!("POST {REBUILD} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
        let mut reply = String::new();
        timeout(Duration::from_secs(10),socket.read_to_string(&mut reply)).await.unwrap().unwrap();
        shutdown.cancel();
        listener.await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200 "),"{reply}");
        assert_eq!(index.rebuild_calls.get(),1);
    }).await;
}

#[tokio::test]
async fn rejects_rebuild_when_transcript_search_is_disabled() {
    LocalSet::new()
        .run_until(async {
            let index = Rc::new(Probe {
                unavailable: true,
                ..Default::default()
            });
            let wire = Wire::new(Some(index.clone()), Some(index.clone())).await;
            let (status, body) = wire
                .request(Method::POST, REBUILD, Value::Null, CancellationToken::new())
                .await;
            assert_eq!(status, 409, "{body}");
            assert_eq!(body["errorCode"], "TRANSCRIPT_SEARCH_DISABLED");
            assert_eq!(body["retryable"], false);
            assert_eq!(index.rebuild_calls.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn reports_unavailable_rebuild_infrastructure_without_invoking_maintenance() {
    let index = Rc::new(Probe::default());
    for wire in [
        Wire::new(Some(index.clone()), None).await,
        Wire::new(None, Some(index.clone())).await,
    ] {
        let (status, body) = wire
            .request(Method::POST, REBUILD, Value::Null, CancellationToken::new())
            .await;
        assert_eq!(status, 503, "{body}");
        assert_eq!(body["errorCode"], "SEARCH_INDEX_UNAVAILABLE");
        assert_eq!(body["retryable"], true);
    }
    assert_eq!(index.rebuild_calls.get(), 0);
}

#[tokio::test]
async fn explicit_chat_search_keeps_first_occurrence_order_and_skips_missing_chats() {
    let index = ready();
    let wire = Wire::new(Some(index.clone()), None).await;
    let reply = wire
        .search(json!({"query":"needle","chatIds":[B,"1783725900000777",B,A]}))
        .await;
    assert_eq!(reply.0, 200);
    assert_eq!(index.calls.borrow()[0]["allowedChatIds"], json!([B, A]));
}
