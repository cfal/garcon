use std::time::Duration;

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{file_response::buffered_body, listener::Listener};

use super::*;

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

#[tokio::test]
async fn rejects_an_oversized_declared_body_before_reading_it() {
    let headers = format!(
        "Expect: 100-continue\r\nContent-Length: {}\r\n\r\n",
        CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES + 1
    );
    let response = send(headers.as_bytes()).await;
    assert!(response.starts_with("HTTP/1.1 413 "), "{response}");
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
    assert!(response.starts_with("HTTP/1.1 413 "), "{response}");
}

#[tokio::test]
async fn rejects_malformed_utf_8_as_malformed_json() {
    let response = send(b"Transfer-Encoding: chunked\r\n\r\n4\r\n\"\xc3\x28\"\r\n0\r\n\r\n").await;
    assert!(response.starts_with("HTTP/1.1 400 "), "{response}");
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let body: Value = garcon_js::json::from_str(body).unwrap();
    assert_eq!(body["success"], false);
    assert_eq!(body["error"], "Malformed JSON");
}
