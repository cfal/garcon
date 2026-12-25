use std::error::Error;

use async_trait::async_trait;
use futures::{TryStreamExt, stream::LocalBoxStream};
use garcon_base::errors::{ErrorInput, NamedError, error_message};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::to_js_string;
use garcon_js::{encode_uri_component, json::is_truthy};
use garcon_outbound::provider_http::{self, Method, Response, StatusCode, header};
use serde_json::{Map, Value, json};

use super::sdk_result::OpenCodeSdkResult;
use super::sse_events::read_sdk_events;
use crate::errors::{error, error_of};

pub const PORTED_OPENCODE_SDK_VERSION: &str = "1.19.6";

pub type OpenCodeEnvelopes = LocalBoxStream<'static, ExecutorResult<Value>>;

#[async_trait(?Send)]
pub trait OpenCodeClient {
    async fn request(
        &self,
        operation: OpenCodeRequest,
        parameters: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult>;

    async fn global_events(&self, signal: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes>;

    fn supports_config_providers(&self) -> bool;
    fn supports_move_session(&self) -> bool;

    fn supports_permission_reply(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone)]
pub struct OpenCodeSdkClient {
    base_url: String,
}

impl OpenCodeSdkClient {
    pub fn new(base_url: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenCodeRequest {
    ConfigGet,
    AgentList,
    ConfigProviders,
    ProviderList,
    SessionCreate,
    SessionDelete,
    SessionGet,
    SessionUpdate,
    SessionMessages,
    SessionPrompt,
    SessionPromptAsync,
    SessionFork,
    SessionAbort,
    SessionSummarize,
    SessionRevert,
    MoveSession,
    PermissionReply,
    QuestionReply,
    QuestionReject,
    ShowToast,
}

struct RequestSpec {
    method: Method,
    path: &'static str,
    query: &'static [&'static str],
    body: &'static [&'static str],
}

const DIRECTORY_QUERY: &[&str] = &["directory", "workspace"];
const PROMPT_BODY: &[&str] = &[
    "messageID",
    "model",
    "agent",
    "noReply",
    "tools",
    "format",
    "system",
    "variant",
    "parts",
];

impl OpenCodeRequest {
    fn spec(self) -> RequestSpec {
        use OpenCodeRequest as Op;
        let (method, path, body) = match self {
            Op::ConfigGet => (Method::GET, "/config", &[][..]),
            Op::AgentList => (Method::GET, "/agent", &[][..]),
            Op::ConfigProviders => (Method::GET, "/config/providers", &[][..]),
            Op::ProviderList => (Method::GET, "/provider", &[][..]),
            Op::SessionCreate => (
                Method::POST,
                "/session",
                &[
                    "parentID",
                    "title",
                    "agent",
                    "model",
                    "metadata",
                    "permission",
                    "workspaceID",
                ][..],
            ),
            Op::SessionDelete => (Method::DELETE, "/session/{sessionID}", &[][..]),
            Op::SessionGet => (Method::GET, "/session/{sessionID}", &[][..]),
            Op::SessionUpdate => (
                Method::PATCH,
                "/session/{sessionID}",
                &["title", "metadata", "permission", "time"][..],
            ),
            Op::SessionMessages => (Method::GET, "/session/{sessionID}/message", &[][..]),
            Op::SessionPrompt => (Method::POST, "/session/{sessionID}/message", PROMPT_BODY),
            Op::SessionPromptAsync => (
                Method::POST,
                "/session/{sessionID}/prompt_async",
                PROMPT_BODY,
            ),
            Op::SessionFork => (
                Method::POST,
                "/session/{sessionID}/fork",
                &["messageID"][..],
            ),
            Op::SessionAbort => (Method::POST, "/session/{sessionID}/abort", &[][..]),
            Op::SessionSummarize => (
                Method::POST,
                "/session/{sessionID}/summarize",
                &["providerID", "modelID", "auto"][..],
            ),
            Op::SessionRevert => (
                Method::POST,
                "/session/{sessionID}/revert",
                &["messageID", "partID"][..],
            ),
            Op::MoveSession => (
                Method::POST,
                "/experimental/control-plane/move-session",
                &["sessionID", "destination", "moveChanges"][..],
            ),
            Op::PermissionReply => (
                Method::POST,
                "/permission/{requestID}/reply",
                &["reply", "message"][..],
            ),
            Op::QuestionReply => (
                Method::POST,
                "/question/{requestID}/reply",
                &["answers"][..],
            ),
            Op::QuestionReject => (Method::POST, "/question/{requestID}/reject", &[][..]),
            Op::ShowToast => (
                Method::POST,
                "/tui/show-toast",
                &["title", "message", "variant", "duration"][..],
            ),
        };
        let query = match self {
            Op::MoveSession => &[][..],
            Op::SessionMessages => &["directory", "workspace", "limit", "before"][..],
            _ => DIRECTORY_QUERY,
        };
        RequestSpec {
            method,
            path,
            query,
            body,
        }
    }
}

struct BuiltRequest {
    method: Method,
    url: String,
    body: Option<Vec<u8>>,
}

impl OpenCodeSdkClient {
    fn build_request(
        &self,
        operation: OpenCodeRequest,
        parameters: Map<String, Value>,
    ) -> BuiltRequest {
        let spec = operation.spec();
        let mut path = spec.path.to_owned();
        for (name, placeholder) in [("sessionID", "{sessionID}"), ("requestID", "{requestID}")] {
            if path.contains(placeholder)
                && let Some(value) = parameters.get(name).filter(|value| !value.is_null())
            {
                path = path.replace(placeholder, &encode_uri_component(&to_js_string(value)));
            }
        }
        let mut url = format!("{}{path}", self.base_url);
        let mut separator = '?';
        for (name, value) in &parameters {
            if spec.query.contains(&name.as_str()) && !value.is_null() {
                url.push(separator);
                url.push_str(name);
                url.push('=');
                url.push_str(&encode_uri_component(&to_js_string(value)));
                separator = '&';
            }
        }
        let body = Map::from_iter(
            parameters
                .into_iter()
                .filter(|(name, _)| spec.body.contains(&name.as_str())),
        );
        BuiltRequest {
            method: spec.method,
            url,
            body: (!body.is_empty())
                .then(|| garcon_js::json::stringify(&Value::Object(body)).into_bytes()),
        }
    }
}

#[async_trait(?Send)]
impl OpenCodeClient for OpenCodeSdkClient {
    async fn request(
        &self,
        operation: OpenCodeRequest,
        parameters: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let BuiltRequest { method, url, body } = self.build_request(operation, parameters);
        let headers = if body.is_some() {
            provider_http::json_headers()
        } else {
            header::HeaderMap::new()
        };
        let response = tokio::select! {
            biased;
            () = signal.token().cancelled() => Err(signal.abort_reason().into()),
            response = provider_http::send_with_proxy(&ProviderProxyPolicy::Direct, method, &url, headers, body) => response,
        };
        let response = match response {
            Ok(response) => response,
            Err(failure) => return Ok(OpenCodeSdkResult::thrown(sdk_error(failure.as_ref()))),
        };
        tokio::select! {
            biased;
            () = signal.token().cancelled() => Err(signal.abort_reason().into()),
            result = decode_response(operation, response) => result,
        }
    }

    async fn global_events(&self, signal: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes> {
        let url = format!("{}/global/event", self.base_url);
        let response = tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            response = provider_http::send_with_proxy(&ProviderProxyPolicy::Direct, Method::GET, &url, header::HeaderMap::new(), None) => response?,
        };
        let status = response.status();
        if !status.is_success() {
            return Err(error(
                "Error",
                format!(
                    "SSE failed: {} {}",
                    status.as_u16(),
                    status.canonical_reason().unwrap_or_default()
                ),
            ));
        }
        if matches!(status, StatusCode::NO_CONTENT | StatusCode::RESET_CONTENT) {
            return Err(error("Error", "No body in SSE response"));
        }
        Ok(read_sdk_events(
            response
                .bytes_stream()
                .map_err(provider_http::interrupted_body_error),
            signal.clone(),
        ))
    }

    fn supports_config_providers(&self) -> bool {
        true
    }

    fn supports_move_session(&self) -> bool {
        true
    }
}

fn sdk_error(failure: &(dyn Error + 'static)) -> Value {
    let name = error_of::<NamedError>(failure).map_or("Error", |error| error.name.as_str());
    json!({ "name": name, "message": error_message(ErrorInput::Error(failure), None) })
}

async fn decode_response(
    operation: OpenCodeRequest,
    response: Response,
) -> ExecutorResult<OpenCodeSdkResult> {
    let status = response.status();
    let content_type = provider_http::content_type(&response);
    if content_type.as_deref() == Some("text/html") {
        return Err(error(
            "Error",
            "Request is not supported by this version of OpenCode Server (Server responded with text/html)",
        ));
    }
    let media = content_type
        .as_deref()
        .and_then(|text| text.split(';').next())
        .map(str::trim);
    if status.is_success() {
        let data = match media {
            None => {
                if status == StatusCode::NO_CONTENT {
                    Value::Null
                } else {
                    empty_object()
                }
            }
            Some(media) if media.starts_with("text/") => {
                let bytes = response
                    .bytes()
                    .await
                    .map_err(provider_http::interrupted_body_error)?;
                Value::String(decode_text(&bytes).into_owned())
            }
            Some(media)
                if (media.starts_with("application/json") || media.ends_with("+json"))
                    || !["application/", "audio/", "image/", "video/"]
                        .iter()
                        .any(|prefix| media.starts_with(prefix)) =>
            {
                let bytes = response
                    .bytes()
                    .await
                    .map_err(provider_http::interrupted_body_error)?;
                if operation == OpenCodeRequest::SessionMessages {
                    tokio::task::spawn_blocking(move || decode_json_body(&bytes)).await??
                } else {
                    match decode_json_body(&bytes) {
                        Ok(data) => data,
                        Err(failure) if operation == OpenCodeRequest::SessionUpdate => {
                            return Ok(OpenCodeSdkResult::failure(
                                sdk_error(&failure),
                                status.as_u16(),
                            ));
                        }
                        Err(failure) => return Err(failure.into()),
                    }
                }
            }
            Some(_) => empty_object(),
        };
        return Ok(OpenCodeSdkResult::success(data, status.as_u16()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(provider_http::interrupted_body_error)?;
    let text = decode_text(&bytes);
    let body = match garcon_js::json::parse(&text) {
        Ok(body) if !body.is_null() => body,
        _ => Value::String(text.into_owned()),
    };
    let error = if is_truthy(&body) {
        body
    } else {
        empty_object()
    };
    Ok(OpenCodeSdkResult::failure(error, status.as_u16()))
}

fn decode_json_body(bytes: &[u8]) -> Result<Value, serde_json::Error> {
    let text = decode_text(bytes);
    if text.is_empty() {
        Ok(empty_object())
    } else {
        garcon_js::json::parse(&text)
    }
}

fn decode_text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

#[cfg(test)]
pub(super) mod tests;
