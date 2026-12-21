use std::future::Future;

use garcon_base::{executor_secret::create_executor_secret, subscription::Subscription};
use garcon_contract::ask_user_question_response::{
    ASK_USER_QUESTION_TEXT_MAX_BYTES, normalize_ask_user_question_decision_response,
};
use garcon_contract::async_user_questions::{
    async_question_reply_text, parse_async_question_reply,
};
use garcon_contract::chat_command_contracts::{AgentRunCommandRequest, SteerCommandRequest};
use garcon_contract::cli_endpoint::parse_cli_endpoint_context;
use garcon_ipc::ClientStream;
use garcon_link::cli_protocol::CLI_ENVELOPE_BYTES;
use garcon_link::link_handshake::LinkRole;
use garcon_link::rpc::RpcHandler;
use garcon_link::websocket_link::{WebSocketLink, WebSocketLinkOptions};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::sync::mpsc;
use tokio::task::LocalSet;
use tokio::time::timeout;

use super::*;

const EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";
const RUN: &str = "POST /api/v1/chats/run";
const CONTEXT: &str = "GET /api/v1/cli/context";
const CAPTURE_WAIT: Duration = Duration::from_secs(10);

async fn test(future: impl Future<Output = ()>) {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(25), future))
        .await
        .expect("gateway test did not settle");
}

fn reply(value: Value) -> Opaque {
    Opaque::from_value(value)
}

fn fixture_handler() -> RpcHandler {
    Rc::new(|call, _, _, _| {
        Box::pin(async move {
            let result = if call.method == RpcMethod::ControllerCliDescribe {
                json!({ "serverInstanceId": "controller", "defaultExecutorId": EXECUTOR, "workspaceName": null })
            } else {
                json!({ "status": 201, "body": call.request })
            };
            Ok(Some(reply(result)))
        })
    })
}

fn link(role: LinkRole, secret: String) -> Rc<WebSocketLink> {
    let mut options = WebSocketLinkOptions::new(role, secret);
    options.no_tls = true;
    if role == LinkRole::Controller {
        options.executor_id = Some(EXECUTOR.to_owned());
    }
    WebSocketLink::new(options).unwrap()
}

fn sessions(
    link: &Rc<WebSocketLink>,
) -> (
    Subscription,
    mpsc::UnboundedReceiver<Rc<ExecutorRpcConnection>>,
) {
    let (send, receive) = mpsc::unbounded_channel();
    let weak = Rc::downgrade(link);
    let subscription = link
        .on_session(Rc::new(move |session| {
            let connection =
                ExecutorRpcConnection::new(weak.upgrade().unwrap(), session, Default::default())?;
            let _ = send.send(connection);
            Ok(())
        }))
        .unwrap();
    (subscription, receive)
}

async fn pair(
    handler: RpcHandler,
) -> (
    Rc<WebSocketLink>,
    Rc<WebSocketLink>,
    Rc<ExecutorRpcConnection>,
    Rc<ExecutorRpcConnection>,
) {
    let secret = create_executor_secret().unwrap();
    let worker = link(LinkRole::Worker, secret.clone());
    let controller = link(LinkRole::Controller, secret);
    let (_worker_sessions, mut worker_sessions) = sessions(&worker);
    let (_controller_sessions, mut controller_sessions) = sessions(&controller);
    let address = worker.listen(0, "127.0.0.1", None).await.unwrap();
    controller.dial(&address).unwrap();
    let controller_connection = controller_sessions.recv().await.unwrap();
    let worker_connection = worker_sessions.recv().await.unwrap();
    let endpoint = controller_connection
        .on_endpoint(Rc::new(move |endpoint| {
            endpoint.handle(Rc::clone(&handler));
            Ok(())
        }))
        .unwrap();
    controller_connection
        .primary
        .transport
        .ready()
        .await
        .unwrap();
    worker_connection.primary.transport.ready().await.unwrap();
    controller_connection.activate().unwrap();
    worker_connection.activate().unwrap();
    worker_connection
        .acquire(RpcLane::Bulk, CancellationToken::new(), Some(5_000))
        .await
        .unwrap();
    controller_connection.retain_subscription(endpoint);
    (worker, controller, worker_connection, controller_connection)
}

struct Fixture {
    gateway: CliGateway,
    endpoint: Endpoint,
    generation: Generation,
    worker: Rc<WebSocketLink>,
    controller: Rc<WebSocketLink>,
    current_connection: Rc<RefCell<Option<Rc<ExecutorRpcConnection>>>>,
    _controller_connection: Rc<ExecutorRpcConnection>,
    _directory: tempfile::TempDir,
}

impl Fixture {
    async fn new(handler: RpcHandler) -> Self {
        let (worker, controller, connection, controller_connection) = pair(handler).await;
        let root = tempfile::tempdir().unwrap();
        tokio::fs::create_dir(root.path().join("executor"))
            .await
            .unwrap();
        let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Executor)
            .await
            .unwrap();
        let current_connection = Rc::new(RefCell::new(Some(connection)));
        let gateway = CliGateway::start(
            &endpoint,
            Rc::new({
                let current = Rc::clone(&current_connection);
                move || current.borrow().clone()
            }),
        )
        .await
        .unwrap();
        let generation = endpoint.connect(None).await.unwrap().generation;
        Self {
            gateway,
            endpoint,
            generation,
            worker,
            controller,
            current_connection,
            _controller_connection: controller_connection,
            _directory: root,
        }
    }

    async fn connect(&self) -> ClientStream {
        self.endpoint
            .connect(Some(self.generation))
            .await
            .unwrap()
            .stream
    }

    async fn request(&self, route: &str, headers: &str, body: &[u8]) -> Reply {
        request(&mut self.connect().await, route, headers, body).await
    }

    async fn close(self) {
        self.gateway.dispose().await.unwrap();
        self.controller.dispose().await;
        self.worker.dispose().await;
    }
}

struct Reply {
    status: u16,
    headers: String,
    body: Value,
}

impl Reply {
    fn assert_error(&self, status: u16, code: &str) {
        assert_eq!(self.status, status, "{:?}", self.body.get("errorCode"));
        assert_eq!(self.body["errorCode"], code, "{}", self.body);
    }
}

async fn send(io: &mut (impl AsyncWrite + Unpin), route: &str, headers: &str, body: &[u8]) {
    io.write_all(format!("{route} HTTP/1.1\r\nHost: localhost\r\n{headers}\r\n").as_bytes())
        .await
        .unwrap();
    io.write_all(body).await.unwrap();
}

async fn receive(io: &mut (impl AsyncRead + Unpin)) -> Reply {
    let mut bytes = Vec::new();
    io.read_to_end(&mut bytes).await.unwrap();
    let end = bytes
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let headers = std::str::from_utf8(&bytes[..end])
        .unwrap()
        .to_ascii_lowercase();
    let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = if bytes.len() == end + 4 {
        Value::Null
    } else {
        json::from_slice(&bytes[end + 4..]).unwrap()
    };
    Reply {
        status,
        headers,
        body,
    }
}

async fn request(
    io: &mut (impl AsyncRead + AsyncWrite + Unpin),
    route: &str,
    headers: &str,
    body: &[u8],
) -> Reply {
    send(io, route, headers, body).await;
    receive(io).await
}

#[tokio::test]
async fn dispatch_panic_returns_503_cli_outcome_unknown() {
    test(async {
        let f = Fixture::new(fixture_handler()).await;
        let _fault = test_fault::arm_times("executor.cli_gateway.dispatch", RESPONSE_LIMIT + 1);
        for _ in 0..=RESPONSE_LIMIT {
            let reply = f.request(CONTEXT, "", b"").await;
            reply.assert_error(503, "CLI_OUTCOME_UNKNOWN");
            assert_eq!(reply.body["retryable"], false);
            assert!(
                reply
                    .headers
                    .contains("content-type: application/json;charset=utf-8")
            );
            assert!(reply.headers.contains("cache-control: no-store"));
            assert!(reply.headers.contains("connection: close"));
        }
        assert_eq!(f.request(CONTEXT, "", b"").await.status, 200);
        f.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_panic_after_dispatch_closes_only_its_socket_and_releases_its_admission() {
    test(async {
        let f = Fixture::new(fixture_handler()).await;
        let _fault = test_fault::arm_times("executor.cli_gateway.respond", RESPONSE_LIMIT + 1);
        for _ in 0..=RESPONSE_LIMIT {
            let mut io = f.connect().await;
            send(&mut io, CONTEXT, "", b"").await;
            let mut bytes = Vec::new();
            let _ = io.read_to_end(&mut bytes).await;
            assert!(bytes.is_empty(), "{}", String::from_utf8_lossy(&bytes));
        }
        assert_eq!(f.request(CONTEXT, "", b"").await.status, 200);
        f.close().await;
    })
    .await;
}

#[tokio::test]
async fn private_gateway_context_matches_the_verified_generation_and_publishes_no_descriptor() {
    test(async {
        let f = Fixture::new(fixture_handler()).await;
        let descriptor = f._directory.path().join("executor").join("runtime.json");
        assert!(!tokio::fs::try_exists(&descriptor).await.unwrap());
        let response = f.request(CONTEXT, "", b"").await;
        assert_eq!(response.status, 200);
        assert!(response.headers.contains("cache-control: no-store"));
        let context = parse_cli_endpoint_context(&response.body).unwrap();
        assert_eq!(context.role, RuntimeKind::Executor);
        assert_eq!(context.endpoint_generation, f.generation.to_string());
        assert_eq!(context.controller.server_instance_id, "controller");
        assert_eq!(context.controller.default_executor_id, EXECUTOR);
        assert_eq!(context.controller.workspace_name, None);
        assert!(response.body.get("workspaceDir").is_none());
        assert!(response.body.get("localCapability").is_none());
        f.request("GET /api/v1/runtime", "", b"")
            .await
            .assert_error(403, "CLI_ACCESS_DENIED");
        f.gateway.dispose().await.unwrap();
        let current = Rc::clone(&f.current_connection);
        let replacement = CliGateway::start(&f.endpoint, Rc::new(move || current.borrow().clone()))
            .await
            .unwrap();
        assert!(matches!(
            f.endpoint.connect(Some(f.generation)).await,
            Err(garcon_ipc::Error::GenerationMismatch)
        ));
        let mut fresh = f.endpoint.connect(None).await.unwrap();
        let fresh_context = request(&mut fresh.stream, CONTEXT, "", b"").await;
        assert_ne!(fresh.generation, f.generation);
        assert_eq!(
            fresh_context.body["endpointGeneration"],
            fresh.generation.to_string()
        );
        replacement.dispose().await.unwrap();
        assert!(!f.endpoint.is_present().await.unwrap());
        assert!(!tokio::fs::try_exists(&descriptor).await.unwrap());
        f.close().await;
    })
    .await;
}

#[tokio::test]
async fn browser_origin_allowlist_controller_generation_and_json_fences_precede_dispatch() {
    test(async {
        let calls = Rc::new(Cell::new(0));
        let fallback = fixture_handler();
        let f = Fixture::new(Rc::new({
            let calls = Rc::clone(&calls);
            move |call, signal, guard, observe| {
                if call.method == RpcMethod::ControllerCliRequest {
                    assert_eq!(call.request["expectedServerInstanceId"], "controller");
                    calls.update(|n| n + 1);
                }
                fallback(call, signal, guard, observe)
            }
        }))
        .await;
        let valid = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        f.request(
            RUN,
            &format!("{valid}Origin: http://browser.invalid\r\n"),
            b"",
        )
        .await
        .assert_error(403, "CLI_ACCESS_DENIED");
        f.request("GET /api/v1/api-providers", &valid, b"")
            .await
            .assert_error(403, "CLI_ACCESS_DENIED");
        f.request("GET /api/v1/chats/run", &valid, b"")
            .await
            .assert_error(403, "CLI_ACCESS_DENIED");
        f.request(RUN, "", b"")
            .await
            .assert_error(400, "VALIDATION_FAILED");
        f.request(
            CONTEXT,
            &format!("{CLI_SERVER_INSTANCE_HEADER}: old\r\n"),
            b"",
        )
        .await
        .assert_error(409, "CLI_CONTROLLER_CHANGED");
        for (body, media, status) in [
            (b"{".as_slice(), "application/json", 400),
            (b"\"\xff\"".as_slice(), "application/json", 400),
            (b"{}".as_slice(), "text/plain", 415),
        ] {
            let headers = format!(
                "{valid}Content-Type: {media}\r\nContent-Length: {}\r\n",
                body.len()
            );
            f.request(RUN, &headers, body)
                .await
                .assert_error(status, "VALIDATION_FAILED");
        }
        assert_eq!(calls.get(), 0);
        let body = br#"{"chatId":"1234567890123456","questionReply":{"answer":"  Staging  "}}"#;
        let headers = format!(
            "{valid}Authorization: Bearer invalid\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n",
            body.len()
        );
        let result = f
            .request(&format!("{RUN}?a=1&b=two+words&a=%2B"), &headers, body)
            .await;
        assert_eq!(result.status, 201);
        assert_eq!(
            result.body,
            json!({
                "expectedServerInstanceId": "controller",
                "http": {"operation": RUN, "query": [["a","1"],["b","two words"],["a","+"]],
                     "body": json::from_slice::<Value>(body).unwrap()},
            })
        );
        assert!(!result.headers.contains("access-control-allow-origin:"));
        assert!(
            !result
                .body
                .to_string()
                .contains("Bearer invalid")
        );
        assert_eq!(calls.get(), 1);
        f.close().await;
    })
    .await;
}

#[tokio::test]
async fn controller_restart_behind_the_same_gateway_fences_old_calls_and_allows_discovery() {
    test(async {
        let f = Fixture::new(fixture_handler()).await;
        let stale = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        let context = f.request(CONTEXT, &stale, b"").await;
        assert_eq!(context.status, 200);
        assert_eq!(context.body["serverInstanceId"], "controller");
        assert_eq!(context.body["endpointGeneration"], f.generation.to_string());
        let replacement: RpcHandler = Rc::new(|call, _, _, _| {
            Box::pin(async move {
                if call.method == RpcMethod::ControllerCliDescribe {
                    return Ok(Some(reply(json!({
                        "serverInstanceId": "replacement", "defaultExecutorId": EXECUTOR,
                        "workspaceName": null
                    }))));
                }
                assert_eq!(call.method, RpcMethod::ControllerCliRequest);
                if call.request["expectedServerInstanceId"] != "replacement" {
                    return Err(reject(
                        ErrorCode::CLI_CONTROLLER_CHANGED,
                        "Garcon restarted; start a new CLI invocation",
                        409,
                        false,
                    ));
                }
                Ok(Some(reply(json!({"status": 200, "body": []}))))
            })
        });
        let (worker, controller, current, _reverse) = pair(replacement).await;
        f.current_connection.replace(Some(current));
        f.request(CONTEXT, &stale, b"")
            .await
            .assert_error(409, "CLI_CONTROLLER_CHANGED");
        f.request("GET /api/v1/preambles", &stale, b"")
            .await
            .assert_error(409, "CLI_CONTROLLER_CHANGED");
        let context = f.request(CONTEXT, "", b"").await;
        assert_eq!(context.status, 200);
        assert_eq!(context.body["serverInstanceId"], "replacement");
        assert_eq!(context.body["endpointGeneration"], f.generation.to_string());
        let fresh = format!("{CLI_SERVER_INSTANCE_HEADER}: replacement\r\n");
        let result = f.request("GET /api/v1/preambles", &fresh, b"").await;
        assert_eq!(result.status, 200);
        assert_eq!(result.body, json!([]));
        f.close().await;
        controller.dispose().await;
        worker.dispose().await;
    })
    .await;
}

#[tokio::test]
async fn forwards_the_parent_setter_unchanged_and_preserves_permission_and_controller_fences() {
    test(async {
        const ROUTE: &str = "PUT /api/v1/chats/parent";
        let grant = Rc::new(Cell::new(true));
        let (capture, mut requests) = mpsc::unbounded_channel();
        let f = Fixture::new(Rc::new({
            let grant = grant.clone();
            move |call, _, _, _| {
                assert_eq!(call.method, RpcMethod::ControllerCliRequest);
                assert_eq!(call.request["http"]["operation"], ROUTE);
                let allowed = grant.get();
                let capture = capture.clone();
                Box::pin(async move {
                    if call.request["expectedServerInstanceId"] != "controller" {
                        return Err(reject(
                            ErrorCode::CLI_CONTROLLER_CHANGED,
                            "Controller changed",
                            409,
                            false,
                        ));
                    }
                    if !allowed {
                        return Err(reject(
                            ErrorCode::CLI_ACCESS_DENIED,
                            "CLI access denied",
                            403,
                            false,
                        ));
                    }
                    let body = call.request["http"]["body"].clone();
                    capture.send(body.clone()).unwrap();
                    Ok(Some(reply(json!({"status": 200, "body": body}))))
                })
            }
        }))
        .await;
        let body = br#"{"chatId":"1783725900000200","parentChatId":"1783725900000201"}"#;
        let headers = format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
        let send = async |instance| {
            f.request(
                ROUTE,
                &format!("{headers}{CLI_SERVER_INSTANCE_HEADER}: {instance}\r\n"),
                body,
            )
            .await
        };
        let result = send("controller").await;
        let parsed: Value = json::from_slice(body).unwrap();
        assert_eq!(result.status, 200);
        assert_eq!(result.body, parsed);
        assert_eq!(requests.recv().await.unwrap(), parsed);
        grant.set(false);
        send("controller")
            .await
            .assert_error(403, "CLI_ACCESS_DENIED");
        grant.set(true);
        send("replacement")
            .await
            .assert_error(409, "CLI_CONTROLLER_CHANGED");
        assert!(requests.try_recv().is_err());
        f.close().await;
    })
    .await;
}

#[tokio::test]
async fn refuses_lone_surrogates_as_the_controller_does_without_forwarding() {
    test(async {
        let calls = Rc::new(Cell::new(0));
        let fixture = Fixture::new(Rc::new({
            let calls = Rc::clone(&calls);
            move |call, _, _, _| {
                calls.update(|count| count + 1);
                Box::pin(async move {
                    Ok(Some(reply(json!({
                        "status": 200, "body": call.request["http"]["body"]
                    }))))
                })
            }
        }))
        .await;
        let refusal: Value = json::from_slice(
            &HttpErrorResponse::for_status(
                MalformedJsonError::LoneSurrogate.message(),
                StatusCode::BAD_REQUEST.as_u16(),
                None,
                None,
                None,
            )
            .to_json(),
        )
        .unwrap();
        let headers = |body: &str| {
            format!(
                "{CLI_SERVER_INSTANCE_HEADER}: controller\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            )
        };
        for (route, body) in [
            (
                "POST /api/v1/tickets/mutate",
                r#"{ "payload":{"title":"fixture\uD800"} }"#,
            ),
            ("POST /api/v1/chats/rows", r#"{"rows":[{"text":"fixture\udfff"}]}"#),
            (
                "POST /api/v1/chats/rows",
                r#"{"text":"\ud800","text":"fixture\ufffd"}"#,
            ),
        ] {
            let response = fixture.request(route, &headers(body), body.as_bytes()).await;
            assert_eq!(response.status, 400, "{body}");
            assert_eq!(response.body, refusal, "{body}");
            assert_eq!(response.body["errorCode"], "VALIDATION_FAILED", "{body}");
        }
        assert_eq!(calls.get(), 0);
        let body = r#"{"rows":[{"text":"fixture\ufffd \ud83d\ude03"}]}"#;
        let response = fixture
            .request("POST /api/v1/chats/rows", &headers(body), body.as_bytes())
            .await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.body, json::parse(body).unwrap());
        assert_eq!(calls.get(), 1);
        fixture.close().await;
    })
    .await;
}

#[tokio::test]
async fn forwards_workspace_reads_unchanged_and_refuses_queries_and_non_object_bodies_locally() {
    test(async {
        let (capture, mut forwarded) = mpsc::unbounded_channel();
        let fixture = Fixture::new(Rc::new(move |call, _, _, _| {
            assert_eq!(call.method, RpcMethod::ControllerCliRequest);
            let http = call.request["http"].clone();
            capture
                .send((http["operation"].clone(), http["query"].clone(), http["body"].clone()))
                .unwrap();
            Box::pin(async move { Ok(Some(reply(json!({"status": 200, "body": http["body"]})))) })
        }))
        .await;
        let headers = |body: &str| {
            format!(
                "{CLI_SERVER_INSTANCE_HEADER}: controller\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            )
        };
        for (route, body) in [
            ("POST /api/v1/chats/catalog", r#"{"limit":2,"offset":0}"#),
            ("POST /api/v1/chats/read-window", r#"{"chatId":"1783725900000200"}"#),
            (
                "POST /api/v1/chats/search-page",
                r#"{"query":"needle","sort":"relevance","offset":0,"limit":10,"snippetLimit":1}"#,
            ),
        ] {
            let forwarded_body = json::parse(body).unwrap();
            let response = fixture.request(route, &headers(body), body.as_bytes()).await;
            assert_eq!(response.status, 200, "{route}");
            assert_eq!(
                response.body,
                json::from_str::<Value>(body).unwrap(),
                "{route}"
            );
            assert_eq!(
                forwarded.recv().await.unwrap(),
                (json!(route), json!([]), forwarded_body),
                "{route}"
            );
            for (target, refused) in [(format!("{route}?limit=2"), body), (route.to_owned(), "[]")] {
                fixture
                    .request(&target, &headers(refused), refused.as_bytes())
                    .await
                    .assert_error(400, "VALIDATION_FAILED");
            }
            assert!(forwarded.try_recv().is_err(), "{route}");
        }
        fixture.close().await;
    })
    .await;
}

#[tokio::test]
async fn refuses_the_retired_private_chat_reads_without_forwarding() {
    test(async {
        let calls = Rc::new(Cell::new(0));
        let fixture = Fixture::new(Rc::new({
            let calls = Rc::clone(&calls);
            move |_, _, _, _| {
                calls.update(|count| count + 1);
                Box::pin(async { Ok(Some(reply(json!({"status": 200, "body": []})))) })
            }
        }))
        .await;
        let headers = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        for route in [
            "GET /api/v1/chats",
            "GET /api/v1/chats/messages?chatId=1000000000000001",
        ] {
            let refused = fixture.request(route, &headers, b"").await;
            refused.assert_error(403, "CLI_ACCESS_DENIED");
            assert_eq!(
                refused.body,
                json!({
                    "success": false,
                    "errorCode": "CLI_ACCESS_DENIED",
                    "error": "This operation is not available through the CLI gateway",
                    "retryable": false,
                }),
                "{route}"
            );
        }
        assert_eq!(calls.get(), 0);
        let preambles = fixture
            .request("GET /api/v1/preambles", &headers, b"")
            .await;
        assert_eq!(preambles.status, 200);
        assert_eq!(calls.get(), 1);
        fixture.close().await;
    })
    .await;
}

#[tokio::test]
async fn forwards_http_status_retry_metadata_and_bounded_envelopes() {
    test(async {
        let calls = Rc::new(Cell::new(0));
        let f = Fixture::new(Rc::new({
            let calls = Rc::clone(&calls);
            move |call, _, _, _| {
                assert_eq!(call.method, RpcMethod::ControllerCliRequest);
                let status = [422, 409, 503, 504, 504][calls.get()];
                let code = ["INVALID_SETTINGS", "SESSION_BUSY", "UNAVAILABLE", "TIMEOUT", "TIMEOUT"][calls.get()];
                let retryable = matches!(calls.get(), 1..=3);
                calls.update(|n| n + 1);
                Box::pin(async move {
                    Ok(Some(reply(json!({
                        "status": status, "body": { "errorCode": code, "retryable": retryable, "error": "Synthetic" },
                        "retryAfter": "2"
                    }))))
                })
            }
        })).await;
        let valid = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        let limit = cli_request_bytes(RpcLane::Bulk);
        let oversized = format!("{valid}Content-Length: {}\r\n", limit + 1);
        f.request(RUN, &oversized, b"").await.assert_error(413, "CLI_REQUEST_TOO_LARGE");
        let body = format!("{{\"command\":\"{}\"}}", "x".repeat(limit - 15));
        assert!(body.len() < limit);
        let headers = format!("{valid}Content-Type: application/json\r\nContent-Length: {}\r\n", body.len());
        f.request(RUN, &headers, body.as_bytes()).await.assert_error(413, "CLI_REQUEST_TOO_LARGE");
        assert_eq!(calls.get(), 0);
        for (status, code, retryable) in [
            (422, "INVALID_SETTINGS", false), (409, "SESSION_BUSY", true), (503, "UNAVAILABLE", true),
            (504, "TIMEOUT", true), (504, "TIMEOUT", false),
        ] {
            let reply = f.request(RUN, &valid, b"").await;
            reply.assert_error(status, code);
            assert_eq!(reply.body["retryable"], retryable);
            assert!(reply.headers.contains("retry-after: 2"));
        }
        assert_eq!(calls.get(), 5);
        f.close().await;
    }).await;
}

#[tokio::test]
async fn preserves_activity_status_in_snapshot_responses() {
    test(async {
        const CHAT: &str = "1000000000000001";
        let activity = Rc::new(Cell::new(None));
        let f = Fixture::new(Rc::new({
            let activity = activity.clone();
            move |call, _, _, _| {
                assert_eq!(
                    call.request["http"]["operation"],
                    "GET /api/v1/chats/snapshot"
                );
                assert_eq!(
                    call.request["http"]["query"],
                    json!([["chatId", CHAT], ["limit", "0"]])
                );
                let body = json!({"chat": {"id": CHAT, "activityStatus": activity.get()}});
                Box::pin(async move { Ok(Some(reply(json!({"status": 200, "body": body})))) })
            }
        }))
        .await;
        let headers = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        for status in [
            Some("working"),
            Some("complete"),
            Some("error"),
            Some("pending-user-action"),
            None,
        ] {
            activity.set(status);
            let chat = json!({"id": CHAT, "activityStatus": status});
            let snapshot = f
                .request(
                    &format!("GET /api/v1/chats/snapshot?chatId={CHAT}&limit=0"),
                    &headers,
                    b"",
                )
                .await;
            assert_eq!(snapshot.status, 200);
            assert_eq!(snapshot.body, json!({"chat": chat}));
        }
        f.close().await;
    })
    .await;
}

#[tokio::test]
async fn preserves_transcript_overload_responses_through_the_executor_gateway() {
    test(async {
        let envelope = json!({
            "success": false, "errorCode": "TRANSCRIPT_WORK_BUSY",
            "error": "Transcript capacity is full", "retryable": true,
        });
        let f = Fixture::new(Rc::new({
            let envelope = envelope.clone();
            move |call, _, _, _| {
                assert_eq!(
                    call.request["http"]["operation"],
                    "GET /api/v1/chats/export"
                );
                assert_eq!(
                    call.request["http"]["query"],
                    json!([["chatId", "1234567890123456"], ["format", "xml"]])
                );
                let body = envelope.clone();
                Box::pin(async move { Ok(Some(reply(json!({"status": 503, "body": body})))) })
            }
        }))
        .await;
        let headers = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        let response = f
            .request(
                "GET /api/v1/chats/export?chatId=1234567890123456&format=xml",
                &headers,
                b"",
            )
            .await;
        assert_eq!(response.status, 503);
        assert_eq!(response.body, envelope);
        f.close().await;
    })
    .await;
}

#[tokio::test]
async fn forwards_correlated_question_replies_unchanged_through_both_input_routes() {
    test(async {
        const STEER: &str = "POST /api/v1/chats/steer";
        let f = Fixture::new(Rc::new(|call, _, _, _| {
            Box::pin(async move {
                let request = &call.request["http"]["body"];
                let body = match call.request["http"]["operation"].as_str() {
                    Some(RUN) => serde_json::to_value(
                        serde_json::from_value::<AgentRunCommandRequest>(request.clone()).unwrap(),
                    ),
                    Some(STEER) => serde_json::to_value(
                        serde_json::from_value::<SteerCommandRequest>(request.clone()).unwrap(),
                    ),
                    _ => panic!("unexpected operation"),
                }
                .unwrap();
                Ok(Some(reply(json!({"status": 200, "body": body}))))
            })
        }))
        .await;
        let reply = json!({
            "questionId": "question-1", "question": "Which environment?", "answer": "  Staging  ",
            "source": {"chatId": "1000000000000001", "transcriptViewId": "view-1", "ordinal": 3},
        });
        let text = async_question_reply_text(&parse_async_question_reply(Some(&reply)).unwrap().unwrap());
        let common = json!({
            "chatId": "1000000000000001", "transcriptViewId": "view-1",
            "expectedAgentId": "codex", "expectedAgentOwnershipEpoch": "owner-1",
            "clientRequestId": "request-1", "clientMessageId": "message-1", "questionReply": reply,
        });
        for (route, field) in [(RUN, "command"), (STEER, "content")] {
            let mut body = common.clone();
            body[field] = text.clone().into();
            if route == STEER {
                body["whenTurnUnavailable"] = "reject".into();
            }
            let raw = serde_json::to_vec(&body).unwrap();
            let headers = format!(
                "{CLI_SERVER_INSTANCE_HEADER}: controller\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
                raw.len(),
            );
            let response = f.request(route, &headers, &raw).await;
            assert_eq!(response.status, 200);
            for (key, value) in body.as_object().unwrap() {
                assert_eq!(&response.body[key], value, "{route}: {key}");
            }
        }
        f.close().await;
    }).await;
}

#[cfg(unix)]
#[tokio::test]
async fn existing_shared_readable_directories_retain_their_modes_while_the_socket_is_private() {
    use std::os::unix::fs::PermissionsExt;

    test(async {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("executor");
        std::fs::create_dir(&data_dir).unwrap();
        std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o775)).unwrap();
        let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Executor)
            .await
            .unwrap();
        let gateway = CliGateway::start(&endpoint, Rc::new(|| None))
            .await
            .unwrap();
        let private = data_dir.join(".ipc");
        let socket = private.join("cli.sock");
        for (path, mode) in [
            (data_dir.as_path(), 0o775),
            (private.as_path(), 0o700),
            (socket.as_path(), 0o600),
        ] {
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                mode
            );
        }
        gateway.dispose().await.unwrap();
        assert!(!tokio::fs::try_exists(socket).await.unwrap());
        assert!(!std::fs::exists(data_dir.join("runtime.json")).unwrap());
    })
    .await;
}

#[tokio::test]
async fn question_answers_respect_gateway_envelope_overhead_and_preserve_smaller_notes() {
    test(async {
        const ROUTE: &str = "POST /api/v1/chats/permissions/decision";
        const CHAT: &str = "1234567890123456";
        let received = Rc::new(RefCell::new(Vec::new()));
        let f = Fixture::new(Rc::new({
            let received = received.clone();
            move |call, _, _, _| {
                assert_eq!(call.request["http"]["operation"], ROUTE);
                received.borrow_mut().push(call.request["http"]["body"].clone());
                Box::pin(async { Ok(Some(reply(json!({"status": 200, "body": {"success": true}})))) })
            }
        })).await;
        let answers: Vec<_> = (0..4).map(|index| json!({
            "questionId": format!("question-{index}"),
            "selectedOptionIds": ["preset"],
            "text": if index < 3 { "x".repeat(ASK_USER_QUESTION_TEXT_MAX_BYTES) } else { String::new() },
        })).collect();
        let mut body = json!({
            "chatId": CHAT, "clientRequestId": "question-answer",
            "permissionOccurrenceId": "question-occurrence", "allow": true, "alwaysAllow": false,
            "control": {"serverInstanceId": "controller", "chatId": CHAT, "runId": "run-1",
                "permissionOccurrenceId": "question-occurrence"},
            "response": {"type": "ask-user-question-response", "outcome": "answered", "answers": answers},
        });
        let limit = cli_request_bytes(RpcLane::Primary);
        let empty_size = serde_json::to_vec(&body).unwrap().len();
        body["response"]["answers"][3]["text"] = "x".repeat(limit - 1 - empty_size).into();
        let normalized = normalize_ask_user_question_decision_response(&body["response"]).unwrap();
        assert_eq!(serde_json::to_value(normalized).unwrap(), body["response"]);
        let raw = serde_json::to_vec(&body).unwrap();
        assert_eq!(raw.len(), limit - 1);
        let envelope = json!({"expectedServerInstanceId": "controller",
            "http": {"operation": ROUTE, "query": [], "body": body}});
        assert!(serde_json::to_vec(&envelope).unwrap().len() + CLI_ENVELOPE_BYTES > limit);
        let headers = |len| format!(
            "{CLI_SERVER_INSTANCE_HEADER}: controller\r\nContent-Type: application/json\r\nContent-Length: {len}\r\n",
        );
        f.request(ROUTE, &headers(raw.len()), &raw).await.assert_error(413, "CLI_REQUEST_TOO_LARGE");
        assert!(received.borrow().is_empty());
        body["response"]["answers"][3]["text"] = "  Smaller note\nPreserve whitespace.  ".into();
        let raw = serde_json::to_vec(&body).unwrap();
        assert_eq!(f.request(ROUTE, &headers(raw.len()), &raw).await.status, 200);
        assert_eq!(*received.borrow(), [body]);
        f.close().await;
    }).await;
}

#[tokio::test]
async fn bulk_uploads_reserve_slots_before_body_and_leave_primary_usable() {
    test(async {
        let f = Fixture::new(fixture_handler()).await;
        let valid = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        let mut uploads = Vec::new();
        let headers = format!("{valid}Content-Type: application/json\r\nContent-Length: 100\r\nExpect: 100-continue\r\n");
        for _ in 0..12 {
            let mut upload = f.connect().await;
            send(&mut upload, RUN, &headers, b"").await;
            let mut started = [0; b"HTTP/1.1 100 Continue\r\n\r\n".len()];
            upload.read_exact(&mut started).await.unwrap();
            assert_eq!(&started, b"HTTP/1.1 100 Continue\r\n\r\n");
            uploads.push(upload);
        }
        let rejected = f.request(RUN, &valid, b"").await;
        rejected.assert_error(503, "CLI_SERVICE_BUSY");
        assert!(rejected.headers.contains("retry-after: 1"));
        assert_eq!(f.request(CONTEXT, &valid, b"").await.status, 200);
        assert_eq!(f.request("POST /api/v1/chats/stop", &valid, b"").await.status, 201);
        drop(uploads);
        f.close().await;
    }).await;
}

#[tokio::test]
async fn upload_cannot_dispatch_to_a_replaced_controller() {
    test(async {
        let (dispatched, mut calls) = mpsc::unbounded_channel();
        let fallback = fixture_handler();
        let f = Fixture::new(Rc::new(move |call, signal, guard, observe| {
            if call.method == RpcMethod::ControllerCliRequest {
                dispatched.send(()).unwrap();
            }
            fallback(call, signal, guard, observe)
        }))
        .await;
        let valid = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        let headers = format!(
            "{valid}Content-Type: application/json\r\nContent-Length: 2\r\nExpect: 100-continue\r\n"
        );
        let mut upload = f.connect().await;
        send(&mut upload, RUN, &headers, b"").await;
        let mut started = [0; b"HTTP/1.1 100 Continue\r\n\r\n".len()];
        upload.read_exact(&mut started).await.unwrap();
        assert_eq!(&started, b"HTTP/1.1 100 Continue\r\n\r\n");

        let replacement = Fixture::new(fixture_handler()).await;
        let retired = f
            .current_connection
            .replace(replacement.current_connection.borrow().clone())
            .unwrap();
        assert!(retired.primary.active());
        upload.write_all(b"{}").await.unwrap();
        receive(&mut upload)
            .await
            .assert_error(503, "CLI_CONTROLLER_UNAVAILABLE");
        assert!(calls.try_recv().is_err());
        assert_eq!(f.request(CONTEXT, &valid, b"").await.status, 200);
        f.close().await;
        replacement.close().await;
    })
    .await;
}

#[tokio::test]
async fn slow_response_drains_keep_slots_after_the_rpc_replies() {
    test(async {
        let (started, mut responses) = mpsc::unbounded_channel();
        let fallback = fixture_handler();
        let (worker, controller, connection, _controller_connection) =
            pair(Rc::new(move |call, signal, guard, observe| {
                if call.method == RpcMethod::ControllerCliDescribe {
                    return fallback(call, signal, guard, observe);
                }
                started.send(()).unwrap();
                Box::pin(async {
                    Ok(Some(reply(
                        json!({"status":200,"body": {"data":"x".repeat(96 * 1024)}}),
                    )))
                })
            }))
            .await;
        let valid = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        let gateway = Rc::new(Gateway {
            generation: Generation::new_v4(),
            current_connection: Rc::new(move || Some(Rc::clone(&connection))),
            stop: CancellationToken::new(),
            admission: CliAdmission::default(),
            responses: Rc::default(),
        });
        let mut clients = Vec::new();
        let mut sockets = JoinSet::new();
        for _ in 0..12 {
            let (mut client, server) = duplex(512);
            sockets.spawn_local(serve_http(server, Rc::clone(&gateway), HTTP_TIMEOUTS));
            send(&mut client, "GET /api/v1/preambles", &valid, b"").await;
            responses.recv().await.unwrap();
            assert_eq!(client.read_u8().await.unwrap(), b'H');
            clients.push(client);
        }
        let connect = |sockets: &mut JoinSet<()>| -> DuplexStream {
            let (client, server) = duplex(512);
            sockets.spawn_local(serve_http(server, Rc::clone(&gateway), HTTP_TIMEOUTS));
            client
        };
        request(
            &mut connect(&mut sockets),
            "GET /api/v1/preambles",
            &valid,
            b"",
        )
        .await
        .assert_error(503, "CLI_SERVICE_BUSY");
        assert_eq!(
            request(&mut connect(&mut sockets), CONTEXT, &valid, b"")
                .await
                .status,
            200
        );
        for mut client in clients {
            let mut data = Vec::new();
            client.read_to_end(&mut data).await.unwrap();
            assert!(data.len() > 96 * 1024);
        }
        while sockets.join_next().await.is_some() {}
        assert_eq!(gateway.responses.total.get(), 0);
        controller.dispose().await;
        worker.dispose().await;
    })
    .await;
}

#[tokio::test]
async fn incomplete_headers_and_uploads_have_total_deadlines() {
    test(async {
        let (worker, controller, connection, _controller_connection) =
            pair(Rc::new(|_, _, _, _| {
                panic!("An unfinished request reached the controller")
            }))
            .await;
        let valid = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\nContent-Length: 2\r\n");
        let gateway = Rc::new(Gateway {
            generation: Generation::new_v4(),
            current_connection: Rc::new(move || Some(Rc::clone(&connection))),
            stop: CancellationToken::new(),
            admission: CliAdmission::default(),
            responses: Rc::default(),
        });
        for partial in [
            "GET / HTTP/1.1\r\n".to_owned(),
            format!("{RUN} HTTP/1.1\r\nHost: localhost\r\n{valid}\r\n{{"),
        ] {
            let (mut client, server) = duplex(512);
            let task = tokio::task::spawn_local(serve_http(
                server,
                Rc::clone(&gateway),
                HttpTimeouts {
                    head: Duration::from_millis(100),
                    request: Duration::from_millis(250),
                },
            ));
            client.write_all(partial.as_bytes()).await.unwrap();
            let response = timeout(Duration::from_secs(2), receive(&mut client))
                .await
                .unwrap();
            assert_eq!(response.status, 408);
            assert!(response.headers.contains("connection: close"));
            task.await.unwrap();
        }
        controller.dispose().await;
        worker.dispose().await;
    })
    .await;
}

#[tokio::test]
async fn socket_abort_cancels_rpc_and_link_loss_never_replays_mutations() {
    test(async {
        let (entered, mut calls) = mpsc::unbounded_channel();
        let (cancelled, mut aborts) = mpsc::unbounded_channel();
        let f = Fixture::new(Rc::new(move |call, signal, _, _| {
            assert_eq!(call.method, RpcMethod::ControllerCliRequest);
            entered.send(()).unwrap();
            let cancelled = cancelled.clone();
            Box::pin(async move {
                signal.cancelled().await;
                cancelled.send(()).unwrap();
                Ok(Some(reply(json!({"status":200,"body":{"ok":true}}))))
            })
        }))
        .await;
        let valid = format!("{CLI_SERVER_INSTANCE_HEADER}: controller\r\n");
        let mut abandoned = f.connect().await;
        send(&mut abandoned, "POST /api/v1/chats/fork", &valid, b"").await;
        calls.recv().await.unwrap();
        drop(abandoned);
        timeout(CAPTURE_WAIT, aborts.recv())
            .await
            .expect("HTTP close did not reach the controller")
            .unwrap();

        let mut pending = f.connect().await;
        send(&mut pending, RUN, &valid, b"").await;
        calls.recv().await.unwrap();
        f.controller.dispose().await;
        let failure = receive(&mut pending).await;
        failure.assert_error(503, "CLI_OUTCOME_UNKNOWN");
        assert_eq!(failure.body["retryable"], false);
        let disconnected = f.request(RUN, &valid, b"").await;
        disconnected.assert_error(503, "CLI_CONTROLLER_UNAVAILABLE");
        assert_eq!(disconnected.body["retryable"], true);
        assert!(calls.try_recv().is_err());

        let replayed = Rc::new(Cell::new(0));
        let respond = fixture_handler();
        let handler: RpcHandler = Rc::new({
            let replayed = replayed.clone();
            move |call, signal, guard, undelivered| {
                if call.request["http"]["operation"] == RUN {
                    replayed.update(|count| count + 1);
                }
                respond(call, signal, guard, undelivered)
            }
        });
        let (worker, controller, current, _reverse) = pair(handler).await;
        f.current_connection.replace(Some(current));
        let resumed = f.request("GET /api/v1/preambles", &valid, b"").await;
        assert_eq!(resumed.status, 201);
        assert_eq!(resumed.body["http"]["operation"], "GET /api/v1/preambles");
        assert_eq!(replayed.get(), 0);

        f.close().await;
        controller.dispose().await;
        worker.dispose().await;
    })
    .await;
}
