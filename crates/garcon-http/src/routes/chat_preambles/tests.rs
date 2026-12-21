use std::time::Duration;

use garcon_contract::chat_preamble_selection_contracts::{
    PreambleSelectionCommittedState, PreambleSelectionPartialErrorBody,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{
    file_response::buffered_body,
    http_route_types::RouteResponse,
    listener::{Listener, RequestBody},
    route_error::json_error,
};

use super::*;
use garcon_contract::chat_preamble_selection_contracts::PreambleSelectionPartialErrorCode;
use garcon_execution::chat_selection_service::ChatPreambleSelectionPartialError;

const REQUEST: &[u8] =
    b"PUT /api/v1/chats/preambles HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n";

async fn send(headers_and_body: &[u8]) -> String {
    LocalSet::new()
        .run_until(async {
            let listener = Listener::bind("0.0.0.0", 0, 128 * 1024, Duration::from_secs(10))
                .await
                .unwrap();
            let address = ("127.0.0.1", listener.local_addr().unwrap().port());
            let shutdown = CancellationToken::new();
            let server = tokio::task::spawn_local(listener.serve(
                |request, _| async {
                    let error = limited_json(request).await.unwrap_err();
                    let (parts, body) = no_store(Err(error)).unwrap().into_parts();
                    http::Response::from_parts(parts, buffered_body(body.unwrap()))
                },
                shutdown.clone(),
            ));
            let mut stream = TcpStream::connect(address).await.unwrap();
            stream.write_all(REQUEST).await.unwrap();
            stream.write_all(headers_and_body).await.unwrap();
            let mut response = Vec::new();
            let read = timeout(Duration::from_secs(5), stream.read_to_end(&mut response)).await;
            shutdown.cancel();
            server.await.unwrap();
            read.expect("expected an HTTP response without further input")
                .unwrap();
            String::from_utf8(response).unwrap()
        })
        .await
}

fn partial(
    error_code: PreambleSelectionPartialErrorCode,
    message: &str,
    selection_committed: PreambleSelectionCommittedState,
    selection: Option<ChatPreambleSelection>,
) -> ChatPreambleSelectionPartialError {
    ChatPreambleSelectionPartialError(PreambleSelectionPartialErrorBody {
        success: false,
        error_code,
        message: message.to_owned(),
        retryable: false,
        selection_committed,
        selection,
    })
}

fn assert_never_stored(stored: &RouteResponse, bare: &RouteResponse) {
    assert_eq!(stored.status(), bare.status());
    assert_eq!(stored.body(), bare.body());
    assert_eq!(stored.headers().len(), bare.headers().len() + 1);
    for (name, value) in bare.headers() {
        assert_eq!(stored.headers().get(name), Some(value), "{name}");
    }
    let never_stored = HeaderValue::from_static("no-store");
    assert_eq!(stored.headers().get(CACHE_CONTROL), Some(&never_stored));
}

fn assert_payload_too_large_reply(response: &RouteResponse) {
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(response.headers().len(), 2, "{:?}", response.headers());
    let hand_built = json_error(
        format!("Request body exceeds {CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES} bytes"),
        StatusCode::PAYLOAD_TOO_LARGE,
        None,
        None,
        None,
    );
    let hand_built_body: &[u8] = hand_built.body();
    assert_eq!(response.body().as_deref(), Some(hand_built_body));
    assert_eq!(
        response.headers().get(http::header::CONTENT_TYPE),
        hand_built.headers().get(http::header::CONTENT_TYPE)
    );
    let never_stored = HeaderValue::from_static("no-store");
    assert_eq!(response.headers().get(CACHE_CONTROL), Some(&never_stored));
}

fn assert_payload_too_large(response: &str) {
    assert!(response.starts_with("HTTP/1.1 413 "), "{response}");
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    for header in [
        "cache-control: no-store",
        "content-type: application/json;charset=utf-8",
    ] {
        assert!(
            headers
                .lines()
                .any(|line| line.eq_ignore_ascii_case(header)),
            "{headers}"
        );
    }
    assert_eq!(
        body,
        format!(
            "{{\"success\":false,\"error\":\"Request body exceeds {CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES} bytes\",\"errorCode\":\"VALIDATION_FAILED\",\"retryable\":false}}"
        )
    );
}

fn buffered(body: Vec<u8>) -> HttpRequest {
    http::Request::builder()
        .method("PUT")
        .uri("/api/v1/chats/preambles")
        .body(RequestBody::new(
            http_body_util::Full::new(body.into()),
            CancellationToken::new(),
        ))
        .unwrap()
}

fn padded_json(len: usize) -> Vec<u8> {
    let mut body = br#"{"pad":""#.to_vec();
    body.extend(vec![b'a'; len - body.len() - 2]);
    body.extend_from_slice(b"\"}");
    body
}

#[tokio::test]
async fn rejects_an_oversized_declared_body_before_reading_it() {
    let headers = format!(
        "Expect: 100-continue\r\nContent-Length: {}\r\n\r\n",
        CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES + 1
    );
    let response = send(headers.as_bytes()).await;
    assert_payload_too_large(&response);
}

#[tokio::test]
async fn rejects_a_chunked_multibyte_body_that_exceeds_the_utf_8_byte_limit() {
    let limit = CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES;
    let chunk = "\u{1f680}".repeat(limit / 8);
    let payload = format!(
        "Transfer-Encoding: chunked\r\n\r\n{:x}\r\n\"{chunk}\r\n{:x}\r\n{chunk}\"\r\n0\r\n\r\n",
        chunk.len() + 1,
        chunk.len() + 1
    );
    let response = send(payload.as_bytes()).await;
    assert_payload_too_large(&response);
}

#[tokio::test]
async fn rejects_malformed_utf_8_as_malformed_json() {
    let response = send(b"Transfer-Encoding: chunked\r\n\r\n4\r\n\"\xc3\x28\"\r\n0\r\n\r\n").await;
    assert!(response.starts_with("HTTP/1.1 400 "), "{response}");
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        headers
            .lines()
            .any(|line| line.eq_ignore_ascii_case("cache-control: no-store")),
        "{headers}"
    );
    assert_eq!(
        body,
        r#"{"success":false,"error":"Malformed JSON","errorCode":"VALIDATION_FAILED","retryable":false}"#
    );
}

#[tokio::test]
async fn the_body_limit_refuses_one_byte_over_it_and_accepts_a_body_at_it() {
    let limit = CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES;
    assert_eq!(padded_json(limit).len(), limit);
    LocalSet::new()
        .run_until(async {
            let at_limit = limited_json(buffered(padded_json(limit))).await.unwrap();
            assert_eq!(at_limit["pad"].as_str().map(str::len), Some(limit - 10));
            let error = limited_json(buffered(padded_json(limit + 1)))
                .await
                .unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<DomainError>()
                    .map(|refusal| refusal.status),
                Some(413)
            );
            assert_payload_too_large_reply(&no_store(Err(error)).unwrap());
        })
        .await;
}

#[test]
fn a_partial_failure_outside_the_update_answers_the_503_envelope() {
    let never_stored = HeaderValue::from_static("no-store");
    for (error_code, code) in [
        (
            PreambleSelectionPartialErrorCode::NoticeFailed,
            "PREAMBLE_SELECTION_NOTICE_FAILED",
        ),
        (
            PreambleSelectionPartialErrorCode::SaveUnknown,
            "PREAMBLE_SELECTION_SAVE_UNKNOWN",
        ),
    ] {
        let failure = partial(
            error_code,
            "Synthetic partial failure",
            PreambleSelectionCommittedState::Unknown,
            None,
        );
        let response = no_store(Err(Box::new(failure))).unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{code}");
        assert_eq!(
            response.body().as_deref(),
            Some(
                format!(
                    "{{\"success\":false,\"error\":\"Synthetic partial failure\",\"errorCode\":\"{code}\",\"retryable\":false}}"
                )
                .as_bytes()
            ),
            "{code}"
        );
        let hand_built = json_error(
            "Synthetic partial failure",
            StatusCode::SERVICE_UNAVAILABLE,
            Some(code),
            Some(false),
            None,
        );
        assert_eq!(
            response.headers().get(http::header::CONTENT_TYPE),
            hand_built.headers().get(http::header::CONTENT_TYPE),
            "{code}"
        );
        assert_eq!(
            response.headers().get(CACHE_CONTROL),
            Some(&never_stored),
            "{code}"
        );
    }
}

#[test]
fn the_update_answers_a_partial_failure_with_its_own_503_body() {
    let never_stored = HeaderValue::from_static("no-store");
    let committed = partial(
        PreambleSelectionPartialErrorCode::NoticeFailed,
        "Synthetic notice failure",
        PreambleSelectionCommittedState::Committed,
        None,
    );
    let response = update_reply(Err(Box::new(committed))).unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.body().as_deref(),
        Some(
            br#"{"success":false,"errorCode":"PREAMBLE_SELECTION_NOTICE_FAILED","message":"Synthetic notice failure","retryable":false,"selectionCommitted":true}"#
                .as_slice()
        )
    );
    assert_eq!(response.headers().get(CACHE_CONTROL), Some(&never_stored));

    let unknown = partial(
        PreambleSelectionPartialErrorCode::SaveUnknown,
        "Synthetic save outcome unknown",
        PreambleSelectionCommittedState::Unknown,
        Some(ChatPreambleSelection {
            revision: 3,
            ordered_preamble_ids: vec![],
        }),
    );
    let response = update_reply(Err(Box::new(unknown))).unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.body().as_deref(),
        Some(
            br#"{"success":false,"errorCode":"PREAMBLE_SELECTION_SAVE_UNKNOWN","message":"Synthetic save outcome unknown","retryable":false,"selectionCommitted":"unknown","selection":{"revision":3,"orderedPreambleIds":[]}}"#
                .as_slice()
        )
    );
    assert_eq!(response.headers().get(CACHE_CONTROL), Some(&never_stored));
}

#[test]
fn every_reply_of_the_route_is_never_stored_and_is_otherwise_unchanged() {
    let ok = json_response(
        StatusCode::OK,
        &ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    )
    .unwrap();
    let partial_failure = || {
        Box::new(partial(
            PreambleSelectionPartialErrorCode::SaveUnknown,
            "Synthetic partial failure",
            PreambleSelectionCommittedState::Unknown,
            None,
        )) as Box<dyn Error>
    };
    let unclassified = || Box::new(std::io::Error::other("Synthetic storage failure"));
    let replies: [(RouteResult, RouteResponse); 5] = [
        (Ok(ok.clone()), ok),
        (
            Err(Box::new(body_too_large())),
            json_error(
                format!("Request body exceeds {CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES} bytes"),
                StatusCode::PAYLOAD_TOO_LARGE,
                None,
                None,
                None,
            )
            .map(Some),
        ),
        (
            Err(Box::new(MalformedJsonError::Syntax)),
            body_read_refusal(&MalformedJsonError::Syntax).unwrap(),
        ),
        (
            Err(partial_failure()),
            route_failure(partial_failure()).unwrap(),
        ),
        (Err(unclassified()), route_failure(unclassified()).unwrap()),
    ];
    for (result, bare) in replies {
        let stored = no_store(result).unwrap();
        assert_never_stored(&stored, &bare);
    }
    let failure = partial(
        PreambleSelectionPartialErrorCode::NoticeFailed,
        "Synthetic notice failure",
        PreambleSelectionCommittedState::Committed,
        None,
    );
    let bare = json_response(StatusCode::SERVICE_UNAVAILABLE, &failure.0).unwrap();
    assert_never_stored(&update_reply(Err(Box::new(failure))).unwrap(), &bare);
}

#[test]
fn recorded_preamble_refusals_keep_their_http_status_and_code() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../garcon-contract/tests/cases/common/chat-preamble-selection-contracts");
    let mut totals = [0, 0];
    for line in garcon_cases::read_case_text(&corpus).unwrap().lines() {
        let row: Value = garcon_js::json::from_str(line).unwrap();
        if row["result"]["$"] != "error" {
            continue;
        }
        let function = row["fn"].as_str().unwrap();
        let input = garcon_cases::unknown(function, row["args"].get(0)).unwrap();
        let response = match function {
            "parseUpdateChatPreambleSelectionRequest" => {
                totals[0] += 1;
                let error = UpdateChatPreambleSelectionRequest::decode(&input).unwrap_err();
                update_reply(Err(Box::new(validation(error))))
            }
            "parsePreambleSelectionPreviewRequest" => {
                totals[1] += 1;
                let error = PreambleSelectionPreviewRequest::decode(&input).unwrap_err();
                no_store(Err(Box::new(validation(error))))
            }
            _ => unreachable!(),
        }
        .unwrap();
        let body: Value = garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{}", row["id"]);
        assert_eq!(body["errorCode"], "VALIDATION_FAILED", "{}", row["id"]);
        assert_eq!(body["success"], false);
        assert_eq!(body["retryable"], false);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    }
    assert_eq!(totals, [58, 60]);
}
