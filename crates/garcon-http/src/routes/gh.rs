//! Routes browser GitHub reads through the selected executor's gh service.

use std::{collections::HashSet, rc::Rc};

use garcon_contract::{
    executors::effective_executor_id,
    gh::{GetPullRequestRequest, GhMethod, GhRepositoryIdentity, ListPullRequestsRequest},
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{ExecutionGhResult, gh_operation_timeout_ms},
    git_request_validation::validate_gh_request,
};
use garcon_interface::{
    git::ExecutionGhService,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_js::string_to_number;
use garcon_remote_client::executor_manager::ExecutorManager;
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

use super::{
    executor_target::{query_value, requested_executor},
    git_http_error::git_route_failure,
};

#[derive(Clone, Copy)]
enum BrowserRead {
    Status,
    List,
    Detail,
}

impl BrowserRead {
    fn method(self) -> GhMethod {
        match self {
            Self::Status => GhMethod::GetStatus,
            Self::List => GhMethod::ListPullRequests,
            Self::Detail => GhMethod::GetPullRequest,
        }
    }

    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Status => &["executorId"],
            Self::List => &["executorId", "project"],
            Self::Detail => &[
                "executorId",
                "project",
                "number",
                "repositoryHost",
                "repositoryName",
            ],
        }
    }
}

pub fn create_gh_routes(executors: Rc<ExecutorManager>, budget_ms: f64) -> RouteMap<Route> {
    create_gh_routes_with(budget_ms, async move |executor_id| {
        executors
            .require_executor(executor_id)?
            .get_gh_service(None)
            .await
    })
}

fn create_gh_routes_with(
    budget_ms: f64,
    resolve: impl AsyncFn(&str) -> ExecutorResult<Rc<dyn ExecutionGhService>> + 'static,
) -> RouteMap<Route> {
    let resolve = Rc::new(resolve);
    RouteMap::from([
        (
            "/api/v1/gh/status".into(),
            [(Method::GET, route(&resolve, BrowserRead::Status, budget_ms))].into(),
        ),
        (
            "/api/v1/gh/pull-requests".into(),
            [(Method::GET, route(&resolve, BrowserRead::List, budget_ms))].into(),
        ),
        (
            "/api/v1/gh/pull-request".into(),
            [(Method::GET, route(&resolve, BrowserRead::Detail, budget_ms))].into(),
        ),
    ])
}

fn route(
    resolve: &Rc<impl AsyncFn(&str) -> ExecutorResult<Rc<dyn ExecutionGhService>> + 'static>,
    operation: BrowserRead,
    budget_ms: f64,
) -> Route {
    let resolve = Rc::clone(resolve);
    Route::new(Default::default(), move |request, url, _| {
        let resolve = Rc::clone(&resolve);
        async move {
            execute(
                resolve.as_ref(),
                operation,
                &url,
                request.body().cancellation(),
                budget_ms,
            )
            .await
            .or_else(|error| git_route_failure(error.as_ref()))
        }
    })
}

async fn execute(
    resolve: &impl AsyncFn(&str) -> ExecutorResult<Rc<dyn ExecutionGhService>>,
    operation: BrowserRead,
    url: &Url,
    signal: &CancellationToken,
    budget_ms: f64,
) -> RouteResult {
    let mut seen = HashSet::new();
    for (key, _) in url.query_pairs() {
        if !operation.fields().contains(&key.as_ref()) || !seen.insert(key) {
            return Err(GitServiceError::new(
                GitServiceErrorCode::GIT_INVALID_INPUT,
                "Invalid GitHub request fields",
            )
            .into());
        }
    }
    let executor_id = effective_executor_id(requested_executor(url)?.as_deref());
    let method = operation.method();
    let options = Some(ExecutorCallOptions {
        signal: Some(signal.clone()),
        timeout_ms: Some(budget_ms.min(gh_operation_timeout_ms(method) as f64)),
        ..Default::default()
    });
    let service = async { resolve(&executor_id).await };
    let param = |key| query_value(url, key).unwrap_or_default().into_owned();
    match operation {
        BrowserRead::Status => {
            validate_gh_request(method, &json!({}))?;
            scoped_json(&executor_id, service.await?.get_status(options).await?)
        }
        BrowserRead::List => {
            let request = ListPullRequestsRequest {
                project_path: param("project"),
                repository: None,
            };
            validate_gh_request(method, &serde_json::to_value(&request)?)?;
            scoped_json(
                &executor_id,
                service.await?.list_pull_requests(request, options).await?,
            )
        }
        BrowserRead::Detail => {
            let number = string_to_number(&param("number"));
            let project_path = param("project");
            let repository = GhRepositoryIdentity {
                host: param("repositoryHost"),
                name_with_owner: param("repositoryName"),
            };
            validate_gh_request(
                method,
                &json!({"projectPath": project_path, "number": number, "repository": repository}),
            )?;
            let request = GetPullRequestRequest {
                project_path,
                repository,
                number: number as u64,
            };
            scoped_json(
                &executor_id,
                service.await?.get_pull_request(request, options).await?,
            )
        }
    }
}

fn scoped_json(executor_id: &str, result: ExecutionGhResult<impl Serialize>) -> RouteResult {
    if result.scope.executor_id != executor_id || result.scope.instance_id.is_empty() {
        return Err(GitServiceError::new(
            GitServiceErrorCode::GIT_INVALID_RESULT,
            "Invalid GitHub response scope",
        )
        .into());
    }
    Ok(json_response(StatusCode::OK, &result)?)
}

#[cfg(test)]
mod tests;
