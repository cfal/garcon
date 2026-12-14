use std::error::Error;
use std::rc::Rc;

use garcon_contract::browser::{
    BrowserActor, BrowserAutomateHttpRequest, BrowserAutomationRequest, BrowserCloseHttpRequest,
    BrowserCloseRequest, BrowserControlHttpRequest, BrowserControlRequest,
    BrowserDialogHttpRequest, BrowserDialogRequest, BrowserNavigateHttpRequest,
    BrowserNavigateRequest, BrowserOpenHttpRequest, BrowserOpenRequest, BrowserPolicyDocument,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::executors::parse_executor_id;
use garcon_interface::domain_error::DomainError;
use garcon_stores::browser_policy_store::BrowserPolicyStore;
use http::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::browser_hub::BrowserHub;
use crate::compose_routes::RouteMap;
use crate::http_route_types::{HttpRouteContext, Route, RouteResponse};
use crate::json_route::json_response;
use crate::route_error::RouteError;
use crate::route_request::RouteRequest;

use super::executor_target::query_value;

#[derive(Clone)]
struct BrowserRoutes {
    hub: Rc<BrowserHub>,
    policy: Rc<BrowserPolicyStore>,
}

#[derive(Clone, Copy)]
enum Operation {
    List,
    Open,
    Close,
    Navigate,
    Control,
    Dialog,
    Automate,
    ReadPolicy,
    WritePolicy,
}

pub fn create_browser_routes(
    hub: Rc<BrowserHub>,
    policy: Rc<BrowserPolicyStore>,
) -> RouteMap<Route> {
    let routes = BrowserRoutes { hub, policy };
    let route = |operation: Operation, method: Method| {
        let routes = routes.clone();
        let route = Route::shared(Default::default(), move |mut request, context| {
            let routes = routes.clone();
            async move {
                let body = if matches!(operation, Operation::List | Operation::ReadPolicy) {
                    Value::Null
                } else {
                    request.read_json_body().await?
                };
                match routes.handle(operation, &request, &context, body).await {
                    Ok(response) => Ok(response),
                    Err(error) => RouteError::reported(error).into_response(),
                }
            }
        });
        let route = if method == Method::GET {
            route
        } else {
            route.workspace_mutation()
        };
        (method, route)
    };
    RouteMap::from([
        (
            "/api/v1/browser/tabs".into(),
            [
                route(Operation::List, Method::GET),
                route(Operation::Open, Method::POST),
                route(Operation::Close, Method::DELETE),
            ]
            .into(),
        ),
        (
            "/api/v1/browser/tabs/navigate".into(),
            [route(Operation::Navigate, Method::POST)].into(),
        ),
        (
            "/api/v1/browser/tabs/control".into(),
            [route(Operation::Control, Method::POST)].into(),
        ),
        (
            "/api/v1/browser/tabs/dialog".into(),
            [route(Operation::Dialog, Method::POST)].into(),
        ),
        (
            "/api/v1/browser/tabs/automate".into(),
            [route(Operation::Automate, Method::POST)].into(),
        ),
        (
            "/api/v1/browser/policy".into(),
            [
                route(Operation::ReadPolicy, Method::GET),
                route(Operation::WritePolicy, Method::PUT),
            ]
            .into(),
        ),
    ])
}

impl BrowserRoutes {
    async fn handle(
        &self,
        operation: Operation,
        request: &RouteRequest,
        context: &HttpRouteContext,
        body: Value,
    ) -> Result<RouteResponse, Box<dyn Error>> {
        if context.principal.is_none() {
            return Err(DomainError::new(
                ErrorCode::AUTH_SESSION_INVALID,
                "Authentication required.",
                401,
                false,
            )
            .into());
        }
        let authority = || {
            context.assert_current()?;
            Ok(self.policy.policy())
        };
        let dispatch = Some(garcon_interface::browser::BrowserCall::Controller(
            &authority,
        ));
        match operation {
            Operation::List => {
                let executor_id = executor_id(
                    query_value(request, "executorId")
                        .as_deref()
                        .unwrap_or_default(),
                )?;
                let service = self.hub.service(&executor_id).await?;
                context.assert_current()?;
                let list = service.list(dispatch).await?;
                respond(StatusCode::OK, &list)
            }
            Operation::Open => {
                let request: BrowserOpenHttpRequest = decode(body)?;
                let service = self.service(&request.executor_id).await?;
                context.assert_current()?;
                let response = service
                    .open(
                        BrowserOpenRequest {
                            actor: self.actor(context),
                            url: request.url,
                            viewport: request.viewport,
                        },
                        dispatch,
                    )
                    .await?;
                respond(StatusCode::CREATED, &response)
            }
            Operation::Close => {
                let request: BrowserCloseHttpRequest = decode(body)?;
                let service = self.service(&request.executor_id).await?;
                context.assert_current()?;
                let response = service
                    .close(
                        BrowserCloseRequest {
                            target: request.tab(),
                            actor: self.actor(context),
                        },
                        dispatch,
                    )
                    .await?;
                respond(StatusCode::OK, &response)
            }
            Operation::Navigate => {
                let request: BrowserNavigateHttpRequest = decode(body)?;
                let service = self.service(&request.executor_id).await?;
                context.assert_current()?;
                let response = service
                    .navigate(
                        BrowserNavigateRequest {
                            target: garcon_contract::browser::BrowserTabTarget {
                                runtime_id: request.runtime_id,
                                tab_id: request.tab_id,
                            },
                            actor: self.actor(context),
                            navigation: request.navigation,
                        },
                        dispatch,
                    )
                    .await?;
                respond(StatusCode::OK, &response)
            }
            Operation::Control => {
                let request: BrowserControlHttpRequest = decode(body)?;
                let service = self.service(&request.executor_id).await?;
                context.assert_current()?;
                let response = service
                    .control(
                        BrowserControlRequest {
                            target: garcon_contract::browser::BrowserTabTarget {
                                runtime_id: request.runtime_id,
                                tab_id: request.tab_id,
                            },
                            actor: self.actor(context),
                            action: request.action,
                        },
                        dispatch,
                    )
                    .await?;
                respond(StatusCode::OK, &response)
            }
            Operation::Dialog => {
                let request: BrowserDialogHttpRequest = decode(body)?;
                let service = self.service(&request.executor_id).await?;
                context.assert_current()?;
                let response = service
                    .dialog(
                        BrowserDialogRequest {
                            target: garcon_contract::browser::BrowserTabTarget {
                                runtime_id: request.runtime_id,
                                tab_id: request.tab_id,
                            },
                            actor: self.actor(context),
                            accept: request.accept,
                            prompt_text: request.prompt_text,
                        },
                        dispatch,
                    )
                    .await?;
                respond(StatusCode::OK, &response)
            }
            Operation::Automate => {
                let request: BrowserAutomateHttpRequest = decode(body)?;
                let service = self.service(&request.executor_id).await?;
                context.assert_current()?;
                let response = service
                    .automate(
                        BrowserAutomationRequest {
                            target: garcon_contract::browser::BrowserTabTarget {
                                runtime_id: request.runtime_id,
                                tab_id: request.tab_id,
                            },
                            policy: self.policy.policy(),
                            action: request.action,
                        },
                        dispatch,
                    )
                    .await?;
                respond(StatusCode::OK, &response)
            }
            Operation::ReadPolicy => {
                self.reject_cli(context)?;
                respond(
                    StatusCode::OK,
                    &BrowserPolicyDocument {
                        policy: self.policy.policy(),
                    },
                )
            }
            Operation::WritePolicy => {
                self.reject_cli(context)?;
                let document: BrowserPolicyDocument = decode(body)?;
                let policy = self.policy.replace(document.policy).await?;
                respond(StatusCode::OK, &BrowserPolicyDocument { policy })
            }
        }
    }

    fn actor(&self, context: &HttpRouteContext) -> BrowserActor {
        if context.is_cli() {
            BrowserActor::Agent {
                policy: self.policy.policy(),
            }
        } else {
            BrowserActor::User
        }
    }

    fn reject_cli(&self, context: &HttpRouteContext) -> Result<(), DomainError> {
        if context.is_cli() {
            return Err(DomainError::new(
                ErrorCode::AUTH_CHANGE_FORBIDDEN,
                "The browser site policy can only be changed in Garcon settings.",
                403,
                false,
            ));
        }
        Ok(())
    }

    async fn service(
        &self,
        raw_executor_id: &str,
    ) -> Result<Rc<dyn garcon_interface::browser::ExecutionBrowserService>, Box<dyn Error>> {
        let executor_id = executor_id(raw_executor_id)?;
        self.hub.service(&executor_id).await
    }
}

fn executor_id(raw: &str) -> Result<String, DomainError> {
    parse_executor_id(&Value::String(raw.to_owned()))
        .map(|id| id.to_string())
        .ok_or_else(|| DomainError::new_validation("A valid executorId is required."))
}

fn decode<T: DeserializeOwned>(body: Value) -> Result<T, DomainError> {
    T::deserialize(body)
        .map_err(|error| DomainError::new_validation(format!("Invalid browser request: {error}")))
}

fn respond(
    status: StatusCode,
    value: &impl serde::Serialize,
) -> Result<RouteResponse, Box<dyn Error>> {
    Ok(json_response(status, value)?)
}
