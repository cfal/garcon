use std::{cell::Cell, path::Path};
use std::{net::SocketAddr, time::Duration};

use bytes::Bytes;
use garcon_stores::tickets::{service::TicketServiceOptions, setup::initialize_tickets};
use http::{
    Request,
    header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE},
};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    task::LocalSet,
};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    file_response::buffered_body,
    http_request::HttpAuthentication,
    http_route::{HttpRouteOptions, HttpRouter, invoke_raw_route},
    http_route_types::RouteBody,
    listener::{Listener, RequestBody},
};

use super::*;

mod mutation_routes;
mod project_routes;

async fn runtime(path: &Path) -> Rc<TicketRuntime> {
    Rc::new(
        initialize_tickets(
            path,
            TicketServiceOptions {
                chat_exists: Rc::new(|_| false),
                commands_enabled: Rc::new(|| true),
                on_invalidated: None,
                clock: Rc::new(garcon_js::ManualClock::new(1_735_776_000_000)),
            },
        )
        .await,
    )
}

async fn call(
    route: &Route,
    method: Method,
    path: &str,
    body: Bytes,
    principal: Option<ServerPrincipal>,
    length_hint: Option<usize>,
) -> (StatusCode, Bytes) {
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let mut request = Request::builder().method(method).uri(url.as_str());
    if let Some(length) = length_hint {
        request = request.header(CONTENT_LENGTH, length.to_string());
    }
    let reply = invoke_raw_route(
        route,
        request
            .body(RequestBody::new(
                http_body_util::Full::new(body),
                Default::default(),
            ))
            .unwrap(),
        url,
        HttpRouteContext::new(principal, ([127, 0, 0, 1], 12345).into()),
    )
    .await
    .unwrap();
    assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
    let (parts, RouteBody::Buffered(Some(body))) = reply.into_parts() else {
        panic!("expected ticket JSON");
    };
    (parts.status, body)
}

async fn ticket_upload_listener(
    runtime: &Rc<TicketRuntime>,
    body_limit: usize,
) -> (SocketAddr, CancellationToken, tokio::task::JoinHandle<()>) {
    let listener = Listener::bind("127.0.0.1", 0, body_limit, Duration::ZERO)
        .await
        .unwrap();
    let address = SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
    let path = "/api/v1/tickets/mutate";
    let route = create_ticket_routes(runtime)[path][&Method::POST].clone();
    let target = Url::parse(&format!("http://localhost{path}")).unwrap();
    let shutdown = CancellationToken::new();
    let serving = tokio::task::spawn_local(listener.serve(
        move |request, peer| {
            let route = route.clone();
            let target = target.clone();
            async move {
                let reply = invoke_raw_route(
                    &route,
                    request,
                    target,
                    HttpRouteContext::new(Some(ServerPrincipal::Local), peer),
                )
                .await
                .unwrap();
                let (parts, RouteBody::Buffered(Some(body))) = reply.into_parts() else {
                    panic!("expected ticket JSON");
                };
                http::Response::from_parts(parts, buffered_body(body))
            }
        },
        shutdown.clone(),
    ));
    (address, shutdown, serving)
}

async fn write_chunk(socket: &mut BufReader<TcpStream>, payload: &[u8]) {
    let mut chunk = format!("{:x}\r\n", payload.len()).into_bytes();
    chunk.extend_from_slice(payload);
    chunk.extend_from_slice(b"\r\n");
    socket.write_all(&chunk).await.unwrap();
}

async fn read_ticket_reply(socket: &mut BufReader<TcpStream>) -> (u16, Value) {
    let (head, body) = tokio::time::timeout(Duration::from_secs(3), async {
        let mut head = String::new();
        loop {
            let start = head.len();
            assert_ne!(socket.read_line(&mut head).await.unwrap(), 0, "{head}");
            if &head[start..] == "\r\n" {
                break;
            }
        }
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap_or_else(|| panic!("expected a buffered reply, got {head}"))
            .parse()
            .unwrap();
        let mut body = vec![0; length];
        socket.read_exact(&mut body).await.unwrap();
        (head, body)
    })
    .await
    .expect("ticket route replies before the client finishes its request");
    assert!(head.contains("\r\ncache-control: no-store"), "{head}");
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        garcon_js::json::from_slice(&body).unwrap(),
    )
}

async fn post_chunks(runtime: &Rc<TicketRuntime>, chunks: &[&[u8]]) -> (u16, Value) {
    let (address, shutdown, serving) = ticket_upload_listener(
        runtime,
        2 * garcon_contract::tickets::TICKET_LIMITS.request_bytes,
    )
    .await;
    let mut socket = BufReader::new(TcpStream::connect(address).await.unwrap());
    socket.write_all(b"POST /api/v1/tickets/mutate HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
    for chunk in chunks {
        write_chunk(&mut socket, chunk).await;
    }
    socket.write_all(b"0\r\n\r\n").await.unwrap();
    let result = read_ticket_reply(&mut socket).await;
    drop(socket);
    shutdown.cancel();
    serving.await.unwrap();
    result
}

#[tokio::test]
async fn bounds_streamed_bodies_without_trusting_content_length_and_cancels_excess_input() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path()).await;
            let limit = garcon_contract::tickets::TICKET_LIMITS.request_bytes;
            let routes = create_ticket_routes(&runtime);
            let path = "/api/v1/tickets/mutate";
            let (status, bytes) = call(
                &routes[path][&Method::POST],
                Method::POST,
                path,
                Bytes::from(vec![b'x'; limit + 1]),
                Some(ServerPrincipal::Local),
                Some(1),
            )
            .await;
            assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(
                garcon_js::json::from_slice::<Value>(&bytes).unwrap()["errorCode"],
                "TICKET_REQUEST_TOO_LARGE"
            );

            let chunk_size = limit / 4;
            let body_limit = limit + 2 * chunk_size;
            let (address, shutdown, serving) = ticket_upload_listener(&runtime, body_limit).await;
            let mut socket = BufReader::new(TcpStream::connect(address).await.unwrap());
            socket.write_all(b"POST /api/v1/tickets/mutate HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
            let chunk = vec![b'x'; chunk_size];
            for _ in 0..4 {
                write_chunk(&mut socket, &chunk).await;
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(50), socket.fill_buf()).await.is_err(),
                "the ticket limit is inclusive and the request has not ended",
            );
            write_chunk(&mut socket, &chunk).await;
            let (status, body) = read_ticket_reply(&mut socket).await;
            assert_eq!(status, 413);
            assert_eq!(body["errorCode"], "TICKET_REQUEST_TOO_LARGE");

            write_chunk(&mut socket, &chunk).await;
            assert!(
                tokio::time::timeout(Duration::from_millis(50), socket.fill_buf()).await.is_err(),
                "the listener permits discarding up to the body cap",
            );
            write_chunk(&mut socket, b"x").await;
            let tail = tokio::time::timeout(Duration::from_secs(3), socket.fill_buf())
                .await
                .expect("the body cap closes the unfinished request")
                .unwrap();
            assert!(tail.is_empty());
            shutdown.cancel();
            serving.await.unwrap();
            assert!(
                runtime
                    .service()
                    .unwrap()
                    .reader(&CancellationToken::new(), || Ok(())).await.unwrap()
                    .list(&serde_json::json!({})).await
                    .unwrap()
                    .items
                    .is_empty()
            );
        })
        .await;
}

#[tokio::test]
async fn authenticates_every_route_before_accessing_storage_or_request_bodies() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let missing = root.path().join("missing");
            let runtime = runtime(&missing).await;
            let routes = create_ticket_routes(&runtime);
            for (path, methods) in routes {
                for (method, route) in methods {
                    let (status, body) = call(
                        &route,
                        method,
                        &path,
                        Bytes::from_static(b"\xff"),
                        None,
                        Some(usize::MAX),
                    )
                    .await;
                    assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
                    assert_eq!(
                        garcon_js::json::from_slice::<Value>(&body).unwrap()["errorCode"],
                        "TICKET_UNAUTHORIZED",
                        "{path}"
                    );
                }
            }
            assert!(!missing.exists());
        })
        .await;
}

#[tokio::test]
async fn keeps_no_store_on_production_wrapped_authentication_failures_for_every_ticket_endpoint() {
    LocalSet::new()
        .run_until(async {
            use garcon_stores::auth::{
                passwords::DefaultPasswords, service::AuthService, store::AuthAccountStore,
                token::AuthTokens,
            };

            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path()).await;
            let routes = create_ticket_routes(&runtime);
            let requests: Vec<_> = routes
                .iter()
                .flat_map(|(path, methods)| {
                    methods
                        .keys()
                        .map(move |method| (path.clone(), method.clone()))
                })
                .collect();
            let clock = Rc::new(garcon_js::ManualClock::new(1000));
            let store = AuthAccountStore::open(root.path().to_str().unwrap(), clock.clone())
                .await
                .unwrap();
            let auth = Rc::new(AuthService::new(
                store,
                AuthTokens::new("30d".into(), clock.clone()),
                Rc::new(DefaultPasswords),
                clock,
            ));
            let router = HttpRouter::new(
                routes,
                HttpRouteOptions {
                    base_path: String::new(),
                    auth_disabled: false,
                    compression_enabled: false,
                    server_instance_id: None,
                    shutting_down: Rc::new(Cell::new(false)),
                },
                Rc::new(HttpAuthentication::new(auth)),
            );

            for (path, method) in requests {
                for authorization in [None, Some("Bearer synthetic-invalid-token")] {
                    let mut request = Request::builder()
                        .uri(format!("http://localhost{path}"))
                        .method(method.clone());
                    if let Some(value) = authorization {
                        request = request.header(AUTHORIZATION, value);
                    }
                    let reply = router
                        .handle(
                            request
                                .body(RequestBody::new(
                                    http_body_util::Full::new(Bytes::new()),
                                    Default::default(),
                                ))
                                .unwrap(),
                            ([127, 0, 0, 1], 12345).into(),
                        )
                        .await;
                    assert_eq!(reply.status(), StatusCode::UNAUTHORIZED, "{path}");
                    assert_eq!(reply.headers()[CACHE_CONTROL], "no-store", "{path}");
                }
            }
            assert!(
                runtime
                    .service()
                    .unwrap()
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap()
                    .items
                    .is_empty()
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_duplicate_unknown_query_fields_invalid_body_bytes_and_over_budget_encoded_bodies()
{
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path()).await;
            let routes = create_ticket_routes(&runtime);
            for suffix in [
                "?limit=1&limit=2",
                "?beforeNumber=2",
                "/counts?limit=1",
                "/bootstrap?extra=1",
                "/history?ticketId=G-1&expectedCollectionRevision=0",
            ] {
                let path = format!("/api/v1/tickets{suffix}");
                let route = &routes[path.split('?').next().unwrap()][&Method::GET];
                let (status, _) = call(
                    route,
                    Method::GET,
                    &path,
                    Bytes::new(),
                    Some(ServerPrincipal::Local),
                    None,
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
            }

            let oversized = json!({"requestId":"00000000-0000-4000-8000-000000000001",
        "expectedStoreId": runtime.service().unwrap().store_id(), "payload": {"action":"create",
        "input":{"title":"Synthetic", "project":"Frozen", "description":"\n".repeat(48 * 1024)}}});
            let path = "/api/v1/tickets/mutate";
            for (payload, expected_status, code) in [
                (
                    Bytes::from(oversized.to_string()),
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "TICKET_REQUEST_TOO_LARGE",
                ),
                (
                    Bytes::from_static(b"{"),
                    StatusCode::BAD_REQUEST,
                    "TICKET_VALIDATION_FAILED",
                ),
                (
                    Bytes::from_static(b"\xff"),
                    StatusCode::BAD_REQUEST,
                    "TICKET_VALIDATION_FAILED",
                ),
            ] {
                let (status, body) = call(
                    &routes[path][&Method::POST],
                    Method::POST,
                    path,
                    payload,
                    Some(ServerPrincipal::Local),
                    None,
                )
                .await;
                assert_eq!(status, expected_status);
                assert_eq!(
                    garcon_js::json::from_slice::<Value>(&body).unwrap()["errorCode"],
                    code
                );
            }
            assert!(
                runtime
                    .service()
                    .unwrap()
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap()
                    .items
                    .is_empty()
            );
        })
        .await;
}

#[tokio::test]
async fn reads_a_second_leading_question_mark_as_part_of_the_first_query_name() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path()).await;
            let routes = create_ticket_routes(&runtime);
            let route = &routes["/api/v1/tickets"][&Method::GET];
            let mut replies = Vec::new();
            for path in [
                "/api/v1/tickets??limit=1",
                "/api/v1/tickets?%3Flimit=1",
                "/api/v1/tickets?limit=1",
            ] {
                replies.push(
                    call(
                        route,
                        Method::GET,
                        path,
                        Bytes::new(),
                        Some(ServerPrincipal::Local),
                        None,
                    )
                    .await,
                );
            }
            let [doubled, encoded, single] = <[_; 3]>::try_from(replies).unwrap();
            assert_eq!(doubled.0, StatusCode::BAD_REQUEST);
            assert_eq!(
                garcon_js::json::from_slice::<Value>(&doubled.1).unwrap(),
                json!({
                    "success": false,
                    "error": "Unexpected ticket field.",
                    "errorCode": "TICKET_VALIDATION_FAILED",
                    "retryable": false
                })
            );
            assert_eq!(doubled, encoded);
            assert_eq!(single.0, StatusCode::OK);
        })
        .await;
}

async fn mutate(
    routes: &RouteMap<Route>,
    store_id: &str,
    sequence: u32,
    payload: Value,
) -> (StatusCode, Value) {
    let path = "/api/v1/tickets/mutate";
    let envelope = json!({"requestId": format!("00000000-0000-4000-8000-{sequence:012}"),
        "expectedStoreId": store_id, "payload": payload});
    let (status, body) = call(
        &routes[path][&Method::POST],
        Method::POST,
        path,
        Bytes::from(envelope.to_string()),
        Some(ServerPrincipal::Local),
        None,
    )
    .await;
    (status, garcon_js::json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn keeps_immutable_history_continuation_valid_after_newer_events_append() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path()).await;
            let store_id = runtime.service().unwrap().store_id().to_owned();
            let routes = create_ticket_routes(&runtime);
            let (status, created) = mutate(
                &routes,
                &store_id,
                1,
                json!({"action":"create","input":{"title":"Synthetic","project":"Frozen"}}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);
            let ticket_id = created["ticket"]["id"].as_str().unwrap();
            for number in 2..=5 {
                assert_eq!(
            mutate(
                &routes,
                &store_id,
                number,
                json!({"action":"comment","ticketId":ticket_id,"body":format!("Comment {number}")})
            )
            .await
            .0,
            StatusCode::OK
        );
            }

            let path = "/api/v1/tickets/history";
            let route = &routes[path][&Method::GET];
            let history = |query: String| async move {
                let (status, body) = call(
                    route,
                    Method::GET,
                    &query,
                    Bytes::new(),
                    Some(ServerPrincipal::Local),
                    None,
                )
                .await;
                assert_eq!(status, StatusCode::OK);
                garcon_js::json::from_slice::<Value>(&body).unwrap()
            };
            let first = history(format!("{path}?ticketId={ticket_id}&limit=2")).await;
            let before = first["nextBeforeSequence"].as_u64().unwrap();
            assert_eq!(
                mutate(
                    &routes,
                    &store_id,
                    6,
                    json!({"action":"comment","ticketId":ticket_id,"body":"Newer comment"})
                )
                .await
                .0,
                StatusCode::OK
            );
            let second = history(format!(
                "{path}?ticketId={ticket_id}&limit=100&beforeSequence={before}"
            ))
            .await;
            let sequences: Vec<_> = second["items"]
                .as_array()
                .unwrap()
                .iter()
                .chain(first["items"].as_array().unwrap())
                .map(|item| item["sequence"].as_u64().unwrap())
                .collect();
            assert_eq!(sequences, [1, 2, 3, 4, 5]);
        })
        .await;
}

#[tokio::test]
async fn decodes_utf8_across_streamed_chunk_boundaries_before_validating_json() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path()).await;
            let title = "Synthetic \u{10348}";
            let payload = serde_json::to_vec(&serde_json::json!({
                "requestId":"00000000-0000-4000-8000-000000000001",
                "expectedStoreId":runtime.service().unwrap().store_id(),
                "payload":{"action":"create","input":{"title":title,"project":"Frozen"}},
            }))
            .unwrap();
            let chunks: Vec<_> = payload.chunks(1).collect();
            let (status, body) = post_chunks(&runtime, &chunks).await;
            assert_eq!(status, 201);
            assert_eq!(body["ticket"]["title"], title);
            assert_eq!(
                runtime
                    .service()
                    .unwrap()
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&serde_json::json!({}))
                    .await
                    .unwrap()
                    .items[0]
                    .title,
                title
            );
        })
        .await;
}

#[tokio::test]
async fn an_unavailable_store_returns_an_error_rather_than_an_empty_catalog() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let missing = root.path().join("missing");
            let runtime = runtime(&missing).await;
            assert!(runtime.service().is_err());
            let routes = create_ticket_routes(&runtime);
            for (path, query) in [
                ("/api/v1/tickets", ""),
                ("/api/v1/tickets/detail", "?id=G-1&id=G-2"),
                ("/api/v1/tickets/comments", "?id=G-1&id=G-2"),
            ] {
                let (status, body) = call(
                    &routes[path][&Method::GET],
                    Method::GET,
                    &format!("{path}{query}"),
                    Bytes::new(),
                    Some(ServerPrincipal::Local),
                    None,
                )
                .await;
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
                let body: Value = garcon_js::json::from_slice(&body).unwrap();
                assert_eq!(body["errorCode"], "TICKET_STORAGE_UNAVAILABLE");
                assert_eq!(body["success"], false);
                assert!(body.get("items").is_none());
            }
            assert!(!missing.exists());
        })
        .await;
}

#[tokio::test]
async fn refuses_mutation_envelopes_that_do_not_fit_with_the_ticket_code() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path()).await;
            let routes = create_ticket_routes(&runtime);
            let store_id = runtime.service().unwrap().store_id().to_owned();
            let payload = json!({"action":"create","input":{"title":"Synthetic","project":"Frozen"}});
            let request_id = "00000000-0000-4000-8000-000000000001";
            for envelope in [
                json!({"requestId":request_id,"expectedStoreId":store_id,"payload":payload,"actor":"forged"}),
                json!({"requestId":"not-a-uuid","expectedStoreId":store_id,"payload":payload}),
                json!({"requestId":request_id,"expectedStoreId":7,"payload":payload}),
                json!({"requestId":request_id,"expectedStoreId":store_id,"fromChatId":null,"payload":payload}),
                json!({"requestId":request_id,"expectedStoreId":store_id,"fromChatId":"chat","payload":payload}),
                json!({"requestId":request_id,"expectedStoreId":store_id}),
                json!({"requestId":request_id,"expectedStoreId":store_id,"payload":{"action":"create"}}),
                json!({"requestId":request_id,"expectedStoreId":store_id,"payload":{"action":"create","input":{"title":"Synthetic","project":"Frozen","status":null}}}),
                json!({"requestId":request_id,"expectedStoreId":store_id,"payload":{"action":"claim","ticketId":"G-42","expectedRevision":1,"comment":null}}),
                json!({"requestId":request_id,"expectedStoreId":store_id,"payload":{"action":"update","ticketId":"G-42","expectedRevision":1,"patch":{"title":null}}}),
                json!([request_id, store_id, payload]),
            ] {
                let path = "/api/v1/tickets/mutate";
                let (status, body) = call(
                    &routes[path][&Method::POST],
                    Method::POST,
                    path,
                    Bytes::from(envelope.to_string()),
                    Some(ServerPrincipal::Local),
                    None,
                )
                .await;
                let body: Value = garcon_js::json::from_slice(&body).unwrap();
                assert_eq!(status, StatusCode::BAD_REQUEST, "{envelope}");
                assert_eq!(body["errorCode"], "TICKET_VALIDATION_FAILED", "{envelope}");
                assert_eq!(body["retryable"], false, "{envelope}");
            }
            let (status, created) = mutate(&routes, &store_id, 2, payload).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
        })
        .await;
}

#[test]
fn ticket_requests_report_an_unsupported_request_shape_as_a_server_error() {
    #[derive(Debug, serde::Deserialize)]
    #[expect(dead_code, reason = "only the refusal is read")]
    struct Shapeless {
        raw: Value,
    }

    type Case = (
        Box<dyn std::error::Error>,
        StatusCode,
        &'static str,
        Option<&'static [u8]>,
    );
    let cases: [Case; 2] = [
        (
            ticket_request::<Shapeless>(&json!({"raw": 1})).unwrap_err(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "TICKET_INTERNAL_ERROR",
            Some(
                br#"{"success":false,"error":"Ticket request could not be completed.","errorCode":"TICKET_INTERNAL_ERROR","retryable":false}"#
                    .as_slice(),
            ),
        ),
        (
            ticket_request::<TicketMutationBody>(&json!({}))
                .err()
                .unwrap(),
            StatusCode::BAD_REQUEST,
            "TICKET_VALIDATION_FAILED",
            None,
        ),
    ];
    for (body, status, code, expected) in cases {
        let reply = ticket_error_response(body).unwrap();
        assert_eq!(reply.status(), status);
        assert_eq!(reply.headers().len(), 2);
        assert_eq!(reply.headers()[CONTENT_TYPE], "application/json");
        assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
        let bytes = reply.body().as_deref().unwrap();
        if let Some(expected) = expected {
            assert_eq!(bytes, expected);
        }
        let reply: Value = garcon_js::json::from_slice(bytes).unwrap();
        assert_eq!(reply["errorCode"], code);
        assert_eq!(reply["retryable"], false);
    }
}

#[test]
fn facets_preserve_query_shape_and_field_precedence() {
    let decode = |text: &str| {
        let query = ticket_query_pairs(url::form_urlencoded::parse(text.as_bytes())).unwrap();
        facet_query(&query)
    };
    let (field, prefix) = decode("field=project").unwrap();
    assert!(matches!(field, Facet::Project));
    assert!(prefix.is_empty());
    let (field, prefix) = decode("prefix=+a+&field=label").unwrap();
    assert!(matches!(field, Facet::Label));
    assert_eq!(prefix, " a ");
    for (text, message) in [
        ("field=other&unknown=x", "Unexpected ticket field."),
        ("field=Project", "Facet field must be project or label."),
        ("prefix=label", "Facet field must be project or label."),
    ] {
        assert_eq!(decode(text).err().unwrap().to_string(), message);
    }
}
