use std::{cell::RefCell, error::Error, future::ready, rc::Rc};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use garcon_base::{
    event_loop_stalls::ActivityTracker,
    http_body::fetch_header_value,
    log::{ScopedLogger, create_logger},
    panic_containment::contain_future,
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_id::ChatId, error_codes::ErrorCode, executors::is_executor_id_text,
    script_permissions::CliTargetScope,
};
use garcon_interface::domain_error::{DomainError, as_domain_error};
use garcon_link::cli_protocol::{
    CliHttpRequest, CliTargetCheck, cli_policy, cli_route, cli_target_check,
};
use garcon_remote_client::remote_client::cli_dispatcher::{
    CliRouteResponse, ControllerCliRoutes, DelegatedCliContext,
};
use http::{Method, header::RETRY_AFTER};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::{into_http, invoke_shared_route, unhandled_route_error},
    http_route_types::{
        HttpRouteContext, Route, RouteMetadata, RouteResponse, SharedRouteHandler,
        WorkspaceWriteFence,
    },
    listener::{HttpRequest, HttpResponse},
    route_error::{RouteError, cli_target_changed, internal_server_error},
    route_request::{ForwardedCall, RouteRequest},
};

pub struct HttpControllerCliRoutes {
    routes: RouteMap<Route>,
    logger: ScopedLogger,
    workspace_writes: Option<WorkspaceWriteFence>,
    registry: Option<Rc<ChatRegistry>>,
}

impl HttpControllerCliRoutes {
    pub fn new(routes: &RouteMap<Route>) -> Self {
        Self {
            routes: routes.clone(),
            logger: create_logger("lib:http-route"),
            workspace_writes: None,
            registry: None,
        }
    }

    pub fn with_workspace_writes(mut self, writes: WorkspaceWriteFence) -> Self {
        self.workspace_writes = Some(writes);
        self
    }

    pub fn with_chat_registry(mut self, registry: Rc<ChatRegistry>) -> Self {
        self.registry = Some(registry);
        self
    }

    pub(crate) fn local_route(
        &self,
        request: &HttpRequest,
    ) -> Option<(&'static str, &RouteMetadata, &SharedRouteHandler)> {
        let pathname = request.uri().path();
        let cli = cli_route(request.method().as_str(), pathname).ok()?;
        let (_, template) = cli.operation.as_str().split_once(' ')?;
        if template.contains(':') && cli.executor_id.is_none() {
            return None;
        }
        let route = self.routes.get(template)?.get(request.method())?;
        Some((
            cli.operation.as_str(),
            &route.metadata,
            route.shared_handler()?,
        ))
    }

    pub(crate) async fn invoke_local(
        &self,
        (activity, metadata, handler): (&str, &RouteMetadata, &SharedRouteHandler),
        mut request: HttpRequest,
        web_origin: &Url,
        activities: &Rc<ActivityTracker>,
    ) -> HttpResponse {
        let mut url = web_origin.clone();
        url.set_path(request.uri().path());
        url.set_query(request.uri().query());
        request.headers_mut().remove(http::header::HOST);
        let context = HttpRouteContext::private_cli(self.workspace_writes.clone());
        let reply = handler(RouteRequest::http(request, url), context);
        let mut response = activities
            .with_activity(activity, invoke_shared_route(reply))
            .await
            .unwrap_or_else(|error| self.route_failure(error.as_ref()));
        for (name, value) in &metadata.response_headers {
            response.headers_mut().insert(name.clone(), value.clone());
        }
        into_http(response)
    }

    async fn dispatch(
        &self,
        request: CliHttpRequest,
        context: HttpRouteContext,
        signal: CancellationToken,
    ) -> Result<Option<RouteResponse>, Box<dyn Error>> {
        let (method, template) = request
            .operation
            .as_str()
            .split_once(' ')
            .ok_or("Invalid registered CLI operation")?;
        let method = Method::from_bytes(method.as_bytes())?;
        let Some(route) = self
            .routes
            .get(template)
            .and_then(|methods| methods.get(&method))
        else {
            return Ok(None);
        };
        let path = match &request.executor_id {
            Some(id) => template.replace(":executorId", id),
            None => template.to_owned(),
        };
        let call = ForwardedCall {
            path,
            query: request.query,
            body: request.body,
            signal,
        };
        let Some(reply) = route.handle_forwarded(call, context) else {
            return Ok(None);
        };
        invoke_shared_route(reply).await.map(Some)
    }
}

#[async_trait(?Send)]
impl ControllerCliRoutes for HttpControllerCliRoutes {
    async fn invoke(
        &self,
        request: CliHttpRequest,
        context: DelegatedCliContext,
    ) -> Option<CliRouteResponse> {
        let signal = context.signal().clone();
        let scoped_page_revision = (cli_target_check(request.operation)
            == CliTargetCheck::ScopedPage
            && (context.permissions().scope == CliTargetScope::ThisExecutor
                || !context
                    .permissions()
                    .allows(garcon_contract::script_permissions::CliPermissionKey::WorkspaceRead)))
        .then(|| {
            self.registry
                .as_ref()
                .map(|registry| registry.ownership_revision())
        })
        .flatten();
        let mutation = cli_policy(request.operation, request.body.as_value()).mutation;
        let origin = context.executor_id().to_owned();
        let permissions = context.permissions().clone();
        let target_assertion = match self.target_assertion(
            &request,
            context.executor_id(),
            context.permissions().scope,
        ) {
            Ok(check) => check,
            Err(error) => {
                let response = self.route_failure(&error);
                return Some(cli_response(response));
            }
        };
        let publication = Rc::new({
            let registry = self.registry.clone();
            let target_assertion = target_assertion.clone();
            move || {
                target_assertion()?;
                if scoped_page_revision.is_some_and(|revision| {
                    registry
                        .as_ref()
                        .is_none_or(|registry| registry.ownership_revision() != revision)
                }) {
                    return Err(scope_denied());
                }
                Ok(())
            }
        });
        let route_context = HttpRouteContext::delegated(origin, {
            let context = context.clone();
            let target_assertion = target_assertion.clone();
            move || {
                context.assert_current()?;
                target_assertion()
            }
        })
        .with_cli_permissions(permissions)
        .with_workspace_writes(self.workspace_writes.clone());
        let dispatched = contain_future(
            "http.cli_route",
            self.dispatch(request, route_context, signal),
        );
        let response = match dispatched.await {
            Ok(Ok(response)) => response?,
            Ok(Err(error)) => self.route_failure(error.as_ref()),
            Err(report) => {
                report.log(&self.logger, "Unhandled route error");
                internal_server_error()
            }
        };
        if publication().is_err() {
            return Some(cli_response(if mutation {
                cli_target_changed()
            } else {
                self.route_failure(&scope_denied())
            }));
        }
        context.fence_reply(publication);
        Some(cli_response(response))
    }
}

fn cli_response(response: RouteResponse) -> CliRouteResponse {
    CliRouteResponse {
        status: response.status().as_u16(),
        retry_after: fetch_header_value(response.headers(), &RETRY_AFTER),
        body: response
            .into_body()
            .map(|body| stream::once(ready(Ok(body))).boxed_local()),
    }
}

type CheckTarget = dyn Fn() -> Result<(), DomainError>;

impl HttpControllerCliRoutes {
    fn route_failure(&self, error: &(dyn Error + 'static)) -> RouteResponse {
        let Some(domain) = as_domain_error(error) else {
            return unhandled_route_error(&self.logger, error);
        };
        RouteError::envelope(
            garcon_base::http_error::status_code(domain.status),
            domain.code.as_str(),
            &domain.message,
            domain.retryable,
        )
        .into_response()
        .unwrap_or_else(|error| unhandled_route_error(&self.logger, error.as_ref()))
    }

    fn target_assertion(
        &self,
        request: &CliHttpRequest,
        origin: &str,
        scope: CliTargetScope,
    ) -> Result<Rc<CheckTarget>, DomainError> {
        if cli_target_check(request.operation) != CliTargetCheck::Targeted
            || scope == CliTargetScope::AllExecutors
        {
            return Ok(Rc::new(|| Ok(())));
        }
        let CliTargets {
            executors,
            mut chats,
            destination,
        } = explicit_targets(request)?;
        if executors.iter().any(|executor| executor != origin) {
            return Err(scope_denied());
        }
        if chats.is_empty() && destination.is_none() {
            return Ok(Rc::new(|| Ok(())));
        }
        let registry = self.registry.clone().ok_or_else(scope_denied)?;
        let origin = origin.to_owned();
        let reparent =
            (request.operation.as_str() == "PUT /api/v1/chats/parent").then(|| chats[0].clone());
        if let Some(parent) = reparent.as_ref().and_then(|chat| {
            registry
                .get_chat(chat)
                .and_then(|entry| entry.parent_chat_id)
        }) {
            chats.push(parent);
        }
        let owners = chats
            .into_iter()
            .map(|chat| {
                let owner = registry
                    .chat_ownership(&chat, &origin)
                    .ok_or_else(scope_denied)?;
                Ok((chat, owner))
            })
            .collect::<Result<Vec<_>, DomainError>>()?;
        let destination_owner = RefCell::new(None);
        let check = Rc::new(move || {
            let allowed = owners
                .iter()
                .all(|(id, owner)| registry.chat_ownership(id, &origin).as_ref() == Some(owner))
                && reparent
                    .as_ref()
                    .and_then(|id| registry.get_chat(id))
                    .and_then(|entry| entry.parent_chat_id)
                    .is_none_or(|id| owners.iter().any(|(captured, _)| *captured == id));
            if !allowed {
                return Err(scope_denied());
            }
            if let Some(id) = &destination {
                let mut captured = destination_owner.borrow_mut();
                let current = registry.chat_ownership(id, &origin);
                if let Some(previous) = captured.as_ref() {
                    if current.as_ref() != Some(previous) {
                        return Err(scope_denied());
                    }
                } else if let Some(current) = current {
                    *captured = Some(current);
                } else if registry.has_chat(id) {
                    return Err(scope_denied());
                }
            }
            Ok(())
        });
        check()?;
        Ok(check)
    }
}

fn scope_denied() -> DomainError {
    DomainError::new(
        ErrorCode::CLI_ACCESS_DENIED,
        "CLI operation is outside this executor's target scope",
        403,
        false,
    )
}

struct CliTargets {
    executors: Vec<String>,
    chats: Vec<ChatId>,
    destination: Option<ChatId>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatTarget {
    chat_id: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParentTargets {
    chat_id: String,
    parent_chat_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForkTargets {
    source_chat_id: String,
    chat_id: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecutorTarget {
    executor_id: String,
}

#[derive(serde::Deserialize)]
struct HandoffTarget {
    target: ExecutorTarget,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunTargets {
    chat_id: String,
    handoff: Option<HandoffTarget>,
}

fn target_fields<T: serde::de::DeserializeOwned>(
    request: &CliHttpRequest,
) -> Result<T, DomainError> {
    garcon_contract::strict_json::decode(request.body.as_value()).map_err(|_| scope_denied())
}

fn explicit_targets(request: &CliHttpRequest) -> Result<CliTargets, DomainError> {
    let query = |name: &str| {
        let mut values = request.query.iter().filter(|pair| pair[0] == name);
        let first = values.next()?;
        values.next().is_none().then_some(first[1].as_str())
    };
    let executor = |value: &str| {
        is_executor_id_text(value)
            .then(|| value.to_owned())
            .ok_or_else(scope_denied)
    };
    let chat = |value: &str| ChatId::parse_str(value).map_err(|_| scope_denied());
    let mut executors = Vec::new();
    let mut chats = Vec::new();
    let mut destination = None;
    match request.operation.as_str() {
        "GET /api/v1/browser/tabs" | "GET /api/v1/models" => {
            executors.push(executor(query("executorId").ok_or_else(scope_denied)?)?)
        }
        "POST /api/v1/browser/tabs"
        | "DELETE /api/v1/browser/tabs"
        | "POST /api/v1/browser/tabs/navigate"
        | "POST /api/v1/browser/tabs/control"
        | "POST /api/v1/browser/tabs/dialog"
        | "POST /api/v1/browser/tabs/automate"
        | "POST /api/v1/chats/start"
        | "POST /api/v1/chats/lookup-native-session"
        | "POST /api/v1/tickets/project-default" => {
            executors.push(executor(
                &target_fields::<ExecutorTarget>(request)?.executor_id,
            )?);
            if request.operation.as_str() == "POST /api/v1/chats/start" {
                let input: ParentTargets = target_fields(request)?;
                destination = Some(chat(&input.chat_id)?);
                if let Some(parent) = input.parent_chat_id {
                    chats.push(chat(&parent)?);
                }
            }
        }
        "POST /api/v1/chats/fork" | "POST /api/v1/chats/fork-run" => {
            let input: ForkTargets = target_fields(request)?;
            chats.push(chat(&input.source_chat_id)?);
            destination = Some(chat(&input.chat_id)?);
        }
        "POST /api/v1/chats/run" => {
            let input: RunTargets = target_fields(request)?;
            chats.push(chat(&input.chat_id)?);
            if let Some(handoff) = input.handoff {
                executors.push(executor(&handoff.target.executor_id)?);
            }
        }
        "PUT /api/v1/chats/parent" => {
            let input: ParentTargets = target_fields(request)?;
            chats.push(chat(&input.chat_id)?);
            if let Some(parent) = input.parent_chat_id {
                chats.push(chat(&parent)?);
            }
        }
        operation if operation.starts_with("GET ") => {
            chats.push(chat(query("chatId").ok_or_else(scope_denied)?)?)
        }
        _ => chats.push(chat(&target_fields::<ChatTarget>(request)?.chat_id)?),
    }
    Ok(CliTargets {
        executors,
        chats,
        destination,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use std::{
        cell::{Cell, RefCell},
        net::SocketAddr,
        rc::Rc,
        task::Poll,
    };

    use bytes::Bytes;
    use garcon_base::http_body::MalformedJsonError;
    use garcon_contract::{
        ticket_query::{ticket_query_pairs, ticket_query_params},
        tickets::TICKET_LIMITS,
    };
    use garcon_js::{SystemClock, json};
    use garcon_link::cli_protocol::parse_controller_cli_request;
    use garcon_stores::tickets::{service::TicketServiceOptions, setup::initialize_tickets};
    use http::{
        Request, StatusCode,
        header::{ACCEPT, CONTENT_TYPE, HOST, IF_NONE_MATCH},
    };
    use http_body_util::Full;
    use serde_json::{Value, json};

    use crate::{
        http_route::invoke_raw_route,
        http_route_types::{RouteBody, RouteResult, ServerPrincipal},
        listener::RequestBody,
        routes::{session_name::create_session_name_routes, tickets::create_ticket_routes},
        ticket_http::{read_ticket_body, ticket_error_response, ticket_json},
    };

    const ORIGIN: &str = "11111111-1111-4111-8111-111111111111";
    const TARGET: &str = "22222222-2222-4222-8222-222222222222";

    mod drift;

    pub(crate) fn cli_route_failure(error: &(dyn Error + 'static)) -> RouteResponse {
        HttpControllerCliRoutes::new(&RouteMap::new()).route_failure(error)
    }

    fn context() -> HttpRouteContext {
        HttpRouteContext::delegated(ORIGIN.into(), || Ok(()))
    }

    fn request(operation: &str, query: Value, body: Value, target: Option<&str>) -> CliHttpRequest {
        let mut http = json!({"operation": operation, "query":query, "body":body});
        if let Some(target) = target {
            http["executorId"] = json!(target);
        }
        parse_controller_cli_request(&json!({"expectedServerInstanceId":"fixture", "http":http}))
            .unwrap()
            .http
    }

    #[test]
    fn scoped_parent_checks_distinguish_null_from_invalid_identifiers() {
        let mut call = request(
            "PUT /api/v1/chats/parent",
            json!([]),
            json!({"chatId":"1111111111111111","parentChatId":null}),
            None,
        );
        assert_eq!(explicit_targets(&call).unwrap().chats.len(), 1);
        for parent in [json!(false), json!(""), json!(["1111111111111112"])] {
            call.body = garcon_js::json::Opaque::from_value(
                json!({"chatId":"1111111111111111","parentChatId":parent}),
            );
            let error = explicit_targets(&call).err().unwrap();
            assert_eq!(error.status, 403);
            assert_eq!(error.code, ErrorCode::CLI_ACCESS_DENIED);
        }
    }

    #[test]
    fn scoped_browser_routes_refuse_other_executors() {
        let router = HttpControllerCliRoutes::new(&RouteMap::new());
        for operation in [
            "GET /api/v1/browser/tabs",
            "POST /api/v1/browser/tabs",
            "DELETE /api/v1/browser/tabs",
            "POST /api/v1/browser/tabs/navigate",
            "POST /api/v1/browser/tabs/control",
            "POST /api/v1/browser/tabs/dialog",
            "POST /api/v1/browser/tabs/automate",
        ] {
            for target in [ORIGIN, "local"] {
                let request = if operation.starts_with("GET ") {
                    request(
                        operation,
                        json!([["executorId", target]]),
                        Value::Null,
                        None,
                    )
                } else {
                    let mut body = json!({"executorId": target});
                    if operation == "POST /api/v1/browser/tabs/dialog" {
                        body["dialogId"] = json!("opening");
                    }
                    request(operation, json!([]), body, None)
                };
                let result =
                    router.target_assertion(&request, ORIGIN, CliTargetScope::ThisExecutor);
                assert_eq!(result.is_ok(), target == ORIGIN, "{operation} {target}");
            }
        }
    }

    #[tokio::test]
    async fn scoped_start_and_fork_check_the_live_destination_not_just_the_submitted_targets() {
        use garcon_chats::store::NewChatRegistryEntry;
        use garcon_contract::preambles::ChatPreambleSelection;
        use garcon_js::OptionalNullable;

        tokio::task::LocalSet::new().run_until(async {
            const SOURCE: &str = "1787000000000001";
            const DESTINATION: &str = "1787000000000002";
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let add = |id: &str| {
                let mut chat = NewChatRegistryEntry::new(
                    ChatId::parse_str(id).unwrap(), "shell".into(), "synthetic".into(), "/synthetic".into(),
                    ChatPreambleSelection { revision: 0, ordered_preamble_ids: vec![] },
                );
                chat.entry.executor_id = OptionalNullable::some(ORIGIN.into());
                assert!(registry.add_chat(chat).unwrap());
            };
            add(SOURCE);
            let router = HttpControllerCliRoutes::new(&RouteMap::new()).with_chat_registry(registry.clone());
            let requests = [
                request("POST /api/v1/chats/start", json!([]), json!({
                    "executorId":ORIGIN, "origin":"cli", "parentChatId":SOURCE, "chatId":DESTINATION,
                }), None),
                request("POST /api/v1/chats/fork-run", json!([]), json!({
                    "sourceChatId":SOURCE, "chatId":DESTINATION,
                }), None),
            ];
            let fences: Vec<_> = requests.iter().map(|request| {
                router.target_assertion(request, ORIGIN, CliTargetScope::ThisExecutor).unwrap()
            }).collect();
            add(DESTINATION);
            for check in &fences { check().unwrap(); }
            registry.install_agent_ownership(DESTINATION, Some(TARGET.into()), "/synthetic".into(), Default::default()).await.unwrap().unwrap();
            for request in &requests {
                let refused = router.target_assertion(request, ORIGIN, CliTargetScope::ThisExecutor).err().unwrap();
                assert_eq!(refused.code, ErrorCode::CLI_ACCESS_DENIED);
            }
            registry.install_agent_ownership(DESTINATION, Some(ORIGIN.into()), "/synthetic".into(), Default::default()).await.unwrap().unwrap();
            for check in fences {
                assert_eq!(check().unwrap_err().code, ErrorCode::CLI_ACCESS_DENIED);
            }
        }).await;
    }

    #[tokio::test]
    async fn uses_only_exact_allowlisted_handlers_and_preserves_path_and_query() {
        let called = Rc::new(Cell::new(false));
        let connection = Route::shared(RouteMetadata::default(), {
            let called = called.clone();
            move |request, context| {
                let called = called.clone();
                async move {
                    let target = format!("/api/v1/executors/{TARGET}/connection");
                    assert_eq!(request.path(), target);
                    assert_eq!(request.addressed_path(), target);
                    assert_eq!(request.query_pairs().count(), 0);
                    assert_eq!(
                        context.principal,
                        Some(ServerPrincipal::Executor {
                            key: ORIGIN.into(),
                            executor_id: ORIGIN.into()
                        })
                    );
                    assert_eq!(context.peer_ip(), None);
                    context.assert_current()?;
                    called.set(true);
                    Ok(http::Response::new(Some(Bytes::from_static(b"{}"))))
                }
            }
        });
        let query = Route::shared(RouteMetadata::default(), |request, _| async move {
            let pairs: Vec<_> = request
                .query_pairs()
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect();
            assert_eq!(
                pairs,
                [
                    ("tag".to_owned(), "a b".to_owned()),
                    ("tag".to_owned(), "+".to_owned())
                ]
            );
            Err(MalformedJsonError::Syntax.into())
        });
        let http_called = Rc::new(Cell::new(false));
        let http_only = Route::new(RouteMetadata::default(), {
            let http_called = http_called.clone();
            move |_, _, _| {
                http_called.set(true);
                async { Ok(http::Response::new(None)) }
            }
        });
        let router = HttpControllerCliRoutes::new(&RouteMap::from([
            (
                "/api/v1/executors/:executorId/connection".into(),
                [(Method::GET, connection)].into(),
            ),
            ("/api/v1/preambles".into(), [(Method::GET, query)].into()),
            (
                "/api/v1/chats/steer".into(),
                [(Method::POST, http_only)].into(),
            ),
        ]));
        let response = router
            .dispatch(
                request(
                    "GET /api/v1/executors/:executorId/connection",
                    json!([]),
                    Value::Null,
                    Some(TARGET),
                ),
                context(),
                CancellationToken::new(),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(called.get());
        assert_eq!(response.status(), StatusCode::OK);
        let response = router
            .dispatch(
                request(
                    "GET /api/v1/preambles",
                    json!([["tag", "a b"], ["tag", "+"]]),
                    Value::Null,
                    None,
                ),
                context(),
                CancellationToken::new(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            json::from_slice::<Value>(&response.into_body().unwrap()).unwrap(),
            json!({"success":false, "error":"Malformed JSON", "errorCode":"VALIDATION_FAILED", "retryable":false})
        );
        for operation in ["POST /api/v1/chats/stop", "POST /api/v1/chats/steer"] {
            let response = router
                .dispatch(
                    request(operation, json!([]), json!({}), None),
                    context(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(response.is_none(), "{operation}");
        }
        let local = |method: Method, uri: String| {
            Request::builder()
                .method(method)
                .uri(uri)
                .header(CONTENT_TYPE, "application/json")
                .body(RequestBody::new(
                    Full::new(Bytes::from_static(b"{}")),
                    CancellationToken::new(),
                ))
                .unwrap()
        };
        assert!(
            router
                .local_route(&local(
                    Method::GET,
                    format!("/api/v1/executors/{TARGET}/connection")
                ))
                .is_some()
        );
        assert!(
            router
                .local_route(&local(Method::POST, "/api/v1/chats/steer".into()))
                .is_none()
        );
        assert!(!http_called.get());
    }

    #[test]
    fn the_private_listener_does_not_serve_the_retired_chat_reads() {
        let handler = || {
            Route::shared(RouteMetadata::default(), |_, _| async {
                Ok(http::Response::new(None))
            })
        };
        let router = HttpControllerCliRoutes::new(&RouteMap::from([
            ("/api/v1/chats".into(), [(Method::GET, handler())].into()),
            (
                "/api/v1/chats/messages".into(),
                [(Method::GET, handler())].into(),
            ),
            (
                "/api/v1/preambles".into(),
                [(Method::GET, handler())].into(),
            ),
        ]));
        let local = |uri: &str| {
            Request::builder()
                .method(Method::GET)
                .uri(uri)
                .body(RequestBody::new(
                    Full::new(Bytes::new()),
                    CancellationToken::new(),
                ))
                .unwrap()
        };
        for retired in ["/api/v1/chats", "/api/v1/chats/messages"] {
            assert!(router.local_route(&local(retired)).is_none(), "{retired}");
        }
        assert!(router.local_route(&local("/api/v1/preambles")).is_some());
    }

    #[tokio::test]
    async fn ticket_routes_keep_attribution_and_refuse_lone_surrogates_like_the_gateway() {
        tokio::task::LocalSet::new().run_until(async {
        let workspace = tempfile::tempdir().unwrap();
        let tickets = Rc::new(initialize_tickets(
            workspace.path(),
            TicketServiceOptions {
                chat_exists: Rc::new(|_| false),
                commands_enabled: Rc::new(|| false),
                on_invalidated: None,
                clock: Rc::new(SystemClock),
            },
        ).await);
        let routes = create_ticket_routes(&tickets);
        let router = HttpControllerCliRoutes::new(&routes);
        let response = router
            .dispatch(
                request(
                    "GET /api/v1/tickets/bootstrap",
                    json!([]),
                    Value::Null,
                    None,
                ),
                context(),
                CancellationToken::new(),
            )
            .await
            .unwrap()
            .unwrap();
        let object: Value = json::from_slice(&response.into_body().unwrap()).unwrap();
        let store = object["storeId"].as_str().unwrap();
        let raw = |title: &str| {
            format!(
                r#"{{"requestId":"33333333-3333-4333-8333-333333333333","expectedStoreId":"{store}","payload":{{"action":"create","input":{{"project":"fixture","title":"{title}"}}}}}}"#
            )
        };
        let forwarded = request(
            "POST /api/v1/tickets/mutate",
            json!([]),
            json::from_str(&raw(r"real \ufffd")).unwrap(),
            None,
        );
        let response = router
            .dispatch(forwarded, context(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let object: Value = json::from_slice(&response.into_body().unwrap()).unwrap();
        assert_eq!(
            object["ticket"]["createdBy"],
            json!({"kind":"executor", "executorId":ORIGIN, "declaredChatId":null})
        );
        assert_eq!(object["ticket"]["title"], "real \u{fffd}");
        let url = Url::parse("http://localhost/api/v1/tickets/mutate").unwrap();
        let direct = Request::builder()
            .method(Method::POST)
            .uri(url.path())
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::new(http_body_util::Full::new(Bytes::from(raw(r"bad \ud800"))), Default::default()))
            .unwrap();
        let route = routes
            .get("/api/v1/tickets/mutate")
            .and_then(|methods| methods.get(&Method::POST))
            .unwrap();
        let (parts, body) = invoke_raw_route(route, direct, url, context())
            .await
            .unwrap()
            .into_parts();
        let RouteBody::Buffered(Some(body)) = body else {
            panic!("expected a buffered refusal");
        };
        let refusal = crate::route_error::json_error(
            MalformedJsonError::LoneSurrogate.message(),
            StatusCode::BAD_REQUEST,
            None,
            None,
            None,
        );
        assert_eq!(parts.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            json::from_slice::<Value>(&body).unwrap(),
            json::from_slice::<Value>(refusal.body()).unwrap()
        );
        tickets.close().await;
        }).await;
    }

    #[tokio::test]
    async fn forwarded_ticket_queries_match_the_synthetic_request() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let workspace = tempfile::tempdir().unwrap();
                let tickets = Rc::new(
                    initialize_tickets(
                        workspace.path(),
                        TicketServiceOptions {
                            chat_exists: Rc::new(|_| false),
                            commands_enabled: Rc::new(|| false),
                            on_invalidated: None,
                            clock: Rc::new(SystemClock),
                        },
                    )
                    .await,
                );
                let routes = create_ticket_routes(&tickets);
                let router = HttpControllerCliRoutes::new(&routes);
                let route = &routes["/api/v1/tickets"][&Method::GET];
                for (query, expected) in [
                    (json!([["limit", "1"]]), StatusCode::OK),
                    (json!([["?limit", "1"]]), StatusCode::BAD_REQUEST),
                    (
                        json!([["limit", "1"], ["limit", "2"]]),
                        StatusCode::BAD_REQUEST,
                    ),
                    (json!([]), StatusCode::OK),
                ] {
                    let forwarded = router
                        .dispatch(
                            request("GET /api/v1/tickets", query.clone(), Value::Null, None),
                            context(),
                            CancellationToken::new(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                    let pairs: Vec<[String; 2]> = serde_json::from_value(query.clone()).unwrap();
                    let mut url = Url::parse("http://controller.invalid/api/v1/tickets").unwrap();
                    if !pairs.is_empty() {
                        url.query_pairs_mut()
                            .extend_pairs(pairs.iter().map(|[name, value]| (name, value)));
                    }
                    let text = ticket_query_params(url.query().unwrap_or(""))
                        .map(json::Opaque::into_value)
                        .map_err(|error| error.to_string());
                    let decoded = ticket_query_pairs(url.query_pairs())
                        .map(json::Opaque::into_value)
                        .map_err(|error| error.to_string());
                    assert_eq!(text, decoded, "{query}");
                    let synthetic = Request::builder()
                        .method(Method::GET)
                        .uri(url.as_str())
                        .header(ACCEPT, "application/json")
                        .header(CONTENT_TYPE, "application/json")
                        .body(RequestBody::new(
                            Full::new(Bytes::new()),
                            CancellationToken::new(),
                        ))
                        .unwrap();
                    let (parts, RouteBody::Buffered(body)) =
                        invoke_raw_route(route, synthetic, url, context())
                            .await
                            .unwrap()
                            .into_parts()
                    else {
                        panic!("expected a buffered ticket reply");
                    };
                    assert_eq!(forwarded.status(), expected, "{query}");
                    assert_eq!(forwarded.status(), parts.status, "{query}");
                    assert_eq!(forwarded.body(), &body, "{query}");
                }
                tickets.close().await;
            })
            .await;
    }

    type TicketBodyReads = Rc<RefCell<Vec<Vec<u8>>>>;

    type TicketBodyReply = (StatusCode, Option<Bytes>);

    async fn ticket_body_reply(mut request: RouteRequest, reads: TicketBodyReads) -> RouteResult {
        match read_ticket_body(&mut request).await {
            Ok(body) => {
                reads.borrow_mut().push(json::to_vec(&body)?);
                json::drop_value(body);
                ticket_json(&json!({}), StatusCode::OK)
            }
            Err(error) => ticket_error_response(error),
        }
    }

    fn ticket_body_router(reads: &TicketBodyReads) -> HttpControllerCliRoutes {
        let route = Route::shared(RouteMetadata::default(), {
            let reads = reads.clone();
            move |request, _| ticket_body_reply(request, reads.clone())
        });
        HttpControllerCliRoutes::new(&RouteMap::from([(
            "/api/v1/tickets/mutate".into(),
            [(Method::POST, route)].into(),
        )]))
    }

    fn ticket_body_request(body: Value) -> CliHttpRequest {
        request("POST /api/v1/tickets/mutate", json!([]), body, None)
    }

    async fn dispatch_ticket_body(
        router: &HttpControllerCliRoutes,
        forwarded: CliHttpRequest,
    ) -> TicketBodyReply {
        let reply = router
            .dispatch(forwarded, context(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        (reply.status(), reply.into_body())
    }

    fn ticket_refusal(reply: &TicketBodyReply) -> Value {
        json::from_slice(reply.1.as_deref().unwrap()).unwrap()
    }

    async fn ticket_body_read_over_http(wire: &[u8]) -> Vec<Vec<u8>> {
        let reads = TicketBodyReads::default();
        let url = Url::parse("http://localhost/api/v1/tickets/mutate").unwrap();
        let direct = Request::post(url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                Full::new(Bytes::copy_from_slice(wire)),
                Default::default(),
            ))
            .unwrap();
        let reply = ticket_body_reply(RouteRequest::http(direct, url), reads.clone())
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        reads.take()
    }

    async fn ticket_body_in_one_poll(
        router: &HttpControllerCliRoutes,
        signal: CancellationToken,
    ) -> TicketBodyReply {
        let mut dispatch = std::pin::pin!(router.dispatch(
            ticket_body_request(json!({"a": "one"})),
            context(),
            signal
        ));
        let Poll::Ready(reply) = futures::poll!(dispatch.as_mut()) else {
            panic!("the forwarded ticket body read yielded to the scheduler");
        };
        let reply = reply.unwrap().unwrap();
        (reply.status(), reply.into_body())
    }

    #[tokio::test]
    async fn forwarded_ticket_body_refuses_a_cancelled_signal_before_decoding() {
        let reads = TicketBodyReads::default();
        let router = ticket_body_router(&reads);
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let refused = ticket_body_in_one_poll(&router, cancelled).await;
        let completed = ticket_body_in_one_poll(&router, CancellationToken::new()).await;
        let aborted: TicketBodyReply = (StatusCode::from_u16(499).unwrap(), None);
        let accepted: TicketBodyReply = (StatusCode::OK, Some(Bytes::from_static(b"{}")));
        assert_eq!((refused, completed), (aborted, accepted));
        assert_eq!(reads.take(), [json::to_vec(&json!({"a": "one"})).unwrap()]);
    }

    #[tokio::test]
    async fn forwarded_ticket_body_over_64_kib_is_too_large() {
        let reads = TicketBodyReads::default();
        let router = ticket_body_router(&reads);
        let limit = TICKET_LIMITS.request_bytes;
        let zeros = |count: usize| json!({"items": vec![0; count]});
        let pad = |length: usize| json!({"pad": "x".repeat(length)});
        let accepted = ticket_body_request(zeros(20_000)).body;
        assert_eq!(json::to_vec(&accepted).unwrap().len(), 40_011);
        assert!(serde_json::to_vec(&accepted.into_value()).unwrap().len() > limit);
        for (body, encoded, expected) in [
            (zeros(20_000), 40_011, StatusCode::OK),
            (zeros(40_000), 80_011, StatusCode::PAYLOAD_TOO_LARGE),
            (pad(limit - 10), limit, StatusCode::OK),
            (pad(limit - 9), limit + 1, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let forwarded = ticket_body_request(body);
            let wire = json::to_vec(&forwarded.body).unwrap();
            assert_eq!(wire.len(), encoded);
            let reply = dispatch_ticket_body(&router, forwarded).await;
            assert_eq!(reply.0, expected, "{encoded} bytes");
            let reads = reads.take();
            if expected == StatusCode::OK {
                assert_eq!(
                    reads,
                    ticket_body_read_over_http(&wire).await,
                    "{encoded} bytes"
                );
            } else {
                assert!(reads.is_empty(), "{encoded} bytes");
                let refusal = ticket_refusal(&reply);
                assert_eq!(refusal["errorCode"], "TICKET_REQUEST_TOO_LARGE");
                assert_eq!(
                    refusal["error"],
                    "Encoded ticket request exceeds 64 KiB. Reduce the submitted body."
                );
            }
        }
    }

    #[tokio::test]
    async fn forwarded_null_ticket_body_keeps_the_valid_utf8_message() {
        let reads = TicketBodyReads::default();
        let router = ticket_body_router(&reads);
        let reply = dispatch_ticket_body(&router, ticket_body_request(Value::Null)).await;
        assert_eq!(reply.0, StatusCode::BAD_REQUEST);
        let refusal = ticket_refusal(&reply);
        assert_eq!(refusal["errorCode"], "TICKET_VALIDATION_FAILED");
        assert_eq!(refusal["error"], "A valid UTF-8 JSON body is required.");
        assert!(reads.take().is_empty());
    }

    #[tokio::test]
    async fn forwarded_ticket_body_nested_past_the_depth_limit_is_invalid_json() {
        let reads = TicketBodyReads::default();
        let router = ticket_body_router(&reads);
        for depth in [json::MAX_JSON_DEPTH, json::MAX_JSON_DEPTH + 1] {
            let pad = format!("{}{}", "[".repeat(depth - 1), "]".repeat(depth - 1));
            let frame = format!(
                r#"{{"type":"request","id":"call-1","seq":1,"integrationId":"","method":"controllerCli.request","request":{{"expectedServerInstanceId":"fixture","http":{{"operation":"POST /api/v1/tickets/mutate","query":[],"body":{{"pad":{pad}}}}}}}}}"#
            );
            let frame: json::Opaque = json::from_str_in_transcript_envelope(&frame).unwrap();
            let forwarded = parse_controller_cli_request(&frame["request"])
                .unwrap()
                .http;
            let reply = dispatch_ticket_body(&router, forwarded).await;
            let reads = reads.take();
            if depth > json::MAX_JSON_DEPTH {
                assert_eq!(reply.0, StatusCode::BAD_REQUEST, "depth {depth}");
                let refusal = ticket_refusal(&reply);
                assert_eq!(refusal["errorCode"], "TICKET_VALIDATION_FAILED");
                assert_eq!(refusal["error"], "A valid UTF-8 JSON body is required.");
                assert!(reads.is_empty(), "depth {depth}");
            } else {
                assert_eq!(reply.0, StatusCode::OK, "depth {depth}");
                assert_eq!(
                    reads,
                    [format!(r#"{{"pad":{pad}}}"#).into_bytes()],
                    "depth {depth}"
                );
            }
        }
    }

    #[tokio::test]
    async fn forwarded_bodies_nested_beyond_the_json_depth_limit_are_refused_like_direct_ones() {
        tokio::task::LocalSet::new()
            .run_until(async {
                const PATH: &str = "/api/v1/app/session-name";
                let root = tempfile::tempdir().unwrap();
                let registry = garcon_chats::store::ChatRegistry::open(root.path())
                    .await
                    .unwrap();
                let settings = garcon_stores::settings::SettingsStore::open(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .await
                .unwrap();
                let routes = create_session_name_routes(&settings, registry);
                let router = HttpControllerCliRoutes::new(&routes);
                for depth in [json::MAX_JSON_DEPTH, json::MAX_JSON_DEPTH + 1] {
                    let title = format!("{}{}", "[".repeat(depth - 1), "]".repeat(depth - 1));
                    let body = format!(r#"{{"chatId":"1785337200123456","title":{title}}}"#);
                    let frame = format!(
                        r#"{{"type":"request","id":"call-1","seq":1,"integrationId":"","method":"controllerCli.request","request":{{"expectedServerInstanceId":"fixture","http":{{"operation":"PUT {PATH}","query":[],"body":{body}}}}}}}"#
                    );
                    let frame: json::Opaque = json::from_str_in_transcript_envelope(&frame).unwrap();
                    let forwarded = parse_controller_cli_request(&frame["request"]).unwrap().http;
                    let forwarded = router
                        .dispatch(forwarded, context(), CancellationToken::new())
                        .await
                        .unwrap()
                        .unwrap();
                    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
                    let direct = Request::put(url.as_str())
                        .header(CONTENT_TYPE, "application/json")
                        .body(RequestBody::new(Full::new(Bytes::from(body)), Default::default()))
                        .unwrap();
                    let context = HttpRouteContext::new(None, SocketAddr::from(([127, 0, 0, 1], 0)));
                    let (parts, RouteBody::Buffered(direct_body)) =
                        invoke_raw_route(&routes[PATH][&Method::PUT], direct, url, context)
                            .await
                            .unwrap()
                            .into_parts()
                    else {
                        panic!("expected a buffered direct reply");
                    };
                    assert_eq!(forwarded.status(), StatusCode::BAD_REQUEST, "depth {depth}");
                    assert_eq!(forwarded.status(), parts.status, "depth {depth}");
                    assert_eq!(forwarded.body(), &direct_body, "depth {depth}");
                    let refusal: Value =
                        json::from_slice(forwarded.body().as_deref().unwrap()).unwrap();
                    assert_eq!(
                        refusal["error"] == "Malformed JSON",
                        depth > json::MAX_JSON_DEPTH,
                        "depth {depth}: {refusal}"
                    );
                }
            })
            .await;
    }

    fn counting_body_route(reads: &Rc<Cell<usize>>) -> HttpControllerCliRoutes {
        let route = Route::shared(RouteMetadata::default(), {
            let reads = reads.clone();
            move |mut request, _| {
                let reads = reads.clone();
                async move {
                    let body = request.read_json_body().await?;
                    assert_eq!(body["a"], "one");
                    reads.set(reads.get() + 1);
                    Ok(http::Response::new(Some(Bytes::from_static(b"{}"))))
                }
            }
        });
        HttpControllerCliRoutes::new(&RouteMap::from([(
            "/api/v1/chats/rows".into(),
            [(Method::POST, route)].into(),
        )]))
    }

    fn counting_body_request() -> CliHttpRequest {
        request(
            "POST /api/v1/chats/rows",
            json!([]),
            json!({"a": "one"}),
            None,
        )
    }

    #[tokio::test]
    async fn forwarded_body_is_decoded_without_a_scheduler_yield() {
        let reads = Rc::new(Cell::new(0));
        let router = counting_body_route(&reads);
        let mut dispatch = std::pin::pin!(router.dispatch(
            counting_body_request(),
            context(),
            CancellationToken::new(),
        ));
        let Poll::Ready(response) = futures::poll!(dispatch.as_mut()) else {
            panic!("the forwarded body read yielded to the scheduler");
        };
        assert!(response.unwrap().is_some());
        assert_eq!(reads.get(), 1);
    }

    #[derive(Debug, PartialEq)]
    struct RouteInputs {
        path: String,
        addressed_path: String,
        pairs: Vec<(String, String)>,
        body: Value,
        cancelled: bool,
    }

    type ObservedRequest = (
        RouteInputs,
        Option<String>,
        Option<(String, Option<String>)>,
    );

    #[tokio::test]
    async fn forwarded_and_http_requests_expose_the_same_route_inputs() {
        let seen = Rc::new(RefCell::new(Vec::<ObservedRequest>::new()));
        let probe = || {
            Route::shared(RouteMetadata::default(), {
                let seen = seen.clone();
                move |mut request, _| {
                    let seen = seen.clone();
                    async move {
                        let body = request.read_json_body().await?;
                        let inputs = RouteInputs {
                            path: request.path().into(),
                            addressed_path: request.addressed_path().into(),
                            pairs: request
                                .query_pairs()
                                .map(|(name, value)| (name.into_owned(), value.into_owned()))
                                .collect(),
                            body,
                            cancelled: request.cancellation().is_cancelled(),
                        };
                        let origin = request
                            .public_origin()
                            .map(|(url, host)| (url.as_str().to_owned(), host));
                        seen.borrow_mut()
                            .push((inputs, request.if_none_match(), origin));
                        Ok(http::Response::new(Some(Bytes::from_static(b"{}"))))
                    }
                }
            })
        };
        let router = HttpControllerCliRoutes::new(&RouteMap::from([
            (
                "/api/v1/executors/:executorId".into(),
                [(Method::PATCH, probe())].into(),
            ),
            (
                "/api/v1/executors/:executorId/connection".into(),
                [(Method::GET, probe())].into(),
            ),
            ("/api/v1/preambles".into(), [(Method::GET, probe())].into()),
        ]));
        let web_origin = Url::parse("http://127.0.0.1:4100").unwrap();
        let activities = Rc::new(ActivityTracker::new(|| 0.0));
        let cases = [
            (
                "PATCH /api/v1/executors/:executorId",
                format!("/api/v1/executors/{TARGET}"),
                json!([]),
                json!({"label": "fixture", "ratio": 0.1, "nested": {"z": [1, "two", null]}}),
            ),
            (
                "GET /api/v1/executors/:executorId/connection",
                format!("/api/v1/executors/{TARGET}/connection"),
                json!([]),
                Value::Null,
            ),
            (
                "GET /api/v1/preambles",
                "/api/v1/preambles?tag=a+b&tag=%2B&q=x%26y%3Dz".into(),
                json!([["tag", "a b"], ["tag", "+"], ["q", "x&y=z"]]),
                Value::Null,
            ),
        ];
        for (operation, uri, query, body) in cases {
            let target = operation.contains(":executorId").then_some(TARGET);
            let signal = CancellationToken::new();
            signal.cancel();
            let forwarded = router
                .dispatch(
                    request(operation, query, body.clone(), target),
                    context(),
                    signal.clone(),
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(forwarded.status(), StatusCode::OK, "{operation}");
            let (method, _) = operation.split_once(' ').unwrap();
            let bytes = if body.is_null() {
                Bytes::new()
            } else {
                Bytes::from(json::to_vec(&body).unwrap())
            };
            let direct = Request::builder()
                .method(method)
                .uri(uri.as_str())
                .header(HOST, "127.0.0.1:4100")
                .header(IF_NONE_MATCH, "\"probe\"")
                .header(CONTENT_TYPE, "application/json")
                .body(RequestBody::new(Full::new(bytes), signal))
                .unwrap();
            let route = router.local_route(&direct).unwrap();
            let direct = router
                .invoke_local(route, direct, &web_origin, &activities)
                .await;
            assert_eq!(direct.status(), StatusCode::OK, "{operation}");
            let [
                (forwarded, forwarded_etag, forwarded_origin),
                (direct, direct_etag, direct_origin),
            ] = <[_; 2]>::try_from(seen.take()).unwrap();
            assert_eq!(forwarded, direct, "{operation}");
            assert_eq!(forwarded_etag, None, "{operation}");
            assert_eq!(forwarded_origin, None, "{operation}");
            assert_eq!(direct_etag.as_deref(), Some("\"probe\""), "{operation}");
            assert_eq!(
                direct_origin,
                Some((format!("http://127.0.0.1:4100{uri}"), None)),
                "{operation}"
            );
        }
    }
}
