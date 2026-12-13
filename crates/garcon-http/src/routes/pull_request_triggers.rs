use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::{
    error_codes::ErrorCode,
    pull_request_reviews::PullRequestReviewPost,
    pull_request_trigger::{
        AbandonPullRequestWorkflowPostRequest, EnablePullRequestTriggerRequest,
        PausePullRequestTriggerRequest, PullRequestTriggerConfig,
        PullRequestTriggerPreviewResponse, PullRequestTriggerResponse, PullRequestTriggerView,
        PullRequestWorkflowPostResponse,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::pull_request_reviews::errors::review_invalid;
use http::{Method, StatusCode};
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteMetadata, RouteResponse},
    json_route::{json_response, read_json_request},
    listener::HttpRequest,
};

use super::{
    pull_request_browser::{bounded_id, pull_request_error_response, required_query},
    pull_request_reviews_worker::ReviewRequest,
};

#[async_trait(?Send)]
pub trait PullRequestTriggerRoutes {
    async fn trigger(
        &self,
        access: &ReviewRequest,
        connection_id: String,
    ) -> ExecutorResult<Option<PullRequestTriggerView>>;
    async fn preview(
        &self,
        access: &ReviewRequest,
        config: PullRequestTriggerConfig,
    ) -> ExecutorResult<PullRequestTriggerPreviewResponse>;
    async fn enable(
        &self,
        access: &ReviewRequest,
        input: EnablePullRequestTriggerRequest,
    ) -> ExecutorResult<PullRequestTriggerView>;
    async fn pause(
        &self,
        access: &ReviewRequest,
        input: PausePullRequestTriggerRequest,
    ) -> ExecutorResult<PullRequestTriggerView>;
    async fn workflow_post(
        &self,
        access: &ReviewRequest,
        run_id: String,
    ) -> ExecutorResult<Option<PullRequestReviewPost>>;
    async fn abandon_workflow_post(
        &self,
        access: &ReviewRequest,
        run_id: String,
    ) -> ExecutorResult<PullRequestReviewPost>;
}

#[derive(Clone, Copy)]
enum Action {
    Read,
    Preview,
    Enable,
    Pause,
    PostStatus,
    AbandonPost,
}

pub fn create_pull_request_trigger_routes(
    service: Rc<dyn PullRequestTriggerRoutes>,
) -> RouteMap<Route> {
    let mut routes = RouteMap::new();
    for (path, method, action) in [
        ("", Method::GET, Action::Read),
        ("/preview", Method::POST, Action::Preview),
        ("/enable", Method::POST, Action::Enable),
        ("/pause", Method::POST, Action::Pause),
        ("/post-status", Method::GET, Action::PostStatus),
        ("/post-abandon", Method::POST, Action::AbandonPost),
    ] {
        let mutation = matches!(action, Action::Enable | Action::Pause | Action::AbandonPost);
        let service = service.clone();
        let route = Route::new(RouteMetadata::default(), move |request, url, context| {
            let service = service.clone();
            async move {
                let Some(access) = ReviewRequest::browser(
                    context,
                    request.body().cancellation().clone(),
                    mutation,
                ) else {
                    return Ok(route_error(
                        "A browser session is required",
                        StatusCode::FORBIDDEN,
                        None,
                        None,
                    ));
                };
                match handle(service.as_ref(), &access, action, request, &url).await {
                    Ok(response) => Ok(response),
                    Err(error) => pull_request_error_response(error),
                }
            }
        });
        let route = if mutation {
            route.workspace_mutation()
        } else {
            route
        };
        routes
            .entry(format!("/api/v1/pull-requests/triggers{path}"))
            .or_default()
            .insert(method, route);
    }
    routes
}

async fn handle(
    service: &dyn PullRequestTriggerRoutes,
    access: &ReviewRequest,
    action: Action,
    request: HttpRequest,
    url: &Url,
) -> ExecutorResult<RouteResponse> {
    let code = ErrorCode::PULL_REQUEST_REVIEW_VALIDATION_FAILED.as_str();
    access.assert_current()?;
    let trigger = match action {
        Action::Read => {
            let id = bounded_id(required_query(url, "connectionId")?, "connectionId")?;
            service.trigger(access, id).await?
        }
        Action::Preview => {
            let body = read_json_request(request, code).await?;
            let response = service.preview(access, body).await?;
            return Ok(json_response(StatusCode::OK, &response)?);
        }
        Action::Enable => {
            let body = read_json_request(request, code).await?;
            Some(service.enable(access, body).await?)
        }
        Action::Pause => {
            let mut body: PausePullRequestTriggerRequest = read_json_request(request, code).await?;
            body.trigger_id = bounded_id(body.trigger_id, "triggerId")?;
            Some(service.pause(access, body).await?)
        }
        Action::PostStatus => {
            let run_id = bounded_id(required_query(url, "runId")?, "runId")?;
            let post = service.workflow_post(access, run_id).await?;
            return Ok(json_response(
                StatusCode::OK,
                &PullRequestWorkflowPostResponse { post },
            )?);
        }
        Action::AbandonPost => {
            let body: AbandonPullRequestWorkflowPostRequest =
                read_json_request(request, code).await?;
            let run_id = bounded_id(body.run_id, "runId")?;
            if !body.confirm {
                return Err(
                    review_invalid("Confirm abandonment of this exact workflow post.").into(),
                );
            }
            let post = service.abandon_workflow_post(access, run_id).await?;
            return Ok(json_response(
                StatusCode::OK,
                &PullRequestWorkflowPostResponse { post: Some(post) },
            )?);
        }
    };
    Ok(json_response(
        StatusCode::OK,
        &PullRequestTriggerResponse { trigger },
    )?)
}
