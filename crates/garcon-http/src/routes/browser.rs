use std::error::Error;
use std::rc::Rc;

use garcon_base::log::PhaseTimer;
use garcon_contract::browser::{
    BrowserActor, BrowserAgentAutomationResponse, BrowserAgentList, BrowserAgentPolicy,
    BrowserAgentTab, BrowserAgentTabResponse, BrowserAutomateHttpRequest, BrowserAutomationRequest,
    BrowserAutomationResponse, BrowserCloseHttpRequest, BrowserCloseRequest, BrowserControlAction,
    BrowserControlHttpRequest, BrowserControlRequest, BrowserDialogHttpRequest,
    BrowserDialogRequest, BrowserHolder, BrowserList, BrowserNavigateHttpRequest,
    BrowserNavigateRequest, BrowserOpenHttpRequest, BrowserOpenRequest, BrowserPolicyDocument,
    BrowserTab, BrowserTabResponse, is_valid_dialog_id,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::executors::parse_executor_id;
use garcon_interface::browser::{BrowserCall, ExecutionBrowserService};
use garcon_interface::domain_error::DomainError;
use garcon_stores::browser_policy_store::BrowserPolicyStore;
use http::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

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
                let signal = request.cancellation().clone();
                let body = if matches!(operation, Operation::List | Operation::ReadPolicy) {
                    Value::Null
                } else {
                    request.read_json_body().await?
                };
                match routes
                    .handle(operation, &request, &context, body, signal)
                    .await
                {
                    Ok(response) => Ok(response),
                    Err(error) => browser_error_response(&context, error),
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
        signal: CancellationToken,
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
        let dispatch = Some(BrowserCall::Controller(&authority));
        match operation {
            Operation::List => {
                let executor_id = query_value(request, "executorId").unwrap_or_default();
                let service = self.service(context, &executor_id).await?;
                let list = self.inventory(context, service.as_ref()).await?;
                list_response(context, list)
            }
            Operation::Open => {
                let request: BrowserOpenHttpRequest = decode(body)?;
                let acquire = PhaseTimer::start("browser-controller", "service");
                let service = acquire.result(self.service(context, &request.executor_id).await)?;
                let dispatch_timer = PhaseTimer::start("browser-controller", "open");
                let response = dispatch_timer.result(
                    service
                        .open(
                            BrowserOpenRequest {
                                actor: self.actor(context),
                                url: request.url,
                                viewport: request.viewport,
                            },
                            dispatch,
                        )
                        .await,
                )?;
                let confirm = PhaseTimer::start("browser-controller", "confirmation");
                confirm.result(
                    self.confirmed_tab_response(
                        context,
                        service.as_ref(),
                        StatusCode::CREATED,
                        response,
                    )
                    .await,
                )
            }
            Operation::Close => {
                let request: BrowserCloseHttpRequest = decode(body)?;
                let service = self.service(context, &request.executor_id).await?;
                let response = service
                    .close(
                        BrowserCloseRequest {
                            target: request.tab(),
                            actor: self.actor(context),
                        },
                        dispatch,
                    )
                    .await?;
                context.assert_current()?;
                respond(StatusCode::OK, &response)
            }
            Operation::Navigate => {
                let request: BrowserNavigateHttpRequest = decode(body)?;
                let service = self.service(context, &request.executor_id).await?;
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
                self.confirmed_tab_response(context, service.as_ref(), StatusCode::OK, response)
                    .await
            }
            Operation::Control => {
                let request: BrowserControlHttpRequest = decode(body)?;
                let dispatch = match request.action {
                    BrowserControlAction::Take => Some(BrowserCall::CancellableController {
                        check: &authority,
                        signal,
                    }),
                    BrowserControlAction::Release => dispatch,
                };
                let service = self.service(context, &request.executor_id).await?;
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
                self.confirmed_tab_response(context, service.as_ref(), StatusCode::OK, response)
                    .await
            }
            Operation::Dialog => {
                let request: BrowserDialogHttpRequest = decode(body)?;
                if !is_valid_dialog_id(&request.dialog_id) {
                    return Err(DomainError::new_validation("A dialogId is required.").into());
                }
                let service = self.service(context, &request.executor_id).await?;
                let response = service
                    .dialog(
                        BrowserDialogRequest {
                            dialog_id: request.dialog_id,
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
                self.confirmed_tab_response(context, service.as_ref(), StatusCode::OK, response)
                    .await
            }
            Operation::Automate => {
                let request: BrowserAutomateHttpRequest = decode(body)?;
                let service = self.service(context, &request.executor_id).await?;
                let mut response = service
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
                self.confirm_dialog(
                    context,
                    service.as_ref(),
                    &response.runtime_id,
                    &mut response.tab,
                )
                .await;
                automation_response(context, response)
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

    async fn inventory(
        &self,
        context: &HttpRouteContext,
        service: &dyn ExecutionBrowserService,
    ) -> Result<BrowserList, Box<dyn Error>> {
        context.assert_current()?;
        if !context.is_cli() {
            return service.list(None).await;
        }
        let dispatch = InventoryDispatch::default();
        let authority = || {
            context.assert_current()?;
            Ok(dispatch.capture(self.policy.policy()))
        };
        let mut list = service
            .list(Some(BrowserCall::Controller(&authority)))
            .await?;
        dispatch.filter(&mut list, self.policy.policy());
        Ok(list)
    }

    async fn confirmed_tab_response(
        &self,
        context: &HttpRouteContext,
        service: &dyn ExecutionBrowserService,
        status: StatusCode,
        mut response: BrowserTabResponse,
    ) -> Result<RouteResponse, Box<dyn Error>> {
        self.confirm_dialog(context, service, &response.runtime_id, &mut response.tab)
            .await;
        PhaseTimer::start("browser-controller", "serialize")
            .result(tab_response(context, status, response))
    }

    async fn confirm_dialog(
        &self,
        context: &HttpRouteContext,
        service: &dyn ExecutionBrowserService,
        runtime_id: &str,
        tab: &mut BrowserTab,
    ) {
        let dialog = PhaseTimer::start("browser-controller", "dialog");
        if !context.is_cli() || tab.dialog.is_none() || tab.holder == BrowserHolder::User {
            dialog.finish("skipped");
            return;
        }
        let inventory = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            self.inventory(context, service),
        )
        .await
        .ok()
        .and_then(Result::ok);
        dialog.finish(if inventory.is_some() {
            "checked"
        } else {
            "unconfirmed"
        });
        retain_confirmed_dialog(runtime_id, tab, inventory.as_ref());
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
        context: &HttpRouteContext,
        raw_executor_id: &str,
    ) -> Result<Rc<dyn ExecutionBrowserService>, Box<dyn Error>> {
        let executor_id = executor_id(raw_executor_id)?;
        let service = self.hub.service(&executor_id).await?;
        context.assert_current()?;
        Ok(service)
    }
}

#[derive(Default)]
struct InventoryDispatch(std::cell::Cell<Option<BrowserAgentPolicy>>);

impl InventoryDispatch {
    fn capture(&self, policy: BrowserAgentPolicy) -> BrowserAgentPolicy {
        self.0.set(Some(policy.clone()));
        policy
    }

    fn filter(self, list: &mut BrowserList, current: BrowserAgentPolicy) {
        if !list.available || self.0.into_inner() != Some(current) {
            for tab in &mut list.tabs {
                tab.dialog = None;
            }
        }
    }
}

fn browser_error_response(
    context: &HttpRouteContext,
    error: Box<dyn Error>,
) -> crate::http_route_types::RouteResult {
    if context.is_cli()
        && let Some(domain) = garcon_interface::domain_error::as_domain_error(error.as_ref())
    {
        let message = match domain.code {
            ErrorCode::BROWSER_SITE_DENIED => "Browser site policy denied this action.",
            ErrorCode::BROWSER_ACTION_PARTIAL => {
                "The page may have changed. Inspect the tab before retrying."
            }
            ErrorCode::BROWSER_USER_IN_CONTROL => "A person controls this tab.",
            ErrorCode::BROWSER_STALE_REF => {
                "The element reference is stale. Take another snapshot."
            }
            ErrorCode::EXECUTOR_UNAVAILABLE => "Executor is unavailable",
            ErrorCode::BROWSER_UNSUPPORTED => "Executor browser service is unavailable",
            ErrorCode::BROWSER_TAB_NOT_FOUND => "The browser tab was not found.",
            ErrorCode::BROWSER_TIMEOUT => "The browser action timed out.",
            _ => "The browser request failed.",
        };
        return RouteError::reported(Box::new(DomainError::new(
            domain.code,
            message,
            domain.status,
            domain.retryable,
        )))
        .into_response();
    }
    RouteError::reported(error).into_response()
}

fn retain_confirmed_dialog(
    runtime_id: &str,
    tab: &mut BrowserTab,
    inventory: Option<&BrowserList>,
) {
    let confirmed = inventory.is_some_and(|list| {
        list.available
            && list.runtime_id == runtime_id
            && list.tabs.iter().any(|current| {
                current.tab_id == tab.tab_id
                    && current.holder != BrowserHolder::User
                    && current
                        .dialog
                        .as_ref()
                        .zip(tab.dialog.as_ref())
                        .is_some_and(|(current, original)| current.dialog_id == original.dialog_id)
            })
    });
    if !confirmed {
        tab.dialog = None;
    }
}

fn agent_tab(tab: BrowserTab) -> BrowserAgentTab {
    BrowserAgentTab {
        tab_id: tab.tab_id,
        holder: tab.holder,
        dialog_id: match tab.holder {
            BrowserHolder::User => None,
            BrowserHolder::None | BrowserHolder::Agent => tab.dialog.map(|dialog| dialog.dialog_id),
        },
    }
}

fn list_response(
    context: &HttpRouteContext,
    list: BrowserList,
) -> Result<RouteResponse, Box<dyn Error>> {
    context.assert_current()?;
    if !context.is_cli() {
        return respond(StatusCode::OK, &list);
    }
    respond(
        StatusCode::OK,
        &BrowserAgentList {
            runtime_id: list.runtime_id,
            available: list.available,
            unavailable_reason: list.unavailable_reason,
            max_tabs: list.max_tabs,
            tabs: list.tabs.into_iter().map(agent_tab).collect(),
        },
    )
}

fn tab_response(
    context: &HttpRouteContext,
    status: StatusCode,
    response: BrowserTabResponse,
) -> Result<RouteResponse, Box<dyn Error>> {
    context.assert_current()?;
    if !context.is_cli() {
        return respond(status, &response);
    }
    respond(
        status,
        &BrowserAgentTabResponse {
            runtime_id: response.runtime_id,
            tab: agent_tab(response.tab),
        },
    )
}

fn automation_response(
    context: &HttpRouteContext,
    response: BrowserAutomationResponse,
) -> Result<RouteResponse, Box<dyn Error>> {
    context.assert_current()?;
    if !context.is_cli() {
        return respond(StatusCode::OK, &response);
    }
    respond(
        StatusCode::OK,
        &BrowserAgentAutomationResponse {
            runtime_id: response.runtime_id,
            tab: agent_tab(response.tab),
            result: response.result,
        },
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_route_types::ServerPrincipal;
    use garcon_contract::browser::BrowserAutomationResult;
    use serde_json::json;

    fn tab(holder: BrowserHolder) -> BrowserTab {
        decode(json!({
            "tabId":"tab", "url":"https://denied.invalid/private", "title":"private",
            "loading":false, "canGoBack":false, "canGoForward":false,
            "holder":holder, "openedBy":"user", "createdAtMs":1,
            "viewport":{"width":1280,"height":800,"deviceScaleFactor":1},
            "dialog":{"dialogId":"opening", "kind":"prompt", "message":"private", "defaultPrompt":"private"},
            "downloads":[{"id":"file", "fileName":"private", "url":"https://denied.invalid/file", "state":"completed", "path":"/private"}]
        })).unwrap()
    }

    fn body(response: RouteResponse) -> Value {
        garcon_js::json::from_slice(&response.into_body().unwrap()).unwrap()
    }

    #[test]
    fn cli_errors_keep_classification_without_page_details() {
        for context in [
            HttpRouteContext::private_cli(None),
            HttpRouteContext::delegated("executor".into(), || Ok(())),
        ] {
            for (code, status, retryable) in [
                (ErrorCode::BROWSER_SITE_DENIED, 403, false),
                (ErrorCode::BROWSER_ACTION_FAILED, 422, false),
                (ErrorCode::BROWSER_ACTION_PARTIAL, 422, false),
                (ErrorCode::BROWSER_UNAVAILABLE, 503, true),
            ] {
                let error = DomainError::new(
                    code,
                    "https://private.invalid/private?private=value",
                    status,
                    retryable,
                );
                let response = browser_error_response(&context, Box::new(error)).unwrap();
                assert_eq!(response.status().as_u16(), status);
                let payload = body(response);
                assert_eq!(payload["errorCode"], code.as_str());
                assert_eq!(payload["retryable"], retryable);
                assert!(!payload.to_string().contains("private"));
                if code == ErrorCode::BROWSER_ACTION_PARTIAL {
                    assert!(
                        payload["error"]
                            .as_str()
                            .unwrap()
                            .contains("Inspect the tab")
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn held_dispatch_checks_the_policy_used_on_the_wire() {
        let mut denied = BrowserAgentPolicy::default();
        denied.defaults.access = garcon_contract::browser::BrowserPermission::Deny;
        let current = std::cell::RefCell::new(denied.clone());
        let dispatch = InventoryDispatch::default();
        {
            let authority = || dispatch.capture(current.borrow().clone());
            let (ready, held) = tokio::sync::oneshot::channel();
            let pending = async {
                held.await.unwrap();
                authority()
            };
            tokio::pin!(pending);
            assert!(futures::poll!(&mut pending).is_pending());
            current.replace(BrowserAgentPolicy::default());
            ready.send(()).unwrap();
            assert_eq!(pending.await, BrowserAgentPolicy::default());
        }
        current.replace(denied);
        let mut list = BrowserList {
            runtime_id: "runtime".into(),
            available: true,
            unavailable_reason: None,
            max_tabs: 8,
            tabs: vec![tab(BrowserHolder::Agent)],
        };
        dispatch.filter(&mut list, current.into_inner());
        assert!(list.tabs[0].dialog.is_none());
        let mut response = tab(BrowserHolder::Agent);
        retain_confirmed_dialog("runtime", &mut response, Some(&list));
        assert!(response.dialog.is_none());
    }

    #[test]
    fn only_the_same_authorized_opening_survives_confirmation() {
        let original = tab(BrowserHolder::Agent);
        let mut list = BrowserList {
            runtime_id: "runtime".into(),
            available: true,
            unavailable_reason: None,
            max_tabs: 8,
            tabs: vec![original.clone()],
        };
        let visible = |runtime, inventory: &BrowserList| {
            let mut response = original.clone();
            retain_confirmed_dialog(runtime, &mut response, Some(inventory));
            response.dialog.is_some()
        };
        assert!(visible("runtime", &list));
        assert!(!visible("other", &list));
        list.tabs[0].holder = BrowserHolder::User;
        assert!(!visible("runtime", &list));
        list.tabs[0].holder = BrowserHolder::Agent;
        list.tabs[0].tab_id = "other".into();
        assert!(!visible("runtime", &list));
        list.tabs[0] = original.clone();
        list.tabs[0].dialog.as_mut().unwrap().dialog_id = "other".into();
        assert!(!visible("runtime", &list));
    }

    #[test]
    fn private_and_delegated_cli_redact_inventory_release_and_automation() {
        for context in [
            HttpRouteContext::private_cli(None),
            HttpRouteContext::delegated("executor".into(), || Ok(())),
        ] {
            let mut allowed = tab(BrowserHolder::Agent);
            allowed.url = "about:blank".into();
            let mut user = allowed.clone();
            user.holder = BrowserHolder::User;
            let mut denied = tab(BrowserHolder::Agent);
            denied.dialog = None;
            let list = BrowserList {
                runtime_id: "runtime".into(),
                available: true,
                unavailable_reason: None,
                max_tabs: 8,
                tabs: vec![allowed, user, denied],
            };
            assert_eq!(
                body(list_response(&context, list).unwrap())["tabs"],
                json!([
                    {"tabId":"tab","holder":"agent","dialogId":"opening"},
                    {"tabId":"tab","holder":"user","dialogId":null},
                    {"tabId":"tab","holder":"agent","dialogId":null}
                ])
            );
            let mut release = BrowserTabResponse {
                runtime_id: "runtime".into(),
                tab: tab(BrowserHolder::None),
            };
            retain_confirmed_dialog("runtime", &mut release.tab, None);
            assert_eq!(
                body(tab_response(&context, StatusCode::OK, release).unwrap()),
                json!({"runtimeId":"runtime","tab":{"tabId":"tab","holder":"none","dialogId":null}})
            );
            let automation = BrowserAutomationResponse {
                runtime_id: "runtime".into(),
                tab: tab(BrowserHolder::User),
                result: BrowserAutomationResult::Done,
            };
            assert_eq!(
                body(automation_response(&context, automation).unwrap()),
                json!({"runtimeId":"runtime","tab":{"tabId":"tab","holder":"user","dialogId":null},"result":{"kind":"done"}})
            );
        }
    }

    #[test]
    fn local_web_viewer_keeps_full_metadata() {
        let context =
            HttpRouteContext::new(Some(ServerPrincipal::Local), "127.0.0.1:1".parse().unwrap());
        let response = BrowserTabResponse {
            runtime_id: "runtime".into(),
            tab: tab(BrowserHolder::User),
        };
        let expected = json!(response);
        assert_eq!(
            body(tab_response(&context, StatusCode::OK, response).unwrap()),
            expected
        );
    }
}
