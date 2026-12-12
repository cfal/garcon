use std::{cell::RefCell, error::Error, future::ready, net::SocketAddr, rc::Rc};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, stream};
use garcon_base::{
    domain_error::{DomainError, as_domain_error},
    event_loop_stalls::ActivityTracker,
    http_body::fetch_header_value,
    log::{ScopedLogger, create_logger},
    panic_containment::contain_future,
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_id::ChatId, error_codes::ErrorCode, executors::is_executor_id,
    script_permissions::CliTargetScope,
};
use garcon_link::cli_protocol::{
    CliHttpRequest, CliTargetCheck, cli_policy, cli_route, cli_target_check,
};
use garcon_remote_client::remote_client::cli_dispatcher::{
    CliRouteResponse, ControllerCliRoutes, DelegatedCliContext,
};
use http::{
    Method, Request, StatusCode,
    header::{ACCEPT, CONTENT_TYPE, RETRY_AFTER},
};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::{into_http, invoke_raw_route, route_error, unhandled_route_error},
    http_route_types::{HttpRouteContext, Route, RouteBody, RouteResponse, WorkspaceWriteFence},
    listener::{HttpRequest, HttpResponse, RequestBody},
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

    pub(crate) fn local_route(&self, request: &HttpRequest) -> Option<(&'static str, &Route)> {
        let pathname = request.uri().path();
        let cli = cli_route(request.method().as_str(), pathname).ok()?;
        let (_, template) = cli.operation.as_str().split_once(' ')?;
        if template.contains(':') && cli.executor_id.is_none() {
            return None;
        }
        let route = self.routes.get(template)?.get(request.method())?;
        Some((cli.operation.as_str(), route))
    }

    pub(crate) async fn invoke_local(
        &self,
        (activity, route): (&str, &Route),
        mut request: HttpRequest,
        web_origin: &Url,
        activities: &Rc<ActivityTracker>,
    ) -> HttpResponse {
        let mut url = web_origin.clone();
        url.set_path(request.uri().path());
        url.set_query(request.uri().query());
        request.headers_mut().remove(http::header::HOST);
        let context = HttpRouteContext::private_cli(self.workspace_writes.clone());
        let response = activities
            .with_activity(activity, invoke_raw_route(route, request, url, context))
            .await;
        let mut response = match response {
            Ok(response) => match response.into_parts() {
                (parts, RouteBody::Buffered(body)) => http::Response::from_parts(parts, body),
                _ => unhandled_route_error(
                    &self.logger,
                    &std::io::Error::other("Local CLI routes must return buffered JSON"),
                ),
            },
            Err(error) => self.route_failure(error.as_ref()),
        };
        for (name, value) in &route.metadata.response_headers {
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
        let mut url = Url::parse("http://controller.invalid")?;
        if let Some(id) = &request.executor_id {
            url.set_path(&template.replace(":executorId", id));
        } else {
            url.set_path(template);
        }
        if !request.query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(request.query.iter().map(|[name, value]| (name, value)));
        }
        let body = if request.body.is_null() {
            Bytes::new()
        } else {
            Bytes::from(garcon_js::json::to_vec(&request.body)?)
        };
        let http = Request::builder()
            .method(method)
            .uri(url.as_str())
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::deferred(body, signal))?;
        let (parts, body) = invoke_raw_route(route, http, url, context)
            .await?
            .into_parts();
        match body {
            RouteBody::Buffered(body) => Ok(Some(http::Response::from_parts(parts, body))),
            RouteBody::Cached(..) | RouteBody::File(_) => {
                Err("Forwarded CLI routes must return buffered JSON".into())
            }
        }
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
        let route_context =
            HttpRouteContext::delegated(origin, SocketAddr::from(([127, 0, 0, 1], 0)), {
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
                route_error(
                    "Internal server error",
                    StatusCode::INTERNAL_SERVER_ERROR,
                    None,
                    None,
                )
            }
        };
        if publication().is_err() {
            return Some(cli_response(if mutation {
                route_error(
                    "CLI target changed after dispatch; inspect the result before retrying",
                    StatusCode::CONFLICT,
                    Some(ErrorCode::CLI_OUTCOME_UNKNOWN.as_str()),
                    None,
                )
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
        as_domain_error(error).map_or_else(
            || unhandled_route_error(&self.logger, error),
            |error| {
                garcon_base::http_error::json_error(
                    error.message.clone(),
                    garcon_base::http_error::status_code(error.status),
                    Some(error.code.as_str()),
                    Some(error.retryable),
                    None,
                )
                .map(Some)
            },
        )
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

fn explicit_targets(request: &CliHttpRequest) -> Result<CliTargets, DomainError> {
    let body = request.body.as_value();
    let query = |name: &str| {
        let mut values = request.query.iter().filter(|pair| pair[0] == name);
        let first = values.next()?;
        values.next().is_none().then_some(first[1].as_str())
    };
    let executor = |value: &serde_json::Value| {
        value
            .as_str()
            .filter(|_| is_executor_id(value))
            .map(str::to_owned)
            .ok_or_else(scope_denied)
    };
    let chat = |value: Option<&str>| {
        value
            .and_then(|value| ChatId::parse_str(value).ok())
            .ok_or_else(scope_denied)
    };
    let mut executors = Vec::new();
    let mut chats = Vec::new();
    let mut destination = None;
    match request.operation.as_str() {
        "GET /api/v1/models" => executors.push(executor(&serde_json::json!(query("executorId")))?),
        "POST /api/v1/chats/start"
        | "POST /api/v1/chats/lookup-native-session"
        | "POST /api/v1/tickets/project-default" => {
            executors.push(executor(&body["executorId"])?);
            if request.operation.as_str() == "POST /api/v1/chats/start" {
                destination = Some(chat(body["chatId"].as_str())?);
                if let Some(parent) = body.get("parentChatId").filter(|value| !value.is_null()) {
                    chats.push(chat(parent.as_str())?);
                }
            }
        }
        "POST /api/v1/chats/fork" | "POST /api/v1/chats/fork-run" => {
            chats.push(chat(body["sourceChatId"].as_str())?);
            destination = Some(chat(body["chatId"].as_str())?);
        }
        "POST /api/v1/chats/run" => {
            chats.push(chat(body["chatId"].as_str())?);
            if body.get("handoff").is_some_and(|value| !value.is_null()) {
                executors.push(executor(
                    body.pointer("/handoff/target/executorId")
                        .ok_or_else(scope_denied)?,
                )?);
            }
        }
        "PUT /api/v1/chats/parent" => {
            chats.push(chat(body["chatId"].as_str())?);
            if let Some(parent) = body.get("parentChatId").filter(|value| !value.is_null()) {
                chats.push(chat(parent.as_str())?);
            }
        }
        operation if operation.starts_with("GET ") => chats.push(chat(query("chatId"))?),
        _ => chats.push(chat(body["chatId"].as_str())?),
    }
    Ok(CliTargets {
        executors,
        chats,
        destination,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{cell::Cell, rc::Rc};

    use garcon_base::http_body::MalformedJsonError;
    use garcon_js::{SystemClock, json};
    use garcon_link::cli_protocol::parse_controller_cli_request;
    use garcon_stores::tickets::{service::TicketServiceOptions, setup::initialize_tickets};
    use http::{
        StatusCode,
        header::{AUTHORIZATION, HOST},
    };
    use serde_json::{Value, json};

    use crate::{
        http_route_types::{RouteMetadata, ServerPrincipal},
        json_route::read_json_body,
        routes::tickets::create_ticket_routes,
    };

    const ORIGIN: &str = "11111111-1111-4111-8111-111111111111";
    const TARGET: &str = "22222222-2222-4222-8222-222222222222";

    fn context() -> HttpRouteContext {
        HttpRouteContext::delegated(ORIGIN.into(), SocketAddr::from(([127, 0, 0, 1], 0)), || {
            Ok(())
        })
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
        let connection = Route::new(RouteMetadata::default(), {
            let called = called.clone();
            move |req, url, context| {
                let called = called.clone();
                async move {
                    assert_eq!(req.method(), &Method::GET);
                    assert_eq!(
                        url.as_str(),
                        format!("http://controller.invalid/api/v1/executors/{TARGET}/connection")
                    );
                    assert!(!req.headers().contains_key(AUTHORIZATION));
                    assert!(!req.headers().contains_key(HOST));
                    assert_eq!(
                        context.principal,
                        Some(ServerPrincipal::Executor {
                            key: ORIGIN.into(),
                            executor_id: ORIGIN.into()
                        })
                    );
                    context.assert_current()?;
                    called.set(true);
                    Ok(http::Response::new(Some(Bytes::from_static(b"{}"))))
                }
            }
        });
        let query = Route::new(RouteMetadata::default(), |_, url, _| async move {
            let pairs: Vec<_> = url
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
        let router = HttpControllerCliRoutes::new(&RouteMap::from([
            (
                "/api/v1/executors/:executorId/connection".into(),
                [(Method::GET, connection)].into(),
            ),
            ("/api/v1/chats".into(), [(Method::GET, query)].into()),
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
                    "GET /api/v1/chats",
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
        let response = router
            .dispatch(
                request("POST /api/v1/chats/stop", json!([]), json!({}), None),
                context(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(response.is_none());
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
        let url = Url::parse("http://controller.invalid/api/v1/tickets/mutate").unwrap();
        let direct = Request::builder()
            .method(Method::POST)
            .uri(url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::buffered(Bytes::from(raw(r"bad \ud800")), Default::default()))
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
        let refusal = garcon_base::http_error::json_error(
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
    async fn delegated_body_is_read_in_a_later_microtask() {
        let reads = Rc::new(Cell::new(0));
        let route = Route::new(RouteMetadata::default(), {
            let reads = reads.clone();
            move |request, _, _| {
                let reads = reads.clone();
                async move {
                    let body = read_json_body(request).await?;
                    assert_eq!(body["a"], "one");
                    reads.set(reads.get() + 1);
                    Ok::<_, Box<dyn Error>>(http::Response::new(Some(Bytes::from_static(b"{}"))))
                }
            }
        });
        let router = HttpControllerCliRoutes::new(&RouteMap::from([(
            "/api/v1/chats/rows".into(),
            [(Method::POST, route)].into(),
        )]));
        let mut dispatch = std::pin::pin!(router.dispatch(
            request(
                "POST /api/v1/chats/rows",
                json!([]),
                json!({"a": "one"}),
                None
            ),
            context(),
            CancellationToken::new(),
        ));
        let pending = futures::poll!(dispatch.as_mut()).is_pending();
        assert_eq!(reads.get(), 0, "the handler read the delegated body inline");
        assert!(
            pending,
            "a deferred body settled inside the handler's first read"
        );
        assert!(dispatch.await.unwrap().is_some());
        assert_eq!(reads.get(), 1);
    }
}
