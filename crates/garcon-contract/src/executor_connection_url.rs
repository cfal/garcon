use serde::Serialize;
use url::{Url, form_urlencoded};

use crate::executors::is_executor_secret_text;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionUrl {
    pub socket_url: String,
    pub secret: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConnectionUrlError {
    #[error("Invalid executor connection URL")]
    InvalidUrl,
    #[error("Invalid executor connection credential")]
    InvalidCredential,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExecutorSocketUrlOptions {
    pub no_tls: bool,
    pub allow_placeholder: bool,
}

pub fn parse_connection_url(value: &str) -> Result<ConnectionUrl, ConnectionUrlError> {
    let mut url = Url::parse(value).map_err(|_| ConnectionUrlError::InvalidUrl)?;
    if !matches!(url.scheme(), "ws" | "wss") || has_credentials(&url) {
        return Err(ConnectionUrlError::InvalidUrl);
    }
    let fragment = url.fragment().unwrap_or_default();
    let fragment = fragment.strip_prefix('?').unwrap_or(fragment);
    let mut params = form_urlencoded::parse(fragment.as_bytes());
    let (name, secret) = params.next().ok_or(ConnectionUrlError::InvalidCredential)?;
    if params.next().is_some() || name != "secret" || !is_executor_secret_text(&secret) {
        return Err(ConnectionUrlError::InvalidCredential);
    }
    let secret = secret.into_owned();
    url.set_fragment(None);
    Ok(ConnectionUrl {
        socket_url: url.into(),
        secret,
    })
}

pub fn validate_executor_socket_url(
    value: &str,
    options: ExecutorSocketUrlOptions,
) -> Result<String, ExecutorSocketUrlError> {
    parse_executor_socket_url(value, options).map(Into::into)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExecutorSocketUrlError {
    #[error("Invalid executor address")]
    InvalidAddress,
    #[error("Executor connections require TLS unless no-TLS mode is explicit")]
    UnsupportedScheme,
    #[error("Executor connections require TLS unless no-TLS mode is explicit")]
    CredentialsOrFragment,
    #[error("Replace the unspecified address with a reachable hostname or IP")]
    UnspecifiedAddress,
}

pub fn parse_executor_socket_url(
    value: &str,
    options: ExecutorSocketUrlOptions,
) -> Result<Url, ExecutorSocketUrlError> {
    let url = Url::parse(value).map_err(|_| ExecutorSocketUrlError::InvalidAddress)?;
    if !(url.scheme() == "wss" || url.scheme() == "ws" && options.no_tls) {
        return Err(ExecutorSocketUrlError::UnsupportedScheme);
    }
    if url.fragment().is_some_and(|value| !value.is_empty()) || has_credentials(&url) {
        return Err(ExecutorSocketUrlError::CredentialsOrFragment);
    }
    if !options.allow_placeholder && matches!(url.host_str(), Some("0.0.0.0" | "[::]")) {
        return Err(ExecutorSocketUrlError::UnspecifiedAddress);
    }
    Ok(url)
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("Invalid URL")]
pub struct InvalidUrl {
    pub input: String,
}

pub fn executor_connection_url(socket_url: &str, secret: &str) -> Result<String, InvalidUrl> {
    let mut url = Url::parse(socket_url).map_err(|_| InvalidUrl {
        input: socket_url.to_owned(),
    })?;
    let hash = form_urlencoded::Serializer::new(String::new())
        .append_pair("secret", secret)
        .finish();
    url.set_fragment(Some(&hash));
    Ok(url.into())
}

fn has_credentials(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some_and(|value| !value.is_empty())
}
