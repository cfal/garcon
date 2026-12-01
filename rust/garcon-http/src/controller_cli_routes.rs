//! Invokes allowlisted application handlers without the listener or HTTP authentication.

use std::{error::Error, future::ready, net::SocketAddr, path::PathBuf};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, stream};
use garcon_base::{
    http_body::fetch_header_value,
    log::{ScopedLogger, create_logger},
};
use garcon_execution::remote_client::cli_dispatcher::{
    CliRouteResponse, ControllerCliRoutes, DelegatedCliContext,
};
use garcon_link::cli_protocol::CliHttpRequest;
use http::{
    Method, Request,
    header::{ACCEPT, CONTENT_TYPE, RETRY_AFTER},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::{invoke_raw_route, mark_unported, unhandled_route_error},
    http_route_types::{HttpRouteContext, Route, RouteBody, RouteResponse, UnportedRequest},
    listener::RequestBody,
};

pub struct HttpControllerCliRoutes {
    routes: RouteMap<Route>,
    logger: ScopedLogger,
    unported_log: Option<PathBuf>,
    workspace_writes: Option<TaskTracker>,
}

impl HttpControllerCliRoutes {
    pub fn new(routes: &RouteMap<Route>, unported_log: Option<PathBuf>) -> Self {
        Self {
            routes: routes.clone(),
            logger: create_logger("lib:http-route"),
            unported_log,
            workspace_writes: None,
        }
    }

    pub fn with_workspace_writes(mut self, writes: TaskTracker) -> Self {
        self.workspace_writes = Some(writes);
        self
    }

    async fn dispatch(
        &self,
        request: CliHttpRequest,
        raw_body: Option<&str>,
        context: HttpRouteContext,
        signal: CancellationToken,
    ) -> Result<RouteResponse, Box<dyn Error>> {
        let (method, template) = request
            .operation
            .as_str()
            .split_once(' ')
            .ok_or("Invalid registered CLI operation")?;
        let method = Method::from_bytes(method.as_bytes())?;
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
        let Some(route) = self
            .routes
            .get(template)
            .and_then(|methods| methods.get(&method))
        else {
            return Ok(mark_unported(
                self.unported_log.as_deref(),
                &self.logger,
                &method,
                url.path(),
            )
            .await);
        };
        let body = if request.body.is_null() {
            Bytes::new()
        } else if let Some(raw_body) = raw_body {
            Bytes::copy_from_slice(raw_body.as_bytes())
        } else {
            Bytes::from(garcon_js::json::to_vec(&request.body)?)
        };
        // The original builds its Request from a string, whose text resolves in a later microtask.
        let http = Request::builder()
            .method(method.clone())
            .uri(url.as_str())
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::deferred(body, signal))?;
        let pathname = url.path().to_owned();
        match invoke_raw_route(route, http, url, context).await {
            Err(error) if error.is::<UnportedRequest>() => Ok(mark_unported(
                self.unported_log.as_deref(),
                &self.logger,
                &method,
                &pathname,
            )
            .await),
            Ok(reply) => {
                let (parts, body) = reply.into_parts();
                match body {
                    RouteBody::Buffered(body) => Ok(http::Response::from_parts(parts, body)),
                    RouteBody::Cached(..) | RouteBody::File(_) => {
                        Err("Forwarded CLI routes must return buffered JSON".into())
                    }
                }
            }
            Err(error) => Err(error),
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
        let origin = context.executor_id().to_owned();
        let raw_body = context.raw_http_body();
        let route_context =
            HttpRouteContext::delegated(origin, SocketAddr::from(([127, 0, 0, 1], 0)), {
                let context = context.clone();
                move || context.assert_current()
            })
            .with_workspace_writes(self.workspace_writes.clone());
        let response = self
            .dispatch(request, raw_body, route_context, signal)
            .await
            .unwrap_or_else(|error| unhandled_route_error(&self.logger, error.as_ref()));
        Some(CliRouteResponse {
            status: response.status().as_u16(),
            retry_after: fetch_header_value(response.headers(), &RETRY_AFTER),
            body: response
                .into_body()
                .map(|body| stream::once(ready(Ok(body))).boxed_local()),
        })
    }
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
            Err(MalformedJsonError.into())
        });
        let router = HttpControllerCliRoutes::new(
            &RouteMap::from([
                (
                    "/api/v1/executors/:executorId/connection".into(),
                    [(Method::GET, connection)].into(),
                ),
                ("/api/v1/chats".into(), [(Method::GET, query)].into()),
            ]),
            None,
        );
        let response = router
            .dispatch(
                request(
                    "GET /api/v1/executors/:executorId/connection",
                    json!([]),
                    Value::Null,
                    Some(TARGET),
                ),
                None,
                context(),
                CancellationToken::new(),
            )
            .await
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
                None,
                context(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            json::from_slice::<Value>(&response.into_body().unwrap()).unwrap(),
            json!({"success":false, "error":"Malformed JSON", "errorCode":"VALIDATION_FAILED", "retryable":false})
        );
        let response = router
            .dispatch(
                request("POST /api/v1/chats/stop", json!([]), json!({}), None),
                None,
                context(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        assert_eq!(response.headers()["x-garcon-rs-unported"], "1");
        assert_eq!(response.into_body().unwrap(), r#"{"error":"not ported"}"#);
    }

    #[tokio::test]
    async fn ticket_routes_keep_delegated_attribution_and_reject_raw_surrogates() {
        let workspace = tempfile::tempdir().unwrap();
        let tickets = Rc::new(initialize_tickets(
            workspace.path(),
            TicketServiceOptions {
                chat_exists: None,
                commands_enabled: Rc::new(|| false),
                on_invalidated: None,
                clock: Rc::new(SystemClock),
            },
        ));
        let router = HttpControllerCliRoutes::new(&create_ticket_routes(&tickets), None);
        let response = router
            .dispatch(
                request(
                    "GET /api/v1/tickets/bootstrap",
                    json!([]),
                    Value::Null,
                    None,
                ),
                None,
                context(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let object: Value = json::from_slice(&response.into_body().unwrap()).unwrap();
        let store = object["storeId"].as_str().unwrap();
        for (title, expected) in [
            (r"bad \ud800", StatusCode::BAD_REQUEST),
            (r"real \ufffd", StatusCode::CREATED),
        ] {
            let raw = format!(
                r#"{{"requestId":"33333333-3333-4333-8333-333333333333","expectedStoreId":"{store}","payload":{{"action":"create","input":{{"project":"fixture","title":"{title}"}}}}}}"#
            );
            let request = request(
                "POST /api/v1/tickets/mutate",
                json!([]),
                json::from_str(&raw).unwrap(),
                None,
            );
            let response = router
                .dispatch(request, Some(&raw), context(), CancellationToken::new())
                .await
                .unwrap();
            let status = response.status();
            let object: Value = json::from_slice(&response.into_body().unwrap()).unwrap();
            assert_eq!(status, expected, "{object}");
            if status == StatusCode::CREATED {
                assert_eq!(
                    object["ticket"]["createdBy"],
                    json!({"kind":"executor", "executorId":ORIGIN, "declaredChatId":null})
                );
                assert_eq!(object["ticket"]["title"], "real \u{fffd}");
            } else {
                assert_eq!(object["error"], "title must be well-formed Unicode text.");
            }
        }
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
        let router = HttpControllerCliRoutes::new(
            &RouteMap::from([("/api/v1/chats/rows".into(), [(Method::POST, route)].into())]),
            None,
        );
        let mut dispatch = std::pin::pin!(router.dispatch(
            request(
                "POST /api/v1/chats/rows",
                json!([]),
                json!({"a": "one"}),
                None
            ),
            None,
            context(),
            CancellationToken::new(),
        ));
        let pending = futures::poll!(dispatch.as_mut()).is_pending();
        assert_eq!(reads.get(), 0, "the handler read the delegated body inline");
        assert!(
            pending,
            "a deferred body settled inside the handler's first read"
        );
        dispatch.await.unwrap();
        assert_eq!(reads.get(), 1);
    }
}
