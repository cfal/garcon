use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_base::http_body::MalformedJsonError;
use garcon_contract::{
    error_codes::ErrorCode,
    gh::PullRequestDetail,
    git_error::GitServiceError,
    pull_request_browser::{
        ConnectPullRequestRepository, HandoverPullRequestRepository, PullRequestBrowserList,
        PullRequestConnection, PullRequestConnectionResponse, PullRequestConnectionsResponse,
        ScanPullRequestRepository,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_stores::pull_request_reviews::errors::review_invalid;
use http::{Method, StatusCode};
use serde::Serialize;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::{InvalidRequestBody, json_response, read_json_request, unknown_error_response},
    listener::HttpRequest,
};

use super::{git, pull_request_reviews_worker::ReviewRequest};

#[async_trait(?Send)]
pub trait PullRequestBrowserRoutes {
    async fn connections(
        &self,
        access: &ReviewRequest,
    ) -> ExecutorResult<Vec<PullRequestConnection>>;
    async fn connect_repository(
        &self,
        access: &ReviewRequest,
        input: ConnectPullRequestRepository,
    ) -> ExecutorResult<PullRequestConnection>;
    async fn handover_repository(
        &self,
        access: &ReviewRequest,
        input: HandoverPullRequestRepository,
    ) -> ExecutorResult<PullRequestConnection>;
    async fn pulls(
        &self,
        access: &ReviewRequest,
        id: String,
    ) -> ExecutorResult<PullRequestBrowserList>;
    async fn pull(
        &self,
        access: &ReviewRequest,
        id: String,
        number: u64,
    ) -> ExecutorResult<Box<PullRequestDetail>>;
    async fn scan_connection(&self, access: &ReviewRequest, id: String) -> ExecutorResult<()>;
}

#[derive(Clone, Copy)]
enum Action {
    Connections,
    Connect,
    Handover,
    List,
    Detail,
    Scan,
}

pub fn create_pull_request_browser_routes(
    browser: Rc<dyn PullRequestBrowserRoutes>,
) -> RouteMap<Route> {
    let mut routes = RouteMap::new();
    for (path, method, action) in [
        ("", Method::GET, Action::Connections),
        ("/connections", Method::POST, Action::Connect),
        ("/connections/handover", Method::POST, Action::Handover),
        ("/list", Method::GET, Action::List),
        ("/detail", Method::GET, Action::Detail),
        ("/scan", Method::POST, Action::Scan),
    ] {
        let browser = browser.clone();
        let route =
            review_browser_route(method == Method::POST, async move |request, url, access| {
                match handle(browser.as_ref(), &access, action, request, &url).await {
                    Err(error) if error.is::<GitServiceError>() => {
                        git::route_failure(error).into_response()
                    }
                    result => result.or_else(pull_request_error_response),
                }
            });
        routes
            .entry(format!("/api/v1/pull-requests{path}"))
            .or_default()
            .insert(method, route);
    }
    routes
}

pub(super) fn review_browser_route(
    mutation: bool,
    handler: impl AsyncFn(HttpRequest, Url, ReviewRequest) -> RouteResult + Clone + 'static,
) -> Route {
    let route = Route::new(RouteMetadata::default(), move |request, url, context| {
        let handler = handler.clone();
        async move {
            let Some(access) =
                ReviewRequest::browser(context, request.body().cancellation().clone(), mutation)
            else {
                return Ok(route_error(
                    "A browser session is required",
                    StatusCode::FORBIDDEN,
                    None,
                    None,
                ));
            };
            handler(request, url, access).await
        }
    });
    if mutation {
        route.workspace_mutation()
    } else {
        route
    }
}

pub(super) fn pull_request_error_response(error: Box<dyn Error>) -> RouteResult {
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

async fn handle(
    browser: &dyn PullRequestBrowserRoutes,
    access: &ReviewRequest,
    action: Action,
    request: HttpRequest,
    url: &Url,
) -> ExecutorResult<crate::http_route_types::RouteResponse> {
    let code = ErrorCode::PULL_REQUEST_REVIEW_VALIDATION_FAILED.as_str();
    let response = match action {
        Action::Connections => json_response(
            StatusCode::OK,
            &PullRequestConnectionsResponse {
                connections: browser.connections(access).await?,
            },
        )?,
        Action::Connect => {
            let body = read_json_request(request, code).await?;
            let connection = browser.connect_repository(access, body).await?;
            json_response(
                StatusCode::OK,
                &PullRequestConnectionResponse { connection },
            )?
        }
        Action::Handover => {
            let mut body: HandoverPullRequestRepository = read_json_request(request, code).await?;
            body.connection_id = connection_id(body.connection_id)?;
            body.expected_viewer_login =
                bounded_id(body.expected_viewer_login, "expectedViewerLogin")?;
            if body.expected_viewer_login.trim().is_empty() {
                return Err(review_invalid("expectedViewerLogin is invalid").into());
            }
            let connection = browser.handover_repository(access, body).await?;
            json_response(
                StatusCode::OK,
                &PullRequestConnectionResponse { connection },
            )?
        }
        Action::List => {
            let id = connection_id(required_query(url, "connectionId")?)?;
            json_response(StatusCode::OK, &browser.pulls(access, id).await?)?
        }
        Action::Detail => {
            let id = connection_id(required_query(url, "connectionId")?)?;
            let number = required_query(url, "number")?
                .parse::<u64>()
                .ok()
                .filter(|number| (1..=9_007_199_254_740_991).contains(number))
                .ok_or_else(|| review_invalid("number must be a positive safe integer"))?;
            json_response(StatusCode::OK, &browser.pull(access, id, number).await?)?
        }
        Action::Scan => {
            let body: ScanPullRequestRepository = read_json_request(request, code).await?;
            browser
                .scan_connection(access, connection_id(body.connection_id)?)
                .await?;
            json_response(StatusCode::ACCEPTED, &ScanAccepted { accepted: true })?
        }
    };
    Ok(response)
}

#[derive(Serialize)]
struct ScanAccepted {
    accepted: bool,
}

pub(super) fn required_query(url: &Url, key: &str) -> ExecutorResult<String> {
    let mut values = url.query_pairs().filter(|(name, _)| name == key);
    match (values.next(), values.next()) {
        (Some((_, value)), None) => Ok(value.into_owned()),
        _ => Err(review_invalid(format!("Exactly one {key} is required")).into()),
    }
}

fn connection_id(value: String) -> ExecutorResult<String> {
    bounded_id(value, "connectionId")
}

pub(super) fn bounded_id(value: String, field: &str) -> ExecutorResult<String> {
    if value.is_empty() || value.len() > 128 || value.contains('\0') {
        return Err(review_invalid(format!("{field} is invalid")).into());
    }
    Ok(value)
}

#[cfg(test)]
mod tests;
