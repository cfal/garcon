//! The shared HTTP client for provider requests.

use std::env;
use std::error::Error;
use std::future::Future;
use std::io;
use std::time::Duration;

use garcon_base::errors::abort_error;
use garcon_base::log::{Logger, create_logger};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_interface::resources::ExecutorResult;
use garcon_tls::verified_client_config;
use reqwest::Client;
pub use reqwest::{Method, Response, StatusCode, header};
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use super::provider_proxy::ProviderProxy;
use header::{
    ACCEPT, ACCEPT_ENCODING, CONNECTION, CONTENT_TYPE, HeaderMap, HeaderValue, USER_AGENT,
};

static CLIENT: OnceCell<Client> = OnceCell::const_new();
static CLI_CLIENT: OnceCell<Client> = OnceCell::const_new();
static PUBLIC_CLIENT: OnceCell<Client> = OnceCell::const_new();

#[derive(Clone)]
pub struct ProviderHttpEndpoint {
    pub runtime_label: String,
    pub default_model: String,
    pub base_url: String,
    pub credential: Option<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ProviderHttpError {
    message: &'static str,
    #[source]
    cause: reqwest::Error,
}

fn socket_error_kinds(error: &reqwest::Error) -> impl Iterator<Item = io::ErrorKind> + '_ {
    std::iter::successors(error.source(), |&cause| cause.source())
        .filter_map(|cause| cause.downcast_ref::<io::Error>().map(io::Error::kind))
}

fn closed_connection(error: reqwest::Error) -> ProviderHttpError {
    ProviderHttpError {
        message: "ECONNRESET: The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()",
        cause: error.without_url(),
    }
}

/// Formats an interrupted stream, preserving unrelated body-decoding failures.
pub fn interrupted_body_error(error: reqwest::Error) -> Box<dyn Error> {
    if socket_error_kinds(&error).any(|kind| {
        matches!(
            kind,
            io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof
        )
    }) {
        closed_connection(error).into()
    } else {
        error.into()
    }
}

fn client_error(error: reqwest::Error) -> Box<dyn Error> {
    if let Some(blocked) = std::iter::successors(error.source(), |&cause| cause.source())
        .find_map(|cause| cause.downcast_ref::<AgentIntegrationError>())
    {
        return Box::new(blocked.clone());
    }
    let socket_error = socket_error_kinds(&error).next();
    let message = if socket_error == Some(io::ErrorKind::ConnectionRefused) {
        "ECONNREFUSED: Unable to connect. Is the computer able to access the url?"
    } else if error.is_body() || socket_error == Some(io::ErrorKind::ConnectionReset) {
        return closed_connection(error).into();
    } else if error.is_connect() {
        "Unable to connect. Is the computer able to access the url?"
    } else if error.is_timeout() {
        "The operation timed out."
    } else {
        "The network connection was lost."
    };
    ProviderHttpError {
        message,
        cause: error.without_url(),
    }
    .into()
}

fn redirect_policy() -> reqwest::redirect::Policy {
    let original_limit = reqwest::redirect::Policy::limited(20);
    reqwest::redirect::Policy::custom(move |attempt| {
        if let Some(original) = attempt.previous().first() {
            let from = original.origin();
            let to = attempt.url().origin();
            if from != to {
                return attempt.error(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::PROVIDER_FAILURE,
                    format!(
                        "Provider endpoint redirected to another origin: {} to {}.",
                        from.ascii_serialization(),
                        to.ascii_serialization(),
                    ),
                    false,
                    None,
                ));
            }
        }
        original_limit.redirect(attempt)
    })
}

fn environment_proxy() -> ProviderProxy {
    ProviderProxy::from_lookup(|key| env::var(key).ok())
}

fn create_client(
    redirects: reqwest::redirect::Policy,
    proxy_for: impl Fn(&reqwest::Url) -> Option<String> + Send + Sync + 'static,
) -> Result<Client, Box<dyn Error + Send + Sync>> {
    #[derive(Deserialize)]
    struct Release {
        version: String,
    }
    let release: Release = garcon_js::json::from_str(include_str!("../../../../package.json"))?;
    let mut tls = verified_client_config(|message| create_logger("tls-roots").warn(message))?;
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_str(&format!("Garcon/{}", release.version))?,
    );
    headers.insert(ACCEPT, HeaderValue::from_static("*/*"));
    headers.insert(
        ACCEPT_ENCODING,
        HeaderValue::from_static("gzip, deflate, br, zstd"),
    );
    headers.insert(CONNECTION, HeaderValue::from_static("keep-alive"));
    Ok(Client::builder()
        .use_preconfigured_tls(tls)
        .http1_only()
        .no_proxy()
        .proxy(reqwest::Proxy::custom(move |url| proxy_for(url)))
        .default_headers(headers)
        .referer(false)
        .retry(reqwest::retry::never())
        .redirect(redirects)
        .build()?)
}

/// Sends a request with the shared provider policy, leaving the response body unread.
pub async fn send(
    method: Method,
    url: &str,
    mut headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> ExecutorResult<Response> {
    let client = CLIENT
        .get_or_try_init(|| async {
            tokio::task::spawn_blocking(|| {
                let proxy = environment_proxy();
                create_client(redirect_policy(), move |url| proxy.for_url(url))
            })
            .await?
            .map_err(|error| -> Box<dyn Error> { error })
        })
        .await?;
    headers.remove(USER_AGENT);
    let mut request = client.request(method, url).headers(headers);
    if let Some(body) = body {
        request = request.body(body);
    }
    request.send().await.map_err(client_error)
}

pub async fn post_json(
    url: &str,
    headers: HeaderMap,
    request: &impl Serialize,
) -> ExecutorResult<Response> {
    send(
        Method::POST,
        url,
        headers,
        Some(serde_json::to_vec(request)?),
    )
    .await
}

/// Sends a CLI controller request without following redirects, and without a
/// proxy when the controller or gateway is on loopback.
pub async fn send_cli_request(
    method: Method,
    url: &str,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> ExecutorResult<Response> {
    let client = CLI_CLIENT
        .get_or_try_init(|| async {
            tokio::task::spawn_blocking(|| {
                let proxy = environment_proxy();
                create_client(reqwest::redirect::Policy::none(), move |url| {
                    proxy.for_cli_url(url)
                })
            })
            .await?
            .map_err(|error| -> Box<dyn Error> { error })
        })
        .await?;
    let mut request = client.request(method, url).headers(headers);
    if let Some(body) = body {
        request = request.body(body);
    }
    let response = request.send().await.map_err(client_error)?;
    if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return Err("The request was redirected.".into());
    }
    Ok(response)
}

/// Fetches public metadata without credentials and permits redirects across origins.
pub async fn get_public_metadata(
    url: &str,
    accept: Option<&str>,
    timeout: Duration,
) -> ExecutorResult<Response> {
    let client = PUBLIC_CLIENT
        .get_or_try_init(|| async {
            tokio::task::spawn_blocking(|| {
                let proxy = environment_proxy();
                create_client(reqwest::redirect::Policy::limited(20), move |url| {
                    proxy.for_url(url)
                })
            })
            .await?
            .map_err(|error| -> Box<dyn Error> { error })
        })
        .await?;
    let mut request = client.get(url).timeout(timeout);
    if let Some(accept) = accept {
        request = request.header(ACCEPT, accept);
    }
    request.send().await.map_err(client_error)
}

pub fn json_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers
}

pub fn sensitive_header(text: &str) -> ExecutorResult<HeaderValue> {
    let mut value = HeaderValue::from_str(text)?;
    value.set_sensitive(true);
    Ok(value)
}

pub fn content_type(response: &Response) -> Option<String> {
    let values = response.headers().get_all(CONTENT_TYPE);
    let mut entries = values
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()));
    let mut result = entries.next()?.trim().to_owned();
    for entry in entries {
        result.push_str(", ");
        result.push_str(entry.trim());
    }
    Some(result)
}

pub fn response_has_body(status: StatusCode) -> bool {
    !matches!(status.as_u16(), 101 | 204 | 205 | 304)
}

pub async fn text_body(response: Response) -> ExecutorResult<String> {
    let bytes = response.bytes().await.map_err(client_error)?;
    Ok(String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).into_owned())
}

pub async fn read_json_response(
    response: Response,
    source: &str,
) -> ExecutorResult<serde_json::Value> {
    let body = text_body(response).await?;
    garcon_js::json::parse(&body)
        .map_err(|_| format!("{source} response is not valid JSON.").into())
}

pub async fn read_sse(
    response: Response,
    on_data: impl FnMut(&str) -> ExecutorResult<()>,
) -> ExecutorResult<()> {
    use futures::TryStreamExt;
    let stream = response.bytes_stream().map_err(client_error);
    super::sse::read_sse_data_events(Box::pin(stream), on_data).await
}

pub async fn until_done<T>(
    signal: &CancellationToken,
    timeout: Duration,
    work: impl Future<Output = ExecutorResult<T>>,
) -> ExecutorResult<T> {
    tokio::select! {
        biased;
        () = signal.cancelled() => Err(abort_error()),
        () = tokio::time::sleep(timeout) => Err(abort_error()),
        result = work => result,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    /// Answers every connection with `reply` and counts the connections.
    async fn serve(reply: &'static [u8]) -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&connections);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut request = [0u8; 4096];
                    let _ = socket.read(&mut request).await;
                    let _ = socket.write_all(reply).await;
                });
            }
        });
        (port, connections)
    }

    #[tokio::test]
    async fn the_cli_client_reaches_loopback_directly_and_proxies_other_hosts() {
        let (proxy_port, proxied) = serve(
            b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 5\r\nconnection: close\r\n\r\nproxy",
        )
        .await;
        let (target_port, direct) =
            serve(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\nconnection: close\r\n\r\ndirect").await;
        let proxy_url = format!("http://127.0.0.1:{proxy_port}");
        let proxy = ProviderProxy::from_lookup(|key| {
            ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]
                .contains(&key)
                .then(|| proxy_url.clone())
        });
        let client = create_client(reqwest::redirect::Policy::none(), move |url| {
            proxy.for_cli_url(url)
        })
        .unwrap();

        for host in ["127.0.0.1", "localhost"] {
            let response = client
                .get(format!("http://{host}:{target_port}/api/v1/runtime"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{host}");
            assert_eq!(response.text().await.unwrap(), "direct");
        }
        assert_eq!(direct.load(Ordering::SeqCst), 2);
        assert_eq!(proxied.load(Ordering::SeqCst), 0);

        let response = client
            .get(format!(
                "http://garcon-cli.invalid:{target_port}/api/v1/runtime"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(proxied.load(Ordering::SeqCst), 1);
        assert_eq!(direct.load(Ordering::SeqCst), 2);
    }
}
