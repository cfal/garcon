//! Resolves project paths on the executor that owns the target.

use std::rc::Rc;

use garcon_base::domain_error::DomainError;
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_id::ChatId,
    error_codes::ErrorCode,
    executors::effective_executor_id,
    project_resolution::{ProjectResolution, ProjectResolutionResponse, ProjectTarget},
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_js::{OptionalNullable, trim};
use garcon_remote_client::executor_manager::ExecutorManager;
use http::{HeaderValue, Method, Response, StatusCode, header::CACHE_CONTROL};
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, unknown_error_response},
};

use super::executor_target::requested_executor;

pub fn create_project_resolution_routes(
    registry: Rc<ChatRegistry>,
    executors: Rc<ExecutorManager>,
) -> RouteMap<Route> {
    let route = project_resolution_route(registry, async move |path, executor, options| {
        executors
            .inspect_project(path, executor, Some(options))
            .await
    });
    RouteMap::from([(
        "/api/v1/projects/resolve".into(),
        [(Method::GET, route)].into(),
    )])
}

fn project_resolution_route(
    registry: Rc<ChatRegistry>,
    inspect: impl AsyncFn(
        String,
        Option<&str>,
        ExecutorCallOptions,
    ) -> ExecutorResult<ProjectResolution>
    + 'static,
) -> Route {
    let inspect = Rc::new(inspect);
    Route::new(Default::default(), move |request, url, _| {
        let registry = registry.clone();
        let inspect = inspect.clone();
        async move {
            let signal = request.body().cancellation();
            let result: RouteResult = async {
                let target = parse_target(&url)?;
                assert_current_binding(&registry, &target)?;
                let (path, executor) = match &target {
                    ProjectTarget::Chat {
                        project_path,
                        executor_id,
                        ..
                    }
                    | ProjectTarget::Path {
                        project_path,
                        executor_id,
                    } => (project_path, executor_id),
                };
                let resolution = inspect(
                    path.clone(),
                    executor.as_deref(),
                    ExecutorCallOptions {
                        signal: Some(signal.clone()),
                        ..Default::default()
                    },
                )
                .await?;
                assert_current_binding(&registry, &target)?;
                Ok(json_response(
                    StatusCode::OK,
                    &ProjectResolutionResponse { target, resolution },
                )?)
            }
            .await;
            let mut response = match result {
                Ok(response) => response,
                Err(_) if signal.is_cancelled() => Response::builder().status(499).body(None)?,
                Err(error) => unknown_error_response(error.as_ref())?,
            };
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Ok(response)
        }
    })
}

fn parse_target(url: &Url) -> Result<ProjectTarget, DomainError> {
    let executor_id = requested_executor(url)?
        .map(OptionalNullable::some)
        .unwrap_or(OptionalNullable::ABSENT);
    let mut entries = url.query_pairs().filter(|(key, _)| key != "executorId");
    let first = entries.next();
    let second = entries.next();
    if entries.next().is_none() {
        match (first, second) {
            (Some((key, path)), None) if key == "projectPath" && !trim(&path).is_empty() => {
                return Ok(ProjectTarget::Path {
                    executor_id,
                    project_path: path.into_owned(),
                });
            }
            (Some(first), Some(second)) => {
                let ((id_key, id), (path_key, path)) = if first.0 == "chatId" {
                    (first, second)
                } else {
                    (second, first)
                };
                if id_key == "chatId"
                    && path_key == "expectedProjectPath"
                    && !id.is_empty()
                    && !trim(&path).is_empty()
                {
                    let chat_id = ChatId::parse_str(&id).map_err(|_| {
                        DomainError::new_validation("chatId must be a canonical Garcon chat ID")
                    })?;
                    return Ok(ProjectTarget::Chat {
                        chat_id: chat_id.to_string(),
                        executor_id,
                        project_path: path.into_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    Err(DomainError::new_validation(
        "Provide either chatId with expectedProjectPath, or projectPath",
    ))
}

fn assert_current_binding(
    registry: &ChatRegistry,
    target: &ProjectTarget,
) -> Result<(), DomainError> {
    let ProjectTarget::Chat {
        chat_id,
        executor_id,
        project_path,
    } = target
    else {
        return Ok(());
    };
    let chat = registry.get_chat(chat_id).ok_or_else(|| {
        DomainError::new(
            ErrorCode::SESSION_NOT_FOUND,
            "Session not found",
            404,
            false,
        )
    })?;
    if chat.project_path != *project_path
        || effective_executor_id(chat.executor_id.as_deref())
            != effective_executor_id(executor_id.as_deref())
    {
        return Err(DomainError::new(
            ErrorCode::PROJECT_PATH_CHANGED,
            "The chat project changed",
            409,
            false,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
