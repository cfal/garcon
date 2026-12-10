use garcon_contract::error_codes::ErrorCode;
use garcon_js::json::{self, WellFormedJsonError};
use http::{HeaderMap, HeaderName, Request};
use http_body::Body;
use http_body_util::BodyExt;
use serde_json::Value;

use crate::domain_error::DomainError;
use crate::errors::{DiagnosticError, ErrorMetadata};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MalformedJsonError {
    Syntax,
    LoneSurrogate,
}

impl MalformedJsonError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Syntax => "Malformed JSON",
            Self::LoneSurrogate => "Request body is not well-formed Unicode.",
        }
    }

    pub fn lone_surrogate_refusal() -> DomainError {
        DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            Self::LoneSurrogate.message(),
            400,
            false,
        )
    }
}

impl std::fmt::Display for MalformedJsonError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for MalformedJsonError {}

impl From<WellFormedJsonError> for MalformedJsonError {
    fn from(error: WellFormedJsonError) -> Self {
        match error {
            WellFormedJsonError::Syntax(_) => Self::Syntax,
            WellFormedJsonError::LoneSurrogate => Self::LoneSurrogate,
        }
    }
}

pub fn parse_request_json(text: &str) -> Result<Value, MalformedJsonError> {
    Ok(json::parse_well_formed(text)?)
}

#[derive(Debug, thiserror::Error)]
pub enum JsonBodyError<E> {
    #[error(transparent)]
    Malformed(#[from] MalformedJsonError),
    #[error(transparent)]
    Read(E),
}

fn is_json_content_type(content_type: &str) -> bool {
    content_type.to_lowercase().contains("application/json")
}

pub fn fetch_header_value(headers: &HeaderMap, name: &HeaderName) -> Option<String> {
    let all = headers.get_all(name);
    let mut values = all.iter();
    let first = values.next()?;
    let mut output: String = first
        .as_bytes()
        .trim_ascii()
        .iter()
        .copied()
        .map(char::from)
        .collect();
    for value in values {
        output.push_str(", ");
        output.extend(
            value
                .as_bytes()
                .trim_ascii()
                .iter()
                .copied()
                .map(char::from),
        );
    }
    Some(output)
}

fn parse_text(text: &str) -> Result<Value, MalformedJsonError> {
    if text.is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    parse_request_json(text)
}

pub fn parse_json_text_body(
    content_type: Option<&str>,
    text: &str,
) -> Result<Value, MalformedJsonError> {
    if content_type.is_some_and(is_json_content_type) {
        parse_text(text)
    } else {
        Ok(Value::Object(Default::default()))
    }
}

pub async fn parse_json_body<B>(request: Request<B>) -> Result<Value, JsonBodyError<B::Error>>
where
    B: Body,
    B::Data: bytes::Buf,
{
    parse_json_body_with(request, parse_text).await
}

pub async fn parse_json_body_with<B, T>(
    request: Request<B>,
    parse: impl FnOnce(&str) -> Result<T, MalformedJsonError>,
) -> Result<T, JsonBodyError<B::Error>>
where
    B: Body,
    B::Data: bytes::Buf,
{
    let content_type = fetch_header_value(request.headers(), &http::header::CONTENT_TYPE);
    if !content_type.as_deref().is_some_and(is_json_content_type) {
        return Ok(parse("")?);
    }
    let body = request
        .into_body()
        .collect()
        .await
        .map_err(JsonBodyError::Read)?
        .to_bytes();
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&body);
    Ok(parse(&String::from_utf8_lossy(body))?)
}

pub fn get_token_from_request<B>(request: &Request<B>) -> Option<String> {
    let header = fetch_header_value(request.headers(), &http::header::AUTHORIZATION)?;
    header.strip_prefix("Bearer ").map(str::to_owned)
}

impl DiagnosticError for MalformedJsonError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::named("MalformedJsonError")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use http_body_util::Full;
    use serde_json::json;

    #[tokio::test]
    async fn only_reads_json_media_and_distinguishes_empty_from_malformed() {
        for (media_type, body, expected) in [
            ("text/plain", "[not json", json!({})),
            ("application/problem+json", "[not json", json!({})),
            (
                "APPLICATION/JSON; charset=utf-8",
                "\u{feff}[1,null]",
                json!([1.0, null]),
            ),
            ("application/json", "", json!({})),
            ("application/json", "null", Value::Null),
            ("application/json", r#""\ufffd""#, json!("\u{fffd}")),
        ] {
            let request = Request::builder()
                .header("content-type", media_type)
                .body(Full::new(Bytes::from_static(body.as_bytes())))
                .unwrap();
            assert_eq!(parse_json_body(request).await.unwrap(), expected);
        }
        for (body, expected) in [
            (" \r\n ", MalformedJsonError::Syntax),
            (r#"{"a":"\ud800"}"#, MalformedJsonError::LoneSurrogate),
            (r#"{"a":"\ud800","#, MalformedJsonError::Syntax),
        ] {
            let request = Request::builder()
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(body.as_bytes())))
                .unwrap();
            assert!(
                matches!(
                    parse_json_body(request).await,
                    Err(JsonBodyError::Malformed(error)) if error == expected
                ),
                "{body}"
            );
        }
        assert_eq!(
            MalformedJsonError::LoneSurrogate.to_string(),
            "Request body is not well-formed Unicode."
        );
    }

    #[test]
    fn recognizes_only_the_exact_bearer_prefix() {
        for (header, expected) in [
            ("Bearer fixture-token", Some("fixture-token")),
            ("Bearer ", None),
            ("Bearer  fixture-token", Some(" fixture-token")),
            ("bearer fixture-token", None),
        ] {
            let request = Request::builder()
                .header("authorization", header)
                .body(())
                .unwrap();
            assert_eq!(get_token_from_request(&request).as_deref(), expected);
        }
    }
}
