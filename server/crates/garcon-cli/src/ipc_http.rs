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
    Ok(Response { head, driver })
}
