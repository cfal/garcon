use std::path::Path;
use std::{net::SocketAddr, time::Duration};

use garcon_stores::tickets::{service::TicketServiceOptions, setup::initialize_tickets};
use http::{Request, header::CACHE_CONTROL};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    task::LocalSet,
};
use tokio_util::sync::CancellationToken;

use crate::{
    file_response::buffered_body,
    http_route::invoke_raw_route,
    http_route_types::RouteBody,
    listener::{Listener, RequestBody},
};

use super::*;

fn runtime(path: &Path) -> Rc<TicketRuntime> {
    Rc::new(initialize_tickets(
        path,
        TicketServiceOptions {
            chat_exists: None,
            commands_enabled: Rc::new(|| true),
            on_invalidated: None,
            clock: Rc::new(garcon_js::ManualClock::new(1_735_776_000_000)),
        },
    ))
}

async fn post_chunks(runtime: &Rc<TicketRuntime>, chunks: &[&[u8]], end: bool) -> (u16, Value) {
    let listener = Listener::bind(
        "0.0.0.0",
        0,
        2 * garcon_contract::tickets::TICKET_LIMITS.request_bytes,
        0,
    )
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
    let mut socket = TcpStream::connect(address).await.unwrap();
    socket.write_all(b"POST /api/v1/tickets/mutate HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
    for chunk in chunks {
        socket
            .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
            .await
            .unwrap();
        socket.write_all(chunk).await.unwrap();
        socket.write_all(b"\r\n").await.unwrap();
    }
    if end {
        socket.write_all(b"0\r\n\r\n").await.unwrap();
    }
    let read = tokio::time::timeout(Duration::from_secs(3), async {
        let mut socket = BufReader::new(&mut socket);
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
    .await;
    drop(socket);
    shutdown.cancel();
    serving.await.unwrap();
    let (head, body) = read.expect("ticket route replies before the client finishes its request");
    assert!(head.contains("\r\ncache-control: no-store"), "{head}");
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        garcon_js::json::from_slice(&body).unwrap(),
    )
}

#[tokio::test]
async fn bounds_streamed_bodies_without_waiting_for_excess_input() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let limit = garcon_contract::tickets::TICKET_LIMITS.request_bytes;
            let (status, body) = post_chunks(&runtime, &[&vec![b'x'; limit], b"x"], false).await;
            assert_eq!(status, 413);
            assert_eq!(body["errorCode"], "TICKET_REQUEST_TOO_LARGE");
            assert!(
                runtime
                    .service()
                    .unwrap()
                    .list(&serde_json::json!({}))
                    .unwrap()
                    .items
                    .is_empty()
            );
        })
        .await;
}

#[tokio::test]
async fn decodes_utf8_across_streamed_chunk_boundaries_before_validating_json() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let title = "Synthetic \u{10348}";
            let payload = serde_json::to_vec(&serde_json::json!({
                "requestId":"00000000-0000-4000-8000-000000000001",
                "expectedStoreId":runtime.service().unwrap().store_id(),
                "payload":{"action":"create","input":{"title":title,"project":"Frozen"}},
            }))
            .unwrap();
            let chunks: Vec<_> = payload.chunks(1).collect();
            let (status, body) = post_chunks(&runtime, &chunks, true).await;
            assert_eq!(status, 201);
            assert_eq!(body["ticket"]["title"], title);
            assert_eq!(
                runtime
                    .service()
                    .unwrap()
                    .list(&serde_json::json!({}))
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
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing");
    let runtime = runtime(&missing);
    assert!(runtime.service().is_err());
    let routes = create_ticket_routes(&runtime);
    let path = "/api/v1/tickets";
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::get(url.as_str())
        .body(RequestBody::buffered(
            bytes::Bytes::new(),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[path][&Method::GET],
        request,
        url,
        HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 12345).into()),
    )
    .await
    .unwrap();
    assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
    let crate::http_route_types::RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected ticket JSON");
    };
    let body: Value = garcon_js::json::from_slice(body).unwrap();
    assert_eq!(body["errorCode"], "TICKET_STORAGE_UNAVAILABLE");
    assert_eq!(body["success"], false);
    assert!(body.get("items").is_none());
    assert!(!missing.exists());
}
