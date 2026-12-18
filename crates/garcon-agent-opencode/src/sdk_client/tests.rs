use std::{cell::Cell, rc::Rc};

use futures::StreamExt;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::oneshot,
    task::JoinHandle,
};

use super::*;
use crate::sse_events::stream_global_events;

impl OpenCodeSdkClient {
    pub(crate) fn new(base_url: &str) -> Self {
        Self {
            feed: Rc::default(),
            base_url: base_url.trim_end_matches('/').to_owned(),
            service: None,
        }
    }
}

pub(crate) const CONNECTION_CLOSED: &str =
    "ECONNRESET: The connection closed before the response was complete.";

#[derive(Clone, Copy, Debug)]
pub(crate) enum BodyFault {
    Reset,
    Truncated,
    InvalidChunk,
}

pub(crate) async fn serve_held_chunked_body(
    status: &str,
    media: &str,
    first_chunk: &str,
    fault: BodyFault,
) -> (String, oneshot::Sender<()>, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let (release, hold) = oneshot::channel();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {media}\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{first_chunk}\r\n",
        first_chunk.len()
    );
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(&mut socket);
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        socket.write_all(response.as_bytes()).await.unwrap();
        hold.await.unwrap();
        match fault {
            BodyFault::Reset => socket.set_zero_linger().unwrap(),
            BodyFault::Truncated => socket.shutdown().await.unwrap(),
            BodyFault::InvalidChunk => {
                socket.write_all(b"Z\r\n").await.unwrap();
                socket.shutdown().await.unwrap();
            }
        }
    });
    (format!("http://{address}"), release, server)
}

async fn assert_body_failure(
    status: &str,
    media: &str,
    fragment: &str,
    fault: BodyFault,
    expected: &str,
) {
    let (url, release, server) = serve_held_chunked_body(status, media, fragment, fault).await;
    let response = provider_http::send_with_proxy(
        &ProviderProxyPolicy::Direct,
        Method::GET,
        &url,
        header::HeaderMap::new(),
        None,
    )
    .await
    .unwrap();
    let mut read = std::pin::pin!(decode_response(OpenCodeRequest::SessionMessages, response));
    assert!(futures::poll!(&mut read).is_pending());
    release.send(()).unwrap();
    let failure = tokio::time::timeout(std::time::Duration::from_secs(2), read)
        .await
        .unwrap()
        .expect_err("interrupted response");
    assert_eq!(failure.to_string(), expected);
    server.await.unwrap();
}

#[tokio::test]
async fn reports_a_reset_during_a_successful_json_body() {
    assert_body_failure(
        "200 OK",
        "application/json",
        "[{\"id\":",
        BodyFault::Reset,
        CONNECTION_CLOSED,
    )
    .await;
}

#[tokio::test]
async fn reports_premature_eof_during_a_successful_text_body() {
    assert_body_failure(
        "200 OK",
        "text/plain",
        "partial text",
        BodyFault::Truncated,
        CONNECTION_CLOSED,
    )
    .await;
}

#[tokio::test]
async fn reports_a_reset_during_an_http_error_body() {
    assert_body_failure(
        "500 Internal Server Error",
        "application/json",
        "{\"error\":",
        BodyFault::Reset,
        CONNECTION_CLOSED,
    )
    .await;
}

#[tokio::test]
async fn retains_an_unrelated_http_body_failure() {
    assert_body_failure(
        "200 OK",
        "application/json",
        "[{\"id\":",
        BodyFault::InvalidChunk,
        "error decoding response body",
    )
    .await;
}

pub(crate) async fn serve_once(
    status: &str,
    content_type: Option<&str>,
    body: &str,
) -> (OpenCodeSdkClient, JoinHandle<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind fixture");
    let address = listener.local_addr().expect("fixture address");
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(content_type) = content_type {
        response.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    response.push_str("\r\n");
    response.push_str(body);
    let received = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept SDK request");
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let size = socket.read(&mut buffer).await.expect("read request");
            assert_ne!(size, 0, "request closes before headers");
            request.extend_from_slice(&buffer[..size]);
            let Some(header_end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
            let body_len = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map_or(0, |value| {
                    value
                        .trim()
                        .parse::<usize>()
                        .expect("request content length")
                });
            if request.len() >= header_end + 4 + body_len {
                break;
            }
        }
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        socket.shutdown().await.expect("finish response");
        String::from_utf8(request).expect("request UTF-8")
    });
    (
        OpenCodeSdkClient::new(&format!("http://{address}")),
        received,
    )
}

fn parameters(value: Value) -> Map<String, Value> {
    value.as_object().expect("object parameters").clone()
}

#[test]
fn matches_the_v2_api_request_bytes() {
    use OpenCodeRequest as Op;
    use garcon_cases::{CaseError, replay, round_tripped, text};

    const BASE_URL: &str = "http://127.0.0.1:9911";
    const OPERATIONS: &[OpenCodeRequest] = &[
        Op::Plugins,
        Op::ConfigProviders,
        Op::ProviderList,
        Op::SessionCreate,
        Op::SessionDelete,
        Op::SessionGet,
        Op::SessionUpdate,
        Op::SessionMessages,
        Op::SessionPrompt,
        Op::SessionPromptAsync,
        Op::SessionFork,
        Op::SessionAbort,
        Op::SessionSummarize,
        Op::SessionRevert,
        Op::MoveSession,
        Op::PermissionReply,
        Op::QuestionReply,
        Op::QuestionReject,
        Op::SessionModel,
        Op::SessionActive,
        Op::SessionInbox,
    ];
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/sdk-wire"),
        |function, args| {
            if function != "sdkRequest" {
                return Err(CaseError::unhandled(function));
            }
            let name =
                text(function, args.first())?.ok_or_else(|| CaseError::unhandled(function))?;
            let operation = OPERATIONS
                .iter()
                .find(|op| format!("{op:?}") == name)
                .copied()
                .ok_or_else(|| CaseError::unhandled(function))?;
            let parameters = round_tripped(function, args.get(1))?
                .and_then(|value| value.as_object().cloned())
                .ok_or_else(|| CaseError::unhandled(function))?;
            let req = OpenCodeSdkClient::new(BASE_URL).build_request(operation, parameters);
            Ok(json!({
                "method": req.method.as_str(),
                "target": req.url.strip_prefix(BASE_URL).expect("target under the fixture base"),
                "contentType": req.body.as_ref().map(|_| "application/json"),
                "body": req.body.map(|bytes| String::from_utf8(bytes).expect("JSON bytes")),
            }))
        },
    );
}

#[tokio::test]
async fn transport_sends_scoped_prompt_with_encoded_path_and_ordered_body() {
    let (client, received) = serve_once(
        "200 OK",
        Some("application/json"),
        r#"{"data":{"id":"msg_input","sessionID":"session/a?#%"}}"#,
    )
    .await;
    let _submission = client
        .feed
        .register("session/a?#%", "msg_input", "prt_input", false, None)
        .unwrap();
    let response = client
        .exchange(
            OpenCodeRequest::SessionPrompt,
            parameters(json!({
                "sessionID": "session/a?#%",
                "id":"msg_input", "parts": [{"type":"text","text":"sample"}],
                "ignored": "not a request field",
                "variant": "high",
                "directory": "/repo a",
            })),
            &AbortSignal::new(),
        )
        .await
        .expect("prompt response");
    let request = received.await.expect("observed request");
    let (headers, body) = request.split_once("\r\n\r\n").expect("request framing");
    assert_eq!(
        headers.lines().next(),
        Some("POST /session/session%2Fa%3F%23%25/prompt HTTP/1.1")
    );
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("content-type: application/json")
    );
    assert_eq!(body, r#"{"id":"msg_input","text":"sample"}"#);
    assert_eq!(response["data"]["id"], "msg_input");
    assert_eq!(response["response"]["status"], 200);
}

#[tokio::test]
async fn transport_preserves_an_error_body_and_sends_empty_fork_body_at_the_tip() {
    let (client, received) = serve_once(
        "404 Not Found",
        Some("application/json"),
        r#"{"name":"NotFoundError","data":{"message":"session missing"}}"#,
    )
    .await;
    let response = client
        .request(
            OpenCodeRequest::SessionFork,
            parameters(json!({"sessionID": "source"})),
            &AbortSignal::new(),
        )
        .await
        .expect("SDK reports the refused response");
    let request = received.await.expect("observed request");
    assert!(request.starts_with("POST /session/source/fork HTTP/1.1\r\n"));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("content-type: application/json")
    );
    assert!(request.ends_with("\r\n\r\n{}"));
    assert_eq!(response["error"]["name"], "NotFoundError");
    assert_eq!(response["error"]["data"]["message"], "session missing");
    assert_eq!(response["response"]["status"], 404);
}

#[tokio::test]
async fn transport_rejects_exact_html_content_type_before_decoding() {
    let (client, received) = serve_once("200 OK", Some("text/html"), "<html>").await;
    let failure = client
        .request(
            OpenCodeRequest::ConfigProviders,
            Map::new(),
            &AbortSignal::new(),
        )
        .await
        .expect_err("SDK rejects HTML");
    assert_eq!(
        failure.to_string(),
        "Request is not supported by this version of OpenCode Server (Server responded with text/html)"
    );
    assert!(
        received
            .await
            .expect("observed request")
            .starts_with("GET /plugin HTTP/1.1\r\n")
    );
}

#[tokio::test]
async fn global_stream_requires_a_subscription_and_preserves_heartbeats() {
    let body = concat!(
        ": comment\n\n",
        "data: {\"id\":\"evt_first\",\"type\":\"server.connected\",\"data\":{\"stream\":\"sub\"}}\n\n",
        ": heartbeat\n\n",
        "id: wire-id\ndata: {\"type\":\"session.status\",\ndata: \"id\":\"payload-id\",\"data\":{\"sessionID\":\"foreign\"}}\n\n",
        "data: {\"type\":\"incomplete\"}",
    );
    let (client, received) = serve_once("200 OK", Some("text/event-stream"), body).await;
    let connected = Rc::new(Cell::new(0));
    let mut events = stream_global_events(&client, &AbortSignal::new(), {
        let connected = connected.clone();
        move || connected.set(connected.get() + 1)
    })
    .await
    .expect("open global stream");
    assert_eq!(connected.get(), 0);
    assert_eq!(
        events.next().await.unwrap().unwrap().kind,
        "server.heartbeat"
    );
    assert_eq!(connected.get(), 1);
    assert_eq!(
        events
            .next()
            .await
            .expect("EOF error")
            .expect_err("EOF fails")
            .to_string(),
        "OpenCode event stream ended"
    );
    assert!(events.next().await.is_none());
    assert!(
        received
            .await
            .expect("observed request")
            .starts_with("GET /event HTTP/1.1\r\n")
    );
}

#[tokio::test]
async fn valid_global_event_before_connected_fails_the_stream() {
    let (client, received) = serve_once(
        "200 OK",
        Some("text/event-stream"),
        "data: {\"id\":\"evt_first\",\"type\":\"session.status\",\"data\":{}}\n\n",
    )
    .await;
    let mut events = stream_global_events(&client, &AbortSignal::new(), || {
        panic!("unexpected connected callback")
    })
    .await
    .expect("open global stream");
    assert_eq!(
        events
            .next()
            .await
            .expect("event error")
            .expect_err("event before connected")
            .to_string(),
        "Invalid OpenCode server.connected sequence"
    );
    received.await.expect("observed request");
}

#[tokio::test]
async fn sdk_preserves_false_blank_line_at_a_crlf_chunk_boundary() {
    let before: &[u8] = b"data: {\"payload\":\r";
    let after: &[u8] = b"\ndata: {\"type\":\"server.connected\"}}\r\n\r\n";
    let chunks = futures::stream::iter([Ok::<_, std::io::Error>(before), Ok(after)]);
    let mut events = read_sdk_events(chunks, AbortSignal::new());
    assert_eq!(
        events
            .next()
            .await
            .expect("false frame")
            .expect("raw invalid JSON"),
        r#"{"payload":"#
    );
    assert_eq!(
        events
            .next()
            .await
            .expect("second frame")
            .expect("raw invalid JSON"),
        r#"{"type":"server.connected"}}"#
    );
    assert!(events.next().await.is_none());
}

#[test]
fn permits_only_the_registered_fork_notice_before_the_first_prompt() {
    let source = json!({"fork":{"sessionID":"ses_parent"}});
    let notice = json!({"type":"synthetic","id":"msg_fork_notice_ses_child","sessionID":"ses_child","delivery":"steer"});
    let pending = json!([notice]);
    assert!(admissible_inbox("ses_child", &source, &pending));
    assert!(!admissible_inbox("ses_other", &source, &pending));
    assert!(!admissible_inbox("ses_child", &json!({}), &pending));
    assert!(!admissible_inbox(
        "ses_child",
        &source,
        &json!([notice,{"type":"user"}])
    ));
    assert!(!admissible_inbox(
        "ses_child",
        &source,
        &json!([{"type":"synthetic","id":"msg_recovery"}])
    ));
}
