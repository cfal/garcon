use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt, stream::LocalBoxStream};
use garcon_base::errors::{ErrorInput, NamedError, error_message};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::to_js_string;
use garcon_js::{encode_uri_component, json::is_truthy};
use garcon_outbound::provider_http::{self, Method, Response, StatusCode, header};
use serde_json::{Map, Value, json};

use super::{managed_service::ManagedService, sdk_result::OpenCodeSdkResult};
use super::{
    sdk_result::throw_open_code_result_error,
    session_feed::{SessionFeed, stored_message},
    sse_events::read_sdk_events,
};
use crate::errors::{error, error_of};

pub const PORTED_OPENCODE_SDK_VERSION: &str = "2.6.4";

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

    async fn verify(&self, signal: &AbortSignal) -> ExecutorResult<()> {
        signal.throw_if_aborted()
    }

    fn supports_config_providers(&self) -> bool;
    fn supports_move_session(&self) -> bool;

    fn supports_permission_reply(&self) -> bool {
        true
    }
}

#[derive(Clone)]
pub struct OpenCodeSdkClient {
    base_url: String,
    feed: Rc<SessionFeed>,
    service: Option<Rc<ManagedService>>,
}

impl OpenCodeSdkClient {
    pub(crate) fn managed(service: ManagedService) -> Self {
        Self {
            feed: Rc::default(),
            base_url: format!("{}/api", service.base_url),
            service: Some(Rc::new(service)),
        }
    }

    async fn headers(&self, json: bool) -> ExecutorResult<header::HeaderMap> {
        let mut headers = if json {
            provider_http::json_headers()
        } else {
            header::HeaderMap::new()
        };
        headers.insert(
            header::ACCEPT_ENCODING,
            header::HeaderValue::from_static("identity"),
        );
        if let Some(service) = &self.service {
            service.check_registration().await?;
            headers.insert(header::AUTHORIZATION, service.authorization.clone());
        }
        Ok(headers)
    }

    #[cfg(test)]
    pub fn new(base_url: &str) -> Self {
        Self {
            feed: Rc::default(),
            base_url: base_url.trim_end_matches('/').to_owned(),
            service: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenCodeRequest {
    Plugins,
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
    Location,
    MoveSession,
    PermissionReply,
    QuestionReply,
    QuestionReject,
    SessionActive,
    SessionInbox,
    SessionModel,
}

struct RequestSpec {
    method: Method,
    path: &'static str,
    fields: &'static [&'static str],
}

impl OpenCodeRequest {
    fn spec(self) -> RequestSpec {
        use OpenCodeRequest as Op;
        let (method, path, fields): (_, _, &[&str]) = match self {
            Op::Location => (Method::GET, "/location", &["location[directory]"]),
            Op::Plugins => (Method::GET, "/plugin", &["location[directory]"]),
            Op::ConfigProviders | Op::ProviderList => {
                (Method::GET, "/model", &["location[directory]"])
            }
            Op::SessionCreate => (
                Method::POST,
                "/session",
                &["title", "model", "location", "permissions"],
            ),
            Op::SessionActive => (Method::GET, "/session/active", &[]),
            Op::SessionInbox => (Method::GET, "/session/{sessionID}/inbox", &[]),
            Op::SessionDelete => (Method::DELETE, "/session/{sessionID}", &[]),
            Op::SessionGet => (Method::GET, "/session/{sessionID}", &[]),
            Op::SessionUpdate => (Method::PATCH, "/session/{sessionID}", &["permissions"]),
            Op::SessionModel => (Method::POST, "/session/{sessionID}/model", &["model"]),
            Op::SessionMessages => (
                Method::GET,
                "/session/{sessionID}/message",
                &["limit", "cursor", "order"],
            ),
            Op::SessionPrompt | Op::SessionPromptAsync => (
                Method::POST,
                "/session/{sessionID}/prompt",
                &["id", "text", "files", "delivery"],
            ),
            Op::SessionFork => (Method::POST, "/session/{sessionID}/fork", &["before"]),
            Op::SessionAbort => (Method::POST, "/session/{sessionID}/interrupt", &[]),
            Op::SessionSummarize => (Method::POST, "/session/{sessionID}/compact", &["id"]),
            Op::SessionRevert => (
                Method::DELETE,
                "/session/{sessionID}/inbox/{messageID}",
                &[],
            ),
            Op::MoveSession => (Method::POST, "/session/{sessionID}/move", &["directory"]),
            Op::PermissionReply => (
                Method::POST,
                "/session/{sessionID}/permission/{requestID}/reply",
                &["decision", "message"],
            ),
            Op::QuestionReply => (
                Method::POST,
                "/session/{sessionID}/form/{requestID}/reply",
                &["answer"],
            ),
            Op::QuestionReject => (
                Method::DELETE,
                "/session/{sessionID}/form/{requestID}",
                &["message"],
            ),
        };
        RequestSpec {
            method,
            path,
            fields,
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
        mut parameters: Map<String, Value>,
    ) -> BuiltRequest {
        let spec = operation.spec();
        let mut path = spec.path.to_owned();
        for name in ["sessionID", "requestID", "messageID"] {
            if let Some(value) = parameters.get(name).and_then(Value::as_str) {
                path = path.replace(&format!("{{{name}}}"), &encode_uri_component(value));
            }
        }
        use OpenCodeRequest as Op;
        if matches!(operation, Op::SessionCreate | Op::SessionUpdate)
            && let Some(Value::Array(rules)) = parameters.remove("permission")
        {
            let permissions = rules
                .iter()
                .map(|rule| {
                    let action = match rule["permission"].as_str() {
                        Some("bash") => "shell",
                        Some("task") => "subagent",
                        Some(name) => name,
                        None => "",
                    };
                    json!({"action":action,"resource":rule["pattern"],"effect":rule["action"]})
                })
                .collect();
            parameters.insert("permissions".into(), Value::Array(permissions));
        }
        match operation {
            Op::ConfigProviders | Op::ProviderList | Op::Plugins => {
                if let Some(directory) = parameters.remove("directory") {
                    parameters.insert("location[directory]".into(), directory);
                }
            }
            Op::SessionCreate => {
                if let Some(directory) = parameters.remove("directory") {
                    parameters.insert("location".into(), json!({"directory":directory}));
                }
            }
            Op::SessionPrompt | Op::SessionPromptAsync => {
                if let Some(Value::Array(parts)) = parameters.remove("parts") {
                    let mut files = vec![];
                    for part in parts {
                        if part["type"] == "file" {
                            let mut file = json!({"uri":part["url"]});
                            if part["filename"].is_string() {
                                file["name"] = part["filename"].clone();
                            }
                            files.push(file);
                        } else if part["type"] == "text" {
                            parameters.insert("text".into(), part["text"].clone());
                        }
                    }
                    if !files.is_empty() {
                        parameters.insert("files".into(), Value::Array(files));
                    }
                }
                if operation == Op::SessionPromptAsync {
                    parameters.insert("delivery".into(), json!("steer"));
                }
            }
            Op::SessionFork => {
                if let Some(id) = parameters.remove("messageID") {
                    parameters.insert("before".into(), id);
                }
            }
            Op::PermissionReply => {
                if let Some(reply) = parameters.remove("reply") {
                    parameters.insert("decision".into(), reply);
                }
            }
            Op::MoveSession => {
                if let Some(destination) = parameters.remove("destination") {
                    parameters.insert("directory".into(), destination["directory"].clone());
                }
            }
            _ => {}
        }
        let mut url = format!("{}{path}", self.base_url);
        let fields = Map::from_iter(
            parameters
                .into_iter()
                .filter(|(name, value)| spec.fields.contains(&name.as_str()) && !value.is_null()),
        );
        let body = if spec.method == Method::GET || operation == Op::QuestionReject {
            for (i, (name, value)) in fields.iter().enumerate() {
                url.push(if i == 0 { '?' } else { '&' });
                url.push_str(name);
                url.push('=');
                url.push_str(&encode_uri_component(&to_js_string(value)));
            }
            None
        } else if spec.fields.is_empty() {
            None
        } else {
            Some(garcon_js::json::stringify(&Value::Object(fields)).into_bytes())
        };
        BuiltRequest {
            method: spec.method,
            url,
            body,
        }
    }
}

impl OpenCodeSdkClient {
    async fn exchange(
        &self,
        operation: OpenCodeRequest,
        parameters: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let spec = operation.spec();
        let headers = self
            .headers(!spec.fields.is_empty() && matches!(spec.method, Method::POST | Method::PATCH))
            .await?;
        if matches!(
            operation,
            OpenCodeRequest::SessionPrompt
                | OpenCodeRequest::SessionPromptAsync
                | OpenCodeRequest::SessionSummarize
        ) {
            self.feed.check_dispatch(
                parameters["sessionID"].as_str().unwrap_or_default(),
                parameters["id"].as_str().unwrap_or_default(),
            )?;
        }
        let BuiltRequest { method, url, body } = self.build_request(operation, parameters);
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

    async fn successful(
        &self,
        operation: OpenCodeRequest,
        params: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<Value> {
        let result = self.exchange(operation, params, signal).await?;
        throw_open_code_result_error(&result, "OpenCode service request failed")?;
        result
            .into_data()
            .ok_or_else(|| error("Error", "Missing OpenCode response data"))
    }

    async fn check_idle(
        &self,
        session: &str,
        source: &Value,
        signal: &AbortSignal,
    ) -> ExecutorResult<Option<String>> {
        let active = self
            .successful(OpenCodeRequest::SessionActive, Map::new(), signal)
            .await?;
        let inbox = self
            .successful(
                OpenCodeRequest::SessionInbox,
                session_params(session),
                signal,
            )
            .await?;
        if !active.is_object()
            || active.get(session).is_some()
            || !admissible_inbox(session, source, &inbox)
        {
            return Err(error(
                "Error",
                "OpenCode has active or pending native work. Wait for it to settle and reload this chat.",
            ));
        }
        Ok(inbox[0]["id"].as_str().map(str::to_owned))
    }

    async fn submit(
        &self,
        op: OpenCodeRequest,
        mut params: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        use OpenCodeRequest as Op;
        let session = params["sessionID"]
            .as_str()
            .ok_or_else(|| error("Error", "Missing OpenCode session"))?
            .to_owned();
        let manual = op == Op::SessionSummarize;
        let part = params
            .get("parts")
            .and_then(|parts| parts[0]["id"].as_str())
            .or_else(|| params.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
        let id = format!("msg_{}", part.strip_prefix("prt_").unwrap_or(&part));
        params.insert("id".into(), json!(id));
        let submission = if op == Op::SessionPromptAsync {
            self.feed.steer(&session, &id, &part)?;
            None
        } else {
            let source = self
                .successful(Op::SessionGet, session_params(&session), signal)
                .await?;
            if let Some(directory) = params.get("directory")
                && source["location"]["directory"] != *directory
            {
                return Err(error(
                    "Error",
                    "OpenCode session belongs to a different project directory",
                ));
            }
            let notice = self.check_idle(&session, &source, signal).await?;
            let submission = self.feed.register(&session, &id, &part, manual, notice)?;
            if let Some(rules) = params.remove("permission") {
                let mut settings = session_params(&session);
                settings.insert("permission".into(), rules);
                self.successful(Op::SessionUpdate, settings, signal).await?;
            }
            let selection = params.get("model").unwrap_or(&Value::Null);
            if let Some(model) = selection["modelID"]
                .as_str()
                .or_else(|| params.get("modelID").and_then(Value::as_str))
            {
                let provider = selection["providerID"]
                    .as_str()
                    .or_else(|| params.get("providerID").and_then(Value::as_str));
                let mut model = json!({"id":model,"providerID":provider});
                if let Some(variant) = params.get("variant") {
                    model["variant"] = variant.clone();
                }
                if source["model"]["providerID"] != model["providerID"]
                    || source["model"]["id"] != model["id"]
                    || source["model"]["variant"].as_str().unwrap_or("default")
                        != model["variant"].as_str().unwrap_or("default")
                {
                    let mut settings = session_params(&session);
                    settings.insert("model".into(), model);
                    self.successful(Op::SessionModel, settings, signal).await?;
                }
            }
            Some(submission)
        };
        let result = self.exchange(op, params, signal).await?;
        throw_open_code_result_error(&result, "OpenCode prompt failed")?;
        if result["data"]["id"] != id || result["data"]["sessionID"] != session {
            return Err(error(
                "Error",
                "OpenCode inbox acknowledgement did not match the submitted prompt",
            ));
        }
        match submission {
            Some(submission) => submission.wait(signal).await,
            None => Ok(result),
        }
    }

    async fn messages(
        &self,
        mut params: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let tail = params.get("limit").and_then(Value::as_u64);
        params.insert("limit".into(), json!(tail.unwrap_or(200).clamp(1, 200)));
        params.insert(
            "order".into(),
            json!(if tail.is_some() { "desc" } else { "asc" }),
        );
        let mut messages = vec![];
        loop {
            let page = self
                .exchange(OpenCodeRequest::SessionMessages, params.clone(), signal)
                .await?;
            if page.get("error").is_some() {
                return Ok(page);
            }
            let mut page = page
                .into_data()
                .ok_or_else(|| error("Error", "Missing OpenCode history"))?;
            let rows = page
                .get_mut("data")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| error("Error", "Invalid OpenCode history"))?;
            let len = rows.len();
            messages.append(rows);
            if tail.is_some() {
                messages.reverse();
                break;
            }
            let Some(next) = page["cursor"]["next"].as_str().filter(|_| len == 200) else {
                break;
            };
            if params.get("cursor").and_then(Value::as_str) == Some(next) {
                return Err(error("Error", "Repeated OpenCode history cursor"));
            }
            params.remove("order");
            params.insert("cursor".into(), json!(next));
            tokio::task::yield_now().await;
        }
        Ok(OpenCodeSdkResult::success(Value::Array(messages), 200))
    }

    async fn move_session(
        &self,
        params: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        use OpenCodeRequest as Op;
        let session = params["sessionID"]
            .as_str()
            .ok_or_else(|| error("Error", "Missing OpenCode session"))?;
        let directory = &params["destination"]["directory"];
        let source = self
            .successful(Op::SessionGet, session_params(session), signal)
            .await?;
        let location = self
            .successful(
                Op::Location,
                Map::from_iter([("location[directory]".into(), directory.clone())]),
                signal,
            )
            .await?;
        if !source["projectID"].is_string() || source["projectID"] != location["project"]["id"] {
            return Ok(OpenCodeSdkResult::failure(
                json!({"message":crate::project_path::DESTINATION_PROJECT_MISMATCH}),
                400,
            ));
        }
        self.check_idle(session, &source, signal).await?;
        let result = self
            .exchange(Op::MoveSession, params.clone(), signal)
            .await?;
        throw_open_code_result_error(&result, "OpenCode session move failed")?;
        let moved = self
            .successful(Op::SessionGet, session_params(session), signal)
            .await?;
        if moved["id"] != session || moved["location"]["directory"] != *directory {
            return Err(error(
                "Error",
                "OpenCode did not confirm the project path update",
            ));
        }
        Ok(result)
    }

    async fn interrupt(
        &self,
        params: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let session = params["sessionID"]
            .as_str()
            .ok_or_else(|| error("Error", "Missing OpenCode session"))?;
        let pending = self.feed.owned_inputs(session)?;
        let result = self
            .exchange(OpenCodeRequest::SessionAbort, params.clone(), signal)
            .await?;
        throw_open_code_result_error(&result, "OpenCode interrupt failed")?;
        for input in pending {
            let mut cancel = session_params(session);
            cancel.insert("messageID".into(), json!(input));
            self.successful(OpenCodeRequest::SessionRevert, cancel, signal)
                .await?;
        }
        Ok(result)
    }
}

fn admissible_inbox(session: &str, source: &Value, inbox: &Value) -> bool {
    match inbox.as_array().map(Vec::as_slice) {
        Some([]) => true,
        Some([notice]) => {
            source["fork"]["sessionID"].is_string()
                && notice["type"] == "synthetic"
                && notice["sessionID"] == session
                && notice["id"] == format!("msg_fork_notice_{session}")
                && notice["delivery"] == "steer"
        }
        _ => false,
    }
}

fn session_params(session: &str) -> Map<String, Value> {
    Map::from_iter([("sessionID".into(), json!(session))])
}

#[async_trait(?Send)]
impl OpenCodeClient for OpenCodeSdkClient {
    async fn request(
        &self,
        op: OpenCodeRequest,
        params: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        use OpenCodeRequest as Op;
        match op {
            Op::SessionPrompt | Op::SessionPromptAsync | Op::SessionSummarize => {
                self.submit(op, params, signal).await
            }
            Op::SessionMessages => self.messages(params, signal).await,
            Op::MoveSession => self.move_session(params, signal).await,
            Op::SessionAbort => self.interrupt(params, signal).await,
            Op::ConfigProviders | Op::ProviderList => loop {
                let plugins = self.successful(Op::Plugins, params.clone(), signal).await?;
                if plugins
                    .as_array()
                    .is_some_and(|plugins| !plugins.is_empty())
                {
                    return self.exchange(op, params, signal).await;
                }
                tokio::select! {
                    biased;
                    ()=signal.token().cancelled()=>return Err(signal.abort_reason().into()),
                    ()=tokio::time::sleep(std::time::Duration::from_millis(25))=>{}
                }
            },
            _ => self.exchange(op, params, signal).await,
        }
    }

    async fn global_events(&self, signal: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes> {
        let url = format!("{}/event", self.base_url);
        let headers = self.headers(false).await?;
        let response = tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            response = provider_http::send_with_proxy(&ProviderProxyPolicy::Direct, Method::GET, &url, headers, None) => response?,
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
        let feed = self.feed.clone();
        let mut connected = false;
        let mut events = read_sdk_events(
            response
                .bytes_stream()
                .map_err(provider_http::interrupted_body_error),
            signal.clone(),
        )
        .try_filter_map(move |wire| {
            let event = (|| {
                let ready = wire["type"] == "server.connected";
                if ready == connected {
                    return Err(error("Error", "Invalid OpenCode server.connected sequence"));
                }
                connected = true;
                feed.project(wire)
            })();
            futures::future::ready(event)
        })
        .boxed_local();
        let Some(service) = self.service.clone() else {
            return Ok(events);
        };
        let signal = signal.clone();
        Ok(futures::stream::poll_fn(move |cx| {
            let event = events.poll_next_unpin(cx);
            if matches!(event, std::task::Poll::Ready(None | Some(Err(_)))) && !signal.aborted() {
                service.disconnected.cancel();
            }
            event
        })
        .boxed_local())
    }

    async fn verify(&self, signal: &AbortSignal) -> ExecutorResult<()> {
        if let Some(service) = &self.service {
            service.verify(signal).await?;
        }
        signal.throw_if_aborted()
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
                    tokio::task::spawn_blocking(move || -> Result<Value, String> {
                        let mut page = decode_json_body(&bytes).map_err(|e| e.to_string())?;
                        if let Some(rows) = page.get_mut("data").and_then(Value::as_array_mut) {
                            for row in rows {
                                *row = stored_message(row).map_err(|e| e.to_string())?;
                            }
                        }
                        Ok(page)
                    })
                    .await?
                    .map_err(|message| error("Error", message))?
                } else {
                    decode_json_body(&bytes)?
                }
            }
            Some(_) => empty_object(),
        };
        let mut data = data;
        if operation != OpenCodeRequest::SessionMessages && data.get("data").is_some() {
            data = data["data"].take();
        }
        if matches!(
            operation,
            OpenCodeRequest::SessionGet
                | OpenCodeRequest::SessionCreate
                | OpenCodeRequest::SessionFork
        ) && data.is_object()
        {
            data["directory"] = data["location"]["directory"].clone();
        }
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
