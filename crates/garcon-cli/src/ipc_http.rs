use bytes::Bytes;
use garcon_ipc::ClientStream;
use http::{HeaderMap, HeaderValue, Method, Request, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use tokio_util::task::AbortOnDropHandle;

type Error = Box<dyn std::error::Error>;

pub(crate) struct Response {
    pub(crate) head: http::Response<Incoming>,
    driver: AbortOnDropHandle<Result<(), hyper::Error>>,
}

impl Response {
    pub(crate) async fn text(self) -> Result<String, Error> {
        let Self { head, driver } = self;
        let bytes = head.into_body().collect().await?.to_bytes();
        drop(driver);
        Ok(
            String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .into_owned(),
        )
    }
}

pub(crate) async fn send(
    stream: ClientStream,
    method: Method,
    path: &str,
    mut headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> Result<Response, Error> {
    headers.insert(header::HOST, HeaderValue::from_static("localhost"));
    headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .body(Full::new(Bytes::from(body.unwrap_or_default())))?;
    *request.headers_mut() = headers;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    let driver = AbortOnDropHandle::new(tokio::spawn(connection));
    let head = sender.send_request(request).await?;
    if head.status().is_informational() {
        return Err(format!("Unexpected informational HTTP response: {}.", head.status()).into());
    }
    // Match Fetch's redirect errors even when the response has no Location.
    if matches!(head.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return Err("The request was redirected.".into());
    }
    Ok(Response { head, driver })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use garcon_ipc::{Endpoint, RuntimeKind};
    use http::StatusCode;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::time::timeout;

    use super::*;

    async fn wire_reply(reply: &[u8]) -> Result<(StatusCode, String), Error> {
        let root = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
            .await
            .unwrap();
        let mut listener = endpoint.listen().await.unwrap();
        let server = async {
            let mut stream = BufReader::new(listener.accept().await.unwrap());
            loop {
                let mut line = Vec::new();
                assert_ne!(stream.read_until(b'\n', &mut line).await.unwrap(), 0);
                if line == b"\r\n" {
                    break;
                }
            }
            stream.get_mut().write_all(reply).await.unwrap();
        };
        let client = async {
            let connected = endpoint.connect(None).await.unwrap();
            let reply = send(
                connected.stream,
                Method::GET,
                "/models",
                HeaderMap::new(),
                None,
            )
            .await?;
            Ok((reply.head.status(), reply.text().await?))
        };
        let (_, result) = timeout(Duration::from_secs(10), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        listener.close().await.unwrap();
        result
    }

    async fn assert_redirect_errors(location: &str) {
        for status in [302, 301, 303, 307, 308] {
            let reply =
                format!("HTTP/1.1 {status} Redirect\r\n{location}Content-Length: 0\r\n\r\n");
            let error = wire_reply(reply.as_bytes()).await.unwrap_err();
            assert_eq!(error.to_string(), "The request was redirected.");
        }
    }

    #[tokio::test]
    async fn redirects_with_location_are_unconfirmed() {
        assert_redirect_errors("Location: /unexpected\r\n").await;
    }

    #[tokio::test]
    async fn redirects_without_location_are_unconfirmed() {
        assert_redirect_errors("").await;
    }

    #[tokio::test]
    async fn other_response_heads_keep_their_http_status_or_transport_error() {
        let multiple = wire_reply(b"HTTP/1.1 300 Multiple Choices\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        assert_eq!(multiple.0, StatusCode::MULTIPLE_CHOICES);
        let not_modified = wire_reply(b"HTTP/1.1 304 Not Modified\r\n\r\n")
            .await
            .unwrap();
        assert_eq!(not_modified.0, StatusCode::NOT_MODIFIED);
        let switching = wire_reply(
            b"HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\nUpgrade: example\r\n\r\n",
        )
        .await
        .unwrap_err();
        assert_eq!(
            switching.to_string(),
            "Unexpected informational HTTP response: 101 Switching Protocols."
        );

        let hints = b"HTTP/1.1 103 Early Hints\r\n\r\n";
        let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(
            wire_reply(&[hints.as_slice(), ok].concat()).await.unwrap(),
            (StatusCode::OK, "{}".into())
        );
        assert!(wire_reply(hints).await.is_err());
        assert!(wire_reply(b"HTTP/1.1 200 OK\r\nContent-Len").await.is_err());
    }
}
