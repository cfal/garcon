use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt, stream::LocalBoxStream};
use garcon_base::errors::{ErrorInput, NamedError, error_message};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::to_js_string;
use garcon_js::{encode_uri_component, json::is_truthy};
use garcon_outbound::provider_http::{self, Method, Response, StatusCode, header};
use serde_json::{Map, Value, json};

use super::{managed_service::ManagedService, sdk_result::OpenCodeSdkResult};
use super::{
    sdk_result::throw_open_code_result_error,
    session_feed::{InputCancellation, SessionFeed, stored_message},
    sse_events::read_sdk_events,
};
use crate::errors::{error, error_of};

mod permission_tree;
use permission_tree::PermissionWrite;
pub(super) use permission_tree::PermissionWrites;

pub const PORTED_OPENCODE_SDK_VERSION: &str = "2.6.4";

#[derive(Debug, thiserror::Error)]
#[error("OpenCode steering input was not sent")]
pub(super) struct SteerNotSent;

pub type OpenCodeEnvelopes = LocalBoxStream<'static, ExecutorResult<Value>>;

#[async_trait(?Send)]
pub trait OpenCodeClient {
    async fn automatic_reply(
        &self,
        parameters: Map<String, Value>,
        signal: &AbortSignal,
        before_send: &dyn Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        before_send()?;
        self.request(OpenCodeRequest::PermissionReply, parameters, signal)
            .await
    }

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

    fn cancel_preparation(&self, _session: &str, _part: &str) -> bool {
        false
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
    trees: Rc<permission_tree::PermissionTrees>,
    pub(super) writes: PermissionWrites,
    service: Option<Rc<ManagedService>>,
}

impl OpenCodeSdkClient {
    pub(crate) fn managed(service: ManagedService) -> Self {
        Self {
            feed: Rc::default(),
            trees: Rc::default(),
            writes: Default::default(),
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenCodeRequest {
    Plugins,
    ConfigProviders,
    ProviderList,
    SessionCreate,
    SessionDelete,
    Agents,
    Children,
    SessionGet,
    SessionUpdate,
    SessionMessages,
    SessionPrompt,
    SessionPromptAsync,
    SessionFork,
    SessionAbort,
    SessionWait,
    CancelJob,
    SessionQuiesce,
    SessionSummarize,
    SessionCancelInput,
    Location,
    MoveSession,
    PermissionList,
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
            Op::SessionActive | Op::SessionQuiesce => (Method::GET, "/session/active", &[]),
            Op::SessionInbox => (Method::GET, "/session/{sessionID}/inbox", &[]),
            Op::SessionDelete => (Method::DELETE, "/session/{sessionID}", &[]),
            Op::Agents => (Method::GET, "/agent", &["location[directory]"]),
            Op::Children => (Method::GET, "/session", &["parentID", "limit"]),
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
            Op::SessionWait => (Method::POST, "/experimental/session/{sessionID}/wait", &[]),
            Op::CancelJob => (
                Method::POST,
                "/experimental/job/{jobID}/cancel?quiet=true",
                &[],
            ),
            Op::SessionSummarize => (Method::POST, "/session/{sessionID}/compact", &["id"]),
            Op::SessionCancelInput => (
                Method::DELETE,
                "/session/{sessionID}/inbox/{messageID}",
                &[],
            ),
            Op::MoveSession => (Method::POST, "/session/{sessionID}/move", &["directory"]),
            Op::PermissionList => (Method::GET, "/session/{sessionID}/permission", &[]),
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
        for name in ["sessionID", "requestID", "messageID", "jobID"] {
            if let Some(value) = parameters.get(name).and_then(Value::as_str) {
                path = path.replace(&format!("{{{name}}}"), &encode_uri_component(value));
            }
        }
        use OpenCodeRequest as Op;
        if matches!(operation, Op::SessionCreate | Op::SessionUpdate)
            && let Some(Value::Array(rules)) = parameters.remove("permission")
        {
            parameters.insert("permissions".into(), permission_tree::native_rules(&rules));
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
        self.send(operation, parameters, headers, signal).await
    }

    async fn send(
        &self,
        operation: OpenCodeRequest,
        parameters: Map<String, Value>,
        headers: header::HeaderMap,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let BuiltRequest { method, url, body } = self.build_request(operation, parameters);
        let response = tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            response = provider_http::send_direct_without_redirects(method, &url, headers, body) => response,
        };
        let response = match response {
            Ok(response) => response,
            Err(failure) => {
                let _ = self.verify(signal).await;
                return Ok(OpenCodeSdkResult::thrown(sdk_error(failure.as_ref())));
            }
        };
        let result = tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            result = decode_response(operation, response) => result,
        };
        if result.is_err() {
            let _ = self.verify(signal).await;
        }
        result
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

    async fn check_inactive(
        &self,
        session: &str,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let active = self
            .exchange(OpenCodeRequest::SessionActive, Map::new(), signal)
            .await?;
        throw_open_code_result_error(&active, "OpenCode session activity check failed")?;
        if !active["data"].is_object() || active["data"].get(session).is_some() {
            return Err(native_work_pending());
        }
        Ok(active)
    }

    async fn check_idle(
        &self,
        session: &str,
        source: &Value,
        signal: &AbortSignal,
    ) -> ExecutorResult<Option<String>> {
        self.check_inactive(session, signal).await?;
        let inbox = self
            .successful(
                OpenCodeRequest::SessionInbox,
                session_params(session),
                signal,
            )
            .await?;
        if !admissible_inbox(session, source, &inbox) {
            return Err(native_work_pending());
        }
        Ok(inbox[0]["id"].as_str().map(str::to_owned))
    }

    async fn prompt_headers(
        &self,
        session: &str,
        id: &str,
        signal: &AbortSignal,
    ) -> ExecutorResult<header::HeaderMap> {
        let headers = self.headers(true).await?;
        signal.throw_if_aborted()?;
        self.feed.check_dispatch(session, id)?;
        Ok(headers)
    }

    async fn session_source(
        &self,
        session: &str,
        params: &Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<Value> {
        let source = self
            .successful(OpenCodeRequest::SessionGet, session_params(session), signal)
            .await?;
        if let Some(directory) = params.get("directory")
            && !crate::project_path::same_directory(
                source["location"]["directory"].as_str().unwrap_or_default(),
                directory.as_str().unwrap_or_default(),
            )?
        {
            return Err(error(
                "Error",
                "OpenCode session belongs to a different project directory",
            ));
        }
        Ok(source)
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
        let mut watch = None;
        let _steering;
        let submission = if op == Op::SessionPromptAsync {
            _steering = self
                .feed
                .steer(&session, &id, &part)
                .map_err(|_| SteerNotSent)?;
            None
        } else {
            let submission = self.feed.register(&session, &id, &part, manual, None)?;
            if matches!(
                self.writes.borrow().get(&session),
                Some(PermissionWrite::Pending)
            ) {
                return Err(permission_tree::pending_write());
            }
            let requested = params.remove("permission");
            let (source, notice, tree) = self
                .prepare_session(&session, &params, requested.as_ref(), signal)
                .await?;
            watch = tree;
            if manual && notice.is_some() {
                return Err(error(
                    "InvalidStateError",
                    "Send the first prompt in this OpenCode fork before compacting it.",
                ));
            }
            self.feed.set_fork_notice(&session, &id, notice)?;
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
        let headers = match self.prompt_headers(&session, &id, signal).await {
            Ok(headers) => headers,
            Err(_) if op == Op::SessionPromptAsync => {
                self.feed.reject_steer(&session, &id, &part);
                return Err(SteerNotSent.into());
            }
            Err(failure) => return Err(failure),
        };
        let changed = || {
            error(
                "Error",
                "OpenCode permissions changed during this turn. The turn was stopped. Please retry.",
            )
        };
        if watch.as_ref().is_some_and(|tree| !tree.confirmed()) {
            return Err(changed());
        }
        let completion = async {
            let mut dispatch = (op == Op::SessionPromptAsync).then(|| SteerDispatch {
                feed: &self.feed,
                session: &session,
                id: &id,
                part: &part,
                settled: false,
            });
            let result = self.send(op, params, headers, signal).await?;
            if op == Op::SessionPromptAsync
                && matches!(result["response"]["status"].as_u64(), Some(400..=499))
            {
                self.feed.reject_steer(&session, &id, &part);
                return Ok(result);
            }
            throw_open_code_result_error(&result, "OpenCode prompt failed")?;
            if result["data"]["id"] != id || result["data"]["sessionID"] != session {
                return Err(error(
                    "Error",
                    "OpenCode inbox acknowledgement did not match the submitted prompt",
                ));
            }
            if let Some(dispatch) = &mut dispatch {
                dispatch.settled = true;
                self.feed.accepted_steer(&session, &id, &part);
            }
            let Some(submission) = submission else {
                return Ok(result);
            };
            let settlement = submission.settlement.clone();
            let cleanup = async {
                loop {
                    settlement.notified().await;
                    while let Some(input) = self.feed.settlement_input(&session, &id) {
                        self.settle_input(&input, signal).await?;
                    }
                }
            };
            tokio::select! {
                biased;
                result=submission.wait(signal)=>result,
                result=cleanup=>result,
            }
        };
        let Some(tree) = watch else {
            return completion.await;
        };
        tokio::pin!(completion);
        tokio::select! {
            biased;
            () = tree.changed.cancelled() => {}
            result = &mut completion => return result,
        }
        let mut stop = session_params(&session);
        stop.insert("promptPartID".into(), json!(part));
        let interrupt = self.interrupt(stop, signal);
        tokio::pin!(interrupt);
        let interrupted = tokio::select! {
            biased;
            result = &mut interrupt => result,
            _ = completion => interrupt.await,
        };
        if interrupted.is_ok() {
            Err(changed())
        } else {
            Err(error(
                "Error",
                "OpenCode permissions changed during this turn. Could not confirm that OpenCode stopped.",
            ))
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
            .successful(OpenCodeRequest::SessionGet, session_params(session), signal)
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
            .successful(OpenCodeRequest::SessionGet, session_params(session), signal)
            .await?;
        if moved["id"] != session
            || !crate::project_path::same_directory(
                moved["location"]["directory"].as_str().unwrap_or_default(),
                directory.as_str().unwrap_or_default(),
            )?
        {
            return Err(error(
                "Error",
                "OpenCode did not confirm the project path update",
            ));
        }
        Ok(result)
    }

    async fn settle_input(
        &self,
        input: &InputCancellation,
        signal: &AbortSignal,
    ) -> ExecutorResult<()> {
        let cancel = async {
            if let Some(dispatch) = &input.dispatch {
                dispatch.cancelled().await;
            }
            if !input.sent.replace(true) {
                let mut params = session_params(&input.session);
                params.insert("messageID".into(), json!(input.id));
                let _ = self
                    .successful(OpenCodeRequest::SessionCancelInput, params, signal)
                    .await;
            }
            std::future::pending::<()>().await
        };
        tokio::select! {
            biased;
            ()=signal.token().cancelled()=>Err(signal.abort_reason().into()),
            ()=input.changed.cancelled()=>Ok(()),
            _=tokio::time::timeout(crate::runtime_options::DEFAULT_REQUEST_TIMEOUT,cancel)=>Err(crate::session_feed::unknown_delivery()),
        }
    }

    async fn interrupt(
        &self,
        params: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let session = params["sessionID"]
            .as_str()
            .ok_or_else(|| error("Error", "Missing OpenCode session"))?;
        let part = params
            .get("promptPartID")
            .and_then(Value::as_str)
            .ok_or_else(|| error("Error", "Missing OpenCode prompt identity"))?;
        let input = stop_step(self.feed.interrupt_target(session, part, signal)).await?;
        use crate::session_feed::StopAction;
        let mut stop = self.feed.begin_interrupt(session, input)?;
        let mut inputs = futures::stream::FuturesUnordered::new();
        let mut interrupted = false;
        let mut active = None;
        loop {
            let headers = stop_step(self.headers(false)).await?;
            stop.waiting = inputs.len();
            let (is_child, id, ended) = match self.feed.stop_action(
                session,
                &mut stop,
                active.take(),
            )? {
                StopAction::Interrupt(ended) => {
                    let interrupt_parent = async {
                        let result = stop_step(self.send(
                            OpenCodeRequest::SessionAbort,
                            params.clone(),
                            headers,
                            signal,
                        ))
                        .await?;
                        throw_open_code_result_error(&result, "OpenCode interrupt failed")?;
                        tokio::select! {
                            biased;
                            ()=signal.token().cancelled()=>return Err(signal.abort_reason().into()),
                            result=stop_step(async { ended.cancelled().await; Ok(()) })=>result?,
                            ()=stop.finished.cancelled()=>{}
                        }
                        ExecutorResult::Ok(())
                    };
                    if interrupt_parent.await.is_err() {
                        stop.failed = true;
                    } else {
                        interrupted = true;
                    }
                    continue;
                }
                StopAction::CancelInput(input) => {
                    inputs.push(async move { self.settle_input(&input, signal).await });
                    continue;
                }
                StopAction::AwaitInputs => {
                    tokio::select! {
                        biased;
                        ()=signal.token().cancelled()=>return Err(signal.abort_reason().into()),
                        ()=stop.finished.cancelled()=>{},
                        Some(result)=inputs.next()=>stop.failed |= result.is_err(),
                    }
                    continue;
                }
                StopAction::CancelJob(job) => (job.is_child(), job.id, None),
                StopAction::InterruptChild(child, ended) => (true, child, Some(ended)),
                StopAction::CheckActivity => {
                    let sessions = stop_step(self.successful(
                        OpenCodeRequest::SessionActive,
                        Map::new(),
                        signal,
                    ))
                    .await?;
                    active = Some(
                        sessions
                            .as_object()
                            .ok_or_else(native_work_pending)?
                            .contains_key(session),
                    );
                    continue;
                }
                StopAction::AwaitDelivery => {
                    tokio::select! {
                        biased;
                        delivered=self.feed.await_parent_delivery(session,&stop,signal)=>delivered?,
                        idle=stop_step(self.successful(OpenCodeRequest::SessionWait,session_params(session),signal))=>{idle?;}
                    }
                    continue;
                }
                StopAction::Done => break,
            };
            if is_child && !stop.owns_child(&id) {
                stop.failed = true;
                continue;
            }
            let cancel = stop_step(self.send(
                OpenCodeRequest::CancelJob,
                Map::from_iter([("jobID".into(), json!(id))]),
                headers,
                signal,
            ));
            let result = while_settling(&mut inputs, &mut stop.failed, cancel)
                .await
                .and_then(|result| {
                    throw_open_code_result_error(&result, "OpenCode job cancellation failed")
                        .map_err(Into::into)
                });
            stop.failed |= result.is_err();
            if !is_child {
                continue;
            }
            let child = id;
            let interrupt_child = async {
                let headers = stop_step(self.headers(false)).await?;
                if !stop.owns_child(&child) {
                    return Err(error(
                        "Error",
                        "OpenCode subagent ownership changed during Stop",
                    ));
                }
                let result = stop_step(self.send(
                    OpenCodeRequest::SessionAbort,
                    session_params(&child),
                    headers,
                    signal,
                ))
                .await?;
                throw_open_code_result_error(&result, "OpenCode subagent interrupt failed")?;
                stop_step(self.successful(
                    OpenCodeRequest::SessionWait,
                    session_params(&child),
                    signal,
                ))
                .await?;
                if let Some(ended) = ended {
                    stop_step(async {
                        tokio::select! {
                            ()=signal.token().cancelled()=>Err(signal.abort_reason().into()),
                            ()=stop.finished.cancelled()=>Ok(()),
                            ()=ended.cancelled()=>Ok(()),
                        }
                    })
                    .await?;
                }
                ExecutorResult::Ok(())
            };
            let mut failed = false;
            if while_settling(&mut inputs, &mut failed, interrupt_child)
                .await
                .is_err()
            {
                stop.failed_children.insert(child);
            }
            stop.failed |= failed;
        }
        if interrupted {
            stop_step(self.successful(
                OpenCodeRequest::SessionWait,
                session_params(session),
                signal,
            ))
            .await?;
        }
        stop_step(async {
            tokio::select! {
                biased;
                ()=signal.token().cancelled()=>Err(signal.abort_reason().into()),
                ()=stop.finished.cancelled()=>Ok(())
            }
        })
        .await?;
        Ok(OpenCodeSdkResult::success(json!({"interrupted":true}), 200))
    }
}

async fn while_settling<T>(
    inputs: &mut futures::stream::FuturesUnordered<impl Future<Output = ExecutorResult<()>>>,
    failed: &mut bool,
    request: impl Future<Output = T>,
) -> T {
    tokio::pin!(request);
    loop {
        tokio::select! {
            biased;
            Some(result) = inputs.next() => *failed |= result.is_err(),
            result = &mut request => return result,
        }
    }
}

async fn stop_step<T>(work: impl Future<Output = ExecutorResult<T>>) -> ExecutorResult<T> {
    let limit = crate::runtime_options::DEFAULT_REQUEST_TIMEOUT;
    tokio::time::timeout(limit, work).await.map_err(|_| {
        crate::request_control::OpenCodeTimeoutError::new("OpenCode Stop request", limit)
    })?
}

struct SteerDispatch<'a> {
    feed: &'a SessionFeed,
    session: &'a str,
    id: &'a str,
    part: &'a str,
    settled: bool,
}

impl Drop for SteerDispatch<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.feed.uncertain_steer(self.session, self.id, self.part);
        }
    }
}

fn native_work_pending() -> Box<dyn Error> {
    error(
        "Error",
        "OpenCode has active or pending native work. Wait for it to settle and reload this chat.",
    )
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
    async fn automatic_reply(
        &self,
        parameters: Map<String, Value>,
        signal: &AbortSignal,
        before_send: &dyn Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let headers = self.headers(true).await?;
        before_send()?;
        self.send(
            OpenCodeRequest::PermissionReply,
            parameters,
            headers,
            signal,
        )
        .await
    }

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
            Op::SessionUpdate => {
                let session = params
                    .get("sessionID")
                    .and_then(Value::as_str)
                    .ok_or_else(|| error("Error", "Missing OpenCode session"))?;
                let requested = params
                    .get("permission")
                    .ok_or_else(|| error("Error", "Missing OpenCode fork permissions"))?;
                let source = self.session_source(session, &params, signal).await?;
                let (rules, _) = self
                    .session_rules(session, &source, requested, signal)
                    .await?;
                let mut update = session_params(session);
                update.insert(
                    "permissions".into(),
                    permission_tree::preserve_browser_grants(rules, &source["permissions"]),
                );
                self.exchange(op, update, signal).await
            }
            Op::SessionMessages => self.messages(params, signal).await,
            Op::MoveSession => self.move_session(params, signal).await,
            Op::SessionAbort => self.interrupt(params, signal).await,
            Op::SessionQuiesce => {
                let session = params["sessionID"]
                    .as_str()
                    .ok_or_else(|| error("Error", "Missing OpenCode session"))?;
                if let Some(part) = params.get("promptPartID").and_then(Value::as_str)
                    && self.feed.cancel_preparation(session, part)
                {
                    return Ok(OpenCodeSdkResult::success(json!({"interrupted":true}), 200));
                }
                if self.feed.has_submission(session) {
                    return self.interrupt(params, signal).await;
                }
                let inactive = stop_step(self.check_inactive(session, signal)).await?;
                if self.feed.has_submission(session) {
                    return Err(native_work_pending());
                }
                Ok(inactive)
            }
            _ => self.exchange(op, params, signal).await,
        }
    }

    async fn global_events(&self, signal: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes> {
        let url = format!("{}/event", self.base_url);
        let headers = self.headers(false).await?;
        let response = tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            response = provider_http::send_direct_without_redirects(Method::GET, &url, headers, None) => response.inspect_err(|_| {
                if let Some(service) = &self.service && !signal.aborted() {
                    service.disconnected.cancel();
                }
            })?,
        };
        let status = response.status();
        if !status.is_success()
            || matches!(status, StatusCode::NO_CONTENT | StatusCode::RESET_CONTENT)
        {
            self.verify(signal).await?;
        }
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
        let trees = self.trees.clone();
        let mut connected = false;
        let mut events = read_sdk_events(
            response
                .bytes_stream()
                .map_err(provider_http::interrupted_body_error),
            signal.clone(),
        )
        .and_then(move |wire| {
            let event = (|| {
                let ready = wire["type"] == "server.connected";
                if ready == connected {
                    return Err(error("Error", "Invalid OpenCode server.connected sequence"));
                }
                connected = true;
                trees.observe(&wire);
                feed.project(wire)
            })();
            futures::future::ready(event)
        })
        .map_ok(|events| futures::stream::iter(events.into_iter().map(Ok)))
        .try_flatten()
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

    fn cancel_preparation(&self, session: &str, part: &str) -> bool {
        self.feed.cancel_preparation(session, part)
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
                if matches!(
                    operation,
                    OpenCodeRequest::SessionMessages | OpenCodeRequest::Children
                ) {
                    tokio::task::spawn_blocking(move || -> Result<Value, String> {
                        let mut page = decode_json_body(&bytes).map_err(|e| e.to_string())?;
                        if operation == OpenCodeRequest::Children {
                            if page["data"].as_array().is_some_and(|rows| rows.len() >= permission_tree::CHILD_LIMIT) {
                                return Err("OpenCode returned 10,000 child sessions for one parent. Garcon cannot verify permissions for all children.".into());
                            }
                        } else if let Some(rows) = page.get_mut("data").and_then(Value::as_array_mut) {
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
        if !matches!(
            operation,
            OpenCodeRequest::SessionMessages | OpenCodeRequest::Children
        ) && data.get("data").is_some()
        {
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
