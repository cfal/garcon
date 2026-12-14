use std::{cell::Cell, net::SocketAddr, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::Notify,
    task::LocalSet,
};

use crate::{
    http_route::{HttpRouteOptions, HttpRouter},
    http_route_types::{AuthenticateHttpRequest, RouteFuture, WorkspaceWriteFence},
    listener::Listener,
};

use super::*;

struct NoAuth;

impl AuthenticateHttpRequest for NoAuth {
    fn authenticate<'a>(
        &'a self,
        _: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<crate::http_route_types::RouteResponse>>> {
        Box::pin(async { Ok(ServerPrincipal::Local) })
    }
}

async fn serve(
    routes: RouteMap<Route>,
) -> (SocketAddr, CancellationToken, tokio::task::JoinHandle<()>) {
    let listener = Listener::bind("127.0.0.1", 0, 64 << 20, Duration::ZERO)
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let router = Rc::new(HttpRouter::new(
        routes,
        HttpRouteOptions {
            base_path: String::new(),
            auth_disabled: true,
            compression_enabled: false,
            server_instance_id: None,
            shutting_down: Rc::new(Cell::new(false)),
        },
        Rc::new(NoAuth),
    ));
    let shutdown = CancellationToken::new();
    let serving = tokio::task::spawn_local(listener.serve(
        move |request, peer| {
            let router = router.clone();
            async move { router.handle(request, peer).await }
        },
        shutdown.clone(),
    ));
    (address, shutdown, serving)
}

async fn exchange(address: SocketAddr, head: &str, chunks: &[&[u8]]) -> String {
    let mut socket = TcpStream::connect(address).await.unwrap();
    socket.write_all(head.as_bytes()).await.unwrap();
    for chunk in chunks {
        if socket.write_all(chunk).await.is_err() {
            break;
        }
    }
    let mut response = Vec::new();
    let mut chunk = [0u8; 8192];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !complete(&response) {
        match tokio::time::timeout_at(deadline, socket.read(&mut chunk)).await {
            Ok(Ok(read)) if read > 0 => response.extend_from_slice(&chunk[..read]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&response).into_owned()
}

fn complete(response: &[u8]) -> bool {
    let text = String::from_utf8_lossy(response);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .is_some_and(|length| body.len() >= length)
}

fn escaped_bundle_body(content_bytes: usize) -> String {
    let source = "\\u0001".repeat(content_bytes);
    format!(
        r#"{{"draftRevision":9,"bundle":{{"semanticsVersion":"garcon-workflows/3 monty-1.7.0","entry":"main.py","files":{{"main.py":"{source}"}}}}}}"#
    )
}

#[tokio::test]
async fn caps_streamed_and_declared_bodies_before_parsing_in_the_real_router() {
    LocalSet::new()
        .run_until(async {
            let recorder = Rc::new(Recorder::default());
            let (address, shutdown, serving) = serve(create_workflow_authoring_routes(recorder.clone())).await;
            let head = "POST /api/v1/workflows/validate HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n";
            let block = vec![b' '; 1 << 20];
            let mut frame = format!("{:x}\r\n", block.len()).into_bytes();
            frame.extend_from_slice(&block);
            frame.extend_from_slice(b"\r\n");
            let frames: Vec<&[u8]> = std::iter::repeat_n(frame.as_slice(), 8)
                .chain([b"0\r\n\r\n".as_slice()])
                .collect();
            let chunked = exchange(address, head, &frames).await;
            assert!(chunked.starts_with("HTTP/1.1 413 "), "{}", &chunked[..chunked.len().min(300)]);
            assert!(chunked.contains("WORKFLOW_REQUEST_TOO_LARGE"));

            let declared = format!(
                "POST /api/v1/workflows/simulate HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                SIMULATE_BODY.bytes + 1
            );
            let declared = exchange(address, &declared, &[]).await;
            assert!(declared.starts_with("HTTP/1.1 413 "), "{declared}");
            assert!(declared.contains("WORKFLOW_REQUEST_TOO_LARGE"));
            assert!(recorder.calls.borrow().is_empty());

            let body = escaped_bundle_body(WORKFLOW_MAX_BUNDLE_BYTES - "main.py".len());
            assert!(body.len() > 6 * (1 << 20));
            assert!(body.len() <= VALIDATE_BODY.bytes);
            let head = format!(
                "POST /api/v1/workflows/validate HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let accepted = exchange(address, &head, &[body.as_bytes()]).await;
            assert!(accepted.starts_with("HTTP/1.1 200 "), "{}", &accepted[..accepted.len().min(300)]);
            assert_eq!(*recorder.calls.borrow(), ["validate:9"]);
            shutdown.cancel();
            serving.await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn refuses_non_browser_principals_before_reading_a_body() {
    let recorder = Rc::new(Recorder::default());
    let routes = create_workflow_authoring_routes(recorder.clone());
    let oversized = " ".repeat(VALIDATE_BODY.bytes + 1);
    for context in [
        HttpRouteContext::private_cli(None),
        HttpRouteContext::delegated("executor-a".into(), peer(), || Ok(())),
    ] {
        let (status, body) = call(
            &routes,
            Method::POST,
            "/api/v1/workflows/validate",
            Some(&oversized),
            context,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["errorCode"], "WORKFLOW_BROWSER_REQUIRED");
    }
    assert!(recorder.calls.borrow().is_empty());
}

fn decide_request() -> Request<RequestBody> {
    Request::post("http://localhost/api/v1/workflows/runs/decide")
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(
                json!({
                    "requestId": "request-a", "runId": "run-a", "operationId": "operation-a",
                    "choice": "approved", "fields": {}
                })
                .to_string()
                .into(),
            ),
            CancellationToken::new(),
        ))
        .unwrap()
}

#[tokio::test]
async fn an_admitted_mutation_outlives_its_dropped_request() {
    LocalSet::new()
        .run_until(async {
            let gate = Rc::new(Notify::new());
            let recorder = Rc::new(Recorder::default());
            *recorder.gate.borrow_mut() = Some(gate.clone());
            let routes = run_routes(recorder.clone());
            let fence = WorkspaceWriteFence::default();
            let context = browser().with_workspace_writes(Some(fence.clone()));
            let url = Url::parse("http://localhost/api/v1/workflows/runs/decide").unwrap();
            let route = &routes[url.path()][&Method::POST];
            let mut call = Box::pin(invoke_raw_route(route, decide_request(), url, context));
            let entered = recorder.entered.clone();
            tokio::time::timeout(Duration::from_secs(10), async {
                tokio::select! {
                    biased;
                    () = entered.notified() => {}
                    reply = &mut call => panic!("the route finished before the mutation started: {:?}", reply.map(|reply| reply.status())),
                }
            })
            .await
            .expect("the admitted mutation starts");
            assert_eq!(*recorder.calls.borrow(), ["decide:operation-a:approved"]);
            drop(call);
            fence.close();
            gate.notify_one();
            tokio::time::timeout(Duration::from_secs(5), fence.wait())
                .await
                .expect("the admitted mutation drains");
            assert_eq!(*recorder.completed.borrow(), ["decide:operation-a"]);
        })
        .await;
}

#[tokio::test]
async fn a_closed_fence_dispatches_no_mutation() {
    LocalSet::new()
        .run_until(async {
            let recorder = Rc::new(Recorder::default());
            let routes = run_routes(recorder.clone());
            let fence = WorkspaceWriteFence::default();
            fence.close();
            let context = browser().with_workspace_writes(Some(fence));
            let url = Url::parse("http://localhost/api/v1/workflows/runs/decide").unwrap();
            let route = &routes[url.path()][&Method::POST];
            let reply = invoke_raw_route(route, decide_request(), url, context).await;
            assert!(reply.is_err() || reply.is_ok_and(|reply| reply.status() != StatusCode::OK));
            assert!(recorder.calls.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn a_reply_over_its_encoded_limit_is_refused() {
    let recorder = Rc::new(Recorder::default());
    recorder.bundle_bytes.set(REPLY_LIMIT.bytes / 6 + 1);
    let routes = run_routes(recorder.clone());
    let (status, body) = call(
        &routes,
        Method::GET,
        "/api/v1/workflows/bundles?digest=digest-a",
        None,
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["errorCode"], "WORKFLOW_EVALUATION_UNAVAILABLE");
    recorder.bundle_bytes.set(1024);
    let (status, body) = call(
        &routes,
        Method::GET,
        "/api/v1/workflows/bundles?digest=digest-a",
        None,
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["bundle"]["files"]["main.py"].as_str().map(str::len),
        Some(1024)
    );
}

struct Held(std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>);

impl Serialize for Held {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Ok(receiver) = self.0.lock() {
            let _ = receiver.recv_timeout(Duration::from_secs(10));
        }
        serializer.serialize_unit()
    }
}

#[tokio::test]
async fn a_committed_mutation_reply_survives_a_saturated_codec() {
    LocalSet::new()
        .run_until(async {
            let gate = Rc::new(Notify::new());
            let recorder = Rc::new(Recorder::default());
            *recorder.gate.borrow_mut() = Some(gate.clone());
            let codec = Rc::new(JsonCodec::new());
            let routes = create_workflow_run_routes(Some(recorder.clone()), codec.clone());
            let fence = WorkspaceWriteFence::default();
            let url = Url::parse("http://localhost/api/v1/workflows/runs/decide").unwrap();
            let route = &routes[url.path()][&Method::POST];
            let mut decision = Box::pin(invoke_raw_route(
                route,
                decide_request(),
                url.clone(),
                browser().with_workspace_writes(Some(fence.clone())),
            ));
            let entered = recorder.entered.clone();
            tokio::time::timeout(Duration::from_secs(10), async {
                tokio::select! {
                    biased;
                    () = entered.notified() => {}
                    _ = &mut decision => panic!("the route finished before the mutation started"),
                }
            })
            .await
            .expect("the mutation starts");

            let (release, receiver) = std::sync::mpsc::channel::<()>();
            let receiver = std::sync::Arc::new(std::sync::Mutex::new(receiver));
            let signal = CancellationToken::new();
            let mut held: Vec<_> = (0..9)
                .map(|_| Box::pin(codec.encode(Held(receiver.clone()), REPLY_LIMIT, &signal)))
                .collect();
            for future in &mut held {
                assert!(futures::poll!(future.as_mut()).is_pending());
            }
            let probe = codec
                .encode("probe".to_owned(), REPLY_LIMIT, &signal)
                .await
                .expect_err("the codec is saturated");
            assert_eq!(
                probe.downcast_ref::<DomainError>().map(|error| error.code),
                Some(ErrorCode::TRANSCRIPT_WORK_BUSY)
            );

            let (status, body) = call(
                &routes,
                Method::GET,
                "/api/v1/workflows/definitions",
                None,
                browser(),
            )
            .await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["errorCode"], "WORKFLOW_EVALUATION_BUSY");
            assert_eq!(body["retryable"], true);

            let refused = invoke_raw_route(
                route,
                decide_request(),
                url,
                browser().with_workspace_writes(Some(fence.clone())),
            )
            .await
            .unwrap();
            assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                recorder
                    .calls
                    .borrow()
                    .iter()
                    .filter(|call| call.starts_with("decide:"))
                    .count(),
                1
            );

            gate.notify_one();
            let reply = tokio::time::timeout(Duration::from_secs(10), decision)
                .await
                .expect("the committed mutation replies")
                .unwrap();
            assert_eq!(reply.status(), StatusCode::OK);
            let RouteBody::Buffered(Some(bytes)) = reply.into_body() else {
                panic!("a buffered reply");
            };
            let body: Value = garcon_js::json::from_slice(&bytes).unwrap();
            assert_eq!(body["run"]["runId"], "run-a");
            assert_eq!(*recorder.completed.borrow(), ["decide:operation-a"]);

            drop(release);
            drop(held);
            codec.close_and_join().await;
        })
        .await;
}
