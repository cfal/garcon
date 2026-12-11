use std::{error::Error, future::Future, rc::Rc};

use async_trait::async_trait;
use garcon_base::{
    domain_error::DomainError, errors::is_abort_error, http_body::MalformedJsonError,
};
use garcon_contract::{
    error_codes::ErrorCode,
    workflows::{
        WorkflowAbandonRequest, WorkflowAddOperationRequest, WorkflowBudgetPreviewRequest,
        WorkflowBundleResponse, WorkflowDecideRequest, WorkflowDefinition,
        WorkflowDefinitionResponse, WorkflowDefinitionsResponse, WorkflowExtendBudgetRequest,
        WorkflowItemRequest, WorkflowPreviewRequest, WorkflowPreviewResponse,
        WorkflowPublishRequest, WorkflowRetryRequest, WorkflowRun, WorkflowRunCommand,
        WorkflowRunDetail, WorkflowRunResponse, WorkflowRunsResponse, WorkflowSimulateRequest,
        WorkflowSimulateResponse, WorkflowStartRequest, WorkflowValidateRequest,
        WorkflowValidateResponse,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::utf16;
use http::{Method, StatusCode};
use serde::Serialize;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteMetadata, RouteResult, ServerPrincipal},
    json_route::{InvalidRequestBody, json_response, read_json_request, unknown_error_response},
    listener::HttpRequest,
};

pub mod capture;

const WORKFLOWS_PATH: &str = "/api/v1/workflows";
const MAX_ID_UNITS: usize = 128;
const MAX_CURSOR_UNITS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowPrincipal {
    LocalBrowser,
    Account { owner_key: String },
}

pub struct WorkflowRequest {
    signal: CancellationToken,
    principal: WorkflowPrincipal,
}

impl WorkflowRequest {
    pub fn new(signal: CancellationToken, principal: WorkflowPrincipal) -> Self {
        Self { signal, principal }
    }

    pub fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    pub fn principal(&self) -> &WorkflowPrincipal {
        &self.principal
    }
}

#[async_trait(?Send)]
pub trait WorkflowAuthoring {
    async fn validate(
        &self,
        request: &WorkflowRequest,
        body: WorkflowValidateRequest,
    ) -> ExecutorResult<WorkflowValidateResponse>;
    async fn simulate(
        &self,
        request: &WorkflowRequest,
        body: WorkflowSimulateRequest,
    ) -> ExecutorResult<WorkflowSimulateResponse>;
}

pub struct WorkflowRunsQuery {
    pub cursor: Option<String>,
    pub archived: bool,
}

#[async_trait(?Send)]
pub trait WorkflowRuns {
    async fn definitions(
        &self,
        request: &WorkflowRequest,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionsResponse>;
    async fn definition(
        &self,
        request: &WorkflowRequest,
        definition_id: String,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionResponse>;
    async fn publish(
        &self,
        request: &WorkflowRequest,
        body: WorkflowPublishRequest,
    ) -> ExecutorResult<WorkflowDefinition>;
    async fn bundle(
        &self,
        request: &WorkflowRequest,
        digest: String,
    ) -> ExecutorResult<WorkflowBundleResponse>;
    async fn preview(
        &self,
        request: &WorkflowRequest,
        body: WorkflowPreviewRequest,
    ) -> ExecutorResult<WorkflowPreviewResponse>;
    async fn start(
        &self,
        request: &WorkflowRequest,
        body: WorkflowStartRequest,
    ) -> ExecutorResult<WorkflowRun>;
    async fn runs(
        &self,
        request: &WorkflowRequest,
        query: WorkflowRunsQuery,
    ) -> ExecutorResult<WorkflowRunsResponse>;
    async fn run_detail(
        &self,
        request: &WorkflowRequest,
        run_id: String,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowRunDetail>;
    async fn decide(
        &self,
        request: &WorkflowRequest,
        body: WorkflowDecideRequest,
    ) -> ExecutorResult<WorkflowRun>;
    async fn add_item(
        &self,
        request: &WorkflowRequest,
        body: WorkflowItemRequest,
    ) -> ExecutorResult<WorkflowRun>;
    async fn add_operation(
        &self,
        request: &WorkflowRequest,
        body: WorkflowAddOperationRequest,
    ) -> ExecutorResult<WorkflowRun>;
    async fn stop(
        &self,
        request: &WorkflowRequest,
        body: WorkflowRunCommand,
    ) -> ExecutorResult<WorkflowRun>;
    async fn retry(
        &self,
        request: &WorkflowRequest,
        body: WorkflowRetryRequest,
    ) -> ExecutorResult<WorkflowRun>;
    async fn abandon(
        &self,
        request: &WorkflowRequest,
        body: WorkflowAbandonRequest,
    ) -> ExecutorResult<WorkflowRun>;
    async fn archive(
        &self,
        request: &WorkflowRequest,
        body: WorkflowRunCommand,
    ) -> ExecutorResult<WorkflowRun>;
    async fn budget_preview(
        &self,
        request: &WorkflowRequest,
        body: WorkflowBudgetPreviewRequest,
    ) -> ExecutorResult<WorkflowPreviewResponse>;
    async fn extend_budget(
        &self,
        request: &WorkflowRequest,
        body: WorkflowExtendBudgetRequest,
    ) -> ExecutorResult<WorkflowRun>;
}

#[derive(Clone, Copy)]
enum Authoring {
    Validate,
    Simulate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunAction {
    Definitions,
    Definition,
    Publish,
    Bundle,
    Preview,
    Start,
    Runs,
    RunDetail,
    Decide,
    AddItem,
    AddOperation,
    Stop,
    Retry,
    Abandon,
    Archive,
    BudgetPreview,
    ExtendBudget,
}

impl RunAction {
    fn is_workspace_mutation(self) -> bool {
        !matches!(
            self,
            Self::Definitions
                | Self::Definition
                | Self::Bundle
                | Self::Preview
                | Self::BudgetPreview
                | Self::Runs
                | Self::RunDetail
        )
    }
}

pub fn create_workflow_authoring_routes(authoring: Rc<dyn WorkflowAuthoring>) -> RouteMap<Route> {
    let mut routes = RouteMap::new();
    for (path, action) in [
        ("/validate", Authoring::Validate),
        ("/simulate", Authoring::Simulate),
    ] {
        let authoring = authoring.clone();
        let route = browser_route(move |request, _url, access| {
            let authoring = authoring.clone();
            async move {
                match action {
                    Authoring::Validate => respond(
                        authoring
                            .validate(&access, request_body(request).await?)
                            .await,
                    ),
                    Authoring::Simulate => respond(
                        authoring
                            .simulate(&access, request_body(request).await?)
                            .await,
                    ),
                }
            }
        });
        routes
            .entry(format!("{WORKFLOWS_PATH}{path}"))
            .or_default()
            .insert(Method::POST, route);
    }
    routes
}

pub fn create_workflow_run_routes(runs: Rc<dyn WorkflowRuns>) -> RouteMap<Route> {
    use RunAction::*;
    let mut routes = RouteMap::new();
    for (path, method, action) in [
        ("/definitions", Method::GET, Definitions),
        ("/definitions/detail", Method::GET, Definition),
        ("/definitions/publish", Method::POST, Publish),
        ("/bundles", Method::GET, Bundle),
        ("/preview", Method::POST, Preview),
        ("/runs", Method::POST, Start),
        ("/runs", Method::GET, Runs),
        ("/runs/detail", Method::GET, RunDetail),
        ("/runs/decide", Method::POST, Decide),
        ("/runs/items", Method::POST, AddItem),
        ("/runs/operations", Method::POST, AddOperation),
        ("/runs/stop", Method::POST, Stop),
        ("/runs/retry", Method::POST, Retry),
        ("/runs/abandon", Method::POST, Abandon),
        ("/runs/archive", Method::POST, Archive),
        ("/runs/budget-preview", Method::POST, BudgetPreview),
        ("/runs/extend-budget", Method::POST, ExtendBudget),
    ] {
        let runs = runs.clone();
        let route = browser_route(move |request, url, access| {
            let runs = runs.clone();
            async move { handle_run_action(runs.as_ref(), action, request, &url, &access).await }
        });
        let route = if action.is_workspace_mutation() {
            route.workspace_mutation()
        } else {
            route
        };
        routes
            .entry(format!("{WORKFLOWS_PATH}{path}"))
            .or_default()
            .insert(method, route);
    }
    routes
}

async fn handle_run_action(
    runs: &dyn WorkflowRuns,
    action: RunAction,
    request: HttpRequest,
    url: &Url,
    access: &WorkflowRequest,
) -> RouteResult {
    use RunAction::*;
    match action {
        Definitions => respond(runs.definitions(access, cursor(url)?).await),
        Definition => respond(
            runs.definition(access, required_id(url, "id")?, cursor(url)?)
                .await,
        ),
        Publish => respond(runs.publish(access, request_body(request).await?).await),
        Bundle => respond(runs.bundle(access, required_id(url, "digest")?).await),
        Preview => respond(runs.preview(access, request_body(request).await?).await),
        Start => respond_run(runs.start(access, request_body(request).await?).await),
        Runs => respond(
            runs.runs(
                access,
                WorkflowRunsQuery {
                    cursor: cursor(url)?,
                    archived: archived(url)?,
                },
            )
            .await,
        ),
        RunDetail => respond(
            runs.run_detail(access, required_id(url, "runId")?, cursor(url)?)
                .await,
        ),
        Decide => respond_run(runs.decide(access, request_body(request).await?).await),
        AddItem => respond_run(runs.add_item(access, request_body(request).await?).await),
        AddOperation => respond_run(
            runs.add_operation(access, request_body(request).await?)
                .await,
        ),
        Stop => respond_run(runs.stop(access, request_body(request).await?).await),
        Retry => respond_run(runs.retry(access, request_body(request).await?).await),
        Abandon => respond_run(runs.abandon(access, request_body(request).await?).await),
        Archive => respond_run(runs.archive(access, request_body(request).await?).await),
        BudgetPreview => respond(
            runs.budget_preview(access, request_body(request).await?)
                .await,
        ),
        ExtendBudget => respond_run(
            runs.extend_budget(access, request_body(request).await?)
                .await,
        ),
    }
}

pub(crate) fn browser_route<F, R>(handler: F) -> Route
where
    F: Fn(HttpRequest, Url, WorkflowRequest) -> R + 'static,
    R: Future<Output = RouteResult> + 'static,
{
    let handler = Rc::new(handler);
    Route::new(
        RouteMetadata {
            no_store: true,
            ..Default::default()
        },
        move |request: HttpRequest, url, context: HttpRouteContext| {
            let handler = handler.clone();
            async move {
                let Some(principal) = workflow_principal(&context) else {
                    return error_response(browser_required().into());
                };
                let signal = request.body().cancellation().clone();
                if signal.is_cancelled() {
                    return cancelled_response();
                }
                let access = WorkflowRequest::new(signal.clone(), principal);
                let reply = tokio::select! {
                    biased;
                    () = signal.cancelled() => return cancelled_response(),
                    reply = handler(request, url, access) => reply,
                };
                match reply {
                    Ok(response) => Ok(response),
                    Err(error) => error_response(error),
                }
            }
        },
    )
}

fn workflow_principal(context: &HttpRouteContext) -> Option<WorkflowPrincipal> {
    match context.browser_principal()? {
        ServerPrincipal::Local => Some(WorkflowPrincipal::LocalBrowser),
        ServerPrincipal::Authenticated { owner_key, .. } => Some(WorkflowPrincipal::Account {
            owner_key: owner_key.clone(),
        }),
        ServerPrincipal::Executor { .. } => None,
    }
}

fn browser_required() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_BROWSER_REQUIRED,
        "Workflows can be operated only from a signed-in browser.",
        403,
        false,
    )
}

fn invalid_query(message: &str) -> Box<dyn Error> {
    DomainError::new(ErrorCode::WORKFLOW_VALIDATION_FAILED, message, 400, false).into()
}

async fn request_body<T: serde::de::DeserializeOwned>(request: HttpRequest) -> ExecutorResult<T> {
    read_json_request(request, ErrorCode::WORKFLOW_VALIDATION_FAILED.as_str()).await
}

fn query_value(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn required_id(url: &Url, name: &str) -> ExecutorResult<String> {
    query_value(url, name)
        .filter(|value| !value.is_empty() && utf16::len(value) <= MAX_ID_UNITS)
        .ok_or_else(|| invalid_query(&format!("{name} is required")))
}

fn cursor(url: &Url) -> ExecutorResult<Option<String>> {
    match query_value(url, "cursor") {
        None => Ok(None),
        Some(cursor) if !cursor.is_empty() && utf16::len(&cursor) <= MAX_CURSOR_UNITS => {
            Ok(Some(cursor))
        }
        Some(_) => Err(invalid_query("cursor is invalid")),
    }
}

fn archived(url: &Url) -> ExecutorResult<bool> {
    match query_value(url, "archived").as_deref() {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(invalid_query("archived must be true or false")),
    }
}

fn respond<T: Serialize>(result: ExecutorResult<T>) -> RouteResult {
    Ok(json_response(StatusCode::OK, &result?)?)
}

fn respond_run(result: ExecutorResult<WorkflowRun>) -> RouteResult {
    respond(result.map(|run| WorkflowRunResponse { run }))
}

fn error_response(error: Box<dyn Error>) -> RouteResult {
    if is_abort_error(error.as_ref()) {
        return cancelled_response();
    }
    if error.is::<InvalidRequestBody>()
        || error.is::<MalformedJsonError>()
        || error
            .downcast_ref::<DomainError>()
            .is_some_and(|error| error.code == ErrorCode::SERVER_SHUTTING_DOWN)
    {
        return Err(error);
    }
    unknown_error_response(error.as_ref())
}

fn cancelled_response() -> RouteResult {
    Ok(crate::http_route::response(
        StatusCode::from_u16(499)?,
        None,
    ))
}

#[cfg(test)]
mod tests;
