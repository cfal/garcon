use std::error::Error;
use std::future::Future;
use std::io;
use std::time::Duration;

use garcon_base::errors::abort_error;
use garcon_base::log::{Logger, create_logger};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_interface::resources::ExecutorResult;
use garcon_tls::verified_client_config;
use reqwest::Client;
pub use reqwest::{Method, Response, StatusCode, header};
use serde::Serialize;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use super::provider_proxy::ProviderProxy;
use header::{
    ACCEPT, ACCEPT_ENCODING, CONNECTION, CONTENT_TYPE, HeaderMap, HeaderValue, USER_AGENT,
};

static INHERITED_CLIENT: OnceCell<Client> = OnceCell::const_new();
static DIRECT_CLIENT: OnceCell<Client> = OnceCell::const_new();
const CUSTOM_CAPACITY: usize = 8;
static CUSTOM_CLIENTS: std::sync::Mutex<Vec<(ProviderProxyPolicy, Client)>> =
    std::sync::Mutex::new(Vec::new());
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
        message: "ECONNRESET: The connection closed before the response was complete.",
        cause: error.without_url(),
    }
}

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

fn create_client(
    redirects: reqwest::redirect::Policy,
    proxy_for: impl Fn(&reqwest::Url) -> Option<String> + Send + Sync + 'static,
) -> Result<Client, Box<dyn Error + Send + Sync>> {
    let mut tls = verified_client_config(|message| create_logger("tls-roots").warn(message))?;
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_str(concat!("Garcon/", env!("CARGO_PKG_VERSION")))?,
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

fn reuse_custom(
    clients: &mut Vec<(ProviderProxyPolicy, Client)>,
    policy: &ProviderProxyPolicy,
) -> Option<Client> {
    let index = clients.iter().position(|(key, _)| key == policy)?;
    let entry = clients.remove(index);
    let client = entry.1.clone();
    clients.push(entry);
    Some(client)
}

async fn custom_client(policy: &ProviderProxyPolicy) -> ExecutorResult<Client> {
    let cache = || {
        CUSTOM_CLIENTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if let Some(client) = reuse_custom(&mut cache(), policy) {
        return Ok(client);
    }
    let client = build_client(policy.clone(), redirect_policy()).await?;
    let mut clients = cache();
    if let Some(existing) = reuse_custom(&mut clients, policy) {
        return Ok(existing);
    }
    if clients.len() == CUSTOM_CAPACITY {
        clients.remove(0);
    }
    clients.push((policy.clone(), client.clone()));
    Ok(client)
}

async fn build_client(
    policy: ProviderProxyPolicy,
    redirects: reqwest::redirect::Policy,
) -> ExecutorResult<Client> {
    tokio::task::spawn_blocking(move || {
        let proxy = ProviderProxy::from_policy(&policy);
        create_client(redirects, move |url| proxy.for_url(url))
    })
    .await?
    .map_err(|error| -> Box<dyn Error> { error })
}

async fn provider_client_for(policy: &ProviderProxyPolicy) -> ExecutorResult<Client> {
    let cell = match policy {
        ProviderProxyPolicy::Inherit => &INHERITED_CLIENT,
        ProviderProxyPolicy::Direct => &DIRECT_CLIENT,
        ProviderProxyPolicy::Custom { .. } => return custom_client(policy).await,
    };
    Ok(cell
        .get_or_try_init(|| build_client(policy.clone(), redirect_policy()))
        .await?
        .clone())
}

pub async fn send(
    method: Method,
    url: &str,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> ExecutorResult<Response> {
    send_with_proxy(&ProviderProxyPolicy::Inherit, method, url, headers, body).await
}

pub async fn send_with_proxy(
    policy: &ProviderProxyPolicy,
    method: Method,
    url: &str,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> ExecutorResult<Response> {
    let client = provider_client_for(policy).await?;
    send_request(&client, method, url, headers, body).await
}

pub async fn send_direct_without_redirects(
    method: Method,
    url: &str,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> ExecutorResult<Response> {
    static CLIENT: OnceCell<Client> = OnceCell::const_new();
    let client = CLIENT
        .get_or_try_init(|| {
            build_client(
                ProviderProxyPolicy::Direct,
                reqwest::redirect::Policy::none(),
            )
        })
        .await?;
    send_request(client, method, url, headers, body).await
}

async fn send_request(
    client: &Client,
    method: Method,
    url: &str,
    mut headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> ExecutorResult<Response> {
    headers.remove(USER_AGENT);
    let mut request = client.request(method, url).headers(headers);
    if let Some(body) = body {
        request = request.body(body);
    }
    request.send().await.map_err(client_error)
}

pub async fn post_json(
    policy: &ProviderProxyPolicy,
    url: &str,
    headers: HeaderMap,
    request: &impl Serialize,
) -> ExecutorResult<Response> {
    send_with_proxy(
        policy,
        Method::POST,
        url,
        headers,
        Some(serde_json::to_vec(request)?),
    )
    .await
}

pub async fn get_public_metadata(
    url: &str,
    accept: Option<&str>,
    timeout: Duration,
) -> ExecutorResult<Response> {
    let client = PUBLIC_CLIENT
        .get_or_try_init(|| {
            build_client(
                ProviderProxyPolicy::Inherit,
                reqwest::redirect::Policy::limited(20),
            )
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
mod tests;
