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
            trees: Rc::default(),
            writes: Default::default(),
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
    let response = provider_http::send_direct_without_redirects(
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
        Op::SessionWait,
        Op::CancelJob,
        Op::SessionSummarize,
        Op::SessionCancelInput,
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
    let signal = AbortSignal::new();
    let headers = client
        .prompt_headers("session/a?#%", "msg_input", &signal)
        .await
        .unwrap();
    let response = client
        .send(
            OpenCodeRequest::SessionPrompt,
            parameters(json!({
                "sessionID": "session/a?#%",
                "id":"msg_input", "parts": [{"type":"text","text":"sample"}],
                "ignored": "not a request field",
                "variant": "high",
                "directory": "/repo a",
            })),
            headers,
            &signal,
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
            .starts_with("GET /model HTTP/1.1\r\n")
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

#[tokio::test]
async fn interrupt_waits_for_delivery_of_the_registered_input() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr().unwrap()));
    let submission = client
        .feed
        .register("ses_a", "msg_input", "prt_input", false, None)
        .unwrap();
    let signal = AbortSignal::new();
    let params = parameters(json!({"sessionID":"ses_a","promptPartID":"prt_input"}));
    let mut stop = std::pin::pin!(client.interrupt(params, &signal));
    assert!(futures::poll!(&mut stop).is_pending());
    client
        .feed
        .project(json!({
            "type":"session.execution.started", "id":"evt_start", "data":{"sessionID":"ses_a"}
        }))
        .unwrap();
    assert!(futures::poll!(&mut stop).is_pending());
    client
        .feed
        .project(json!({
            "type":"session.inbox.delivered", "id":"evt_delivery",
            "data":{"sessionID":"ses_a","inboxID":"msg_input"}
        }))
        .unwrap();
    let serve = async {
        serve_json(
            &listener,
            "POST /session/ses_a/interrupt ",
            r#"{"interrupted":true}"#,
        )
        .await;
    };
    tokio::select! {
        result=&mut stop=>panic!("premature stop: {result:?}"),
        ()=serve=>{}
    }
    assert!(futures::poll!(&mut stop).is_pending());
    client.feed.project(json!({"type":"session.execution.interrupted","id":"evt_stop","data":{"sessionID":"ses_a"}})).unwrap();
    submission.wait(&signal).await.unwrap();
    let (stop, ()) = tokio::join!(
        stop,
        serve_json(&listener, "POST /experimental/session/ses_a/wait ", "{}")
    );
    stop.unwrap();
    assert!(!client.feed.has_submission("ses_a"));
}

#[tokio::test]
async fn delayed_interrupt_cannot_follow_a_replacement_turn() {
    let client = OpenCodeSdkClient::new("http://127.0.0.1:9911");
    let submission = client
        .feed
        .register("ses_a", "msg_old", "prt_old", false, None)
        .unwrap();
    let signal = AbortSignal::new();
    let params = parameters(json!({"sessionID":"ses_a","promptPartID":"prt_old"}));
    let mut stop = std::pin::pin!(client.interrupt(params.clone(), &signal));
    assert!(futures::poll!(&mut stop).is_pending());
    drop(submission);
    let _next = client
        .feed
        .register("ses_a", "msg_new", "prt_new", false, None)
        .unwrap();
    assert!(stop.await.is_err());
    assert!(
        client
            .request(OpenCodeRequest::SessionQuiesce, params, &signal)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn retired_turn_without_a_submission_only_checks_native_activity() {
    for (body, idle) in [
        (r#"{"ses_a":{"status":"busy"}}"#, false),
        (r#"{"ses_other":{"status":"busy"}}"#, true),
        ("{}", true),
        ("[]", false),
    ] {
        let (client, received) = serve_once("200 OK", Some("application/json"), body).await;
        let params = parameters(json!({"sessionID":"ses_a","promptPartID":"prt_previous"}));
        let result = client
            .request(OpenCodeRequest::SessionQuiesce, params, &AbortSignal::new())
            .await;
        assert_eq!(result.is_ok(), idle);
        assert!(received.await.unwrap().starts_with("GET /session/active "));
    }
}

#[tokio::test]
async fn an_empty_plugin_catalog_still_queries_models_within_the_discovery_budget() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr().unwrap()));
    let server = async {
        serve_json(&listener, "GET /plugin ", "[]").await;
        let held = accept_request(&listener, "GET /plugin ").await;
        serve_json(&listener, "GET /model ", r#"[{"id":"model"}]"#).await;
        drop(held);
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let signal = AbortSignal::new();
        let (result, ()) = tokio::join!(
            crate::model_discovery::read_catalog(
                &client,
                OpenCodeRequest::ConfigProviders,
                std::time::Duration::from_millis(300),
                &signal
            ),
            server
        );
        let (result, ready) = result.unwrap();
        assert!(!ready);
        assert_eq!(result["data"][0]["id"], "model");
    })
    .await
    .unwrap();
}

pub(crate) async fn accept_request(
    listener: &TcpListener,
    method_path: &str,
) -> tokio::net::TcpStream {
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = BufReader::new(socket);
    let mut request = String::new();
    socket.read_line(&mut request).await.unwrap();
    assert!(request.starts_with(method_path), "{request}");
    loop {
        let mut header = String::new();
        assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
        if header == "\r\n" {
            break;
        }
    }
    socket.into_inner()
}

pub(crate) async fn serve_json(listener: &TcpListener, method_path: &str, body: &str) {
    let mut socket = accept_request(listener, method_path).await;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn stop_during_session_lookup_retires_only_the_undispatched_prompt() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr().unwrap()));
    let signal = AbortSignal::new();
    let params = parameters(
        json!({"sessionID":"ses_a","parts":[{"id":"prt_input","type":"text","text":"test"}]}),
    );
    let mut prompt = std::pin::pin!(client.submit(OpenCodeRequest::SessionPrompt, params, &signal));
    assert!(futures::poll!(&mut prompt).is_pending());
    assert!(!client.cancel_preparation("ses_a", "prt_other"));
    assert!(client.cancel_preparation("ses_a", "prt_input"));
    signal.token().cancel();
    assert!(prompt.await.is_err());
    assert!(!client.feed.has_submission("ses_a"));
}

#[tokio::test]
async fn stop_waiting_for_a_report_quietly_cancels_the_owned_job_without_interrupting_an_idle_parent()
 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr().unwrap()));
    let submission = client
        .feed
        .register("ses_a", "msg_input", "prt_input", false, None)
        .unwrap();
    let signal = AbortSignal::new();
    for (kind, mut data) in [
        ("execution.started", json!({})),
        ("inbox.delivered", json!({"inboxID":"msg_input"})),
        ("step.started", json!({"assistantMessageID":"msg_reply"})),
        (
            "tool.input.started",
            json!({"assistantMessageID":"msg_reply","id":"call","name":"subagent"}),
        ),
        (
            "tool.called",
            json!({"assistantMessageID":"msg_reply","id":"call","input":{"sessionID":"ses_child","prompt":"task"}}),
        ),
        (
            "tool.progress",
            json!({"assistantMessageID":"msg_reply","id":"call","metadata":{"sessionID":"ses_child"}}),
        ),
        (
            "tool.success",
            json!({"assistantMessageID":"msg_reply","id":"call","metadata":{"sessionID":"ses_child"}}),
        ),
        ("execution.succeeded", json!({})),
    ] {
        if kind == "tool.success" {
            for event in ["inbox.enqueued", "inbox.delivered", "step.started"] {
                client.feed.project(json!({"type":format!("session.{event}"),"id":format!("evt_{event}"),"data":{"sessionID":"ses_child","inboxID":"msg_child","assistantMessageID":"msg_step","item":{"type":"user","payload":{"text":"task"}}}})).unwrap();
            }
        }
        data["sessionID"] = json!("ses_a");
        client
            .feed
            .project(
                json!({"type":format!("session.{kind}"),"id":format!("evt_{kind}"),"data":data}),
            )
            .unwrap();
    }
    let params = parameters(json!({"sessionID":"ses_a","promptPartID":"prt_input"}));
    let (stop, result, ()) = tokio::join!(
        client.interrupt(params, &signal),
        submission.wait(&signal),
        async {
            serve_json(
                &listener,
                "POST /experimental/job/ses_child/cancel?quiet=true ",
                "{}",
            )
            .await;
            serve_json(&listener, "POST /session/ses_child/interrupt ", "{}").await;
            client.feed.project(json!({"type":"session.execution.interrupted","id":"evt_child_end","data":{"sessionID":"ses_child"}})).unwrap();
            serve_json(
                &listener,
                "POST /experimental/session/ses_child/wait ",
                "{}",
            )
            .await;
            serve_json(
                &listener,
                "GET /session/active ",
                r#"{"ses_a":{"status":"busy"}}"#,
            )
            .await;
            serve_json(&listener, "POST /experimental/session/ses_a/wait ", "{}").await;
            serve_json(&listener, "GET /session/active ", "{}").await;
        }
    );
    stop.unwrap();
    assert_eq!(
        result.unwrap()["data"]["info"]["error"]["name"],
        "MessageAbortedError"
    );
}

#[tokio::test]
async fn a_pending_fork_notice_cannot_run_a_model_step_during_manual_compaction() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr().unwrap()));
    let signal = AbortSignal::new();
    let request = client.submit(
        OpenCodeRequest::SessionSummarize,
        parameters(json!({"sessionID":"ses_child","id":"prt_compact"})),
        &signal,
    );
    let server = async {
        serve_json(
            &listener,
            "GET /session/ses_child ",
            r#"{"id":"ses_child","fork":{"sessionID":"ses_parent"}}"#,
        )
        .await;
        serve_json(&listener, "GET /session/active ", "{}").await;
        serve_json(&listener,"GET /session/ses_child/inbox ",r#"[{"type":"synthetic","id":"msg_fork_notice_ses_child","sessionID":"ses_child","delivery":"steer"}]"#).await;
        if let Ok((_socket, _)) = listener.accept().await {
            panic!("unexpected request after pending fork notice");
        }
    };
    tokio::select! {
        result=request=>assert!(result.unwrap_err().to_string().contains("fork")),
        ()=server=>panic!("server stopped"),
    }
}

#[test]
fn directory_checks_accept_native_path_normalization_and_reject_other_projects() {
    use crate::project_path::same_directory;
    assert!(same_directory("root/project/", "root/./project").unwrap());
    assert!(!same_directory("root/project", "root/project-nested").unwrap());
    assert!(!same_directory("", ".").unwrap());
}

#[tokio::test]
async fn quiescing_a_retired_turn_fences_the_initial_dispatch_during_lookup() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr().unwrap()));
    let signal = AbortSignal::new();
    let params = parameters(
        json!({"sessionID":"ses_a","parts":[{"type":"text","id":"prt_input","text":"pending"}]}),
    );
    let mut prompt = std::pin::pin!(client.submit(OpenCodeRequest::SessionPrompt, params, &signal));
    assert!(futures::poll!(&mut prompt).is_pending());
    let params = parameters(json!({"sessionID":"ses_a","promptPartID":"prt_input"}));
    let mut retire =
        std::pin::pin!(client.request(OpenCodeRequest::SessionQuiesce, params, &signal));
    assert!(matches!(
        futures::poll!(&mut retire),
        std::task::Poll::Ready(Ok(_))
    ));
    assert!(!client.feed.has_submission("ses_a"));
    signal.token().cancel();
    assert!(prompt.await.is_err());
}

impl OpenCodeSdkClient {
    pub(crate) fn test_feed(&self) -> &Rc<SessionFeed> {
        &self.feed
    }
}

#[tokio::test]
async fn caller_abort_while_waiting_for_headers_preserves_the_abort_error() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr().unwrap()));
    let signal = AbortSignal::new();
    let mut request = std::pin::pin!(client.request(
        OpenCodeRequest::SessionMessages,
        session_params("ses_a"),
        &signal
    ));
    let _held = tokio::select! {
        result=&mut request=>panic!("premature reply: {result:?}"),
        socket=accept_request(&listener, "GET /session/ses_a/message")=>socket,
    };
    signal.abort(crate::errors::shared_error(
        "AbortError",
        "history load retired",
    ));
    let failure = request.await.unwrap_err();
    assert_eq!(
        error_of::<NamedError>(failure.as_ref()).unwrap().name,
        "AbortError"
    );
    assert_eq!(failure.to_string(), "history load retired");
}

#[tokio::test]
async fn stop_during_dispatch_follows_delivery_even_after_delete_returns_no_content()
-> ExecutorResult<()> {
    for (rules_changed, lost) in [(true, true), (true, false), (false, false)] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
        let signal = AbortSignal::new();
        let params = parameters(
            json!({"sessionID":"root","parts":[{"id":"prt_input","type":"text","text":"test"}],"permission":[{"permission":"*","pattern":"*","action":"ask"}]}),
        );
        let prompt = client.submit(OpenCodeRequest::SessionPrompt, params, &signal);
        let native = async {
            serve_json(
                &listener,
                "GET /session/root ",
                r#"{"id":"root","permissions":[{"action":"*","resource":"*","effect":"ask"}]}"#,
            )
            .await;
            serve_json(&listener, "GET /session/active ", "{}").await;
            serve_json(&listener, "GET /session/root/inbox ", "[]").await;
            serve_json(&listener, "GET /session?parentID=root", r#"{"data":[]}"#).await;
            serve_json(
                &listener,
                "POST /session/root/prompt ",
                r#"{"id":"msg_input","sessionID":"root"}"#,
            )
            .await;
            let event = |kind: &str, id: &str| {
                client.feed.project(json!({"type":format!("session.{kind}"),"id":format!("evt_{kind}_{id}"),"data":{"sessionID":"root","inboxID":id,"item":{"type":"user"}}}))
            };
            event("execution.started", "msg_input")?;
            event("inbox.delivered", "msg_input")?;
            let held = client.feed.steer("root", "msg_next", "prt_next")?;
            client.feed.check_dispatch("root", "msg_next")?;
            let mut stop = std::pin::pin!(client.interrupt(
                parameters(json!({"sessionID":"root","promptPartID":"prt_input"})),
                &signal
            ));
            if rules_changed {
                client.trees.observe(&json!({"type":"session.permissions","data":{"sessionID":"root","permissions":[{"action":"*","resource":"*","effect":"allow"}]}}));
                tokio::task::yield_now().await;
            } else {
                assert!(futures::poll!(&mut stop).is_pending());
            }
            let serve = async {
                serve_json(&listener, "POST /session/root/interrupt ", "{}").await;
                if lost {
                    event("deleted", "msg_input")?;
                    drop(held);
                    return ExecutorResult::Ok(());
                }
                event("execution.succeeded", "msg_input")?;
                assert!(client.feed.has_submission("root"));
                event("inbox.enqueued", "msg_next")?;
                drop(held);
                let mut socket =
                    accept_request(&listener, "DELETE /session/root/inbox/msg_next ").await;
                socket
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await?;
                tokio::task::yield_now().await;
                event("execution.started", "msg_next")?;
                event("inbox.delivered", "msg_next")?;
                serve_json(&listener, "POST /session/root/interrupt ", "{}").await;
                event("execution.interrupted", "msg_next")?;
                serve_json(&listener, "POST /experimental/session/root/wait ", "{}").await;
                ExecutorResult::Ok(())
            };
            if rules_changed {
                serve.await?;
            } else {
                tokio::try_join!(stop, serve)?;
            }
            ExecutorResult::Ok(())
        };
        let (result, server) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::join!(prompt, native)
        })
        .await?;
        server?;
        assert_eq!(result.is_err(), rules_changed);
        if lost {
            assert_eq!(
                result.unwrap_err().to_string(),
                "OpenCode permissions changed during this turn. Could not confirm that OpenCode stopped."
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn lost_steer_reply_waits_for_native_delivery_after_failure() -> ExecutorResult<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
    let signal = AbortSignal::new();
    let params = |part: &str| {
        parameters(json!({"sessionID":"root","parts":[{"id":part,"type":"text","text":"test"}]}))
    };
    let prompt = client.submit(OpenCodeRequest::SessionPrompt, params("prt_input"), &signal);
    let native = async {
        serve_json(&listener, "GET /session/root ", r#"{"id":"root"}"#).await;
        serve_json(&listener, "GET /session/active ", "{}").await;
        serve_json(&listener, "GET /session/root/inbox ", "[]").await;
        serve_json(
            &listener,
            "POST /session/root/prompt ",
            r#"{"id":"msg_input","sessionID":"root"}"#,
        )
        .await;
        let event = |kind: &str, id: &str| {
            client.feed.project(json!({"type":format!("session.{kind}"),"id":format!("evt_{kind}_{id}"),"data":{"sessionID":"root","inboxID":id,"item":{"type":"user"},"error":{"type":"model.failed"}}}))
        };
        event("execution.started", "msg_input")?;
        event("inbox.delivered", "msg_input")?;
        let steer = client.submit(
            OpenCodeRequest::SessionPromptAsync,
            params("prt_next"),
            &signal,
        );
        let lose_reply = async {
            let socket = accept_request(&listener, "POST /session/root/prompt ").await;
            event("execution.failed", "msg_input")?;
            drop(socket);
            ExecutorResult::Ok(())
        };
        let (result, lost) = tokio::join!(steer, lose_reply);
        lost?;
        assert!(result.is_err());
        assert!(client.feed.has_submission("root"));
        let mut delete = accept_request(&listener, "DELETE /session/root/inbox/msg_next ").await;
        delete
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .await?;
        event("inbox.enqueued", "msg_next")?;
        event("execution.started", "msg_next")?;
        event("inbox.delivered", "msg_next")?;
        event("execution.succeeded", "msg_next")?;
        ExecutorResult::Ok(())
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::try_join!(prompt, native)
    })
    .await??;
    assert_eq!(result["data"]["info"]["parentID"], "msg_next");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn input_settlement_needs_native_confirmation_within_ten_seconds() -> ExecutorResult<()> {
    let client = OpenCodeSdkClient::new("http://127.0.0.1:0");
    let input = InputCancellation {
        dispatch: None,
        session: "root".into(),
        id: "msg_pending".into(),
        changed: Default::default(),
        sent: Cell::new(true),
    };
    let signal = AbortSignal::new();
    let mut wait = std::pin::pin!(client.settle_input(&input, &signal));
    assert!(futures::poll!(&mut wait).is_pending());
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    assert_eq!(
        wait.await.unwrap_err().to_string(),
        "OpenCode steering delivery is unknown. Native work may continue."
    );
    Ok(())
}

#[tokio::test]
async fn stop_failed_interrupt_after_submission_finished_is_uncertain() -> ExecutorResult<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
    let signal = AbortSignal::new();
    let submission = client
        .feed
        .register("root", "msg_in", "prt_in", false, None)?;
    let event = |kind: &str| {
        client.feed.project(json!({
            "id":format!("evt_{kind}"),"type":format!("session.{kind}"),
            "data":{"sessionID":"root","inboxID":"msg_in","error":{"type":"model.failed"}}
        }))
    };
    event("execution.started")?;
    event("inbox.delivered")?;
    let stop = client.interrupt(
        parameters(json!({"sessionID":"root","promptPartID":"prt_in"})),
        &signal,
    );
    let native = async {
        let mut interrupt = accept_request(&listener, "POST /session/root/interrupt ").await;
        event("execution.failed")?;
        let result = submission.wait(&signal).await?;
        assert!(!result["data"]["info"]["error"].is_null());
        interrupt
            .write_all(b"HTTP/1.1 500 Error\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
            .await?;
        ExecutorResult::Ok(())
    };
    let (result, served) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(stop, native)
    })
    .await?;
    served?;
    assert_eq!(
        result.unwrap_err().to_string(),
        "Could not confirm that OpenCode stopped."
    );
    Ok(())
}
